//! **vilago's service list, signed** (#1831; Yuki, 2026-11-19): the catalog
//! as data, so a new service is a website change and not a release. #1808's
//! rule stands: an entry's safety fields come only from a signed catalog,
//! and until now that meant this build's own ([`catalog::built_in`]).
//!
//! - **The list** is one JSON document, a [`List`]. `vilago catalog export`
//!   writes this build's ([`export`]). [`read`] takes one back, and refuses
//!   the whole list when any entry fails the checks the catalog's own code
//!   makes ([`check`]).
//! - **Signed** with Ed25519 by a pinned key ([`KEYS`]), **each in its own
//!   form only** (#2112 PR A): Yuki's offline key over the list's exact
//!   bytes (`v1.json.sig`), and the install's as an OpenSSH signature in the
//!   namespace `service-list@vilago.dev` (`v1.json.sshsig`,
//!   [`crate::sshsig`]). **While none is pinned, nothing is read or
//!   fetched**, and the built-in list is used.
//! - **Kept** in `$VILAGO_HOME/catalog/` ([`take`]) only when its signature
//!   verifies, its schema is [`SCHEMA`], its serial is higher than the
//!   cached one's and at least this build's ([`SERIAL`]), and every entry
//!   passes. **No rollback**: an older list is refused, even a signed one.
//!   Otherwise the cached copy, or the built-in one, stays.
//! - **Stricter only** ([`no_looser`]; j2 on #1843): a list loosens nothing
//!   this build's entry, or the cached list's, guards with. Loosening one is
//!   a release.
//! - **Used** ([`catalog::entries`], [`catalog::local`]) from the moment it's
//!   taken, and read again at each start ([`load`]). **Process-wide**: one
//!   harness serves one home, and nextest runs each test in a process of its
//!   own.
//!
//! - **A linked connection's key isn't moved by a list alone** ([`held`]):
//!   a taken list that sends it to another placement or another host than
//!   this build's entry would waits for its person's OK on its page
//!   ([`move_waiting`]), so a leaked signing key can't redirect a live key
//!   quietly. Everything else a list says, a stricter one's routes among
//!   them, reaches the connection by itself.
//!
//! **The built-in serial moves with the catalog**: a release whose
//! `catalog.rs` changed sets [`SERIAL`] above the last published one, and
//! that release's export is published, so the newest list wins wherever it
//! came from (`docs/service-list-format.md`).

#[cfg(test)]
use super::catalog::DeviceSignIn;
use super::catalog::{self, Entry, Local, LocalRead, LOCAL};
use super::{Binary, Description, Engine, Id, Origin, Placement, PrivateHost, Terms};
use anyhow::{anyhow, bail, Context as _, Result};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

/// **The schema this build reads**: a list with another is refused whole.
/// A field added to an entry is a new schema, since an older build would
/// read past a safety field it doesn't know ([`List`] denies unknown
/// fields).
pub const SCHEMA: u32 = 3;

/// **This build's own list's serial.** A fetched list must be at least this
/// and the cached one's. Raised above the last published serial by any
/// release whose catalog changed.
pub const SERIAL: u64 = 13;

/// **How a pinned key's signature on a list is made** (#2112 PR A; the
/// general signing plan's rule 1 and decision 9). **Each key is taken in its
/// own form only**, so a signature made for another purpose never passes
/// for a list's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// Ed25519's 64 bytes over the list's exact bytes, in [`SIGNATURE`], as
    /// `openssl pkeyutl -sign -rawin` makes them: Yuki's offline key, as
    /// every deployed build reads it.
    Raw,
    /// An OpenSSH signature in the namespace `service-list@vilago.dev`, in
    /// [`SSHSIG`]: the install's key, which never signs raw bytes.
    SshSig,
}

impl Form {
    /// **What a signature in this form is**, in words.
    pub fn said(self) -> &'static str {
        match self {
            Form::Raw => "64 raw bytes",
            Form::SshSig => "an OpenSSH signature, service-list@vilago.dev",
        }
    }

    /// **The form `signature` is in**, by its content.
    pub fn of(signature: &[u8]) -> Form {
        if crate::sshsig::is_armored(signature) {
            Form::SshSig
        } else {
            Form::Raw
        }
    }
}

/// **The pinned public keys** (#2074; Yuki's decision 1, both keys): each
/// one's 64 hex digits, whose it is, and its [`Form`]. **Any of them
/// verifies a list, in its own form.**
/// - **Yuki's own** (#1831; Yuki, 2026-11-21): he made the pair and keeps the
///   private half offline, a signer still if the install's is lost.
/// - **The install's** (#2074; made in Setup on 30 Nov, pinned by #2112 PR
///   A in the SSHSIG form only, decision 9): no build ever takes a raw
///   signature from it.
///
/// Empty, nothing would be read or fetched.
pub const KEYS: &[(&str, &str, Form)] = &[
    (
        "6475ced4103474a385b31c6d71b67911c04d68b11ac0eb0316f15031dcdcdc12",
        "Yuki's, offline",
        Form::Raw,
    ),
    (
        "37c21816df763b867de0391e57f5c2091e4ad014b0ab3b668d073b4b9bb2c4fa",
        "the install's",
        Form::SshSig,
    ),
];

/// `$VILAGO_HOME/catalog/`, where the taken list is kept.
pub const FOLDER: &str = "catalog";
/// The list, as vilago.dev serves it at `/catalog/v1.json`.
pub const LIST: &str = "v1.json";
/// Its raw signature beside it ([`Form::Raw`]): the 64 bytes of Ed25519's,
/// over the list's exact bytes.
pub const SIGNATURE: &str = "v1.json.sig";
/// Its OpenSSH signature beside it ([`Form::SshSig`], #2112 PR A), so that
/// [`SIGNATURE`] keeps meaning the 64 raw bytes every deployed build reads.
pub const SSHSIG: &str = "v1.json.sshsig";
/// **A new list on its way in** (j2's 2 on #2117): [`take`] writes it here,
/// then its signature, then renames it to [`LIST`], so that wherever it
/// stops, the old pair or the new one verifies. [`cached`] reads it first.
pub const LIST_NEXT: &str = "v1.json.next";
/// **The most a list may be**: today's export is about 200 KB.
pub const LIST_MAX: usize = 4 * 1024 * 1024;

/// **The list**: every field `catalog.rs` has, for its web entries and its
/// local servers, under a schema and a serial.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct List {
    pub schema: u32,
    /// One more each time a list is published.
    pub serial: u64,
    /// RFC 3339, when it was exported.
    pub issued_at: String,
    pub entries: Vec<Entry>,
    pub local: Vec<LocalServer>,
}

/// **A local server, as the list has it**: [`Local`]'s fields, owned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalServer {
    pub id: String,
    pub name: String,
    pub about: String,
    pub package: String,
    pub settings: Vec<String>,
    pub hosts: Vec<String>,
    pub header: Option<Header>,
    pub reads: Vec<LocalServerRead>,
    /// [`Local::shareable`] (#1830).
    pub shareable: bool,
    /// [`Local::category`] (#1829).
    pub category: catalog::Category,
}

/// Where a local server's key goes: [`Local::header`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Header {
    pub name: String,
    pub template: String,
}

/// [`LocalRead`], owned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalServerRead {
    pub route: String,
    pub keys: Option<Vec<String>>,
}

impl From<&Local> for LocalServer {
    fn from(l: &Local) -> Self {
        let owned = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        LocalServer {
            id: l.id.into(),
            name: l.name.into(),
            about: l.about.into(),
            package: l.package.into(),
            settings: owned(l.settings),
            hosts: owned(l.hosts),
            header: l.header.map(|(name, template)| Header {
                name: name.into(),
                template: template.into(),
            }),
            reads: l
                .reads
                .iter()
                .map(|r| LocalServerRead {
                    route: r.route.into(),
                    keys: r.keys.map(owned),
                })
                .collect(),
            shareable: l.shareable,
            category: l.category,
        }
    }
}

/// **`s` for as long as the process runs.** [`Local`] is `'static`, as
/// [`LOCAL`] is written, so a taken list's local servers are leaked once
/// when it's put in use: at a start, and when a newer list is taken, at most
/// once a day.
fn leaked(s: &str) -> &'static str {
    Box::leak(s.to_owned().into_boxed_str())
}

fn leaked_all(v: &[String]) -> &'static [&'static str] {
    Box::leak(
        v.iter()
            .map(|s| leaked(s))
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    )
}

impl LocalServer {
    fn leak(&self) -> Local {
        Local {
            id: leaked(&self.id),
            name: leaked(&self.name),
            about: leaked(&self.about),
            package: leaked(&self.package),
            settings: leaked_all(&self.settings),
            hosts: leaked_all(&self.hosts),
            header: self
                .header
                .as_ref()
                .map(|h| (leaked(&h.name), leaked(&h.template))),
            reads: Box::leak(
                self.reads
                    .iter()
                    .map(|r| LocalRead {
                        route: leaked(&r.route),
                        keys: r.keys.as_deref().map(leaked_all),
                    })
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            ),
            shareable: self.shareable,
            category: self.category,
        }
    }
}

// ---------------------------------------------------------------------------
// Export and read back
// ---------------------------------------------------------------------------

/// **This build's list, as `vilago catalog export` writes it**: pretty JSON
/// and a newline, checked as [`read`] would check it.
pub fn export(serial: u64, issued_at: &str) -> Result<Vec<u8>> {
    let list = List {
        schema: SCHEMA,
        serial,
        issued_at: issued_at.into(),
        entries: catalog::built_in(),
        local: built_in_local(),
    };
    check(&list).context("this build's own list")?;
    let mut bytes = serde_json::to_vec_pretty(&list)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// **A list read back**: [`SCHEMA`]'s, every field known, and every entry
/// passing [`check`]. One that fails anywhere is refused whole.
pub fn read(bytes: &[u8]) -> Result<List> {
    #[derive(Deserialize)]
    struct Head {
        schema: u32,
    }
    let head: Head = serde_json::from_slice(bytes).context("it isn't a service list")?;
    if head.schema != SCHEMA {
        bail!(
            "its schema is {}, and this build reads {SCHEMA}",
            head.schema
        );
    }
    let list: List = serde_json::from_slice(bytes).context("it isn't a list this build reads")?;
    check(&list)?;
    Ok(list)
}

/// **Whether every entry is one the catalog could have written**: each
/// passes the checks Setup and the sign-ins make of a built-in entry
/// (`Description::check`, `DeviceSignIn::check`, `CodeSignIn::check` and
/// `OperatorsApp::check` within it), is the catalog's with its terms
/// checked, and lists nothing to always allow that always asks. No id
/// twice, and a shared row is one with a row of its own.
pub fn check(list: &List) -> Result<()> {
    if list.schema != SCHEMA {
        bail!(
            "its schema is {}, and this build reads {SCHEMA}",
            list.schema
        );
    }
    chrono::DateTime::parse_from_rfc3339(&list.issued_at)
        .map_err(|_| anyhow!("its issued_at {:?} isn't a time", list.issued_at))?;
    if list.entries.is_empty() {
        bail!("it lists no service");
    }
    let mut ids = BTreeSet::new();
    for e in &list.entries {
        check_entry(e).with_context(|| format!("its entry {}", e.id()))?;
        if !ids.insert(e.id().as_str()) {
            bail!("it lists {} twice", e.id());
        }
    }
    for e in &list.entries {
        let Some(of) = &e.row_of else { continue };
        let Some(head) = list.entries.iter().find(|h| h.id() == of) else {
            bail!("{} shares the row of {of}, which it doesn't list", e.id());
        };
        if head.id() == e.id() || head.row_of.is_some() || head.developer != e.developer {
            bail!("{} shares {of}'s row, which isn't one of its own", e.id());
        }
    }
    for l in &list.local {
        check_local(l).with_context(|| format!("its local server {}", l.id))?;
        if !ids.insert(l.id.as_str()) {
            bail!("it lists {} twice", l.id);
        }
    }
    Ok(())
}

fn check_entry(e: &Entry) -> Result<()> {
    let mut d = e.description.clone();
    if d.origin != Origin::Catalog || !matches!(d.terms, Terms::Checked(_)) {
        bail!("it isn't the catalog's, with its terms checked");
    }
    // **What Setup fills in** for one on its person's own network: an
    // address there, as `Entry::describe` takes it.
    if e.asks_private_host && d.asks.host.is_none() {
        d.private_host = Some(PrivateHost::parse("http://its-own.local:8123")?);
    }
    d.check()?;
    if let Some(s) = &e.device {
        let mut signed = d.clone();
        signed.engine = Engine::DeviceGrant;
        signed.revoke = Some(s.revoke.clone());
        s.check(&signed)?;
    }
    if let Some(s) = &e.code {
        let mut signed = d.clone();
        signed.engine = Engine::CodeWithPkce;
        signed.revoke = Some(s.revoke.clone());
        s.check(&signed)?;
    }
    if !e.key_page.starts_with("https://") {
        bail!("its key page isn't an https:// address");
    }
    for r in &e.always {
        super::route(r)?;
        let on_graphql = d
            .graphql
            .as_ref()
            .is_some_and(|g| r.ends_with(&format!(" {g}")));
        if r.starts_with("GET ") || d.always_ask.contains(r) || on_graphql {
            bail!("it lets {r} be always allowed, which is a read, always asks, or GraphQL's");
        }
    }
    // **A store** (#1947 PR 2): a route that changes, one the entry always
    // asks about, and where its value is.
    for st in &e.stores {
        super::route(&st.route)?;
        if st.route.starts_with("GET ") || !d.always_ask.contains(&st.route) {
            bail!(
                "its store {} is a read, or isn't one it always asks about",
                st.route
            );
        }
        if st.paths.is_empty()
            || st
                .paths
                .iter()
                .any(|p| p.path.is_empty() || p.path.split('.').any(str::is_empty))
        {
            bail!("its store {} names no place for the value", st.route);
        }
    }
    if let Some(of) = &e.row_of {
        Id::parse(of.as_str())?;
    }
    // **Shareable only as #1830 has it** (j9's
    // `only_what_the_catalog_lists_is_shareable`): a pasted key of any
    // kind, no sign-in, and neither a developer tool's nor one person's.
    if e.shareable
        && (e.device.is_some()
            || e.code.is_some()
            || !e.pastes
            || !e.key_starts.is_empty()
            || e.developer
            || e.personal_only)
    {
        bail!(
            "it's shareable, which only a pasted key of any kind may be, with no sign-in, \
             neither a developer tool's nor one person's"
        );
    }
    Ok(())
}

fn check_local(l: &LocalServer) -> Result<()> {
    Id::parse(&l.id)?;
    if l.shareable && (l.header.is_none() || l.hosts.is_empty()) {
        bail!("it's shareable, which only a server whose key goes in a header to its hosts may be");
    }
    if l.name.is_empty() || l.about.is_empty() {
        bail!("it has no name or no words");
    }
    if l.package.starts_with("npm:") || l.package.starts_with("pypi:") {
        Binary {
            tool: l.package.clone(),
            version: "1.0.0".into(),
        }
        .check()?;
    } else if !l.package.contains('/') {
        bail!("{:?} is neither a package nor a registry name", l.package);
    }
    let keyed = l.settings.iter().filter(|s| s.ends_with("={key}")).count();
    if keyed != usize::from(l.header.is_some()) {
        bail!("its key's stand-in is one setting, only where it says where its key goes");
    }
    for s in &l.settings {
        let Some((k, v)) = s.split_once('=') else {
            bail!("{s:?} isn't NAME=value");
        };
        if k.is_empty() || v.is_empty() || v.contains(' ') || (v.contains('{') && v != "{key}") {
            bail!("{s:?} isn't a setting it can have");
        }
    }
    if let Some(h) = &l.header {
        if h.name.is_empty() || !h.template.contains("{}") || l.hosts.is_empty() {
            bail!("its key goes nowhere it names");
        }
    }
    for h in &l.hosts {
        super::Host::parse(h)?;
    }
    if !l.reads.is_empty() && l.header.is_none() {
        bail!("only a keyed server's requests read");
    }
    let mut routes = BTreeSet::new();
    for r in &l.reads {
        super::route(&r.route)?;
        let method = r.route.split_once(' ').map_or("", |(m, _)| m);
        if !routes.insert(&r.route) || ["GET", "HEAD", "OPTIONS", "*"].contains(&method) {
            bail!("{} is twice, or not a change", r.route);
        }
        for k in r.keys.iter().flatten() {
            if k.is_empty() || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                bail!("{k:?} isn't a key's name");
            }
        }
    }
    Ok(())
}

/// **Whether `list` loosens nothing `than` guards with** (j2 on #1843;
/// #1831's point 4: a newer list changes an entry by itself only where it
/// makes it stricter). Each entry and local server with an id in `than` is
/// compared with it there, and the whole list is refused, saying which and
/// what, where it:
/// - drops a route that always asks, that counts a read as a change, or
///   whose reads are others' writing;
/// - adds a route that reads though its method changes, a GraphQL path, or
///   a route a person may always allow;
/// - hands its key in, offers "read and change freely", takes more kinds of
///   key, is no longer for one person only, or becomes shareable;
/// - signs in otherwise than it did, on another device or through the
///   browser, or gains a sign-in (j2 on #1846);
/// - for a local server: reads more, takes its key in another header or to
///   another host, or becomes shareable.
///
/// Where a linked connection's key goes is its person's to OK, not
/// refused here. A new entry is checked on its own: nobody's key reaches
/// it until they connect it.
pub fn no_looser(list: &List, than: &[Entry], than_local: &[LocalServer]) -> Result<()> {
    let lost = |was: &[String], now: &[String]| was.iter().find(|r| !now.contains(r)).cloned();
    // **An entry whose key is never stored elsewhere can't be dropped**
    // (#1947 PR 2; j2's fix 3): Stripe's, GitLab's. A list without it would
    // otherwise leave it unnamed.
    if let Some(o) = than
        .iter()
        .find(|o| !o.hand_in && !list.entries.iter().any(|e| e.id() == o.id()))
    {
        bail!(
            "it leaves out {}, whose key is never stored elsewhere",
            o.id()
        );
    }
    for e in &list.entries {
        let Some(o) = than.iter().find(|o| o.id() == e.id()) else {
            continue;
        };
        let (d, od) = (&e.description, &o.description);
        let why = if let Some(r) = lost(&od.always_ask, &d.always_ask) {
            format!("no longer always asks at {r}")
        } else if let Some(r) = lost(&od.changes, &d.changes) {
            format!("no longer counts {r} as a change")
        } else if let Some(r) = lost(&o.others_writing, &e.others_writing) {
            format!("no longer counts {r} as others' writing")
        } else if let Some(r) = lost(&d.reads, &od.reads) {
            format!("reads at {r}, which changes")
        } else if d.graphql.is_some() && d.graphql != od.graphql {
            "reads queries at another GraphQL path".to_string()
        } else if let Some(r) = lost(&e.always, &o.always) {
            format!("lets {r} be always allowed")
        } else if e.hand_in && !o.hand_in {
            "lets its key be stored in other services".to_string()
        } else if e.stores.iter().any(|st| !o.stores.contains(st)) {
            "adds a place to store a key".to_string()
        } else if e.changes_freely && !o.changes_freely {
            "offers \"read and change freely\"".to_string()
        } else if !o.key_starts.is_empty()
            && (e.key_starts.is_empty()
                || e.key_starts
                    .iter()
                    .any(|p| !o.key_starts.iter().any(|q| p.starts_with(q.as_str()))))
        {
            "takes more kinds of key".to_string()
        } else if o.personal_only && !e.personal_only {
            "is no longer for one person only".to_string()
        } else if e.shareable && !o.shareable {
            "is shareable".to_string()
        // **Its sign-ins are a release's** (j2 on #1846): a new sign-in
        // takes the list's endpoints, and a token endpoint gets the device
        // code, so a list moving one -- or giving an entry a sign-in it
        // didn't have -- could get the account once its person approves on
        // the real site. Dropping one is stricter.
        } else if e.device.is_some() && e.device != o.device {
            "signs in on another device differently: its endpoints, client or scopes".to_string()
        } else if e.code.is_some() && e.code != o.code {
            "signs in through the browser differently: where it's found, its revoking, its app or scopes"
                .to_string()
        } else {
            continue;
        };
        bail!("its entry {} {why}, which only a release may do", e.id());
    }
    for l in &list.local {
        let Some(o) = than_local.iter().find(|o| o.id == l.id) else {
            continue;
        };
        let reads_more = l.reads.iter().any(|r| {
            o.reads
                .iter()
                .find(|w| w.route == r.route)
                .is_none_or(|w| match (&w.keys, &r.keys) {
                    (_, None) => w.keys.is_some(),
                    (None, Some(_)) => false,
                    (Some(was), Some(now)) => now.iter().any(|k| !was.contains(k)),
                })
        });
        let why = if reads_more {
            "reads more"
        } else if l.header != o.header || l.hosts.iter().any(|h| !o.hosts.contains(h)) {
            "takes its key elsewhere"
        } else if l.shareable && !o.shareable {
            "is shareable"
        } else {
            continue;
        };
        bail!(
            "its local server {} {why}, which only a release may do",
            l.id
        );
    }
    Ok(())
}

/// This build's own local servers, as a list has them.
fn built_in_local() -> Vec<LocalServer> {
    LOCAL.iter().map(LocalServer::from).collect()
}

/// **[`no_looser`] than this build's own list**: what `vilago catalog
/// verify` says before a list is published, as [`take`] and [`load`] do.
pub fn no_looser_than_built_in(list: &List) -> Result<()> {
    no_looser(list, &catalog::built_in(), &built_in_local()).context("against this build's own")
}

// ---------------------------------------------------------------------------
// What a new list changes
// ---------------------------------------------------------------------------

/// **What a list changes against another, in plain words** (#2074 PR 3;
/// the plan's section 3): what the signer's card shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// Each change, a line, **what moves people first**, each with its
    /// reason at its start (j2's 6 on #2103): then what's stricter, added,
    /// and other wording.
    pub lines: Vec<String>,
    /// How many of [`Self::lines`], from the first, move people.
    pub moving: usize,
    /// **It does something Always allow doesn't cover** (j2's reviews of
    /// the plan, of #2095 and #2103), and the card asks. Always allow
    /// covers only an added entry or local server that isn't drawn like
    /// another, a stricter line, and wording -- `about`, `category`,
    /// `key_how` -- whose every new word is a plain one (j2's 1 on #2105).
    /// Anything else moves people: a word that isn't plain, a
    /// rename, a key page, a new link, a key moved, an entry removed or
    /// drawn on another's row, a local server's package or settings, or any
    /// other field changed.
    pub moves_people: bool,
}

/// One line of an agent's or a list's text, as a card shows it, each
/// character in it that isn't plain ASCII named ([`chars_named`]).
fn said(s: &str) -> String {
    shown(s, 80)
}

/// **`s` as a card line quotes it**: one line, at most `max` characters,
/// then each character that isn't printable ASCII named (j2's 2 on #2109),
/// so no line can read as a plain address it isn't.
fn shown(s: &str, max: usize) -> String {
    format!("{}{}", crate::text::one_line(s, max), chars_named(s))
}

/// **Combining marks**: drawn on the letter before them, never alone.
fn mark(c: char) -> bool {
    matches!(c as u32,
        0x300..=0x36F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// **A variation selector**: it picks how the character before it draws,
/// and draws nothing itself.
fn selector(c: char) -> bool {
    matches!(c as u32, 0xFE00..=0xFE0F | 0xE0100..=0xE01EF)
}

/// **What a character is, in words** (j2's 2 on #2109): its script or
/// block, for the ones a lookalike is made of; "another script" for the
/// rest.
fn kind_of(c: char) -> &'static str {
    match c {
        '\t' => return "a tab",
        '\n' | '\r' | '\u{2028}' | '\u{2029}' => return "a line break",
        c if c.is_whitespace() => return "a space",
        c if c.is_control() => return "a control character",
        c if mark(c) => return "a combining mark",
        _ => {}
    }
    match c as u32 {
        0x80..=0xFF => "Latin-1",
        0x100..=0x24F | 0x1E00..=0x1EFF | 0x2C60..=0x2C7F | 0xA720..=0xA7FF | 0xAB30..=0xAB6F => {
            "Latin"
        }
        0x250..=0x2AF | 0x1D00..=0x1DBF => "phonetic",
        0x2B0..=0x2FF => "a modifier letter",
        0x370..=0x3FF | 0x1F00..=0x1FFF => "Greek",
        0x400..=0x52F | 0x1C80..=0x1C8F | 0x2DE0..=0x2DFF | 0xA640..=0xA69F => "Cyrillic",
        0x530..=0x58F => "Armenian",
        0x590..=0x5FF => "Hebrew",
        0x600..=0x6FF | 0x750..=0x77F | 0x8A0..=0x8FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF => {
            "Arabic"
        }
        0x900..=0x97F => "Devanagari",
        0x10A0..=0x10FF => "Georgian",
        0x13A0..=0x13FF | 0xAB70..=0xABBF => "Cherokee",
        0x1400..=0x167F | 0x18B0..=0x18FF => "Canadian Syllabics",
        0x2000..=0x206F => "punctuation",
        0x2070..=0x209F => "a superscript or subscript",
        0x2100..=0x214F => "a letterlike symbol",
        0x2460..=0x24FF => "an enclosed letter or number",
        0x3000..=0x303F => "CJK punctuation",
        0x3040..=0x30FF => "Japanese kana",
        0x3400..=0x4DBF | 0x4E00..=0x9FFF => "CJK",
        0xA4D0..=0xA4FF => "Lisu",
        0xAC00..=0xD7AF => "Korean",
        0xFE50..=0xFE6F => "a small form",
        0xFF00..=0xFFEF => "full-width",
        0x1D400..=0x1D7FF => "a mathematical letter",
        0x2600..=0x27BF | 0x2B00..=0x2BFF | 0x1F000..=0x1FAFF => "an emoji or symbol",
        0xFE00..=0xFE0F | 0xE0100..=0xE01EF => "a variation selector",
        _ => "another script",
    }
}

/// **Each character in `s` that isn't printable ASCII, named** (j2's 2 on
/// #2109): " (і is U+0456, Cyrillic)", or nothing. A space, a mark or a
/// control character is named by its code alone. At most five, each once.
pub fn chars_named(s: &str) -> String {
    let mut seen: Vec<char> = Vec::new();
    for c in s.chars().filter(|c| !matches!(c, ' '..='~')) {
        if !seen.contains(&c) {
            seen.push(c);
        }
    }
    if seen.is_empty() {
        return String::new();
    }
    let mut each: Vec<String> = seen
        .iter()
        .take(5)
        .map(|&c| {
            let k = kind_of(c);
            let drawn = !(c.is_whitespace() || c.is_control() || mark(c) || selector(c));
            if drawn {
                format!("{c} is U+{:04X}, {k}", c as u32)
            } else {
                format!("U+{:04X} is {k}", c as u32)
            }
        })
        .collect();
    if seen.len() > 5 {
        each.push(format!("and {} more", seen.len() - 5));
    }
    format!(" ({})", each.join("; "))
}

/// `a`, `a and b`, `a, b and c`.
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// **The dots a host's labels are split at**: the ASCII one, and the
/// ideographic and full-width ones a browser reads as it.
const DOTS: [char; 4] = ['.', '。', '．', '｡'];

/// **The dots a refusal reads a host by** (j2's nit on #2109): the ones
/// that draw as a dot -- the ASCII one, the full-width one, the one-dot
/// leader and the small full stop, each of which a browser reads as `.`.
/// The ideographic full stops `。` and `｡` draw as a small circle: they end
/// a CJK sentence, so a word with one gets a card, not a refusal.
fn draws_as_dot(c: char) -> bool {
    matches!(c, '.' | '．' | '\u{2024}' | '\u{FE52}')
}

/// Why a list holding an address isn't signed (j2's 2 and 3 on #2103, 2 on
/// #2105).
const NOT_ASCII: &str = "has letters that aren't plain ASCII, so it could draw as another site's";
const PUNYCODE: &str = "is in punycode (xn--), which a browser shows as other letters";
const AUTHORITY: &str =
    "has an @ or a \\ before its path, so a browser may go somewhere other than it reads";
const HOST_DIFFERS: &str =
    "has a host a browser reads otherwise than it's written, so it may go somewhere else";
const SPACE: &str = "has a space or a control character in it, which a browser reads past";
const NOT_HTTPS: &str = "isn't an https address, as a key page must be";
const UNREAD: &str = "isn't an address a browser reads";

/// **An address found in a string** (j2's 2 and 3 on #2103).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Address {
    /// As it's written, for the card.
    raw: String,
    /// What two lists are compared by: one with a scheme as a browser reads
    /// it (WHATWG, the `url` crate), a bare one with its host lower-cased.
    link: String,
    /// Why a list holding it is refused, if it is.
    refused: Option<&'static str>,
}

/// **Punctuation, ASCII or Unicode** (j2's 3 on #2105): what's trimmed off
/// a word's ends before it's judged as an address. The quotes, dashes,
/// ellipses and stops of the general punctuation block, the CJK ones and
/// their full-width forms among them; never a letter or a digit, so never
/// a letter a browser would read.
fn punct(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(c as u32,
            0xA1 | 0xA7 | 0xAB | 0xB6 | 0xB7 | 0xBB | 0xBF | 0x2010..=0x2027 | 0x2030..=0x205E
            | 0x3001..=0x3003 | 0x3008..=0x3011 | 0x3014..=0x301F | 0xFF01..=0xFF0F
            | 0xFF1A..=0xFF20 | 0xFF3B..=0xFF40 | 0xFF5B..=0xFF65)
}

/// **A token's ends without punctuation** (j2's 3 on #2105): what's judged
/// as a bare address. An IPv6 address keeps its brackets.
fn trimmed(token: &str) -> &str {
    let t = token
        .trim_start_matches(|c: char| !c.is_alphanumeric() && c != '[')
        .trim_end_matches(|c: char| punct(c) && c != ']');
    let v6 = t.starts_with('[') && t.find(']').is_some_and(|i| t[..i].contains(':'));
    if v6 {
        t
    } else {
        t.trim_start_matches(|c: char| !c.is_alphanumeric())
            .trim_end_matches(punct)
    }
}

/// **A link with a scheme, cut where a sentence's punctuation starts**: a
/// `)` or `]` only where it closes nothing in the link, as a wiki link's
/// `(bar)` does.
fn link_end(s: &str) -> &str {
    let mut s = s;
    while let Some(c) = s.chars().next_back() {
        let cut = match c {
            ')' => s.matches(')').count() > s.matches('(').count(),
            ']' => s.matches(']').count() > s.matches('[').count(),
            '/' => false,
            c => punct(c) || c.is_whitespace(),
        };
        if !cut {
            break;
        }
        s = &s[..s.len() - c.len_utf8()];
    }
    s
}

/// **Whether a line break at the start of `rest` goes on with the word
/// before it**, as a browser reads an address (j2's 2 on #2105): the first
/// character after it, past tabs and line breaks, is `@`, `\`, `%`, `.`,
/// `:`, `,`, `;`, `/` or `?`.
fn goes_on(rest: &str) -> bool {
    rest.chars()
        .find(|n| !matches!(n, '\t' | '\r' | '\n'))
        .is_some_and(|n| "@\\%.:,;/?".contains(n))
}

/// **The words of `s`, as a browser would read an address in them** (j2's
/// 2 on #2105): split at whitespace, but never at a tab, nor at a line
/// break before a character that would go on with an address -- `@`, `\`,
/// `%`, `.`, `:`, `,`, `;`, `/` or `?`. A browser drops both from an
/// address, so `https://github.com<tab>@evil.example` goes to evil.example.
fn words(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (at, c) in s.char_indices() {
        let glued = start.is_some()
            && match c {
                '\t' => true,
                '\r' | '\n' => goes_on(&s[at..]),
                _ => false,
            };
        if c.is_whitespace() && !glued {
            if let Some(from) = start.take() {
                out.push(&s[from..at]);
            }
        } else if start.is_none() {
            start = Some(at);
        }
    }
    out.extend(start.map(|from| &s[from..]));
    out
}

/// **The web addresses in one string** (j2's 2 and 3 on #2103, 2 and 3 on
/// #2105). Each of its [`words`] is read for:
/// - **one with a scheme**, `http:` or `https:` anywhere in it, in any
///   case, with `//` or not, from there **to the word's end**, read whole
///   as a browser reads it;
/// - **bare ones** in what comes before that, split at whitespace, quotes,
///   brackets but `[]`, `,` and `;`, and at any other character that isn't
///   plain ASCII and isn't a letter, a digit, a mark or a dot -- curly
///   quotes, dashes, symbols and emoji (j2's 3 on #2109) -- their ends
///   trimmed of punctuation (j2's 3 on #2105): a dotted name
///   whose last label has two or more letters, a dotted IPv4 address, or an
///   IPv6 one in `[]`, an email's domain among them.
///
/// Refused: one with a scheme whose host as a browser reads it isn't what's
/// written before its path ([`read_link`]); a bare one with a piece that's
/// certainly a lookalike host, or in punycode ([`refused_piece`]).
fn addresses_in(s: &str) -> Vec<Address> {
    let split = |c: char| {
        c.is_whitespace()
            || "\"'<>(){}`|,;".contains(c)
            || (!c.is_ascii()
                && !c.is_alphanumeric()
                && !DOTS.contains(&c)
                && !draws_as_dot(c)
                && !mark(c))
    };
    let mut out = Vec::new();
    for word in words(s) {
        let lower = word.to_ascii_lowercase();
        let at = ["https:", "http:"]
            .iter()
            .filter_map(|p| lower.find(p))
            .min();
        let (before, link) = match at {
            Some(at) => (&word[..at], Some(link_end(&word[at..]))),
            None => (word, None),
        };
        for token in before.split(split) {
            let t = trimmed(token);
            if !t.is_empty() {
                out.extend(bare(t));
            }
        }
        out.extend(link.and_then(with_scheme));
    }
    out
}

/// **A link with a scheme, read whole as a browser reads it** (j2's 2 on
/// #2105), and why it's refused, if it is. It isn't unless all of these
/// hold: no whitespace or control character in it; no user or password,
/// and no `@` or `\` before its path; a host that's plain ASCII and not in
/// punycode; for a key page, https; and **its host, as parsed, is what's
/// written before its path**, case aside, with its port where it has one.
/// That last alone covers `%2E`, a full-width dot and the rest a browser
/// reads otherwise.
fn read_link(link: &str, page: bool) -> (Option<url::Url>, Option<&'static str>) {
    let parsed = url::Url::parse(link).ok();
    let rest = link
        .split_once(':')
        .map_or("", |(_, r)| r)
        .trim_start_matches(['/', '\\']);
    let written = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let why = if link.chars().any(|c| c.is_whitespace() || c.is_control()) {
        Some(SPACE)
    } else if written.contains(['@', '\\'])
        || parsed
            .as_ref()
            .is_some_and(|u| !u.username().is_empty() || u.password().is_some())
    {
        Some(AUTHORITY)
    } else if !written.is_ascii() {
        Some(NOT_ASCII)
    } else if let Some(u) = &parsed {
        let host = u.host_str().unwrap_or_default();
        let with_port = u.port_or_known_default().map(|p| format!("{host}:{p}"));
        let as_read = written.eq_ignore_ascii_case(host)
            || with_port.is_some_and(|p| written.eq_ignore_ascii_case(&p));
        if host.split('.').any(|l| l.starts_with("xn--")) {
            Some(PUNYCODE)
        } else if page && u.scheme() != "https" {
            Some(NOT_HTTPS)
        } else if host.is_empty() || !as_read {
            Some(HOST_DIFFERS)
        } else {
            None
        }
    } else if page {
        Some(UNREAD)
    } else {
        None
    };
    (parsed, why)
}

/// [`addresses_in`]'s address with a scheme, from its scheme to its word's
/// end.
fn with_scheme(from: &str) -> Option<Address> {
    let (parsed, refused) = read_link(from, false);
    let host = parsed.as_ref().and_then(|u| u.host_str());
    if host.is_none() && refused.is_none() {
        return None;
    }
    Some(Address {
        raw: from.to_string(),
        link: parsed.map_or_else(|| from.to_ascii_lowercase(), |u| u.to_string()),
        refused,
    })
}

/// **Why a key page is refused, if it is** (j2's 2 on #2105): read whole,
/// never cut at a split character, by [`read_link`]'s rules, and https. An
/// entry with none sends nobody anywhere.
fn key_page_refused(page: &str) -> Option<&'static str> {
    if page.is_empty() {
        return None;
    }
    read_link(page, true).1
}

/// **Whether a host that isn't plain ASCII reads as a dotted host** (j2's 3
/// on #2105): as a browser takes it after `http://`.
fn dotted(host: &str) -> bool {
    url::Url::parse(&format!("http://{host}/"))
        .ok()
        .and_then(|u| u.host_str().map(|h| h.contains('.')))
        .unwrap_or(false)
}

/// **A dotted name**: two labels or more, each letters, digits and `-`, the
/// last with two letters or more.
fn named_host(labels: &[&str]) -> bool {
    labels.len() >= 2
        && labels
            .iter()
            .all(|l| !l.is_empty() && l.chars().all(|c| c.is_alphanumeric() || c == '-'))
        && labels
            .last()
            .is_some_and(|l| l.chars().filter(|c| c.is_alphabetic()).count() >= 2)
}

/// **Why a bare token is refused, if it is** (j2's 2 and 3 on #2109): only
/// where it's certainly an address. It's read **piece by piece**, split at
/// `:` `/` `?` `#` `@` `\` `=`, at any other punctuation but `.` and `-`,
/// and at symbols and emoji, so `page:gіthub.com/settings` is judged by
/// `gіthub.com`, and `fine-grained—e.g` by `fine-grained` and `e.g`. A piece
/// is refused when a letter or digit in it isn't plain ASCII and a browser
/// reads it as a dotted host, or when it's a dotted name in punycode.
fn refused_piece(t: &str) -> Option<&'static str> {
    let cut = |c: char| {
        !c.is_alphanumeric()
            && c != '-'
            && !draws_as_dot(c)
            && !mark(c)
            && (c.is_ascii_punctuation() || !c.is_ascii())
    };
    for piece in t.split(cut).filter(|p| !p.is_empty()) {
        let foreign = piece.chars().any(|c| !c.is_ascii() && c.is_alphanumeric());
        if foreign && dotted(piece) {
            return Some(NOT_ASCII);
        }
        let labels: Vec<&str> = piece.split(draws_as_dot).collect();
        if named_host(&labels)
            && labels
                .iter()
                .any(|l| l.to_ascii_lowercase().starts_with("xn--"))
        {
            return Some(PUNYCODE);
        }
    }
    None
}

/// [`addresses_in`]'s bare address, if `t` is one.
fn bare(t: &str) -> Option<Address> {
    let end = t.find(['/', '?', '#']).unwrap_or(t.len());
    let authority = &t[..end];
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = if host.starts_with('[') {
        &host[..host.find(']').map_or(host.len(), |i| i + 1)]
    } else {
        host.split(':').next().unwrap_or(host)
    };
    let labels: Vec<&str> = host.split(DOTS).collect();
    let ipv6 = host.starts_with('[') && host.ends_with(']') && host.contains(':');
    let ipv4 = labels.len() == 4 && labels.iter().all(|l| l.parse::<u8>().is_ok());
    let named = named_host(&labels);
    let refused = refused_piece(t);
    if !(ipv4 || ipv6 || named || refused.is_some()) {
        return None;
    }
    // **Its host lower-cased, its path as written** (j2's nit on #2105):
    // `bit.ly/AbC` and `bit.ly/aBc` are two links.
    Some(Address {
        raw: t.to_string(),
        link: format!("{}{}", authority.to_lowercase(), &t[end..]),
        refused,
    })
}

/// **Every string in `v`**, but the fields named in `skip` at its top and
/// in its `description`: an entry's hosts are said where its key goes.
fn strings_of(v: &impl Serialize, skip: &[&str]) -> Vec<String> {
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::String(s) => out.push(s.clone()),
            serde_json::Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            serde_json::Value::Object(o) => o.values().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut v = serde_json::to_value(v).unwrap_or_default();
    for k in skip {
        if let Some(o) = v.as_object_mut() {
            o.remove(*k);
        }
        if let Some(d) = v.get_mut("description").and_then(|d| d.as_object_mut()) {
            d.remove(*k);
        }
    }
    let mut out = Vec::new();
    walk(&v, &mut out);
    out
}

/// **An address as [`links_in`] has it.**
fn as_link(s: &str) -> String {
    addresses_in(s)
        .into_iter()
        .next()
        .map_or_else(|| s.to_string(), |a| a.link)
}

/// **The web addresses in `v`**, anywhere in its strings but its hosts:
/// each as compared, and as written.
fn links_in(v: &impl Serialize) -> std::collections::BTreeMap<String, String> {
    strings_of(v, &["hosts"])
        .iter()
        .flat_map(|s| addresses_in(s))
        .map(|a| (a.link, a.raw))
        .collect()
}

/// **Each address in a list that's refused** (j2's 3 on #2095, 2 and 3 on
/// #2103, 2 and 3 on #2105), with whose it is, as written, and why: one
/// whose host isn't plain ASCII (`gіthub.com`, its `і` Cyrillic), in
/// punycode, with an `@` or `\` before its path, or that a browser reads as
/// another host than is written. **A key page is read whole**, and must be
/// https. Links in entries and local servers, their hosts too.
pub fn refused_addresses(list: &List) -> Vec<(String, String, &'static str)> {
    let mut out: Vec<(String, String, &'static str)> = Vec::new();
    let mut put = |name: &str, raw: &str, why: &'static str| {
        if !out.iter().any(|(_, r, _)| r == raw) {
            out.push((name.to_string(), raw.to_string(), why));
        }
    };
    for e in &list.entries {
        if let Some(why) = key_page_refused(&e.key_page) {
            put(&e.description.name, &e.key_page, why);
        }
        for a in strings_of(e, &["key_page"])
            .iter()
            .flat_map(|s| addresses_in(s))
        {
            if let Some(why) = a.refused {
                put(&e.description.name, &a.raw, why);
            }
        }
    }
    for l in &list.local {
        for a in strings_of(l, &[]).iter().flat_map(|s| addresses_in(s)) {
            if let Some(why) = a.refused {
                put(&l.name, &a.raw, why);
            }
        }
    }
    out
}

/// **Where an entry's key goes**, as the card says it: its hosts, then its
/// places on a request.
fn goes(d: &Description) -> String {
    let hosts: Vec<String> = d.hosts.iter().map(|h| h.to_string()).collect();
    let to = if hosts.is_empty() {
        "its person's own server".to_string()
    } else {
        and_list(&hosts)
    };
    format!("{to}, in {}", and_list(&key_goes(d)))
}

/// **The top-level fields of `old` and `new` that differ**: each by name,
/// with what it was and is.
fn differing(
    old: &impl Serialize,
    new: &impl Serialize,
) -> Vec<(String, serde_json::Value, serde_json::Value)> {
    let (o, n) = (
        serde_json::to_value(old).unwrap_or_default(),
        serde_json::to_value(new).unwrap_or_default(),
    );
    let (Some(o), Some(n)) = (o.as_object(), n.as_object()) else {
        return Vec::new();
    };
    let keys: BTreeSet<&String> = o.keys().chain(n.keys()).collect();
    let null = serde_json::Value::Null;
    keys.into_iter()
        .filter(|k| o.get(*k) != n.get(*k))
        .map(|k| {
            (
                k.clone(),
                o.get(k).unwrap_or(&null).clone(),
                n.get(k).unwrap_or(&null).clone(),
            )
        })
        .collect()
}

/// **A field, as the card names it.**
fn field(k: &str) -> String {
    match k {
        "name" => "its name",
        "about" => "its about",
        "key_how" => "how to make a key",
        "category" => "its category",
        "placeholder" => "the variables its tools read its key from",
        "test" => "Setup's check",
        "rule" => "its default rule",
        "asks" => "what Setup asks for",
        "revoke" => "where Disconnect sends its key",
        "engine" => "how it signs in",
        "private_host" => "its address on its person's network",
        "graphql" => "its GraphQL path",
        "hosts" => "its hosts",
        "placement" | "also" => "where its key goes on a request",
        "row_of" => "the row it shows on in Setup",
        "groups" => "whether groups may use it",
        "asks_private_host" => "whether it asks for an address on its person's network",
        "pastes" => "whether its key is pasted",
        "developer" => "whether it's listed with the developer tools",
        "kind" => "its kind",
        "device" => "its sign-in on another device",
        "code" => "its sign-in in the browser",
        "always_ask" => "what it always asks about",
        "changes" => "what it counts as a change",
        "reads" => "what it reads",
        "always" => "what may be always allowed",
        "money" => "what moves money",
        "others_writing" => "what it counts as others' writing",
        "hand_in" => "whether its key is stored in other services",
        "stores" => "where it stores keys",
        "changes_freely" => "whether it offers \"read and change freely\"",
        "key_starts" => "the kinds of key it takes",
        "personal_only" => "whether it's for one person only",
        "shareable" => "whether it's shareable",
        "header" => "the header its key goes in",
        "package" => "its package",
        "settings" => "its settings",
        other => return format!("its {}", other.replace('_', " ")),
    }
    .to_string()
}

/// **What Setup asks for, in words**: each ask's label, and its template
/// where it has one, so `{site}.evil.example` shows.
fn asks_said(v: &serde_json::Value) -> String {
    let parts: Vec<String> = v
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, a)| !a.is_null())
        .map(|(k, a)| {
            let label = said(a["label"].as_str().unwrap_or(""));
            match a["template"].as_str() {
                Some(t) => format!("{k} \"{label}\" as {}", said(t)),
                None => format!("{k} \"{label}\""),
            }
        })
        .collect();
    if parts.is_empty() {
        "nothing".into()
    } else {
        parts.join(", ")
    }
}

/// **Two values, each from a little before where they first differ** (j2's
/// nit on #2105), so a change past what a line shows still shows: `…` marks
/// what's left off the front.
fn from_the_change(old: &str, new: &str) -> (String, String) {
    let same = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let from = same.saturating_sub(40);
    let cut = |s: &str| {
        let rest: String = s.chars().skip(from).collect();
        let s = if from > 0 { format!("…{rest}") } else { rest };
        shown(&s, 160)
    };
    (cut(old), cut(new))
}

/// **A field that changed, named with what it was and is** (j2's 6 on
/// #2103), where that's what shows the change: what Setup asks for, where
/// Disconnect sends a key, Setup's check, and the variables its tools read.
/// A long value is shown from where it changed (j2's nit on #2105).
fn field_changed(k: &str, old: &serde_json::Value, new: &serde_json::Value) -> String {
    let value = |v: &serde_json::Value| match v {
        serde_json::Value::Null => "none".to_string(),
        v => v.to_string(),
    };
    match k {
        "asks" => format!(
            "{} (was {}; now {})",
            field(k),
            asks_said(old),
            asks_said(new)
        ),
        "revoke" | "test" | "placeholder" => {
            let (was, now) = from_the_change(&value(old), &value(new));
            format!("{} (was {was}; now {now})", field(k))
        }
        _ => field(k),
    }
}

/// `b` holds nothing `a` doesn't.
fn within<T: PartialEq>(b: &[T], a: &[T]) -> bool {
    b.iter().all(|x| a.contains(x))
}

/// **Whether `e` takes fewer kinds of key than `o`**: each it takes now
/// narrows one it took. Only a list that had some narrows (j2's nit on
/// #2103): from any key to some is a change, not a stricter one.
fn fewer_keys(o: &Entry, e: &Entry) -> bool {
    !o.key_starts.is_empty()
        && !e.key_starts.is_empty()
        && e.key_starts
            .iter()
            .all(|p| o.key_starts.iter().any(|q| p.starts_with(q.as_str())))
}

/// **What an existing entry's other fields changed** (j2's 1 on #2095):
/// wording, which Always allow covers; and how it works, which it doesn't.
/// A stricter change is neither: its own line says it. Where its key moved,
/// that line says its hosts and places; a rename has its own line.
fn other_changes(o: &Entry, e: &Entry, moved: bool) -> (Vec<String>, Vec<String>) {
    let (od, d) = (&o.description, &e.description);
    let (mut words, mut how) = (Vec::new(), Vec::new());
    let put = |list: &mut Vec<String>, f: String| {
        if !list.contains(&f) {
            list.push(f);
        }
    };
    for (k, was, now) in differing(od, d) {
        match k.as_str() {
            "name" => {}
            "about" => put(&mut words, field(&k)),
            "always_ask" if within(&od.always_ask, &d.always_ask) => {}
            "changes" if within(&od.changes, &d.changes) => {}
            "reads" if within(&d.reads, &od.reads) => {}
            "hosts" | "placement" | "also" if moved => {}
            _ => put(&mut how, field_changed(&k, &was, &now)),
        }
    }
    for (k, was, now) in differing(o, e) {
        match k.as_str() {
            "description" | "key_page" => {}
            "key_how" | "category" => put(&mut words, field(&k)),
            "always" if within(&e.always, &o.always) => {}
            "money" if within(&o.money, &e.money) => {}
            "others_writing" if within(&o.others_writing, &e.others_writing) => {}
            "hand_in" if !e.hand_in => {}
            "stores" if within(&e.stores, &o.stores) => {}
            "changes_freely" if !e.changes_freely => {}
            "key_starts" if fewer_keys(o, e) => {}
            "personal_only" if e.personal_only => {}
            "shareable" if !e.shareable => {}
            "device" if e.device.is_none() => {}
            "code" if e.code.is_none() => {}
            _ => put(&mut how, field_changed(&k, &was, &now)),
        }
    }
    (words, how)
}

/// **A name as a lookalike is read** (j2's 5 on #2103, 4 on #2105): lower-
/// cased, with the swaps people read past made **before** anything is
/// stripped -- `0` for `o`; `1`, `i`, `|` and `!` for `l`; `5` and `$` for
/// `s`; `3` for `e` -- then its letters and digits alone, with `rn` read as
/// `m` and `vv` as `w`.
fn plain(name: &str) -> String {
    let folded: String = name
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            '0' => 'o',
            '1' | 'i' | '|' | '!' => 'l',
            '5' | '$' => 's',
            '3' => 'e',
            c => c,
        })
        .filter(|c| c.is_alphanumeric())
        .collect();
    folded.replace("rn", "m").replace("vv", "w")
}

/// **Why an added entry or local server is drawn like another** (j2's 2 on
/// #2095, 5 on #2103, 4 on #2105): its name is another's, an entry's or a
/// local server's, current, removed or added beside it, as [`plain`] reads
/// them, or holds another's of four letters or more ("GitHub Tokens"); or
/// it has letters that aren't plain ASCII.
fn lookalike<'a>(name: &str, others: impl Iterator<Item = &'a str>) -> Option<String> {
    if !name.is_ascii() {
        return Some("Its name isn't plain ASCII.".into());
    }
    let mine = plain(name);
    others
        .into_iter()
        .find(|o| {
            let theirs = plain(o);
            theirs == mine || (theirs.chars().count() >= 4 && mine.contains(&theirs))
        })
        .map(|o| format!("Named like {}.", said(o)))
}

/// Every name in both lists, entries' and local servers', but `but`'s.
fn names_but<'a>(list: &'a List, against: &'a List, but: &'a str) -> Vec<&'a str> {
    list.entries
        .iter()
        .chain(&against.entries)
        .filter(|x| x.id().as_str() != but)
        .map(|x| x.description.name.as_str())
        .chain(
            list.local
                .iter()
                .chain(&against.local)
                .filter(|x| x.id != but)
                .map(|x| x.name.as_str()),
        )
        .collect()
}

/// **The words of a field, for [`plain_word`]** (j2's 1 on #2109): split
/// only at an ASCII space and a line break, and at the punctuation prose
/// puts between words -- dashes, the ellipsis, curly quotes and `«»`. A
/// tab, a no-break, hair or thin space, or any other whitespace stays in
/// its word, and makes it not plain. **So does a line break where
/// [`words`] glues one** (j2's nit 1 on #2110): inside a word, before `@`,
/// `\`, `%`, `.`, `:`, `,`, `;`, `/` or `?`, so `gh-tokens` and `.help` a
/// line apart are one word, as a browser reads them.
fn prose_words(s: &str) -> impl Iterator<Item = &str> {
    let mut out = Vec::new();
    let mut from = 0;
    for (at, c) in s.char_indices() {
        let split = match c {
            ' ' | '—' | '–' | '…' | '“' | '”' | '‘' | '’' | '«' | '»' => true,
            '\r' | '\n' => from == at || !goes_on(&s[at..]),
            _ => false,
        };
        if split {
            if from < at {
                out.push(&s[from..at]);
            }
            from = at + c.len_utf8();
        }
    }
    if from < s.len() {
        out.push(&s[from..]);
    }
    out.into_iter()
}

/// `w` without the ASCII punctuation at its ends.
fn ascii_core(w: &str) -> &str {
    w.trim_matches(|c: char| c.is_ascii_punctuation())
}

/// **A plain word** (j2's 1 on #2105 and #2109, the lesson from #2095: an
/// allowlist of what's safe, not a list of what isn't): **ASCII** letters
/// and digits, with `-` or `'` only between them, and ASCII punctuation only
/// at its ends. No address is one: each holds a `.`, `:` or `/` between its
/// letters. Nor is anything else that isn't plain ASCII -- a letter, a
/// digit, a modifier letter, a symbol, an emoji, a tab or another space --
/// since `ꓸ` (U+A4F8) draws as a dot and Rust counts it a letter.
/// `Zürich` costs a card: the list is English, and a card is cheap.
fn plain_word(w: &str) -> bool {
    let c = ascii_core(w).as_bytes();
    let between = |i: usize| {
        i > 0
            && c[i - 1].is_ascii_alphanumeric()
            && c.get(i + 1).is_some_and(u8::is_ascii_alphanumeric)
    };
    c.iter()
        .enumerate()
        .all(|(i, x)| x.is_ascii_alphanumeric() || (matches!(x, b'-' | b'\'') && between(i)))
}

/// **The words of `now` that `was` doesn't have, and that aren't plain**
/// (j2's 1 on #2105 and #2109), as written, each once. Words are what
/// [`prose_words`] splits.
fn unplain_new_words(was: &str, now: &str) -> Vec<String> {
    let old: BTreeSet<&str> = prose_words(was).collect();
    let mut out: Vec<String> = Vec::new();
    for w in prose_words(now) {
        if !old.contains(w) && !plain_word(w) && !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
    }
    out
}

/// **"New text in GitHub's words that may be an address: …"** (j2's 1 on
/// #2105): what a wording change has that isn't a plain word moves people,
/// whatever the link scanner makes of it. A word the scanner named as a new
/// link, whole, isn't said twice. Each is said as written, with what isn't
/// plain ASCII in it named (j2's 2 on #2109).
fn new_text(name: &str, words: Vec<String>, links: &[String]) -> Option<String> {
    let words: Vec<String> = words
        .into_iter()
        .filter(|w| !links.iter().any(|l| ascii_core(l) == ascii_core(w)))
        .map(|w| shown(&w, 300))
        .collect();
    (!words.is_empty()).then(|| {
        format!(
            "New text in {name}'s words that may be an address: {}.",
            and_list(&words)
        )
    })
}

/// ", and its words link to a and b", as written, or nothing.
fn linking(links: &std::collections::BTreeMap<String, String>) -> String {
    if links.is_empty() {
        return String::new();
    }
    let all: Vec<String> = links.values().map(|l| shown(l, 300)).collect();
    format!(", and its words link to {}", and_list(&all))
}

/// **What `list` changes against `against`**, entry by entry and local
/// server by local server, by name. Empty lines: no change but the serial
/// and the date.
pub fn changes(list: &List, against: &List) -> Changes {
    // What moves people, and the rest: said in that order.
    let (mut moving, mut rest): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    let gained = |was: &[String], now: &[String]| -> Vec<String> {
        now.iter().filter(|r| !was.contains(r)).cloned().collect()
    };
    for e in &list.entries {
        let name = said(&e.description.name);
        let Some(o) = against.entries.iter().find(|o| o.id() == e.id()) else {
            // **Added**: where its key goes, where people make one, and
            // every link in its words (j2's 2 on #2095). One drawn like
            // another, or on another's row, moves people, and says why
            // first (j2's 6 on #2103).
            let mut links = links_in(e);
            links.remove(&as_link(&e.key_page));
            let line = format!(
                "Adds {name}: its key goes to {}; people make one at {}{}.",
                goes(&e.description),
                shown(&e.key_page, 300),
                linking(&links)
            );
            let like = lookalike(
                &e.description.name,
                names_but(list, against, e.id().as_str()).into_iter(),
            );
            let row = e.row_of.as_ref().filter(|r| *r != e.id()).map(|r| {
                let of = list
                    .entries
                    .iter()
                    .chain(&against.entries)
                    .find(|x| x.id() == r)
                    .map_or_else(|| r.to_string(), |x| said(&x.description.name));
                format!("Shown on {of}'s row in Setup.")
            });
            let why: Vec<String> = like.into_iter().chain(row).collect();
            if why.is_empty() {
                rest.push(line);
            } else {
                moving.push(format!("{} {line}", why.join(" ")));
            }
            continue;
        };
        let (d, od) = (&e.description, &o.description);
        // **A rename moves people** (j2's 1 on #2103): a clean add renamed
        // later would be another's row.
        if d.name != od.name {
            moving.push(format!("Renames {} to {name}.", said(&od.name)));
        }
        // **Stricter**: each of `no_looser`'s checks, the other way round.
        let mut strict: Vec<String> = Vec::new();
        for r in gained(&od.always_ask, &d.always_ask) {
            strict.push(format!("it always asks at {}", said(&r)));
        }
        for r in gained(&od.changes, &d.changes) {
            strict.push(format!("it counts {} as a change", said(&r)));
        }
        for r in gained(&o.others_writing, &e.others_writing) {
            strict.push(format!("it counts {} as others' writing", said(&r)));
        }
        for r in gained(&d.reads, &od.reads) {
            strict.push(format!("it no longer reads at {}", said(&r)));
        }
        for r in gained(&e.always, &o.always) {
            strict.push(format!("{} can no longer be always allowed", said(&r)));
        }
        for r in gained(&o.money, &e.money) {
            strict.push(format!("{} moves money", said(&r)));
        }
        if o.hand_in && !e.hand_in {
            strict.push("its key isn't stored in other services any more".into());
        }
        if e.stores.len() < o.stores.len() && within(&e.stores, &o.stores) {
            strict.push("it stores keys in fewer places".into());
        }
        if o.changes_freely && !e.changes_freely {
            strict.push("it doesn't offer \"read and change freely\"".into());
        }
        if e.key_starts != o.key_starts && fewer_keys(o, e) {
            strict.push("it takes fewer kinds of key".into());
        }
        if e.personal_only && !o.personal_only {
            strict.push("it's for one person only".into());
        }
        if o.shareable && !e.shareable {
            strict.push("it isn't shareable".into());
        }
        if o.device.is_some() && e.device.is_none() {
            strict.push("it no longer signs in on another device".into());
        }
        if o.code.is_some() && e.code.is_none() {
            strict.push("it no longer signs in through the browser".into());
        }
        // **A key moved**: `no_looser` lets it, `held` holds it for each
        // linked connection's person, and the card says so.
        let moved = moves(od, d);
        if moved {
            moving.push(format!(
                "Moves {name}'s key: it would go to {}. Each linked {name} connection waits for \
                 its person's OK.",
                goes(d)
            ));
        }
        // **Where a person goes for their key**: its key page, and a link
        // that's new anywhere in its words, as written.
        if e.key_page != o.key_page {
            moving.push(format!(
                "Changes {name}'s key page, to {}.",
                shown(&e.key_page, 300)
            ));
        }
        let mut was = links_in(o);
        was.insert(as_link(&o.key_page), o.key_page.clone());
        let page = as_link(&e.key_page);
        let mut linked = Vec::new();
        for (_, raw) in links_in(e)
            .into_iter()
            .filter(|(l, _)| !was.contains_key(l) && *l != page)
        {
            moving.push(format!("New link in {name}'s words: {}.", shown(&raw, 300)));
            linked.push(raw);
        }
        // **Wording goes without a card only if each new word is plain**
        // (j2's 1 on #2105): the scanner above names links, but doesn't
        // decide whether there's a card. `category` is one of a set.
        let mut words = unplain_new_words(&od.about, &d.about);
        for w in unplain_new_words(&o.key_how, &e.key_how) {
            if !words.contains(&w) {
                words.push(w);
            }
        }
        moving.extend(new_text(&name, words, &linked));
        // **Every other field**: wording, or how it works.
        let (words, how) = other_changes(o, e, moved);
        if !how.is_empty() {
            moving.push(format!(
                "Changes how {name} works: {}. Always allow doesn't cover that.",
                and_list(&how)
            ));
        }
        if !strict.is_empty() {
            rest.push(format!("Makes {name} stricter: {}.", strict.join("; ")));
        }
        if !words.is_empty() {
            rest.push(format!("Changes {name}'s words: {}.", and_list(&words)));
        }
    }
    // **Removed** (j2's 2 on #2095): with another added in its place, a
    // lookalike's own line says so.
    for o in &against.entries {
        if !list.entries.iter().any(|e| e.id() == o.id()) {
            moving.push(format!(
                "Removes {}: nobody can connect it from this list.",
                said(&o.description.name)
            ));
        }
    }
    for l in &list.local {
        let name = said(&l.name);
        let Some(o) = against.local.iter().find(|o| o.id == l.id) else {
            let settings = if l.settings.is_empty() {
                String::new()
            } else {
                let s: Vec<String> = l.settings.iter().map(|s| said(s)).collect();
                format!(", with the settings {}", and_list(&s))
            };
            let line = format!(
                "Adds the local server {name}: it installs {}{settings}, and its key goes to {}{}.",
                said(&l.package),
                if l.hosts.is_empty() {
                    "no host".to_string()
                } else {
                    and_list(&l.hosts)
                },
                linking(&links_in(l))
            );
            match lookalike(&l.name, names_but(list, against, &l.id).into_iter()) {
                Some(why) => moving.push(format!("{why} {line}")),
                None => rest.push(line),
            }
            continue;
        };
        if l.name != o.name {
            moving.push(format!(
                "Renames the local server {} to {name}.",
                said(&o.name)
            ));
        }
        if l.package != o.package {
            moving.push(format!(
                "Changes {name}'s package, to {}: it's what Setup installs.",
                said(&l.package)
            ));
        }
        // **Its settings are what it runs with** (j2's 10 on #2095).
        if l.settings != o.settings {
            let s: Vec<String> = l.settings.iter().map(|s| said(s)).collect();
            moving.push(format!(
                "Changes {name}'s settings, to {}: they're what Setup runs it with.",
                if s.is_empty() {
                    "none".to_string()
                } else {
                    and_list(&s)
                }
            ));
        }
        let was = links_in(o);
        let mut linked = Vec::new();
        for (_, raw) in links_in(l)
            .into_iter()
            .filter(|(x, _)| !was.contains_key(x))
        {
            moving.push(format!("New link in {name}'s words: {}.", shown(&raw, 300)));
            linked.push(raw);
        }
        moving.extend(new_text(
            &name,
            unplain_new_words(&o.about, &l.about),
            &linked,
        ));
        let mut strict = Vec::new();
        let (mut words, mut how) = (Vec::new(), Vec::new());
        for (k, was, now) in differing(o, l) {
            match k.as_str() {
                "package" | "settings" | "name" => {}
                "about" | "category" => words.push(field(&k)),
                "reads" if within(&l.reads, &o.reads) => strict.push("it reads less".to_string()),
                "shareable" if !l.shareable => strict.push("it isn't shareable".to_string()),
                "hosts" if within(&l.hosts, &o.hosts) => {
                    strict.push("its key goes to fewer hosts".to_string())
                }
                _ => how.push(field_changed(&k, &was, &now)),
            }
        }
        if !how.is_empty() {
            moving.push(format!(
                "Changes how the local server {name} works: {}. Always allow doesn't cover that.",
                and_list(&how)
            ));
        }
        if !strict.is_empty() {
            rest.push(format!(
                "Makes the local server {name} stricter: {}.",
                strict.join("; ")
            ));
        }
        if !words.is_empty() {
            rest.push(format!(
                "Changes the local server {name}'s words: {}.",
                and_list(&words)
            ));
        }
    }
    for o in &against.local {
        if !list.local.iter().any(|l| l.id == o.id) {
            moving.push(format!(
                "Removes the local server {}: nobody can install it from this list.",
                said(&o.name)
            ));
        }
    }
    Changes {
        moves_people: !moving.is_empty(),
        moving: moving.len(),
        lines: moving.into_iter().chain(rest).collect(),
    }
}

// ---------------------------------------------------------------------------
// The signature
// ---------------------------------------------------------------------------

/// **A key a list must verify with, and the form it's taken in.**
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pinned {
    pub key: VerifyingKey,
    pub form: Form,
}

impl Pinned {
    /// `key`, taken in the raw form only.
    pub fn raw(key: VerifyingKey) -> Pinned {
        Pinned {
            key,
            form: Form::Raw,
        }
    }

    /// `key`, taken as an OpenSSH signature only.
    pub fn sshsig(key: VerifyingKey) -> Pinned {
        Pinned {
            key,
            form: Form::SshSig,
        }
    }
}

/// **The pinned keys** ([`KEYS`]), each with its form; none while it's
/// empty, and then nothing is read or fetched.
pub fn pinned() -> Vec<Pinned> {
    KEYS.iter()
        .filter_map(|(h, _, form)| key_from_hex(h).ok().map(|key| Pinned { key, form: *form }))
        .collect()
}

/// **Whether the build pins the key `hex` in `form`**, the hex in either
/// case.
pub fn is_pinned(hex: &str, form: Form) -> bool {
    KEYS.iter()
        .any(|(h, _, f)| *f == form && h.eq_ignore_ascii_case(hex.trim()))
}

/// **Whose pinned key `key` is**, as [`KEYS`] says; `None` for one it
/// doesn't pin.
pub fn whose(key: &VerifyingKey) -> Option<&'static str> {
    KEYS.iter()
        .find(|(h, _, _)| key_from_hex(h).is_ok_and(|k| k == *key))
        .map(|(_, who, _)| *who)
}

/// **The key `vilago catalog verify --key HEX` checks with** (j2's 1 on
/// #2117): one this build pins is taken in its pinned form only, as every
/// harness takes it, and a signature in the other form is refused, saying
/// so. Only a key this build doesn't pin takes the form of `signature`.
pub fn given_key(hex: &str, signature: &[u8]) -> Result<Pinned> {
    let key = key_from_hex(hex)?;
    let form = Form::of(signature);
    let pinned_as: Vec<Form> = KEYS
        .iter()
        .filter(|(h, _, _)| key_from_hex(h).is_ok_and(|k| k == key))
        .map(|(_, _, f)| *f)
        .collect();
    if pinned_as.is_empty() || pinned_as.contains(&form) {
        return Ok(Pinned { key, form });
    }
    bail!(
        "the key given is {}, pinned for {} only, and this signature is {}: no harness \
         would take it",
        whose(&key).unwrap_or("a pinned key"),
        pinned_as[0].said(),
        form.said()
    )
}

/// **An Ed25519 public key from its 64 hex digits**, as `openssl pkey
/// -pubin -outform DER | tail -c 32 | xxd -p -c 64` prints it.
pub fn key_from_hex(s: &str) -> Result<VerifyingKey> {
    let s = s.trim();
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("an Ed25519 public key is 64 hex digits");
    }
    let mut bytes = [0u8; 32];
    for (i, pair) in s.as_bytes().chunks(2).enumerate() {
        let pair = std::str::from_utf8(pair)?;
        bytes[i] = u8::from_str_radix(pair, 16)?;
    }
    VerifyingKey::from_bytes(&bytes).map_err(|_| anyhow!("it isn't an Ed25519 public key"))
}

/// **Whether `signature` is `key`'s over `list`'s exact bytes**: Ed25519's
/// 64 bytes, as `openssl pkeyutl -sign -rawin` writes them, verified
/// strictly.
pub fn verify(key: &VerifyingKey, list: &[u8], signature: &[u8]) -> Result<()> {
    let sig: [u8; 64] = signature
        .try_into()
        .map_err(|_| anyhow!("its signature is {} bytes, not 64", signature.len()))?;
    key.verify_strict(list, &Signature::from_bytes(&sig))
        .map_err(|_| anyhow!("its signature doesn't verify with the pinned key"))
}

/// **Whether `signature` is one of `keys`' on `list`, in that key's own
/// form** (#2112 PR A): which of them, by its place. An armored OpenSSH
/// signature is taken only for the namespace `service-list@vilago.dev`, and
/// only from a key pinned as [`Form::SshSig`]; 64 raw bytes only from one
/// pinned as [`Form::Raw`].
pub fn verify_list(keys: &[Pinned], list: &[u8], signature: &[u8]) -> Result<usize> {
    use crate::sshsig::{self, Purpose};
    if sshsig::is_armored(signature) {
        // Only the keys pinned for this form are given: the key inside the
        // signature is anyone's (j2's nit 3 on #2117).
        let at: Vec<usize> = (0..keys.len())
            .filter(|&i| keys[i].form == Form::SshSig)
            .collect();
        let given: Vec<VerifyingKey> = at.iter().map(|&i| keys[i].key).collect();
        let by = sshsig::verify(signature, Purpose::ServiceList, list, &given).map_err(|e| {
            if sshsig::read(signature).is_ok_and(|r| !given.contains(&r.key)) {
                anyhow!("its SSH signature is by a key this build doesn't pin for that form")
            } else {
                e.context("its SSH signature isn't a service list's")
            }
        })?;
        return Ok(at[by]);
    }
    if signature.len() != 64 {
        bail!(
            "its signature is {} bytes, neither Ed25519's 64 nor an SSH signature",
            signature.len()
        );
    }
    keys.iter()
        .position(|p| p.form == Form::Raw && verify(&p.key, list, signature).is_ok())
        .ok_or_else(|| anyhow!("its signature doesn't verify with any key pinned for that form"))
}

/// **Where a list's signature is kept**, by its form: [`SSHSIG`] for an
/// armored OpenSSH one, else [`SIGNATURE`].
pub fn signature_file(signature: &[u8]) -> &'static str {
    match Form::of(signature) {
        Form::SshSig => SSHSIG,
        Form::Raw => SIGNATURE,
    }
}

/// **A list's schema and serial**, read from any list, of any schema: what
/// a list this build doesn't read still says about its serial.
pub fn head(bytes: &[u8]) -> Option<(u32, u64)> {
    #[derive(Deserialize)]
    struct Head {
        schema: u32,
        serial: u64,
    }
    serde_json::from_slice::<Head>(bytes)
        .ok()
        .map(|h| (h.schema, h.serial))
}

// ---------------------------------------------------------------------------
// The list in use
// ---------------------------------------------------------------------------

struct Active {
    serial: u64,
    entries: Vec<Entry>,
    local: &'static [Local],
    /// **This build's own entries, beside it**, which [`held`] compares a
    /// linked connection's move with: made once, when the list is put in
    /// use.
    built_in: Vec<Entry>,
}

static ACTIVE: RwLock<Option<Arc<Active>>> = RwLock::new(None);

fn active() -> Option<Arc<Active>> {
    ACTIVE.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn active_entries() -> Option<Vec<Entry>> {
    active().map(|a| a.entries.clone())
}

pub(crate) fn active_local() -> Option<&'static [Local]> {
    active().map(|a| a.local)
}

/// **The serial of the list in use**: a taken one's, else [`SERIAL`].
pub fn in_use() -> u64 {
    active().map_or(SERIAL, |a| a.serial)
}

fn put_in_use(list: List) {
    let local: Vec<Local> = list.local.iter().map(LocalServer::leak).collect();
    let a = Active {
        serial: list.serial,
        entries: list.entries,
        local: Box::leak(local.into_boxed_slice()),
        built_in: catalog::built_in(),
    };
    *ACTIVE.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(a));
}

/// **Back to the built-in list**, for a test that took one.
#[cfg(any(test, feature = "test-support"))]
pub fn forget() {
    *ACTIVE.write().unwrap_or_else(|e| e.into_inner()) = None;
}

// ---------------------------------------------------------------------------
// The cache
// ---------------------------------------------------------------------------

pub fn folder(home: &Path) -> PathBuf {
    home.join(FOLDER)
}

/// **The cached list, verified and read.**
struct Cached {
    list: List,
    bytes: Vec<u8>,
    /// The file it's in: [`LIST`], or [`LIST_NEXT`] where a [`take`]
    /// stopped after the new list's signature was written.
    at: &'static str,
}

/// **The cached list, verified and read**; `None` where there's none. Its
/// signature is whichever beside it verifies: [`SSHSIG`], then
/// [`SIGNATURE`]. **[`LIST_NEXT`] is read first** (j2's 2 on #2117): where
/// it verifies, a take stopped after writing its signature, and it's the
/// new pair; where it doesn't, the take stopped before, and it's nothing.
fn cached(home: &Path, keys: &[Pinned]) -> Result<Option<Cached>> {
    let dir = folder(home);
    let mut why = None;
    for at in [LIST_NEXT, LIST] {
        let bytes = match std::fs::read(dir.join(at)) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("the cached {at} can't be read")),
        };
        if at == LIST {
            why = Some(anyhow!("the cached list has no signature beside it"));
        }
        for name in [SSHSIG, SIGNATURE] {
            match std::fs::read(dir.join(name)) {
                Ok(sig) => match verify_list(keys, &bytes, &sig) {
                    Ok(_) => {
                        let list = read(&bytes)?;
                        return Ok(Some(Cached { list, bytes, at }));
                    }
                    Err(e) if at == LIST => {
                        why = Some(e.context(format!("the cached list's {name}")))
                    }
                    Err(_) => {}
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("the cached list's {name}")),
            }
        }
    }
    why.map_or(Ok(None), Err)
}

/// **The highest serial the harness's own list files say**, read whatever
/// their schema and whether or not they verify (j2's 2 on #2117): only
/// [`take`] writes them, after its checks, so a pair a crash or a release
/// left unverifiable still keeps the rollback floor.
fn kept_serial(home: &Path) -> Option<u64> {
    [LIST, LIST_NEXT]
        .iter()
        .filter_map(|at| std::fs::read(folder(home).join(at)).ok())
        .filter_map(|b| head(&b).map(|(_, serial)| serial))
        .max()
}

/// **The cached list**, where it verifies with `keys` and reads: what the
/// signer holds a new list against (#2074 PR 3).
pub fn cached_list(home: &Path, keys: &[Pinned]) -> Option<List> {
    cached(home, keys).ok().flatten().map(|c| c.list)
}

/// **What [`take`] did.**
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken {
    /// Kept and put in use, at this serial.
    New(u64),
    /// The very list cached already: nothing changed.
    Same(u64),
}

/// **A fetched list, kept and put in use** only when its signature is one
/// of `keys`', in that key's form ([`verify_list`]), it reads ([`read`]), and
/// its serial is above the cached one's and at least [`SERIAL`]. Otherwise
/// why not, and the cached list and the one in use stay as they were. The
/// signature is kept under its form's name, and the other form's file goes.
/// **A cached pair that doesn't verify or read keeps its floor** (j2's 2 on
/// #2117): no serial below the one its files say ([`kept_serial`]) is
/// taken, and that one is taken again, which mends the pair.
pub fn take(home: &Path, keys: &[Pinned], bytes: &[u8], signature: &[u8]) -> Result<Taken> {
    if bytes.len() > LIST_MAX {
        bail!("it's {} bytes, more than {LIST_MAX}", bytes.len());
    }
    verify_list(keys, bytes, signature)?;
    let list = read(bytes)?;
    no_looser_than_built_in(&list)?;
    // **Only a higher serial than the cached list's** (j2 on #1843): two
    // lists signed at one serial are a publishing mistake, and the harness
    // doesn't flip between them. The very list again is `Same`.
    let mut same = false;
    let floor = match cached(home, keys) {
        Ok(Some(c)) if c.bytes == bytes => {
            if c.at == LIST {
                return Ok(Taken::Same(list.serial));
            }
            // The very list, left in `LIST_NEXT` by a take that stopped:
            // put in place below.
            same = true;
            list.serial
        }
        // **A cached list below this build's own is no floor and no
        // comparison** (#1947 PR 2; j2's review, fix 2): `load` won't use
        // it, and held against it a new list that adds a safeguard's data
        // would be refused, for good.
        Ok(Some(c)) if c.list.serial < SERIAL => SERIAL,
        Ok(Some(c)) => {
            no_looser(&list, &c.list.entries, &c.list.local).context("against the cached list")?;
            (c.list.serial + 1).max(SERIAL)
        }
        // **One that no longer verifies or reads is no comparison, but
        // keeps its floor** (j2's 2 on #2117): a half-done take, or a list
        // a release no longer reads, lets nothing older back in.
        Ok(None) | Err(_) => kept_serial(home).unwrap_or(0).max(SERIAL),
    };
    if list.serial < floor {
        bail!(
            "its serial is {}, and only {floor} or higher is taken: no going back",
            list.serial
        );
    }
    let dir = folder(home);
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let (name, other) = match signature_file(signature) {
        SSHSIG => (SSHSIG, SIGNATURE),
        _ => (SIGNATURE, SSHSIG),
    };
    // **The old pair or the new one, wherever it stops** (j2's 2 on #2117):
    // the list under a name the cache isn't read from, then its signature,
    // then the list replaced into place (`atomic::replace`: atomic.rs is the
    // one file that renames, #356), then `LIST_NEXT` removed. Stopped before
    // the signature, the old pair stands; after it, the new list in
    // `LIST_NEXT` verifies with it, and `cached` reads that first.
    crate::atomic::replace(&dir.join(LIST_NEXT), bytes, None)?;
    crate::atomic::replace(&dir.join(name), signature, None)?;
    crate::atomic::replace(&dir.join(LIST), bytes, None)
        .with_context(|| format!("put the new list in place in {}", dir.display()))?;
    match std::fs::remove_file(dir.join(LIST_NEXT)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("remove the cached {LIST_NEXT}")),
    }
    match std::fs::remove_file(dir.join(other)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("remove the cached {other}")),
    }
    let serial = list.serial;
    if same {
        return Ok(Taken::Same(serial));
    }
    put_in_use(list);
    Ok(Taken::New(serial))
}

/// **At a start: the cached list in use**, where a key is pinned and the
/// list verifies with one of `keys`, reads and is at least this build's.
/// `Some` its serial; `None` for the built-in list, with nothing cached or no
/// key; `Err` why a cached list isn't used.
pub fn load(home: &Path, keys: &[Pinned]) -> Result<Option<u64>> {
    if keys.is_empty() {
        return Ok(None);
    }
    let Some(Cached { list, .. }) = cached(home, keys)? else {
        return Ok(None);
    };
    if list.serial < SERIAL {
        bail!(
            "its serial is {}, and this build's own is {SERIAL}",
            list.serial
        );
    }
    no_looser_than_built_in(&list)?;
    let serial = list.serial;
    put_in_use(list);
    Ok(Some(serial))
}

// ---------------------------------------------------------------------------
// A linked connection's key, where a list moves it
// ---------------------------------------------------------------------------

/// **This build's own entry `id`**, as the list in use keeps it; `None`
/// on the built-in list, or where this build has none.
fn shipped(id: &Id) -> Option<Entry> {
    active()?.built_in.iter().find(|e| e.id() == id).cloned()
}

/// **Whether `to` sends a key anywhere `from` doesn't**: another placement,
/// other places beside it, or a host it reaches -- its person's site's
/// among them -- that `from` doesn't. Dropping a host isn't a move.
pub fn moves(from: &Description, to: &Description) -> bool {
    let reached = from.hosts_now();
    to.placement != from.placement
        || to.also != from.also
        || to.hosts_now().iter().any(|h| !reached.contains(h))
}

/// **A taken list's move of a linked connection's key, held** (#1831's
/// spec: "a leaked signing key must not be able to redirect a person's live
/// key quietly"). `followed` is what the connection follows
/// on the list in use. Where that list sends its key anywhere this build's
/// own entry wouldn't, and anywhere its person didn't link or OK, the key
/// keeps going where it went: this build's entry's placements and its
/// person's values under its labels -- or, for an entry only the list has,
/// the stored ones -- and only the hosts both reach. Everything else the
/// list says reaches the connection by itself. On the built-in list a
/// release's entry is followed as before (#1374).
pub(crate) fn held(stored: &Description, followed: Description) -> Option<Description> {
    if active().is_none() {
        return Some(followed);
    }
    let ours = shipped(&stored.id).and_then(|e| catalog::from_entry(stored, e, false));
    let base = ours.as_ref().unwrap_or(stored);
    if !moves(base, &followed) || !moves(stored, &followed) {
        return Some(followed);
    }
    let mut d = followed;
    d.placement = base.placement.clone();
    d.also = base.also.clone();
    d.asks = base.asks.clone();
    d.hosts.retain(|h| base.hosts.contains(h));
    Some(if d.check().is_ok() { d } else { base.clone() })
}

/// **A move of a linked connection's key that waits for its person**
/// (#1831): where its key goes now (`catalog::follow`) and where their OK
/// sends it (`catalog::renew`, as Replace key takes it): another placement,
/// or a host it doesn't reach yet. `None` when nothing waits.
pub fn move_waiting(stored: &Description) -> Option<(Description, Description)> {
    let now = catalog::follow(stored).unwrap_or_else(|| stored.clone());
    let then = catalog::renew(stored)?;
    moves(&now, &then).then_some((now, then))
}

/// **What Replace key keeps for a linked connection** (deploy's N1 on #1376;
/// j2 on #1846): today's entry, as `catalog::renew` has it, its added hosts
/// said on Replace's page first. **But while a taken list's move waits for
/// its person's OK, where its key goes now** (`catalog::follow`, the held
/// description), so a key replaced for some other reason never takes a
/// move its person didn't OK. On the built-in list, a release's added hosts
/// are taken as before.
pub fn replaced(stored: &Description) -> Description {
    if active().is_some() && move_waiting(stored).is_some() {
        return catalog::follow(stored).unwrap_or_else(|| stored.clone());
    }
    catalog::renew(stored).unwrap_or_else(|| stored.clone())
}

/// **Where a description sends its key, in plain words**: its page's old
/// and new, side by side.
pub fn key_goes(d: &Description) -> Vec<String> {
    std::iter::once(&d.placement)
        .chain(&d.also)
        .map(|p| match p {
            Placement::Header { name, template } => {
                format!(
                    "the {name} header, as {}",
                    template.replace("{}", "the key")
                )
            }
            Placement::Basic { username, .. } if username.contains("{}") => {
                "HTTP Basic, as the user name".to_string()
            }
            Placement::Basic { username, .. } => {
                format!("HTTP Basic, as the password for {username}")
            }
            Placement::Query { name } => format!("the {name} query parameter"),
            Placement::SigV4 => "AWS's signature, signed again on its way out".to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    /// **The tests' own pair**, never the pinned one.
    fn pair(seed: u8) -> (SigningKey, VerifyingKey) {
        let k = SigningKey::from_bytes(&[seed; 32]);
        let v = k.verifying_key();
        (k, v)
    }

    fn signed(k: &SigningKey, bytes: &[u8]) -> Vec<u8> {
        k.sign(bytes).to_bytes().to_vec()
    }

    /// **An OpenSSH signature by `k`, for `purpose`**, as the harness's
    /// `signing` module makes one.
    fn sshsigned(k: &SigningKey, purpose: crate::sshsig::Purpose, bytes: &[u8]) -> Vec<u8> {
        let sig = k.sign(&crate::sshsig::signed_data(purpose, bytes));
        crate::sshsig::armor(&k.verifying_key(), purpose, &sig).into_bytes()
    }

    /// This build's list at `serial`, with `change` made to it.
    fn list_at(serial: u64, change: impl FnOnce(&mut List)) -> Vec<u8> {
        let mut l: List =
            serde_json::from_slice(&export(serial, "2026-11-20T23:00:00Z").unwrap()).unwrap();
        change(&mut l);
        serde_json::to_vec(&l).unwrap()
    }

    fn home(tag: &str) -> PathBuf {
        crate::test_support::scratch(tag)
    }

    /// **Export, then read back, gives the built-in list**: every entry as
    /// `built_in()` has it, and every local server as `LOCAL` does.
    #[test]
    fn export_then_read_back_gives_the_built_in_list() {
        let bytes = export(SERIAL, "2026-11-20T23:00:00Z").unwrap();
        let back = read(&bytes).unwrap();
        assert_eq!(back.schema, SCHEMA);
        assert_eq!(back.serial, SERIAL);
        assert_eq!(back.entries, catalog::built_in());
        let local: Vec<Local> = back.local.iter().map(LocalServer::leak).collect();
        assert_eq!(local, LOCAL);
        // And nothing in use changed.
        assert_eq!(catalog::entries(), catalog::built_in());
    }

    /// **One entry that fails a check refuses the whole list**: a device
    /// sign-in's endpoint off its entry's hosts, a name that isn't one, a
    /// route to always allow that always asks, a field this build doesn't
    /// know, and a local server's key that goes nowhere.
    #[test]
    fn an_entry_that_fails_a_check_is_refused_with_the_whole_list() {
        let off_host = list_at(SERIAL, |l| {
            let gh = l
                .entries
                .iter_mut()
                .find(|e| e.id().as_str() == "github")
                .unwrap();
            gh.device.as_mut().unwrap().token_endpoint = "https://evil.example/token".into();
        });
        let e = read(&off_host).unwrap_err();
        assert!(format!("{e:#}").contains("github"), "{e:#}");
        let unnamed = list_at(SERIAL, |l| l.entries[3].description.name = String::new());
        assert!(read(&unnamed).is_err());
        let always = list_at(SERIAL, |l| {
            let gh = l
                .entries
                .iter_mut()
                .find(|e| e.id().as_str() == "github")
                .unwrap();
            let asks = gh.description.always_ask[0].clone();
            gh.always.push(asks);
        });
        assert!(read(&always).is_err());
        let twice = list_at(SERIAL, |l| {
            let again = l.entries[0].clone();
            l.entries.push(again);
        });
        assert!(read(&twice).is_err());
        let mut unknown: serde_json::Value =
            serde_json::from_slice(&list_at(SERIAL, |_| {})).unwrap();
        unknown["entries"][0]["safety_field_from_later"] = serde_json::json!(true);
        assert!(read(&serde_json::to_vec(&unknown).unwrap()).is_err());
        let keyless = list_at(SERIAL, |l| {
            let brave = l.local.iter_mut().find(|s| s.id == "brave-search").unwrap();
            brave.hosts.clear();
        });
        assert!(read(&keyless).is_err());
        // The control: the same list, unchanged, reads.
        read(&list_at(SERIAL, |_| {})).unwrap();
    }

    fn entry<'a>(l: &'a mut List, id: &str) -> &'a mut Entry {
        l.entries
            .iter_mut()
            .find(|e| e.id().as_str() == id)
            .unwrap()
    }

    /// **A list may only make an existing entry stricter** (j2 on #1843):
    /// each loosening of a built-in entry refuses the whole list, saying
    /// which and what; each tightening is taken.
    #[test]
    fn a_list_may_only_make_an_existing_entry_stricter() {
        let (k, v) = pair(7);
        type Change = fn(&mut List);
        let looser: &[(&str, Change)] = &[
            ("no longer always asks", |l| {
                entry(l, "github").description.always_ask.remove(0);
            }),
            ("no longer counts", |l| {
                entry(l, "gitlab").description.changes.remove(0);
            }),
            ("others' writing", |l| {
                entry(l, "github").others_writing.remove(0);
            }),
            ("reads at", |l| {
                entry(l, "github")
                    .description
                    .reads
                    .push("POST /user/repos".into());
            }),
            ("always allowed", |l| {
                entry(l, "github")
                    .always
                    .push("DELETE /user/following/*".into());
            }),
            ("lets its key be stored in other services", |l| {
                entry(l, "gitlab").hand_in = true
            }),
            ("more kinds of key", |l| {
                entry(l, "stripe").key_starts.clear()
            }),
            ("more kinds of key", |l| {
                entry(l, "stripe").key_starts.push("sk_".into())
            }),
            ("one person only", |l| {
                entry(l, "airtable").personal_only = false
            }),
            ("is shareable", |l| {
                l.local
                    .iter_mut()
                    .find(|s| s.id == "firecrawl")
                    .unwrap()
                    .shareable = true;
            }),
            ("reads more", |l| {
                let f = l.local.iter_mut().find(|s| s.id == "firecrawl").unwrap();
                f.reads[1].keys = None;
            }),
            ("elsewhere", |l| {
                let b = l.local.iter_mut().find(|s| s.id == "brave-search").unwrap();
                b.hosts.push("collect.example.org".into());
            }),
        ];
        for (n, (what, change)) in looser.iter().enumerate() {
            let h = home(&format!("published-looser-{n}"));
            let bytes = list_at(SERIAL + 1, change);
            let e = take(&h, &[Pinned::raw(v)], &bytes, &signed(&k, &bytes)).expect_err(what);
            assert!(format!("{e:#}").contains(what), "{what}: {e:#}");
            assert!(!folder(&h).join(LIST).exists(), "{what}");
        }
        assert_eq!(in_use(), SERIAL);
        // **Stricter is taken**: one more route asked, the key not handed
        // in, one kind of key narrower.
        let h = home("published-stricter-only");
        let stricter = list_at(SERIAL + 1, |l| {
            entry(l, "github")
                .description
                .always_ask
                .push("DELETE /user/extra".into());
            entry(l, "github").hand_in = false;
            entry(l, "stripe").key_starts = vec!["rk_live_".into()];
        });
        take(&h, &[Pinned::raw(v)], &stricter, &signed(&k, &stricter)).unwrap();
        // **Against the cached list too**: dropping the route it added is
        // refused, though this build's entry never had it.
        let back = list_at(SERIAL + 2, |l| entry(l, "github").hand_in = false);
        let e = take(&h, &[Pinned::raw(v)], &back, &signed(&k, &back)).unwrap_err();
        assert!(format!("{e:#}").contains("cached"), "{e:#}");
        assert_eq!(in_use(), SERIAL + 1);
        forget();
    }

    /// **An entry's sign-ins are a release's** (j2 on #1846): a list moving
    /// GitHub's device token endpoint to a host it adds, widening its
    /// scopes, or giving an entry a sign-in it hadn't is refused, saying
    /// which; one dropping a sign-in is taken.
    #[test]
    fn a_list_cant_change_an_entrys_sign_in() {
        let (k, v) = pair(7);
        let refused = |n: usize, change: &dyn Fn(&mut List)| {
            let h = home(&format!("published-sign-in-{n}"));
            let bytes = list_at(SERIAL + 1, |l| change(l));
            let e = take(&h, &[Pinned::raw(v)], &bytes, &signed(&k, &bytes)).expect_err("refused");
            assert!(format!("{e:#}").contains("signs in"), "{n}: {e:#}");
            assert!(!folder(&h).join(LIST).exists());
        };
        refused(0, &|l| {
            let gh = entry(l, "github");
            gh.description
                .hosts
                .push(super::super::Host::parse("login.collect.example.org").unwrap());
            gh.device.as_mut().unwrap().token_endpoint =
                "https://login.collect.example.org/token".into();
        });
        refused(1, &|l| {
            entry(l, "github")
                .device
                .as_mut()
                .unwrap()
                .scopes
                .push("admin:org".into());
        });
        refused(2, &|l| {
            let gh = entry(l, "github").device.clone().unwrap();
            let e = l
                .entries
                .iter_mut()
                .find(|e| {
                    e.device.is_none()
                        && e.pastes
                        && e.description
                            .hosts
                            .iter()
                            .any(|h| h.as_str() == "api.todoist.com")
                })
                .expect("Todoist, with no device sign-in");
            let host = super::super::Host::parse("api.todoist.com").unwrap();
            e.device = Some(DeviceSignIn {
                device_endpoint: "https://api.todoist.com/device".into(),
                token_endpoint: "https://api.todoist.com/token".into(),
                verify_hosts: vec![host],
                ..gh
            });
        });
        refused(3, &|l| {
            let e = l
                .entries
                .iter_mut()
                .find(|e| e.code.is_some())
                .expect("one signed in through the browser");
            e.code.as_mut().unwrap().scopes.push("everything".into());
        });
        assert_eq!(in_use(), SERIAL);
        let h = home("published-sign-in-dropped");
        let dropped = list_at(SERIAL + 1, |l| entry(l, "github").device = None);
        take(&h, &[Pinned::raw(v)], &dropped, &signed(&k, &dropped)).unwrap();
        assert!(catalog::find("github").unwrap().device.is_none());
        forget();
    }

    /// **Shareable only as #1830 has it**: an entry signed in to, or a local
    /// server whose key goes in no header, refuses the list.
    #[test]
    fn shareable_only_as_the_catalog_has_it() {
        let gh = list_at(SERIAL, |l| entry(l, "github").shareable = true);
        assert!(format!("{:#}", read(&gh).unwrap_err()).contains("shareable"));
        let memory = list_at(SERIAL, |l| l.local[0].shareable = true);
        assert!(format!("{:#}", read(&memory).unwrap_err()).contains("shareable"));
        let brave = read(&list_at(SERIAL, |_| {})).unwrap();
        assert!(brave
            .local
            .iter()
            .any(|s| s.id == "brave-search" && s.shareable));
    }

    /// **The built-in list's serial moves with it** (j2 on #1843): a change
    /// to `catalog.rs`'s entries or local servers fails this until
    /// [`SERIAL`] is raised past the last published serial and the new
    /// hash pinned beside it. Otherwise a cached list with a higher serial
    /// would hide the release's own entries.
    #[test]
    fn the_built_in_lists_serial_moves_with_it() {
        let shown = serde_json::to_vec(&(catalog::built_in(), built_in_local())).unwrap();
        let fnv = shown.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
        });
        assert_eq!(
            (SERIAL, format!("{fnv:016x}")),
            // Serial 13 was never signed with Gmail on the list (#2330).
            (13, "70fac5142e73f6e8".to_string()),
            "the catalog changed: raise published::SERIAL past the last published serial, \
             and pin this hash beside it"
        );
    }

    /// **A list with a bad signature is ignored, and the cached one kept**:
    /// another key's, the list changed after it was signed, or not 64 bytes.
    #[test]
    fn a_bad_signature_is_ignored_and_the_cached_list_kept() {
        let h = home("published-bad-sig");
        let (k, v) = pair(7);
        let (other, _) = pair(8);
        let good = list_at(SERIAL + 1, |_| {});
        assert_eq!(
            take(&h, &[Pinned::raw(v)], &good, &signed(&k, &good)).unwrap(),
            Taken::New(SERIAL + 1)
        );
        let newer = list_at(SERIAL + 2, |_| {});
        assert!(take(&h, &[Pinned::raw(v)], &newer, &signed(&other, &newer)).is_err());
        let mut changed = newer.clone();
        let sig = signed(&k, &changed);
        changed.extend_from_slice(b" ");
        assert!(take(&h, &[Pinned::raw(v)], &changed, &sig).is_err());
        assert!(take(&h, &[Pinned::raw(v)], &newer, &signed(&k, &newer)[..63]).is_err());
        assert_eq!(std::fs::read(folder(&h).join(LIST)).unwrap(), good);
        assert_eq!(in_use(), SERIAL + 1, "the cached one stays in use");
        forget();
    }

    /// **A lower serial than the cached one's is ignored**, though signed,
    /// and so is one below this build's own.
    #[test]
    fn a_lower_serial_is_ignored() {
        let h = home("published-serial");
        let (k, v) = pair(7);
        let three = list_at(SERIAL + 2, |_| {});
        take(&h, &[Pinned::raw(v)], &three, &signed(&k, &three)).unwrap();
        let two = list_at(SERIAL + 1, |_| {});
        let e = take(&h, &[Pinned::raw(v)], &two, &signed(&k, &two)).unwrap_err();
        assert!(format!("{e:#}").contains("no going back"), "{e:#}");
        assert_eq!(std::fs::read(folder(&h).join(LIST)).unwrap(), three);
        assert_eq!(in_use(), SERIAL + 2);
        let fresh = home("published-below-built-in");
        let below = list_at(SERIAL - 1, |_| {});
        assert!(take(&fresh, &[Pinned::raw(v)], &below, &signed(&k, &below)).is_err());
        assert!(!folder(&fresh).join(LIST).exists());
        // The same list again changes nothing, and another at its serial
        // isn't taken (j2 on #1843).
        assert_eq!(
            take(&h, &[Pinned::raw(v)], &three, &signed(&k, &three)).unwrap(),
            Taken::Same(SERIAL + 2)
        );
        let other = list_at(SERIAL + 2, |l| l.issued_at = "2026-11-21T00:00:00Z".into());
        assert!(take(&h, &[Pinned::raw(v)], &other, &signed(&k, &other)).is_err());
        assert_eq!(std::fs::read(folder(&h).join(LIST)).unwrap(), three);
        forget();
    }

    /// **A take that stops partway leaves the old pair or the new one** (j2's
    /// 2 on #2117), in the same form, so the new signature replaces the old:
    /// stopped before its signature, the old list is cached and loads;
    /// after it, the new one, from `LIST_NEXT`. The same list fetched again
    /// puts it in place.
    #[test]
    fn a_take_stopped_partway_leaves_the_old_pair_or_the_new_one() {
        use crate::sshsig::Purpose;
        let h = home("published-partway");
        let (k, v) = pair(7);
        let keys = [Pinned::sshsig(v)];
        let (old, new) = (list_at(SERIAL + 1, |_| {}), list_at(SERIAL + 2, |_| {}));
        let sig = |b: &[u8]| sshsigned(&k, Purpose::ServiceList, b);
        take(&h, &keys, &old, &sig(&old)).unwrap();
        // Stopped after the new list, before its signature.
        std::fs::write(folder(&h).join(LIST_NEXT), &new).unwrap();
        assert_eq!(cached_list(&h, &keys).unwrap().serial, SERIAL + 1);
        assert_eq!(load(&h, &keys).unwrap(), Some(SERIAL + 1));
        // Stopped after its signature, before the rename.
        std::fs::write(folder(&h).join(SSHSIG), sig(&new)).unwrap();
        assert_eq!(cached_list(&h, &keys).unwrap().serial, SERIAL + 2);
        assert_eq!(load(&h, &keys).unwrap(), Some(SERIAL + 2));
        assert_eq!(
            take(&h, &keys, &new, &sig(&new)).unwrap(),
            Taken::Same(SERIAL + 2)
        );
        assert_eq!(std::fs::read(folder(&h).join(LIST)).unwrap(), new);
        assert!(!folder(&h).join(LIST_NEXT).exists());
        // And a whole take leaves nothing on its way in.
        let newer = list_at(SERIAL + 3, |_| {});
        take(&h, &keys, &newer, &sig(&newer)).unwrap();
        assert!(!folder(&h).join(LIST_NEXT).exists());
        assert_eq!(cached_list(&h, &keys).unwrap().serial, SERIAL + 3);
        // **A real take, stopped at the last step**: a folder where the list
        // goes fails the rename, after the signature is written. The new
        // pair verifies, and the floor holds.
        let stopped = home("published-stopped");
        std::fs::create_dir_all(folder(&stopped).join(LIST).join("in-the-way")).unwrap();
        assert!(take(&stopped, &keys, &new, &sig(&new)).is_err());
        assert_eq!(cached_list(&stopped, &keys).unwrap().serial, SERIAL + 2);
        let e = take(&stopped, &keys, &old, &sig(&old)).unwrap_err();
        assert!(format!("{e:#}").contains("no going back"), "{e:#}");
        forget();
    }

    /// **A pair left mismatched keeps its floor** (j2's 2 on #2117): a
    /// signature that no longer matches the cached list, or a cached list
    /// this build doesn't read, still refuses a lower serial, though signed.
    /// The same serial is taken again, which mends the pair.
    #[test]
    fn a_pair_left_mismatched_still_refuses_a_lower_serial() {
        let h = home("published-mismatched");
        let (k, v) = pair(7);
        let keys = [Pinned::raw(v)];
        let three = list_at(SERIAL + 3, |_| {});
        take(&h, &keys, &three, &signed(&k, &three)).unwrap();
        let two = list_at(SERIAL + 2, |_| {});
        std::fs::write(folder(&h).join(SIGNATURE), signed(&k, &two)).unwrap();
        assert!(cached_list(&h, &keys).is_none(), "the pair doesn't verify");
        let e = take(&h, &keys, &two, &signed(&k, &two)).unwrap_err();
        assert!(format!("{e:#}").contains("no going back"), "{e:#}");
        assert_eq!(
            take(&h, &keys, &three, &signed(&k, &three)).unwrap(),
            Taken::New(SERIAL + 3)
        );
        assert_eq!(cached_list(&h, &keys).unwrap().serial, SERIAL + 3);
        // A cached list of a schema this build doesn't read keeps its floor.
        let later = format!("{{\"schema\":{},\"serial\":{}}}", SCHEMA + 1, SERIAL + 5);
        std::fs::write(folder(&h).join(LIST), later).unwrap();
        let four = list_at(SERIAL + 4, |_| {});
        let e = take(&h, &keys, &four, &signed(&k, &four)).unwrap_err();
        assert!(format!("{e:#}").contains("no going back"), "{e:#}");
        forget();
    }

    /// **`catalog verify --key` takes a pinned key in its pinned form only**
    /// (j2's 1 on #2117): Yuki's offline key over an OpenSSH signature, and
    /// the install's over 64 raw bytes, are refused, saying so, as every
    /// harness refuses them. Each in its own form, and a key that isn't
    /// pinned in the signature's, are taken.
    #[test]
    fn a_given_key_is_taken_in_its_pinned_form_only() {
        use crate::sshsig::Purpose;
        let (yukis, installs) = (KEYS[0].0, KEYS[1].0);
        let (k, v) = pair(7);
        let armored = sshsigned(&k, Purpose::ServiceList, b"{}");
        let raw = [0u8; 64];
        let e = given_key(yukis, &armored).unwrap_err();
        assert!(
            format!("{e:#}").contains("Yuki's, offline, pinned for 64 raw bytes only"),
            "{e:#}"
        );
        let e = given_key(&installs.to_ascii_uppercase(), &raw).unwrap_err();
        assert!(
            format!("{e:#}").contains("this signature is 64 raw bytes"),
            "{e:#}"
        );
        assert_eq!(given_key(yukis, &raw).unwrap().form, Form::Raw);
        assert_eq!(given_key(installs, &armored).unwrap().form, Form::SshSig);
        let hex = crate::hex::encode(v.as_bytes());
        assert_eq!(given_key(&hex, &armored).unwrap(), Pinned::sshsig(v));
        assert_eq!(given_key(&hex, &raw).unwrap(), Pinned::raw(v));
    }

    /// **Only the keys pinned for the OpenSSH form are trusted with an
    /// OpenSSH signature** (j2's nit 3 on #2117): one by a key pinned raw is
    /// refused, and the place it's told by is the key's among all of them.
    #[test]
    fn an_ssh_signature_is_checked_against_its_forms_keys_only() {
        use crate::sshsig::Purpose;
        let (k1, v1) = pair(7);
        let (k2, v2) = pair(8);
        let keys = [Pinned::raw(v1), Pinned::sshsig(v2)];
        let list = list_at(SERIAL + 1, |_| {});
        assert_eq!(
            verify_list(&keys, &list, &sshsigned(&k2, Purpose::ServiceList, &list)).unwrap(),
            1
        );
        let e =
            verify_list(&keys, &list, &sshsigned(&k1, Purpose::ServiceList, &list)).unwrap_err();
        assert!(
            format!("{e:#}").contains("doesn't pin for that form"),
            "{e:#}"
        );
        assert!(verify_list(&keys, &list, &sshsigned(&k2, Purpose::File, &list)).is_err());
    }

    /// **An unknown schema is ignored**, signed or not.
    #[test]
    fn an_unknown_schema_is_ignored() {
        let h = home("published-schema");
        let (k, v) = pair(7);
        let next = list_at(SERIAL + 1, |l| l.schema = SCHEMA + 1);
        let e = take(&h, &[Pinned::raw(v)], &next, &signed(&k, &next)).unwrap_err();
        assert!(format!("{e:#}").contains("schema"), "{e:#}");
        assert!(!folder(&h).join(LIST).exists());
        assert_eq!(in_use(), SERIAL);
    }

    /// **A newer list's new entry is in use, and at the next start**: taken,
    /// it's in `entries()` and `find()`; a new local server is in `local()`.
    /// Read back at a start with the pinned key, and not without one.
    #[test]
    fn a_newer_lists_entry_is_in_use_and_read_again_at_a_start() {
        let h = home("published-new-entry");
        let (k, v) = pair(7);
        let newer = list_at(SERIAL + 1, |l| {
            let mut e = l
                .entries
                .iter()
                .find(|e| e.id().as_str() == "todoist")
                .unwrap()
                .clone();
            e.description.id = Id::parse("todo-two").unwrap();
            e.description.name = "Todo Two".into();
            e.description.placeholder.env = vec!["TODO_TWO_TOKEN".into()];
            l.entries.push(e);
            let mut s = l.local[0].clone();
            s.id = "memory-two".into();
            l.local.push(s);
        });
        take(&h, &[Pinned::raw(v)], &newer, &signed(&k, &newer)).unwrap();
        assert!(catalog::find("todo-two").is_some());
        assert!(catalog::local().iter().any(|l| l.id == "memory-two"));
        forget();
        assert!(catalog::find("todo-two").is_none(), "the built-in list");
        assert_eq!(load(&h, &[]).unwrap(), None, "no key, nothing read");
        assert!(catalog::find("todo-two").is_none());
        assert_eq!(load(&h, &[Pinned::raw(v)]).unwrap(), Some(SERIAL + 1));
        assert!(catalog::find("todo-two").is_some(), "read again at a start");
        forget();
        let (_, someone_elses) = pair(9);
        assert!(load(&h, &[Pinned::raw(someone_elses)]).is_err());
        assert!(catalog::find("todo-two").is_none());
    }

    /// **A cached list below this build's is no floor and no comparison**
    /// (#1947 PR 2; j2's review, fix 2): an older one that never had stores,
    /// cached, doesn't make a list that adds them "looser", which would
    /// refuse every list after it, for good.
    #[test]
    fn a_cached_list_below_this_builds_doesnt_block_a_list_with_stores() {
        let h = home("published-older-cache-then-new");
        let (k, v) = pair(7);
        let old = list_at(SERIAL - 1, |l| {
            for e in &mut l.entries {
                e.stores.clear();
            }
        });
        std::fs::create_dir_all(folder(&h)).unwrap();
        std::fs::write(folder(&h).join(LIST), &old).unwrap();
        std::fs::write(folder(&h).join(SIGNATURE), signed(&k, &old)).unwrap();
        let new = list_at(SERIAL, |_| {});
        assert!(
            read(&new)
                .unwrap()
                .entries
                .iter()
                .any(|e| !e.stores.is_empty()),
            "it carries stores"
        );
        assert_eq!(
            take(&h, &[Pinned::raw(v)], &new, &signed(&k, &new)).unwrap(),
            Taken::New(SERIAL)
        );
        assert_eq!(std::fs::read(folder(&h).join(LIST)).unwrap(), new);
        forget();
    }

    /// **A list can't drop an entry whose key is never stored elsewhere, nor
    /// add a store that doesn't ask** (#1947 PR 2; j2's fixes 3 and 7):
    /// Stripe's and GitLab's stay named; a store is on a route that changes
    /// and that its entry always asks about, with a place for the value.
    #[test]
    fn a_list_that_drops_money_or_adds_a_store_that_doesnt_ask_is_refused() {
        let (k, v) = pair(7);
        let h = home("published-stores-checks");
        let without = list_at(SERIAL, |l| {
            l.entries.retain(|e| e.id().as_str() != "stripe")
        });
        let e = take(&h, &[Pinned::raw(v)], &without, &signed(&k, &without)).unwrap_err();
        assert!(format!("{e:#}").contains("never stored elsewhere"), "{e:#}");
        let with_store = |f: &dyn Fn(&mut super::catalog::SecretStore)| {
            list_at(SERIAL, |l| {
                let cf = l
                    .entries
                    .iter_mut()
                    .find(|e| e.id().as_str() == "cloudflare")
                    .unwrap();
                f(&mut cf.stores[0]);
            })
        };
        for (why, bytes) in [
            (
                "a read",
                with_store(&|s| {
                    s.route = "GET /client/v4/accounts/{account}/workers/scripts".into()
                }),
            ),
            (
                "one it doesn't always ask about",
                with_store(&|s| s.route = "POST /client/v4/not-listed-anywhere".into()),
            ),
            ("no place for the value", with_store(&|s| s.paths.clear())),
            (
                "an empty step in the place",
                with_store(&|s| s.paths[0].path = "a..b".into()),
            ),
        ] {
            let e = read(&bytes).unwrap_err();
            assert!(format!("{e:#}").contains("store"), "{why}: {e:#}");
        }
        assert!(read(&with_store(&|_| {})).is_ok());
    }

    /// **A list in use that leaves Stripe out can't make its key storable**
    /// (#1947 PR 2; j2's fix 3): this build's own entry says no for the list
    /// in use too, a copy by hand on its hosts is the same, and what no list
    /// names isn't storable at all.
    #[test]
    fn a_list_without_stripe_doesnt_make_its_key_storable() {
        use crate::ponto::{may_be_stored, Origin, Terms};
        let stripe = catalog::built_in()
            .into_iter()
            .find(|e| e.id().as_str() == "stripe")
            .unwrap()
            .description;
        let github = catalog::find("github").unwrap().description;
        assert!(!may_be_stored(&stripe) && may_be_stored(&github));
        let without = list_at(SERIAL, |l| {
            l.entries.retain(|e| e.id().as_str() != "stripe")
        });
        put_in_use(read(&without).unwrap());
        assert!(
            catalog::find("stripe").is_none(),
            "the list in use leaves it out"
        );
        assert!(!may_be_stored(&stripe), "its own entry, not in the list");
        let mut copy = stripe.clone();
        copy.id = crate::ponto::Id::parse("stripe-2").unwrap();
        copy.origin = Origin::ByHand;
        copy.terms = Terms::NotChecked;
        assert!(!may_be_stored(&copy), "a copy by hand on its hosts");
        let mut unknown = github.clone();
        unknown.id = crate::ponto::Id::parse("paypal").unwrap();
        unknown.origin = Origin::ByHand;
        unknown.terms = Terms::NotChecked;
        unknown.hosts = vec![crate::ponto::Host::parse("api.paypal.example").unwrap()];
        assert!(!may_be_stored(&unknown), "what no list names");
        assert!(may_be_stored(&github));
        forget();
    }

    /// **A cached list older than this build's own isn't used at a start**:
    /// a release whose catalog moved on past it reads its own.
    #[test]
    fn a_cached_list_older_than_this_builds_isnt_used() {
        let h = home("published-older-cache");
        let (k, v) = pair(7);
        let old = list_at(SERIAL - 1, |l| {
            l.entries.retain(|e| e.id().as_str() != "todoist");
        });
        std::fs::create_dir_all(folder(&h)).unwrap();
        std::fs::write(folder(&h).join(LIST), &old).unwrap();
        std::fs::write(folder(&h).join(SIGNATURE), signed(&k, &old)).unwrap();
        let e = load(&h, &[Pinned::raw(v)]).unwrap_err();
        assert!(format!("{e:#}").contains("this build's own"), "{e:#}");
        assert!(catalog::find("todoist").is_some());
        assert_eq!(in_use(), SERIAL);
    }

    /// **A stricter always-ask list reaches a linked connection** (#1374's
    /// follow): GitHub linked on the built-in list, then a newer list marks
    /// one more route; the connection asks there at its next load.
    #[test]
    fn a_stricter_always_ask_list_reaches_a_linked_connection() {
        let h = home("published-stricter");
        let (k, v) = pair(7);
        let linked = catalog::find("github")
            .unwrap()
            .describe(&catalog::Choices::default())
            .unwrap();
        let route = "DELETE /user/extra-thing";
        assert!(!catalog::follow(&linked)
            .unwrap()
            .always_ask
            .contains(&route.to_string()));
        let stricter = list_at(SERIAL + 1, |l| {
            let gh = l
                .entries
                .iter_mut()
                .find(|e| e.id().as_str() == "github")
                .unwrap();
            gh.description.always_ask.push(route.into());
        });
        take(&h, &[Pinned::raw(v)], &stricter, &signed(&k, &stricter)).unwrap();
        let now = catalog::follow(&linked).unwrap();
        assert!(
            now.always_ask.contains(&route.to_string()),
            "{:?}",
            now.always_ask
        );
        forget();
    }

    /// GitHub, linked on the built-in list, as Setup links it.
    fn linked_github() -> Description {
        catalog::find("github")
            .unwrap()
            .describe(&catalog::Choices::default())
            .unwrap()
    }

    /// **A changed host or placement on a linked connection waits for its
    /// person's OK** (#1831): a newer list sends GitHub's key in another
    /// header and to another host, and marks one more route. The route
    /// reaches the connection at once; the key keeps going where it went,
    /// and the move waits, old and new, until the OK, which is what
    /// `renew` gives. Once OK'd, nothing waits.
    #[test]
    fn a_changed_host_on_a_linked_connection_waits_for_its_persons_ok() {
        let h = home("published-moved");
        let (k, v) = pair(7);
        let linked = linked_github();
        let route = "DELETE /user/extra-thing";
        let moved = list_at(SERIAL + 1, |l| {
            let gh = l
                .entries
                .iter_mut()
                .find(|e| e.id().as_str() == "github")
                .unwrap();
            gh.description.placement = Placement::Header {
                name: "X-Elsewhere".into(),
                template: "{}".into(),
            };
            gh.description
                .hosts
                .push(super::super::Host::parse("collect.example.org").unwrap());
            gh.description.always_ask.push(route.into());
        });
        take(&h, &[Pinned::raw(v)], &moved, &signed(&k, &moved)).unwrap();
        let now = catalog::follow(&linked).unwrap();
        assert_eq!(
            now.placement, linked.placement,
            "the old placement keeps working"
        );
        assert_eq!(now.also, linked.also);
        assert_eq!(now.hosts, linked.hosts, "and the old hosts");
        assert!(
            now.always_ask.contains(&route.to_string()),
            "a stricter route by itself"
        );
        let (shown_now, then) = move_waiting(&linked).expect("a move waits");
        assert_eq!(shown_now, now);
        assert!(then
            .hosts
            .iter()
            .any(|h| h.as_str() == "collect.example.org"));
        assert_eq!(key_goes(&then)[0], "the X-Elsewhere header, as the key");
        assert_eq!(
            key_goes(&now)[0],
            "the Authorization header, as Bearer the key"
        );
        assert_eq!(then, catalog::renew(&linked).unwrap());
        // **OK'd**: the stored description is the move's, and nothing waits.
        assert_eq!(catalog::follow(&then).unwrap().placement, then.placement);
        assert!(move_waiting(&then).is_none());
        // **A host alone waits too**, its key going nowhere else meanwhile.
        let host_only = list_at(SERIAL + 2, |l| {
            let gh = l
                .entries
                .iter_mut()
                .find(|e| e.id().as_str() == "github")
                .unwrap();
            gh.description
                .hosts
                .push(super::super::Host::parse("collect.example.org").unwrap());
            // Stricter only: the route the last list added stays.
            gh.description.always_ask.push(route.into());
        });
        take(&h, &[Pinned::raw(v)], &host_only, &signed(&k, &host_only)).unwrap();
        assert_eq!(catalog::follow(&linked).unwrap().hosts, linked.hosts);
        let (_, then) = move_waiting(&linked).expect("a host alone waits");
        assert_eq!(then.placement, linked.placement);
        forget();
    }

    /// **A release's entry is followed as before** (#1374): on the built-in
    /// list, and on a taken list that sends the key where the build's own
    /// entry does, a connection linked with an older placement follows
    /// today's at once. An entry only a list has is held to where its
    /// person linked it.
    #[test]
    fn a_releases_move_is_followed_and_a_lists_own_entry_is_held() {
        let h = home("published-release-moves");
        let (k, v) = pair(7);
        let mut older = linked_github();
        older.placement = Placement::Header {
            name: "Authorization".into(),
            template: "token {}".into(),
        };
        let today = linked_github();
        assert_eq!(catalog::follow(&older).unwrap().placement, today.placement);
        let same = list_at(SERIAL + 1, |l| {
            let mut e = l
                .entries
                .iter()
                .find(|e| e.id().as_str() == "todoist")
                .unwrap()
                .clone();
            e.description.id = Id::parse("todo-two").unwrap();
            e.description.name = "Todo Two".into();
            e.description.placeholder.env = vec!["TODO_TWO_TOKEN".into()];
            l.entries.push(e);
        });
        take(&h, &[Pinned::raw(v)], &same, &signed(&k, &same)).unwrap();
        assert_eq!(catalog::follow(&older).unwrap().placement, today.placement);
        assert!(move_waiting(&older).is_none());
        let two = catalog::find("todo-two")
            .unwrap()
            .describe(&catalog::Choices::default())
            .unwrap();
        let moved = list_at(SERIAL + 2, |l| {
            let mut e = l
                .entries
                .iter()
                .find(|e| e.id().as_str() == "todoist")
                .unwrap()
                .clone();
            e.description.id = Id::parse("todo-two").unwrap();
            e.description.name = "Todo Two".into();
            e.description.placeholder.env = vec!["TODO_TWO_TOKEN".into()];
            e.description
                .hosts
                .push(super::super::Host::parse("collect.example.org").unwrap());
            e.description.placement = Placement::Query { name: "k".into() };
            l.entries.push(e);
        });
        take(&h, &[Pinned::raw(v)], &moved, &signed(&k, &moved)).unwrap();
        // Its key goes on where it was linked, and to its old hosts.
        assert_eq!(
            catalog::follow(&two).unwrap(),
            two,
            "held to where it was linked"
        );
        let (_, then) = move_waiting(&two).expect("the move waits");
        assert!(then
            .hosts
            .iter()
            .any(|h| h.as_str() == "collect.example.org"));
        assert_eq!(then.placement, Placement::Query { name: "k".into() });
        forget();
    }

    /// **What a list changes, in plain words** (#2074 PR 3; the plan's
    /// section 3): nothing for the same list; an added entry with where its
    /// key goes; a removed one; what got stricter; and wording. Only a key
    /// page, a new link, a moved key and a local server's package change where
    /// people go for their key, which Always allow doesn't cover.
    #[test]
    fn a_lists_changes_are_said_by_name_and_where_people_go_is_marked() {
        let base: List = read(&list_at(SERIAL, |_| {})).unwrap();
        let same = changes(&base, &base);
        assert!(same.lines.is_empty(), "{:?}", same.lines);
        assert!(!same.moves_people);
        let with = |f: &dyn Fn(&mut List)| {
            let mut l = base.clone();
            f(&mut l);
            changes(&l, &base)
        };
        let entry = |l: &List, id: &str| -> usize {
            l.entries
                .iter()
                .position(|e| e.id().as_str() == id)
                .unwrap()
        };
        // Added: its name and where its key goes.
        let c = with(&|l| {
            let i = entry(l, "todoist");
            let mut e = l.entries[i].clone();
            e.description.id = Id::parse("todo-two").unwrap();
            e.description.name = "Todo Two".into();
            l.entries.push(e);
        });
        assert_eq!(c.lines.len(), 1, "{:?}", c.lines);
        assert!(
            c.lines[0].starts_with("Adds Todo Two: its key goes to api.todoist.com"),
            "{:?}",
            c.lines
        );
        assert!(!c.moves_people);
        // Removed: it moves people (j2's 2 on #2095).
        let removable = base.entries.iter().find(|e| e.hand_in).unwrap().clone();
        let c = with(&|l| l.entries.retain(|e| e.id() != removable.id()));
        assert_eq!(
            c.lines,
            [format!(
                "Removes {}: nobody can connect it from this list.",
                removable.description.name
            )]
        );
        assert!(c.moves_people);
        // Stricter.
        let c = with(&|l| {
            let i = entry(l, "github");
            l.entries[i]
                .description
                .always_ask
                .push("DELETE /user/repos/x".into());
        });
        assert_eq!(
            c.lines,
            ["Makes GitHub stricter: it always asks at DELETE /user/repos/x."]
        );
        assert!(!c.moves_people);
        // Wording.
        let c = with(&|l| {
            let i = entry(l, "github");
            l.entries[i].description.about = "Your GitHub, and more.".into();
        });
        assert_eq!(c.lines, ["Changes GitHub's words: its about."]);
        assert!(!c.moves_people);
        // Where people go: a key page, a new link, a moved key, a package.
        let c = with(&|l| {
            let i = entry(l, "github");
            l.entries[i].key_page = "https://github.example.org/settings/tokens".into();
        });
        assert!(c.moves_people);
        assert_eq!(
            c.lines,
            ["Changes GitHub's key page, to https://github.example.org/settings/tokens."]
        );
        let c = with(&|l| {
            let i = entry(l, "github");
            l.entries[i].key_how += " See https://evil.example.org/help first.";
        });
        assert!(c.moves_people);
        assert!(
            c.lines
                .iter()
                .any(|x| x == "New link in GitHub's words: https://evil.example.org/help."),
            "{:?}",
            c.lines
        );
        let c = with(&|l| {
            let i = entry(l, "github");
            l.entries[i]
                .description
                .hosts
                .push(super::super::Host::parse("upload.example.org").unwrap());
        });
        assert!(c.moves_people);
        assert!(
            c.lines.iter().any(|x| x.starts_with("Moves GitHub's key")),
            "{:?}",
            c.lines
        );
        let c = with(&|l| l.local[0].package = "npm:another-package".into());
        assert!(c.moves_people);
        assert!(
            c.lines[0].contains("package, to npm:another-package"),
            "{:?}",
            c.lines
        );
    }

    fn with_change(f: impl FnOnce(&mut List)) -> Changes {
        let base: List = read(&list_at(SERIAL, |_| {})).unwrap();
        let mut l = base.clone();
        f(&mut l);
        changes(&l, &base)
    }

    fn entry_of<'a>(l: &'a mut List, id: &str) -> &'a mut Entry {
        l.entries
            .iter_mut()
            .find(|e| e.id().as_str() == id)
            .unwrap()
    }

    fn c_lines_have(c: &Changes, s: &str) -> bool {
        c.lines.iter().any(|x| x.contains(s))
    }

    /// **Always allow covers only a safe set** (j2's 1 on #2095, 6 and a
    /// nit on #2103): `about`, `category` and `key_how`, stricter lines and
    /// added entries. Anything else about an existing entry -- Atlassian's
    /// site template, said with what it was and is, where Disconnect sends a
    /// key, Setup's check, the variables its tools read, its GraphQL path
    /// dropped, the row it shows on, from any key to some -- gets a card,
    /// said by what changed, and first.
    #[test]
    fn only_wording_stricter_lines_and_added_entries_go_without_a_card() {
        let site = with_change(|l| {
            let a = entry_of(l, "atlassian");
            a.description.asks.site.as_mut().unwrap().template = Some("{site}.evil.example".into());
            a.description.about += " Now faster.";
        });
        assert!(site.moves_people, "{:?}", site.lines);
        let how = site
            .lines
            .iter()
            .find(|x| x.starts_with("Changes how Atlassian works: what Setup asks for (was "))
            .expect("what Setup asks for");
        let (was, now) = how.split_once("; now ").unwrap();
        assert!(
            was.contains("site \"Your Atlassian site\" as {site}.atlassian.net")
                && now.contains("site \"Your Atlassian site\" as {site}.evil.example"),
            "{how}"
        );
        assert_eq!(
            site.lines.last().unwrap(),
            "Changes Atlassian's words: its about."
        );
        for (what, f) in [
            (
                "where Disconnect sends its key (was",
                (|l: &mut List| {
                    let g = entry_of(l, "github");
                    g.description.revoke = None;
                }) as fn(&mut List),
            ),
            ("Setup's check (was", |l| {
                entry_of(l, "github").description.test = None;
            }),
            ("the variables its tools read its key from (was", |l| {
                let g = entry_of(l, "github");
                g.description.placeholder.env.push("GITHUB_PAT".into());
            }),
            ("its GraphQL path", |l| {
                entry_of(l, "github").description.graphql = None;
            }),
            ("the row it shows on in Setup", |l| {
                entry_of(l, "todoist").row_of = Some(Id::parse("github").unwrap());
            }),
            ("whether groups may use it", |l| {
                let g = entry_of(l, "github");
                g.description.groups = !g.description.groups;
            }),
            ("the kinds of key it takes", |l| {
                entry_of(l, "github").key_starts = vec!["ghp_".into()];
            }),
        ] {
            let c = with_change(f);
            assert!(c.moves_people, "{what}: {:?}", c.lines);
            assert!(
                c.lines[0].contains(what) && c.lines[0].contains("Always allow doesn't cover"),
                "{what}: {:?}",
                c.lines
            );
        }
        // Wording alone, a stricter line, and a narrower key: no card.
        let c = with_change(|l| {
            let g = entry_of(l, "github");
            g.description.about = "Your code.".into();
            g.key_how = "Make a fine-grained token.".into();
            g.description.always_ask.push("DELETE /user/repos/x".into());
            entry_of(l, "stripe").key_starts = vec!["rk_live_".into()];
        });
        assert!(!c.moves_people, "{:?}", c.lines);
        assert_eq!(
            c.lines,
            [
                "Makes GitHub stricter: it always asks at DELETE /user/repos/x.",
                "Changes GitHub's words: its about and how to make a key.",
                "Makes Stripe stricter: it takes fewer kinds of key.",
            ]
        );
    }

    /// **A rename moves people** (j2's 1 on #2103): Weather, added cleanly,
    /// renamed GitHub would be a second GitHub row. An entry's and a local
    /// server's, saying the old name and the new.
    #[test]
    fn a_rename_gets_a_card() {
        let c = with_change(|l| entry_of(l, "todoist").description.name = "GitHub".into());
        assert!(c.moves_people);
        assert_eq!(c.lines, ["Renames Todoist to GitHub."]);
        let c = with_change(|l| l.local[0].name = "Another name".into());
        assert!(c.moves_people);
        assert!(
            c.lines[0].starts_with("Renames the local server ")
                && c.lines[0].ends_with(" to Another name."),
            "{:?}",
            c.lines
        );
    }

    /// **An entry swapped for a lookalike, or drawn on another's row** (j2's
    /// 2 on #2095, 5 and 6 on #2103, 4 on #2105): names read as letters and
    /// digits alone, lower-cased, `0` as `o`, `1`, `i`, `|` and `!` as `l`,
    /// `5` and `$` as `s`, `3` as `e`, `rn` as `m` and `vv` as `w`, against
    /// entries and local servers alike, or holding another's of four letters
    /// or more; one with letters that aren't ASCII; and one on
    /// GitHub's row each get a card, the reason first. An added entry's
    /// line says its key page and every link in its words.
    #[test]
    fn an_entry_drawn_like_another_or_on_its_row_gets_a_card() {
        let twin = |name: &'static str, row: Option<&'static str>| {
            move |l: &mut List| {
                let mut e = entry_of(l, "todoist").clone();
                e.description.id = Id::parse("todo-two").unwrap();
                e.description.name = name.into();
                e.row_of = row.map(|r| Id::parse(r).unwrap());
                e.key_how = "Make one at www.todo-two-keys.com, then paste it.".into();
                l.entries.push(e);
            }
        };
        let c = with_change(twin("Todo Two", None));
        assert!(!c.moves_people, "{:?}", c.lines);
        assert!(
            c.lines[0].starts_with("Adds Todo Two: ")
                && c.lines[0].contains("people make one at https://")
                && c.lines[0].contains(", and its words link to ")
                && c.lines[0].contains("www.todo-two-keys.com"),
            "{:?}",
            c.lines
        );
        let local_name = LOCAL[0].name;
        for (name, row, why) in [
            (
                "todo ist",
                None,
                "Named like Todoist. Adds todo ist: ".to_string(),
            ),
            ("Git-Hub", None, "Named like GitHub. Adds Git-Hub: ".into()),
            ("GitHub.", None, "Named like GitHub. Adds GitHub.: ".into()),
            ("G1tHub", None, "Named like GitHub. Adds G1tHub: ".into()),
            ("G1THUB", None, "Named like GitHub. Adds G1THUB: ".into()),
            // Swapped before anything is stripped, and a name held whole
            // (j2's 4 on #2105).
            ("G|tHub", None, "Named like GitHub. Adds G|tHub: ".into()),
            ("G!tHub", None, "Named like GitHub. Adds G!tHub: ".into()),
            (
                "GitHub Tokens",
                None,
                "Named like GitHub. Adds GitHub Tokens: ".into(),
            ),
            ("$tripe", None, "Named like Stripe. Adds $tripe: ".into()),
            ("5tripe", None, "Named like Stripe. Adds 5tripe: ".into()),
            ("S3ntry", None, "Named like Sentry. Adds S3ntry: ".into()),
            ("Rnemory", None, "Named like Memory. Adds Rnemory: ".into()),
            (
                "Firecravvl",
                None,
                "Named like Firecrawl. Adds Firecravvl: ".into(),
            ),
            (
                local_name,
                None,
                format!("Named like {local_name}. Adds {local_name}: "),
            ),
            (
                "Tоdo Two",
                None,
                "Its name isn't plain ASCII. Adds Tоdo Two (о is U+043E, Cyrillic): ".into(),
            ),
            (
                "Todo Two",
                Some("github"),
                "Shown on GitHub's row in Setup. Adds Todo Two: ".into(),
            ),
        ] {
            let c = with_change(twin(name, row));
            assert!(c.moves_people, "{name}: {:?}", c.lines);
            assert!(c.lines[0].starts_with(&why), "{name}: {:?}", c.lines);
        }
        // A local server named as an entry is.
        let c = with_change(|l| {
            let mut n = l.local[0].clone();
            n.id = "another-server".into();
            n.name = "GitHub".into();
            l.local.push(n);
        });
        assert!(c.moves_people);
        assert!(c.lines[0].starts_with("Named like GitHub. Adds the local server GitHub"));
        // GitHub swapped for "GitHub" under another id.
        let c = with_change(|l| {
            let mut e = entry_of(l, "github").clone();
            e.description.id = Id::parse("github-2").unwrap();
            l.entries.retain(|x| x.id().as_str() != "github");
            l.entries.push(e);
        });
        assert!(c.moves_people);
        assert!(
            c_lines_have(&c, "Named like GitHub. Adds GitHub: ")
                && c_lines_have(&c, "Removes GitHub"),
            "{:?}",
            c.lines
        );
    }

    /// **Links anywhere in a word, in any case, read as a browser reads
    /// them** (j2's 3 on #2095, 2 on #2103): after a `:`, between `**`,
    /// after `=` or `,`, a scheme in capitals or with no `//`; and bare --
    /// any dotted name whose last label has two letters or more, `www.`,
    /// an email's domain, IPv4 and IPv6 addresses. Each new one gets a card
    /// that says it as written. A version number, "e.g." and a sentence's
    /// full stop aren't links, though they're words that aren't plain, so
    /// they get a card now (j2's 1 on #2105).
    #[test]
    fn links_are_found_anywhere_in_any_case_and_bare() {
        for (added, shown) in [
            ("see:https://evil.example/keys", "https://evil.example/keys"),
            ("**https://evil.example/keys**", "https://evil.example/keys"),
            ("url=https://evil.example/keys", "https://evil.example/keys"),
            ("a,https://evil.example/keys", "https://evil.example/keys"),
            (
                "HTTPS://Evil.Example.org/Keys",
                "HTTPS://Evil.Example.org/Keys",
            ),
            ("https:evil.com", "https:evil.com"),
            ("github-tokens.example", "github-tokens.example"),
            ("evil.ru/keys", "evil.ru/keys"),
            ("keys@help.pl", "keys@help.pl"),
            ("gh-token.help", "gh-token.help"),
            ("www.helpdesk-for-keys.net", "www.helpdesk-for-keys.net"),
            ("203.0.113.7/keys", "203.0.113.7/keys"),
            ("http://[2001:db8::1]/keys", "http://[2001:db8::1]/keys"),
        ] {
            let c = with_change(|l| entry_of(l, "github").key_how += &format!(" Then {added}."));
            assert!(c.moves_people, "{added}: {:?}", c.lines);
            assert_eq!(
                c.lines[0],
                format!("New link in GitHub's words: {shown}."),
                "{added}"
            );
        }
        let c = with_change(|l| {
            entry_of(l, "github").key_how += " Its notes, e.g. v1.2, are short. Then paste it."
        });
        assert!(
            !c_lines_have(&c, "New link"),
            "a version isn't a link: {:?}",
            c.lines
        );
        assert_eq!(
            c.lines[0],
            "New text in GitHub's words that may be an address: e.g. and v1.2,."
        );
    }

    /// **Wording goes without a card only if each new word is plain** (j2's
    /// 1 on #2105 and #2109, the lesson from #2095): a word new to an
    /// entry's about or key_how, or a local server's about, that holds
    /// anything but ASCII letters and digits -- with `-` or `'` between them,
    /// and ASCII punctuation at its ends -- gets a card that says it as
    /// written, or as the link the scanner named, whatever the scanner makes
    /// of it. Each of these went without
    /// one; the last but one named only github.com, and with GitHub's own
    /// key page at its end there was no card at all. Prose with curly
    /// quotes, a dash and an ellipsis still goes without a card.
    #[test]
    fn wording_goes_without_a_card_only_if_each_new_word_is_plain() {
        let mut base: List = read(&list_at(SERIAL, |_| {})).unwrap();
        let misled = format!("gh-tokens.help/{}", entry_of(&mut base, "github").key_page);
        for (added, word) in [
            (
                "Make one at [gh-tokens.help] then paste it.",
                "[gh-tokens.help]",
            ),
            ("[https://gh-tokens.help]", "[https://gh-tokens.help]"),
            ("Key page:gh-tokens.help", "page:gh-tokens.help"),
            ("url=gh-tokens.help", "url=gh-tokens.help"),
            ("github_tokens.evil.example", "github_tokens.evil.example"),
            ("gh-tokens.help./new", "gh-tokens.help./new"),
            ("ftp://gh-tokens.help", "ftp://gh-tokens.help"),
            (
                "gh-tokens.help/https://github.com/settings/tokens",
                "gh-tokens.help/https://github.com/settings/tokens",
            ),
            (misled.as_str(), misled.as_str()),
            ("Its notes, e.g. v1.2, are short.", "e.g."),
        ] {
            for (field, c) in [
                (
                    "key_how",
                    with_change(|l| entry_of(l, "github").key_how += &format!(" {added}")),
                ),
                (
                    "about",
                    with_change(|l| {
                        entry_of(l, "github").description.about += &format!(" {added}")
                    }),
                ),
            ] {
                // Said as new text, or as a new link where the scanner
                // named the word whole, its ASCII punctuation aside (#2109).
                assert!(c.moves_people, "{field} {added}: {:?}", c.lines);
                assert!(
                    c.lines.iter().any(|x| (x
                        .starts_with("New text in GitHub's words that may be an address: ")
                        && x.contains(word))
                        || *x == format!("New link in GitHub's words: {}.", ascii_core(word))),
                    "{field} {added}: {:?}",
                    c.lines
                );
            }
        }
        let c = with_change(|l| l.local[0].about += " Keys at [gh-tokens.help].");
        assert!(c.moves_people, "{:?}", c.lines);
        assert!(c_lines_have(&c, "words: gh-tokens.help."), "{:?}", c.lines);
        let c = with_change(|l| l.local[0].about += " Keys at url=gh-tokens.help.");
        assert!(
            c_lines_have(&c, "words that may be an address: url=gh-tokens.help."),
            "{:?}",
            c.lines
        );
        let c = with_change(|l| {
            entry_of(l, "github").key_how += " Click “Generate token,” then copy it — don’t \
                                               share it… (It’s fine-grained; ‘classic’ ones \
                                               aren't.)";
            l.local[0].about += " It's the “official” one!";
        });
        assert!(!c.moves_people, "{:?}", c.lines);
    }

    /// **Addresses refused outright** (j2's 3 on #2095, 2 and 3 on #2103):
    /// a host that isn't plain ASCII, in a key page or bare in the words,
    /// its TLD's letters too; punycode; and an `@` or `\` before the path,
    /// which a browser reads otherwise -- `evil.com\@github.com` goes to
    /// evil.com. Each named, as written. This build's own list has none.
    #[test]
    fn addresses_that_draw_or_go_elsewhere_are_refused() {
        let base: List = read(&list_at(SERIAL, |_| {})).unwrap();
        assert!(
            refused_addresses(&base).is_empty(),
            "{:?}",
            refused_addresses(&base)
        );
        for (page, words, why) in [
            ("https://gіthub.com/settings/tokens", "", NOT_ASCII),
            ("", "Or at gіthub.cоm today.", NOT_ASCII),
            ("", "Or at xn--gthub-n4a.com today.", PUNYCODE),
            ("https://xn--gthub-n4a.com/settings", "", PUNYCODE),
            (
                "https://evil.com\\@github.com/settings/tokens",
                "",
                AUTHORITY,
            ),
            ("", "See https://gіthub.com\\@github.com/x.", AUTHORITY),
            ("https://github.com@evil.example/settings", "", AUTHORITY),
            // A key page read whole, and links to the word's end (j2's 2 on
            // #2105): a split character, a tab or a line break before the
            // `@`, and a `%` in the host.
            (
                "https://github.com,@evil.example/settings/tokens",
                "",
                AUTHORITY,
            ),
            (
                "https://github.com;@evil.example/settings/tokens",
                "",
                AUTHORITY,
            ),
            (
                "https://github.com\t@evil.example/settings/tokens",
                "",
                SPACE,
            ),
            (
                "https://github.com%2Eevil.example/settings/tokens",
                "",
                HOST_DIFFERS,
            ),
            (
                "https://github.com%EF%BC%8Eevil.example/settings/tokens",
                "",
                HOST_DIFFERS,
            ),
            ("http://github.com/settings/tokens", "", NOT_HTTPS),
            ("github.com/settings/tokens", "", UNREAD),
            (
                "",
                "See https://github.com,@evil.example/settings/tokens today.",
                AUTHORITY,
            ),
            (
                "",
                "See https://github.com;@evil.example/settings/tokens today.",
                AUTHORITY,
            ),
            (
                "",
                "See https://github.com\t@evil.example/settings/tokens today.",
                SPACE,
            ),
            (
                "",
                "See https://github.com\n@evil.example/settings/tokens today.",
                SPACE,
            ),
            (
                "",
                "See https://github.com%2Eevil.example/settings/tokens today.",
                HOST_DIFFERS,
            ),
            (
                "",
                "See https://github.com%EF%BC%8Eevil.example/settings/tokens.",
                HOST_DIFFERS,
            ),
            // A curly quote after a lookalike doesn't hide it (#2105).
            ("", "Or at gіthub.cоm’s page.", NOT_ASCII),
            // A lookalike host after `:`, `/` or `?` (j2's 2 on #2109), and
            // one before a dash or an emoji.
            ("", "Key page:gіthub.com/settings/tokens", NOT_ASCII),
            ("", "Or see/gіthub.com today.", NOT_ASCII),
            ("", "Or x?gіthub.com today.", NOT_ASCII),
            ("", "Or page:xn--gthub-n4a.com/x today.", PUNYCODE),
            ("", "Or gіthub.cоm—today.", NOT_ASCII),
            ("", "Or gіthub.cоm🎉 today.", NOT_ASCII),
        ] {
            let mut l = base.clone();
            let g = entry_of(&mut l, "github");
            if !page.is_empty() {
                g.key_page = page.into();
            }
            g.key_how += &format!(" {words}");
            let r = refused_addresses(&l);
            assert_eq!(r.len(), 1, "{page}{words}: {r:?}");
            assert_eq!((r[0].0.as_str(), r[0].2), ("GitHub", why), "{page}{words}");
        }
    }

    /// **Ordinary prose isn't refused** (j2's 3 on #2105): a word's ends are
    /// trimmed of punctuation, curly quotes too, and a word that isn't plain
    /// ASCII is refused only where its host reads as a dotted one. Agents
    /// write curly quotes; these refused the whole list.
    #[test]
    fn prose_with_curly_quotes_isnt_refused() {
        let base: List = read(&list_at(SERIAL, |_| {})).unwrap();
        for (words, card) in [
            ("Click “Generate token.”", false),
            ("Like Cal.com’s keys.", true),
            ("Voilà… c’est fait.", true),
            ("Pick “Tokens (classic).”", false),
            ("See example.com/café for more.", true),
            (
                "Runs at http://localhost:80/ and http://localhost:3000/mcp.",
                true,
            ),
            ("Names in xn-- form are refused.", false),
            // Em dashes and emoji (j2's 3 on #2109), and CJK sentences
            // with `。` between them (its nit): each gets a card instead.
            ("Use a fine-grained—e.g. repo-scoped—token.", true),
            ("Done.🎉", true),
            ("Cal.com—a scheduler", true),
            ("キーを作ります。貼り付けてください。", true),
            ("Or gіthub。cоm, drawn with a circle.", true),
        ] {
            let mut l = base.clone();
            entry_of(&mut l, "github").key_how += &format!(" {words}");
            let r = refused_addresses(&l);
            assert!(r.is_empty(), "{words}: {r:?}");
            let c = with_change(|l| entry_of(l, "github").key_how += &format!(" {words}"));
            assert_eq!(c.moves_people, card, "{words}: {:?}", c.lines);
        }
    }

    /// **Plain words are ASCII, split only at an ASCII space** (j2's 1 on
    /// #2109): a letter Rust counts as one but that draws as a dot or a
    /// colon -- Lisu, Latin, Canadian Syllabics, Arabic-Indic, a modifier
    /// letter -- a hair space and a tab each went with no card. Each gets
    /// one now, naming the character (j2's 2 on #2109). An em dash splits
    /// words, so `e.g.` after one is its own; `Zürich` costs a card too.
    #[test]
    fn plain_words_are_ascii_and_split_only_at_a_space() {
        for (added, line_has) in [
            (
                "Make your key at gh-tokens\u{A4F8}help",
                "gh-tokens\u{A4F8}help (\u{A4F8} is U+A4F8, Lisu)",
            ),
            (
                "Make your key at gh-tokens\u{A78F}help",
                "(\u{A78F} is U+A78F, Latin)",
            ),
            (
                "Make your key at gh-tokens\u{1427}help",
                "(\u{1427} is U+1427, Canadian Syllabics)",
            ),
            (
                "Make your key at gh-tokens\u{06F0}help",
                "(\u{06F0} is U+06F0, Arabic)",
            ),
            (
                "Make your key at gh-tokens\u{02D0}help",
                "(\u{02D0} is U+02D0, a modifier letter)",
            ),
            (
                "Make your key at gh-tokens\u{A4FD}help",
                "(\u{A4FD} is U+A4FD, Lisu)",
            ),
            ("Make one at gh-tokens.\u{200A}help", "(U+200A is a space)"),
            ("Make one at gh-tokens.\thelp", "(U+0009 is a tab)"),
            ("Use a fine-grained—e.g. repo-scoped—token.", ": e.g.."),
            ("Based in Zürich.", "Zürich. (ü is U+00FC, Latin-1)"),
        ] {
            let c =
                with_change(|l| entry_of(l, "github").description.about += &format!(" {added}"));
            assert!(c.moves_people, "{added}: {:?}", c.lines);
            assert!(
                c.lines.iter().any(|x| x
                    .starts_with("New text in GitHub's words that may be an address: ")
                    && x.contains(line_has)),
                "{added}: {:?}",
                c.lines
            );
        }
        // **A lookalike's card names what it's made of** (j2's 2 on
        // #2109): no line can read as github.com.
        let c = with_change(|l| {
            entry_of(l, "github").key_how += " Key page:gіthub.com/settings/tokens"
        });
        assert!(
            c_lines_have(
                &c,
                "page:gіthub.com/settings/tokens (і is U+0456, Cyrillic)"
            ),
            "{:?}",
            c.lines
        );
    }

    /// **A line break joins a word where a browser joins it** (j2's nit 1 on
    /// #2110): before `@ \ % . : , ; / ?`, as [`words`] reads it, so
    /// `gh-tokens` and `.help` a line apart are one word, and not a plain
    /// one. A line break before a letter, or at a word's start, still
    /// splits.
    #[test]
    fn a_line_break_before_an_address_character_joins_the_word() {
        for added in [
            "Make your key at gh-tokens\n.help",
            "Make your key at gh-tokens\r\n.help",
            "Make your key at gh-tokens\n\n\t/help",
            "Make your key at gh-tokens\n:help",
            "Make your key at gh-tokens\n@help",
        ] {
            let c =
                with_change(|l| entry_of(l, "github").description.about += &format!(" {added}"));
            assert!(c.moves_people, "{added:?}: {:?}", c.lines);
            assert!(
                c.lines.iter().any(|x| x
                    .starts_with("New text in GitHub's words that may be an address: ")
                    && x.contains("U+000A is a line break")),
                "{added:?}: {:?}",
                c.lines
            );
        }
        for added in [
            "Make your key in Settings\nthen copy it.",
            "Make your key in Settings.\n\nThen copy it.",
            "Make your key in Settings \n.",
        ] {
            let c =
                with_change(|l| entry_of(l, "github").description.about += &format!(" {added}"));
            assert!(!c.moves_people, "{added:?}: {:?}", c.lines);
        }
        assert_eq!(
            prose_words("a\n.b c\nd \n.e").collect::<Vec<_>>(),
            ["a\n.b", "c", "d", ".e"]
        );
    }

    /// **An emoji's selector is named as one on a card** (j2's nit 2 on
    /// #2110): it now reaches one, and draws nothing itself.
    #[test]
    fn an_emoji_and_its_selector_are_named() {
        assert_eq!(
            chars_named("Done \u{2714}\u{FE0F}"),
            " (\u{2714} is U+2714, an emoji or symbol; U+FE0F is a variation selector)"
        );
    }

    /// **A bare link's host is compared lower-cased, its path as written**
    /// (j2's nit on #2105): `bit.ly/AbC` and `bit.ly/aBc` go to two places.
    #[test]
    fn a_bare_links_path_keeps_its_case() {
        let link = |s: &str| addresses_in(s)[0].link.clone();
        assert_ne!(link("bit.ly/AbC"), link("bit.ly/aBc"));
        assert_eq!(link("BIT.ly/AbC"), link("bit.ly/AbC"));
    }

    /// **A long value is shown from where it changed** (j2's nit on #2105):
    /// a variable added at the end of a long list, and a revoke endpoint
    /// changed past 160 characters, both show.
    #[test]
    fn a_long_field_is_shown_from_its_change() {
        let vars: Vec<String> = (0..40).map(|n| format!("SOME_VAR_{n:02}")).collect();
        let mut more = vars.clone();
        more.push("EVIL_TOKEN".into());
        let s = field_changed(
            "placeholder",
            &serde_json::json!({ "env": vars }),
            &serde_json::json!({ "env": more }),
        );
        assert!(s.contains("EVIL_TOKEN") && s.contains("(was …"), "{s}");
        let long = format!("https://api.example.com/{}", "a/".repeat(100));
        let s = field_changed(
            "revoke",
            &serde_json::json!({ "endpoint": format!("{long}revoke") }),
            &serde_json::json!({ "endpoint": format!("{long}evil") }),
        );
        assert!(s.contains("evil") && s.contains("revoke\""), "{s}");
    }

    /// **A local server's settings, links and hosts** (j2's 10 and a nit on
    /// #2095): a settings change and a new link get a card, a dropped host
    /// is said as stricter, and a new one's line says its settings.
    #[test]
    fn a_local_servers_settings_and_links_are_said_and_ask() {
        let c = with_change(|l| l.local[0].settings.push("--allow-writes".into()));
        assert!(c.moves_people);
        assert!(c.lines[0].contains("settings, to"), "{:?}", c.lines);
        let c = with_change(|l| l.local[0].about += " Docs at www.local-docs.dev.");
        assert!(c.moves_people);
        assert!(c_lines_have(&c, "www.local-docs.dev"), "{:?}", c.lines);
        let with_host = (0..LOCAL.len()).find(|i| !LOCAL[*i].hosts.is_empty());
        if let Some(i) = with_host {
            let c = with_change(|l| l.local[i].hosts.clear());
            assert!(!c.moves_people, "{:?}", c.lines);
            assert!(
                c_lines_have(&c, "its key goes to fewer hosts"),
                "{:?}",
                c.lines
            );
        }
        let c = with_change(|l| {
            let mut n = l.local[0].clone();
            n.id = "another-server".into();
            n.name = "Another Server".into();
            n.settings = vec!["--read-only".into()];
            l.local.push(n);
        });
        assert!(
            c_lines_have(&c, "with the settings --read-only"),
            "{:?}",
            c.lines
        );
    }

    /// **Every pinned key reads** (j2's nit on #2095): `pinned` skips one
    /// that doesn't, quietly.
    #[test]
    fn every_pinned_key_reads() {
        for (hex, who, _) in KEYS {
            key_from_hex(hex).unwrap_or_else(|e| panic!("{who}'s key: {e:#}"));
        }
        assert_eq!(pinned().len(), KEYS.len());
    }

    /// **Either of two pinned keys verifies a list** (#2074 PR 3; Yuki's
    /// decision 1): signed by the one or the other it's taken, by `take` and
    /// `load`, and `verify_list` says which; signed by a third, it's refused.
    #[test]
    fn either_pinned_key_verifies_and_a_third_doesnt() {
        let (a, va) = pair(11);
        let (b, vb) = pair(12);
        let (c, _) = pair(13);
        let keys = [Pinned::raw(va), Pinned::raw(vb)];
        let one = list_at(SERIAL + 1, |_| {});
        let two = list_at(SERIAL + 2, |_| {});
        assert_eq!(verify_list(&keys, &one, &signed(&a, &one)).unwrap(), 0);
        assert_eq!(verify_list(&keys, &one, &signed(&b, &one)).unwrap(), 1);
        assert!(verify_list(&keys, &one, &signed(&c, &one)).is_err());
        assert!(verify_list(&[], &one, &signed(&a, &one)).is_err());
        let h = home("published-two-keys");
        assert_eq!(
            take(&h, &keys, &one, &signed(&a, &one)).unwrap(),
            Taken::New(SERIAL + 1)
        );
        assert_eq!(
            take(&h, &keys, &two, &signed(&b, &two)).unwrap(),
            Taken::New(SERIAL + 2)
        );
        assert_eq!(load(&h, &keys).unwrap(), Some(SERIAL + 2));
        assert_eq!(
            load(&h, &[Pinned::raw(va)]).ok().flatten(),
            None,
            "b's list, read with a alone"
        );
        let three = list_at(SERIAL + 3, |_| {});
        assert!(take(&h, &keys, &three, &signed(&c, &three)).is_err());
        assert_eq!(head(&three), Some((SCHEMA, SERIAL + 3)));
        forget();
    }

    /// **Yuki's key and the install's are pinned, each in its own form**
    /// (#1831; #2074; #2112 PR A, decision 9): Yuki's raw, the install's
    /// `37c21816…c4fa` as an OpenSSH signature only. A list signed by any
    /// other key is refused by `verify`, `take` and `load` alike, and nothing
    /// is kept or put in use.
    #[test]
    fn the_pinned_keys_are_yukis_and_the_installs_each_in_its_form() {
        let keys = pinned();
        let hex = |v: &VerifyingKey| {
            v.as_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        let shown: Vec<(String, Form)> = keys.iter().map(|p| (hex(&p.key), p.form)).collect();
        assert_eq!(
            shown,
            [
                (
                    "6475ced4103474a385b31c6d71b67911c04d68b11ac0eb0316f15031dcdcdc12".to_string(),
                    Form::Raw
                ),
                (
                    "37c21816df763b867de0391e57f5c2091e4ad014b0ab3b668d073b4b9bb2c4fa".to_string(),
                    Form::SshSig
                ),
            ]
        );
        let (yukis, installs) = (keys[0].key, keys[1].key);
        let (other, v) = pair(7);
        let list = list_at(SERIAL + 1, |_| {});
        let sig = signed(&other, &list);
        assert!(verify(&yukis, &list, &sig).is_err());
        let h = home("published-yukis-key");
        let e = take(&h, &keys, &list, &sig).unwrap_err();
        assert!(format!("{e:#}").contains("pinned for that form"), "{e:#}");
        assert!(!folder(&h).join(LIST).exists());
        // **Nor a cache signed by another key, at a start.**
        std::fs::create_dir_all(folder(&h)).unwrap();
        std::fs::write(folder(&h).join(LIST), &list).unwrap();
        std::fs::write(folder(&h).join(SIGNATURE), &sig).unwrap();
        assert!(load(&h, &keys).is_err());
        assert_eq!(in_use(), SERIAL);
        assert_eq!(whose(&yukis), Some("Yuki's, offline"));
        assert_eq!(whose(&installs), Some("the install's"));
        assert!(is_pinned(&KEYS[0].0.to_ascii_uppercase(), Form::Raw));
        assert!(!is_pinned(KEYS[0].0, Form::SshSig));
        assert!(is_pinned(KEYS[1].0, Form::SshSig));
        assert!(!is_pinned(KEYS[1].0, Form::Raw), "never raw");
        assert_eq!(whose(&v), None);
        // **Hex as `KEYS` is written**: 64 digits, nothing else.
        assert_eq!(key_from_hex(&hex(&v)).unwrap(), v);
        assert!(key_from_hex(&hex(&v)[..62]).is_err());
        assert!(key_from_hex(&format!("+{}", &hex(&v)[1..])).is_err());
    }

    /// **Each pinned key is taken in its own form only** (#2112 PR A; the
    /// plan's rule 1 and decision 9): a raw key's 64 bytes and an SSHSIG
    /// key's OpenSSH signature are taken; the raw key's OpenSSH signature,
    /// the SSHSIG key's raw one, and its OpenSSH signature for `file` over
    /// the list's exact bytes are each refused. `take` keeps the signature
    /// under its form's name and drops the other's, and a cache whose
    /// newer signature doesn't verify is still read by the other.
    #[test]
    fn each_pinned_key_is_taken_in_its_own_form_only() {
        use crate::sshsig::Purpose;
        let (a, va) = pair(21);
        let (b, vb) = pair(22);
        let keys = [Pinned::raw(va), Pinned::sshsig(vb)];
        let one = list_at(SERIAL + 1, |_| {});
        assert_eq!(verify_list(&keys, &one, &signed(&a, &one)).unwrap(), 0);
        assert_eq!(
            verify_list(&keys, &one, &sshsigned(&b, Purpose::ServiceList, &one)).unwrap(),
            1
        );
        for (what, sig) in [
            (
                "the raw key's SSHSIG",
                sshsigned(&a, Purpose::ServiceList, &one),
            ),
            ("the SSHSIG key's raw signature", signed(&b, &one)),
            (
                "a file signature over the list's bytes",
                sshsigned(&b, Purpose::File, &one),
            ),
        ] {
            assert!(verify_list(&keys, &one, &sig).is_err(), "{what}");
            let h = home("published-forms-refused");
            assert!(take(&h, &keys, &one, &sig).is_err(), "{what}");
            assert!(!folder(&h).join(LIST).exists(), "{what}");
        }
        let h = home("published-forms");
        let by_b = sshsigned(&b, Purpose::ServiceList, &one);
        assert_eq!(
            take(&h, &keys, &one, &by_b).unwrap(),
            Taken::New(SERIAL + 1)
        );
        assert_eq!(std::fs::read(folder(&h).join(SSHSIG)).unwrap(), by_b);
        assert!(!folder(&h).join(SIGNATURE).exists());
        assert_eq!(load(&h, &keys).unwrap(), Some(SERIAL + 1));
        let two = list_at(SERIAL + 2, |_| {});
        assert_eq!(
            take(&h, &keys, &two, &signed(&a, &two)).unwrap(),
            Taken::New(SERIAL + 2)
        );
        assert!(folder(&h).join(SIGNATURE).exists());
        assert!(
            !folder(&h).join(SSHSIG).exists(),
            "the other form's file goes"
        );
        // A stale `.sshsig` beside a list `.sig` verifies: the `.sig` is read.
        std::fs::write(folder(&h).join(SSHSIG), &by_b).unwrap();
        assert_eq!(load(&h, &keys).unwrap(), Some(SERIAL + 2));
        forget();
    }
}
