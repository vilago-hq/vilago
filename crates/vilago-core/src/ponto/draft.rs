//! **A connection an agent drafts** (the design's "Where a description comes
//! from", 2, and step 6): the person says "connect to Acme", the agent reads
//! Acme's docs and proposes what it found, and the harness puts it to the
//! person in its own words before any key is pasted.
//!
//! **A draft is the agent's word, and its hosts are the whole wall** (D2). So
//! the harness, not the draft:
//! - **writes the description** ([`Draft::describe`]): a web API with a
//!   pasted key, `origin: drafted`, terms not checked, and the person's rule.
//!   A draft has no field for a reads list or a GraphQL path, which would let
//!   a change pass as a read, and [`Description::check`] refuses them, and
//!   "read and change freely", on any draft;
//! - **takes no safety field that loosens it** (#1808's design rule, as
//!   j2 reworded it on #1818): what an agent suggests takes effect only
//!   where it makes the connection stricter. So its routes that always ask
//!   and the reads that count as changes are in its description, checked
//!   as routes -- a `GET` its docs say hands over a secret then asks, or is
//!   refused read only -- and nothing it says lets a change pass as a read
//!   or offers "read and change freely";
//! - **fills one of vilago's own kinds** ([`DraftKind`]), never one the
//!   agent invents: a key, or a local server;
//! - **flags each host outside the service's site** ([`Draft::flagged`]), and
//!   its revoke page ([`Draft::revoke_flagged`]): the registrable domain of
//!   the page where the person makes the key, by the public suffix list, so
//!   `evil.github.io` isn't `acme.github.io`'s site. A host that is a public
//!   suffix itself is many sites, and refused;
//! - **refuses a service the catalog has**, whose entry is the one with its
//!   terms checked and its routes that always ask marked, and any variable
//!   an entry claims (j9's Q6: a drafted `GH_TOKEN` would take GitHub's
//!   variables, and the install's token, from that person's agents);
//! - **keeps it as a [`Pending`] draft that never changes**: a draft again is
//!   a new one under a new id, so the id the person's paste seals is the
//!   draft they looked at.
//!
//! **A draft never changes a linked connection** (step 6's Q5). Only the
//! person's own Change rules, Replace key and Disconnect do, so nothing a
//! draft says reaches a key without the person asking again.
//!
//! **On disk,** beside [`super::FOLDER`] in the person's capabilities config:
//! `ponto-drafts/<id>.json`, 0600, at most [`DRAFTS_MAX`], each dropped
//! after [`LIFE`].

use super::{
    catalog, clashes, form, https_host, load, plain_text, private_dir, Description, Engine, Host,
    Id, Kind, Loaded, Origin, Placeholder, Placement, Revoke, Rule, Shape, Terms, TestRequest,
};
use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// The folder of drafts in a person's capabilities config.
pub const FOLDER: &str = "ponto-drafts";
/// **The most drafts waiting for one person**, so a tricked agent can't
/// fill Setup with them.
pub const DRAFTS_MAX: usize = 8;
/// **How long a draft waits**: a week, then it's dropped unlooked-at.
pub const LIFE: u64 = 7 * 24 * 60 * 60;
/// **The most of a draft kept, and read from disk.** A draft over it is
/// refused before it's written, so every one on disk is counted, shown and
/// dropped in its time (j2's B1 on #1395).
const DRAFT_MAX: u64 = 64 * 1024;
/// **The most hosts a draft names** (j9 on step 6's plan): each is a line
/// the person reads before they approve it.
pub const HOSTS_MAX: usize = 8;

/// **What an agent drafts**, as its tool sends it. Every field is the
/// agent's word: [`Draft::describe`] is the gate.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Draft {
    /// As the person reads it: "Acme".
    pub name: String,
    /// What agents could do with it, in plain words.
    pub about: String,
    /// **Where the person makes a key**, an `https://` page on the service's
    /// own site. Its registrable domain is the service's ([`Self::domain`]).
    pub key_page: String,
    /// What to pick there, in plain words.
    pub key_how: String,
    /// Host names the key may go to: `api.acme.com`.
    pub hosts: Vec<String>,
    pub placement: Option<Placement>,
    /// The variables agents find the placeholder in.
    pub env: Vec<String>,
    /// A `GET` that only works with the key: `/v1/me`.
    pub test_path: Option<String>,
    /// Routes that change though their method says read: `GET /logout`.
    pub changes: Vec<String>,
    /// Routes that always ask, whatever the person's rule.
    pub always_ask: Vec<String>,
    /// Where the person revokes the key by hand, `https://`.
    pub revoke_page: Option<String>,
    /// **A local MCP server's name in the MCP registry** (step 10c3), such
    /// as `io.github.example/demo`. Its draft names no key page, variables
    /// or routes: Setup looks it up there, so its package, version and
    /// program are the registry's, as the harness reads them
    /// ([`Self::check_local`]).
    pub mcp_server: Option<String>,
    /// **Its settings** (step 10c3), each `NAME=value`, from its docs: the
    /// agent's word, which Setup's form shows for its person to change.
    pub settings: Vec<String>,
    /// **Which of vilago's kinds it fills** (#1808): left out, a local
    /// server's with an `mcp_server`, and a key's without ([`Self::kind_now`]).
    pub kind: Option<DraftKind>,
    /// **The numbered steps to get a key** (#1808), in plain words: at most
    /// [`STEPS_MAX`], each at most [`STEP_MAX`] characters. Setup finds the
    /// links in them and shows each one's host ([`Pending::steps`]).
    pub steps: Vec<String>,
}

/// The most settings a local server's draft gives.
pub const SETTINGS_MAX: usize = 40;
/// **The most steps to a key** (#1808): each is a line the person follows.
pub const STEPS_MAX: usize = 10;
/// The longest step, in characters.
pub const STEP_MAX: usize = 300;

/// **Which of vilago's kinds a draft fills** (#1808's design rule): Setup
/// has one page for each kind, filled from its fields, and an agent picks
/// one of these, never one of its own. A service that fits none can't be
/// connected from a draft: a new kind is a builder's work.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftKind {
    /// **A key in a header, a query or Basic**, for a web API.
    Key,
    /// **A local MCP server**, by its name in the MCP registry.
    Local,
}

impl DraftKind {
    /// Its name in Setup's facts, which picks the card's template.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Local => "local",
        }
    }
}

/// **The pasted link a draft was worked out from** (#1808): Setup's job
/// was given it, and the card says so, with anything off its site flagged.
/// **Or a search's result its agent read first** (#1829; j2 on #1849):
/// `search` says the site is the agent's pick from a web search, not the
/// person's, so the card asks them to check it's the service's own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// As the person pasted it, or the result's page as given, `https://`
    /// only.
    pub link: String,
    /// Its registrable domain, by the public suffix list.
    pub site: String,
    /// **An agent's pick from a web search** (#1829), not a link the person
    /// pasted.
    #[serde(default)]
    pub search: bool,
}

impl Source {
    /// **The link's site**, or why it has none: not `https://`, or a public
    /// suffix, which is many sites.
    pub fn of(link: &str) -> Result<Source> {
        let link = link.trim();
        let host = https_host(link).context("the link")?;
        let site = registrable(&host)
            .with_context(|| format!("{host} is a public suffix, which is many sites, not one"))?;
        Ok(Source {
            link: link.to_string(),
            site,
            search: false,
        })
    }

    /// **A search's result its agent read** (#1829): as [`of`](Self::of),
    /// marked as the agent's pick.
    pub fn of_result(page: &str) -> Result<Source> {
        Ok(Source {
            search: true,
            ..Self::of(page)?
        })
    }
}

/// **A step to a key, as Setup shows it** (#1808): its plain text, and
/// each `https://` link in it with its host, flagged when it's off the
/// service's site.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Step {
    pub text: String,
    pub links: Vec<StepLink>,
}

/// One link in a [`Step`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StepLink {
    pub url: String,
    pub host: Host,
    pub flagged: bool,
}

/// **The steps `texts` make**, each `https://` link in them found, and
/// flagged when it's off `site`, or off `link_site` where there's one. A
/// link with no site of its own is flagged too.
pub fn steps_of(texts: &[String], site: Option<&str>, link_site: Option<&str>) -> Vec<Step> {
    texts
        .iter()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .map(|t| Step {
            text: t.to_string(),
            links: links_in(t)
                .into_iter()
                .map(|(url, host)| {
                    let at = registrable(&host);
                    let flagged = at.is_none()
                        || at.as_deref() != site
                        || link_site.is_some_and(|l| at.as_deref() != Some(l));
                    StepLink { url, host, flagged }
                })
                .collect(),
        })
        .collect()
}

/// **The `https://` links in `text`**, each with its host, in order: a
/// word from `https://` on, less the punctuation that ends a sentence or a
/// bracket around it.
fn links_in(text: &str) -> Vec<(String, Host)> {
    let mut found = Vec::new();
    for word in text.split_whitespace() {
        let Some(at) = word.find("https://") else {
            continue;
        };
        let url = word[at..].trim_end_matches(|c: char| ".,;:!?)]}>\"'”’".contains(c));
        if let Ok(h) = https_host(url) {
            found.push((url.to_string(), h));
        }
    }
    found
}

impl Draft {
    /// **The draft as it's kept**: every word trimmed, as [`Self::describe`]
    /// reads it, so whitespace an agent was given can't make a kept draft
    /// any bigger than what the person is shown (j2's B1 on #1395).
    pub fn trimmed(&self) -> Draft {
        let t = |s: &String| s.trim().to_string();
        let each = |v: &Vec<String>| v.iter().map(|s| s.trim().to_string()).collect();
        Draft {
            name: t(&self.name),
            about: t(&self.about),
            key_page: t(&self.key_page),
            key_how: t(&self.key_how),
            hosts: each(&self.hosts),
            placement: self.placement.clone(),
            env: each(&self.env),
            test_path: self.test_path.as_ref().map(t),
            changes: each(&self.changes),
            always_ask: each(&self.always_ask),
            revoke_page: self.revoke_page.as_ref().map(t),
            mcp_server: self.mcp_server.as_ref().map(t),
            settings: each(&self.settings),
            kind: self.kind,
            steps: each(&self.steps),
        }
    }

    /// **The kind it fills** (#1808), or why it fills none: one it names
    /// has to be the one its fields are.
    pub fn kind_now(&self) -> Result<DraftKind> {
        match (self.kind, self.mcp_server.is_some()) {
            (None | Some(DraftKind::Local), true) => Ok(DraftKind::Local),
            (None | Some(DraftKind::Key), false) => Ok(DraftKind::Key),
            (Some(DraftKind::Local), false) => {
                bail!("a local server's draft names its server in the MCP registry, as mcp_server")
            }
            (Some(DraftKind::Key), true) => {
                bail!("a key's draft names no mcp_server, which is a local server's")
            }
        }
    }

    /// **A local MCP server's draft, checked** (step 10c3): its name and
    /// words; its server's name in the MCP registry; its hosts, each one
    /// site, at most [`HOSTS_MAX`]; and its settings, each `NAME=value` with
    /// no space in its value, at most [`SETTINGS_MAX`]. It names no key
    /// page, variables or routes, which are a web API's: what it installs is
    /// the registry's, and the person checks it in Setup's form.
    pub fn check_local(&self) -> Result<()> {
        let server = self
            .mcp_server
            .as_deref()
            .context("it isn't a local MCP server's draft")?;
        self.kind_now()?;
        plain_text("its name", &self.name, 80)?;
        if !self.about.is_empty() {
            plain_text("what it's for", &self.about, 1000)?;
        }
        let named = !server.is_empty()
            && server.len() <= 200
            && server.contains('/')
            && server.bytes().all(|b| b.is_ascii_graphic());
        if !named {
            bail!("{server:?} isn't a server's name in the MCP registry, such as io.github.owner/server");
        }
        let web = !self.key_page.is_empty()
            || !self.key_how.is_empty()
            || self.placement.is_some()
            || !self.env.is_empty()
            || self.test_path.is_some()
            || !self.changes.is_empty()
            || !self.always_ask.is_empty()
            || self.revoke_page.is_some()
            || !self.steps.is_empty();
        if web {
            bail!(
                "a local MCP server's draft names its entry in the MCP registry, its hosts and \
                 its settings, not a key page, variables or routes"
            );
        }
        if self.hosts.len() > HOSTS_MAX {
            bail!("a draft names at most {HOSTS_MAX} hosts: each is a line your person reads");
        }
        for h in &self.hosts {
            let h = Host::parse(h.trim())?;
            if registrable(&h).is_none() {
                bail!("{h} is a public suffix, which is many sites, not one: name the service's own host");
            }
        }
        if self.settings.len() > SETTINGS_MAX {
            bail!("a draft gives at most {SETTINGS_MAX} settings");
        }
        for s in &self.settings {
            let one = s.split_once('=').is_some_and(|(k, v)| {
                !k.is_empty()
                    && k.len() <= 100
                    && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    && !v.is_empty()
                    && v.len() <= 300
                    && v.bytes().all(|b| b.is_ascii_graphic())
                    // **Where the key goes is the registry's word** (j2's F1
                    // on #1501): never `{key}` in an agent's setting.
                    && !v.contains('{')
            });
            if !one {
                bail!("{s:?} isn't a setting: NAME=value, with no space or {{ in its value");
            }
        }
        Ok(())
    }

    /// **The description this draft makes**, as connection `id` with the
    /// person's rule and groups switch, or what's wrong with it.
    pub fn describe(&self, id: Id, rule: Rule, groups: bool) -> Result<Description> {
        // **A local server's draft makes no description of its own** (step
        // 10c3): Setup looks it up in the MCP registry, and its person
        // connects it from the program form, as theirs.
        if self.mcp_server.is_some() {
            bail!(
                "{} is a local MCP server: Setup looks it up in the MCP registry, and its \
                 person connects it from its form",
                self.name.trim()
            );
        }
        self.kind_now()?;
        self.domain()?;
        // **Its steps, or a line on what to pick** (#1808): a draft made in
        // chat may give the line alone, as before.
        if self.steps.is_empty() || !self.key_how.trim().is_empty() {
            plain_text("what to pick on its key page", &self.key_how, 1000)?;
        }
        if self.steps.len() > STEPS_MAX {
            bail!("a draft gives at most {STEPS_MAX} steps to a key: each is a line your person follows");
        }
        for s in &self.steps {
            plain_text("a step to a key", s, STEP_MAX)?;
        }
        if self.hosts.len() > HOSTS_MAX {
            bail!("a draft names at most {HOSTS_MAX} hosts: each is a line your person reads");
        }
        let hosts = self
            .hosts
            .iter()
            .map(|h| Host::parse(h.trim()))
            .collect::<Result<Vec<_>>>()?;
        if let Some(h) = hosts.iter().find(|h| registrable(h).is_none()) {
            bail!(
                "{h} is a public suffix, which is many sites, not one: name the service's own host"
            );
        }
        let placement = self
            .placement
            .clone()
            .context("the draft doesn't say where the key goes")?;
        let revoke = self
            .revoke_page
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| {
                let h = https_host(p).context("its page for revoking a key")?;
                if registrable(&h).is_none() {
                    bail!("its page for revoking a key is on {h}, which is a public suffix and not one site");
                }
                Ok(Revoke::Page(p.to_string()))
            })
            .transpose()?;
        let d = Description {
            id,
            name: self.name.trim().to_string(),
            about: self.about.trim().to_string(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts,
            private_host: None,
            placement,
            also: vec![],
            placeholder: Placeholder {
                env: self.env.iter().map(|e| e.trim().to_string()).collect(),
                shape: Shape::Plain,
            },
            test: self.test_path.as_ref().map(|p| TestRequest {
                host: None,
                path: p.trim().to_string(),
                query: None,
                name_at: None,
            }),
            rule,
            // **Its lists that only make it stricter** (step 6; j2 on
            // #1818): a route that always asks, and a read that is a change.
            always_ask: self
                .always_ask
                .iter()
                .map(|r| r.trim().to_string())
                .collect(),
            reads: vec![],
            changes: self.changes.iter().map(|r| r.trim().to_string()).collect(),
            graphql: None,
            groups,
            revoke,
            terms: Terms::NotChecked,
            origin: Origin::Drafted,
            asks: Default::default(),
        };
        d.check()?;
        self.not_in_catalog(&d)?;
        Ok(d)
    }

    /// **The service's site**: the registrable domain of its key page, by the
    /// public suffix list. The page the person makes a key on is the one
    /// address in a draft they visit themselves, so it's the service's.
    pub fn domain(&self) -> Result<String> {
        let host = https_host(self.key_page.trim()).context("its key page")?;
        registrable(&host).with_context(|| {
            format!("its key page is on {host}, which is a public suffix and not one site")
        })
    }

    /// **Its hosts outside [`Self::domain`]**, which Setup flags as the
    /// agent's choice (D2), in the draft's order. Every host, when the key
    /// page names no site; none that isn't a host.
    pub fn flagged(&self) -> Vec<Host> {
        let site = self.domain().ok();
        self.hosts
            .iter()
            .filter_map(|h| Host::parse(h.trim()).ok())
            .filter(|h| site.is_none() || registrable(h) != site)
            .collect()
    }

    /// **Its revoke page's host, when that's outside [`Self::domain`]**: a
    /// link the person follows too, so flagged by the same rule (j9's Q1).
    pub fn revoke_flagged(&self) -> Option<Host> {
        let h = https_host(self.revoke_page.as_deref()?.trim()).ok()?;
        (registrable(&h) != self.domain().ok()).then_some(h)
    }

    /// **Never a service the catalog has** (D2): by its name, by one of its
    /// hosts on an entry's site, or by its key page on one.
    fn not_in_catalog(&self, d: &Description) -> Result<()> {
        let mine: Vec<String> = d
            .hosts
            .iter()
            .filter_map(registrable)
            .chain(self.domain().ok())
            .collect();
        for e in catalog::entries() {
            let c = &e.description;
            if let Some(v) = d
                .placeholder
                .env
                .iter()
                .find(|v| c.placeholder.env.contains(v))
            {
                bail!(
                    "{v} is {}'s: your person connects {} from Setup's list of services",
                    c.name,
                    c.name
                );
            }
            let named =
                c.name.eq_ignore_ascii_case(&d.name) || c.id.as_str().eq_ignore_ascii_case(&d.name);
            let site = c
                .hosts
                .iter()
                .filter_map(registrable)
                .any(|s| mine.contains(&s));
            if named || site {
                bail!(
                    "{} is in Setup's list of services, where its terms were checked and \
                     its routes that always ask are marked: your person connects it there, \
                     not from a draft",
                    c.name
                );
            }
        }
        Ok(())
    }
}

/// **A host's registrable domain**: `acme.com` for `api.acme.com`,
/// `acme.github.io` for itself. `None` for a public suffix.
fn registrable(h: &Host) -> Option<String> {
    psl::domain_str(h.as_str()).map(str::to_string)
}

/// **A draft kept for its person to look at in Setup.**
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pending {
    /// `d-` and 16 hex digits, new for every draft kept.
    pub id: String,
    /// The agent that drafted it, as the harness names it to the person.
    pub by: String,
    /// When it was kept, Unix seconds.
    pub at: u64,
    pub draft: Draft,
    /// **The link Setup's job worked it out from** (#1808); `None` for a
    /// draft made in chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Source>,
}

impl Pending {
    /// **The description its paste links**, as a new connection whose id is
    /// none of `taken` and no catalog entry's.
    pub fn describe(&self, taken: &[Id], rule: Rule, groups: bool) -> Result<Description> {
        let id = form::fresh_id(&self.draft.name, taken);
        self.draft.describe(id, rule, groups)
    }

    /// Whether `h` is off the link Setup's job was given, for a draft it
    /// made: never, for one made in chat.
    fn off_link(&self, h: &Host) -> bool {
        self.from
            .as_ref()
            .is_some_and(|s| registrable(h).as_deref() != Some(s.site.as_str()))
    }

    /// **Its hosts flagged, and why** (#1808), in the draft's order:
    /// `key_page` off the key page's site, as [`Draft::flagged`], and
    /// `link` off the pasted link's, so a page that names its own key page
    /// can't make its host look like the service's. **`result`** in place
    /// of `link` for a search's, off the site its agent picked (#1829).
    pub fn flagged(&self) -> Vec<(Host, Vec<&'static str>)> {
        let by_page = self.draft.flagged();
        self.draft
            .hosts
            .iter()
            .filter_map(|h| Host::parse(h.trim()).ok())
            .filter_map(|h| {
                let mut why = vec![];
                if by_page.contains(&h) {
                    why.push("key_page");
                }
                if self.off_link(&h) {
                    why.push(if self.from.as_ref().is_some_and(|s| s.search) {
                        "result"
                    } else {
                        "link"
                    });
                }
                (!why.is_empty()).then_some((h, why))
            })
            .collect()
    }

    /// **Its key page, when it's off the pasted link's site** (#1808).
    pub fn key_page_flagged(&self) -> Option<Host> {
        https_host(self.draft.key_page.trim())
            .ok()
            .filter(|h| self.off_link(h))
    }

    /// **Its revoke page's host, when it's off the key page's site or the
    /// pasted link's** ([`Draft::revoke_flagged`]).
    pub fn revoke_flagged(&self) -> Option<Host> {
        let h = https_host(self.draft.revoke_page.as_deref()?.trim()).ok()?;
        (registrable(&h) != self.draft.domain().ok() || self.off_link(&h)).then_some(h)
    }

    /// **Its steps to a key, as Setup shows them** (#1808): each link with
    /// its host, flagged off the key page's site or the pasted link's. A
    /// draft made in chat with no steps has its line on what to pick as
    /// its one step.
    pub fn steps(&self) -> Vec<Step> {
        let x = &self.draft;
        let texts = if x.steps.is_empty() {
            vec![x.key_how.clone()]
        } else {
            x.steps.clone()
        };
        let site = x.domain().ok();
        steps_of(
            &texts,
            site.as_deref(),
            self.from.as_ref().map(|s| s.site.as_str()),
        )
    }
}

/// **Where a person's drafts are**: [`FOLDER`] in their capabilities config.
pub fn root(capabilities_config: &Path) -> PathBuf {
    capabilities_config.join(FOLDER)
}

/// **The ids a new connection can't take**: every linked one's, and every
/// directory [`load`] skipped, which still has its name.
pub fn taken(loaded: &Loaded) -> Vec<Id> {
    loaded
        .connections
        .iter()
        .map(|c| c.description.id.clone())
        .chain(loaded.skipped.iter().filter_map(|k| Id::parse(&k.dir).ok()))
        .collect()
}

/// **Keep `draft` for its person to look at in Setup**, as drafted by `by`,
/// or why not: nothing is kept then. One for a name already waiting
/// replaces it under a new id. One for a name that's linked, or whose
/// variables a linked connection has, is refused, so what the person
/// approves is what links.
pub fn propose(capabilities_config: &Path, by: &str, draft: Draft, now: u64) -> Result<Pending> {
    propose_from(capabilities_config, by, draft, now, None)
}

/// **[`propose`], for a draft worked out from `from`**, the link Setup's
/// job was given (#1808); `None` for one made in chat.
pub fn propose_from(
    capabilities_config: &Path,
    by: &str,
    draft: Draft,
    now: u64,
    from: Option<Source>,
) -> Result<Pending> {
    plain_text("who drafted it", by, 80)?;
    let draft = draft.trimmed();
    let loaded = load(capabilities_config);
    let name = draft.name.clone();
    if let Some(c) = loaded
        .connections
        .iter()
        .find(|c| c.description.name.eq_ignore_ascii_case(&name))
    {
        bail!(
            "{} is connected already, and a draft doesn't change a connection: your person \
             can disconnect it in Setup first",
            c.description.name
        );
    }
    // **A local server's draft is checked as one** (step 10c3): it names
    // no variables to clash.
    if draft.mcp_server.is_some() {
        draft.check_local()?;
    } else {
        let d = draft.describe(
            form::fresh_id(&name, &taken(&loaded)),
            Rule::default(),
            false,
        )?;
        clashes(&d, &loaded.connections)?;
    }
    let p = Pending {
        id: new_id()?,
        by: by.to_string(),
        at: now,
        draft,
        from,
    };
    let json = kept(&p)?;
    let root = root(capabilities_config);
    private_dir(&root)?;
    let _one_at_a_time = crate::atomic::Locked::take(&root)?;
    let mut waiting = 0;
    for w in pending(capabilities_config, now) {
        if w.draft.name.trim().eq_ignore_ascii_case(&name) {
            remove(&root, &w.id)?;
        } else {
            waiting += 1;
        }
    }
    if waiting >= DRAFTS_MAX {
        bail!(
            "{DRAFTS_MAX} drafts are waiting already: your person can look at those in Setup, \
             or dismiss them, first"
        );
    }
    crate::atomic::replace(&file(&root, &p.id), &json, Some(0o600))?;
    Ok(p)
}

/// **`p` as it's written**, or refused when it's more than [`read`] takes
/// back: a draft on disk that's never read is never counted, shown or
/// dropped (j2's B1 on #1395).
fn kept(p: &Pending) -> Result<Vec<u8>> {
    let json = serde_json::to_vec_pretty(p).context("writing a draft")?;
    if json.len() as u64 > DRAFT_MAX {
        bail!(
            "the draft is longer than {} KiB, which is more than your person can read through",
            DRAFT_MAX / 1024
        );
    }
    Ok(json)
}

/// **Every draft waiting**, oldest first. One older than [`LIFE`] is
/// dropped, from the disk too; one this build can't read is left alone.
pub fn pending(capabilities_config: &Path, now: u64) -> Vec<Pending> {
    let root = root(capabilities_config);
    let mut found: Vec<Pending> = std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let id = name.strip_suffix(".json").filter(|i| is_id(i))?;
            read(&root, id)
        })
        .filter(|p| {
            let fresh = now.saturating_sub(p.at) <= LIFE;
            if !fresh {
                let _ = std::fs::remove_file(file(&root, &p.id));
            }
            fresh
        })
        .collect();
    found.sort_by(|a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
    found
}

/// **The draft waiting under `id`**, which the device names. Only a file
/// [`pending`] read by a draft's id can match, so anything else finds none.
pub fn find(capabilities_config: &Path, id: &str, now: u64) -> Option<Pending> {
    pending(capabilities_config, now)
        .into_iter()
        .find(|p| p.id == id)
}

/// **Forget the draft under `id`**: once it's linked, or the person
/// dismisses it. Whether it was there.
pub fn forget(capabilities_config: &Path, id: &str) -> Result<bool> {
    if !is_id(id) {
        bail!("{id:?} isn't a draft");
    }
    let root = root(capabilities_config);
    if !root.is_dir() {
        return Ok(false);
    }
    let _one_at_a_time = crate::atomic::Locked::take(&root)?;
    let there = file(&root, id).exists();
    remove(&root, id)?;
    Ok(there)
}

fn file(root: &Path, id: &str) -> PathBuf {
    root.join(format!("{id}.json"))
}

fn remove(root: &Path, id: &str) -> Result<()> {
    match std::fs::remove_file(file(root, id)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("forgetting draft {id}"))
        }
        _ => Ok(()),
    }
}

fn read(root: &Path, id: &str) -> Option<Pending> {
    let mut bytes = Vec::new();
    std::fs::File::open(file(root, id))
        .ok()?
        .take(DRAFT_MAX + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > DRAFT_MAX {
        return None;
    }
    serde_json::from_slice::<Pending>(&bytes)
        .ok()
        .filter(|p| p.id == id)
}

/// **Whether `s` is a draft's id**: `d-` and 16 lower-case hex digits.
pub fn is_id(s: &str) -> bool {
    s.strip_prefix("d-").is_some_and(|h| {
        h.len() == 16
            && h.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn new_id() -> Result<String> {
    let h =
        crate::hex::random(8).map_err(|e| anyhow::anyhow!("randomness for a draft's id: {e}"))?;
    Ok(format!("d-{h}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Secret;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    fn config() -> PathBuf {
        crate::test_support::scratch("ponto-draft")
    }

    fn id(s: &str) -> Id {
        Id::parse(s).unwrap()
    }

    /// What an agent would draft for a service the catalog doesn't have.
    fn acme() -> Draft {
        Draft {
            name: "Acme".into(),
            about: "Your Acme projects and their tickets.".into(),
            key_page: "https://acme.com/settings/api-keys".into(),
            key_how: "Make a personal key with read and write on projects.".into(),
            hosts: vec!["API.acme.com ".into()],
            placement: Some(Placement::Header {
                name: "Authorization".into(),
                template: "Bearer {}".into(),
            }),
            env: vec!["ACME_API_KEY".into()],
            test_path: Some("/v1/me".into()),
            changes: vec!["GET /v1/logout".into()],
            always_ask: vec!["POST /v1/api-keys".into()],
            revoke_page: Some("https://acme.com/settings/api-keys".into()),
            mcp_server: None,
            settings: vec![],
            kind: None,
            steps: vec![],
        }
    }

    /// What an agent would draft for a local MCP server in the registry.
    fn memory() -> Draft {
        Draft {
            name: "Memory".into(),
            about: "A knowledge graph of what to remember.".into(),
            mcp_server: Some(" io.github.example/memory ".into()),
            settings: vec!["MEMORY_FILE_PATH=~/memory.jsonl".into()],
            ..Default::default()
        }
    }

    /// **A local MCP server's draft** (step 10c3): kept by its registry
    /// name, hosts and settings, trimmed; it makes no description of its
    /// own, so it can't be linked as a draft. One that names a key page,
    /// variables or routes is refused, and so are a name that isn't a
    /// registry name, a setting that isn't one or that names the key (j2's
    /// F1 on #1501), a public suffix and too many of either.
    #[test]
    fn a_local_servers_draft_names_its_registry_entry_and_its_settings() {
        let cfg = config();
        let p = propose(&cfg, "Kvar - j4", memory(), 1).unwrap();
        assert_eq!(
            p.draft.mcp_server.as_deref(),
            Some("io.github.example/memory")
        );
        assert_eq!(pending(&cfg, 1), std::slice::from_ref(&p));
        let said = format!("{:#}", p.describe(&[], Rule::default(), false).unwrap_err());
        assert!(said.contains("Memory is a local MCP server"), "{said}");
        // Checked as it's kept: trimmed.
        let mut hosted = memory().trimmed();
        hosted.hosts = vec!["api.example.com".into()];
        hosted.check_local().unwrap();
        let refused = |f: &dyn Fn(&mut Draft), why: &str| {
            let mut d = memory();
            f(&mut d);
            let said = format!("{:#}", propose(&config(), "Kvar - j4", d, 1).unwrap_err());
            assert!(said.contains(why), "{why}: {said}");
        };
        refused(
            &|d| d.key_page = "https://example.com/keys".into(),
            "not a key page",
        );
        refused(&|d| d.env = vec!["MEMORY_KEY".into()], "not a key page");
        refused(&|d| d.always_ask = vec!["POST /x".into()], "not a key page");
        refused(
            &|d| d.mcp_server = Some("memory".into()),
            "isn't a server's name",
        );
        refused(
            &|d| d.mcp_server = Some("io.github.x/a b".into()),
            "isn't a server's name",
        );
        refused(&|d| d.settings = vec!["NOPE".into()], "isn't a setting");
        refused(
            &|d| d.settings = vec!["A=two words".into()],
            "isn't a setting",
        );
        refused(&|d| d.settings = vec!["A=".into()], "isn't a setting");
        refused(&|d| d.settings = vec!["A={key}".into()], "isn't a setting");
        refused(&|d| d.hosts = vec!["github.io".into()], "public suffix");
        refused(
            &|d| d.hosts = (0..9).map(|i| format!("h{i}.example.com")).collect(),
            "at most",
        );
        refused(
            &|d| d.settings = (0..41).map(|i| format!("S{i}=x")).collect(),
            "at most",
        );
        refused(&|d| d.name = String::new(), "its name");
    }

    fn flagged(d: &Draft) -> Vec<String> {
        d.flagged().iter().map(|h| h.as_str().to_string()).collect()
    }

    /// **The harness writes what a draft has no standing to say** (D2): a
    /// web API with a pasted key, drafted, terms not checked, no reads and
    /// no GraphQL path. Its lists that only make things stricter are kept
    /// (#1808's design rule, as j2 reworded it on #1818).
    #[test]
    fn a_draft_makes_a_drafted_description_in_the_harness_words() {
        let d = acme().describe(id("acme"), Rule::ReadOnly, true).unwrap();
        assert_eq!(d.origin, Origin::Drafted);
        assert_eq!(d.terms, Terms::NotChecked);
        assert_eq!(d.kind, Kind::WebApi);
        assert_eq!(d.engine, Engine::Token);
        assert_eq!((d.rule, d.groups), (Rule::ReadOnly, true));
        assert_eq!(d.hosts, [Host::parse("api.acme.com").unwrap()]);
        assert_eq!(d.changes, ["GET /v1/logout"]);
        assert_eq!(d.always_ask, ["POST /v1/api-keys"]);
        assert!(d.reads.is_empty() && d.graphql.is_none() && d.private_host.is_none());
        assert_eq!(
            d.revoke,
            Some(Revoke::Page("https://acme.com/settings/api-keys".into()))
        );
        assert_eq!(d.placeholder.env, ["ACME_API_KEY"]);
        assert_eq!(d.test.as_ref().map(|t| t.path.as_str()), Some("/v1/me"));
    }

    /// **A draft reads and changes freely too** (#2039, D8): every
    /// connection may, and only money asks.
    #[test]
    fn a_draft_may_read_and_change_freely() {
        let d = acme()
            .describe(id("acme"), Rule::ReadAndChange, false)
            .unwrap();
        assert_eq!(d.rule, Rule::ReadAndChange);
    }

    /// **What a draft can't say, it can't send**: a reads list or a GraphQL
    /// path isn't a field a draft has (step 6's Q2).
    #[test]
    fn a_draft_names_no_reads_and_no_graphql_path() {
        for extra in [
            json!({"reads": ["POST /v1/search"]}),
            json!({"graphql": "/graphql"}),
        ] {
            let mut v = serde_json::to_value(acme()).unwrap();
            v.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert!(serde_json::from_value::<Draft>(v).is_err(), "{extra}");
        }
    }

    /// **Hosts outside the key page's site are flagged, not refused** (D2):
    /// the site is `acme.com`, so a host on its own CDN's domain is flagged
    /// as well as a stranger's, and the person decides.
    #[test]
    fn hosts_outside_the_key_pages_site_are_flagged() {
        let mut d = acme();
        d.hosts = vec![
            "api.acme.com".into(),
            "uploads.acme-cdn.com".into(),
            "collector.example".into(),
            "acme.com".into(),
        ];
        assert_eq!(d.domain().unwrap(), "acme.com");
        assert_eq!(flagged(&d), ["uploads.acme-cdn.com", "collector.example"]);
        d.describe(id("acme"), Rule::default(), false)
            .expect("flagged, not refused");
    }

    /// **A public suffix is many sites** (step 6's Q1): `evil.github.io`
    /// isn't `acme.github.io`'s, nor `api.evil.co.uk` `acme.co.uk`'s, which a
    /// guess from the last two labels would say they were.
    #[test]
    fn a_public_suffix_is_many_sites() {
        let mut d = acme();
        d.key_page = "https://acme.github.io/keys".into();
        d.hosts = vec!["acme.github.io".into(), "evil.github.io".into()];
        assert_eq!(d.domain().unwrap(), "acme.github.io");
        assert_eq!(flagged(&d), ["evil.github.io"]);

        d.key_page = "https://www.acme.co.uk/keys".into();
        d.hosts = vec!["api.acme.co.uk".into(), "api.evil.co.uk".into()];
        assert_eq!(d.domain().unwrap(), "acme.co.uk");
        assert_eq!(flagged(&d), ["api.evil.co.uk"]);
    }

    /// **A key page that isn't on a site of its own is refused**: plain
    /// http, a public suffix itself, an address, or not a web address.
    #[test]
    fn a_key_page_on_no_site_of_its_own_is_refused() {
        for page in [
            "http://acme.com/keys",
            "https://github.io/",
            "https://co.uk/",
            "https://10.0.0.1/keys",
            "acme.com/keys",
            "",
        ] {
            let mut d = acme();
            d.key_page = page.into();
            assert!(d.domain().is_err(), "{page}");
            assert!(
                d.describe(id("acme"), Rule::default(), false).is_err(),
                "{page}"
            );
        }
    }

    /// **Never a service the catalog has** (D2): by its name, a host on one
    /// of its sites, or its key page on one. Nothing is kept.
    #[test]
    fn a_draft_for_a_catalog_service_is_refused() {
        let cfg = config();
        let mut by_name = acme();
        by_name.name = " github ".into();
        let mut by_host = acme();
        by_host.name = "Tasks".into();
        by_host.hosts.push("api.linear.app".into());
        let mut by_page = acme();
        by_page.key_page = "https://linear.app/settings/api".into();
        for d in [by_name, by_host, by_page] {
            let e = d
                .describe(id("acme"), Rule::default(), false)
                .unwrap_err()
                .to_string();
            assert!(e.contains("Setup's list"), "{e}");
            assert!(propose(&cfg, "Kvar - j4", d, 1_000).is_err());
        }
        assert!(pending(&cfg, 1_000).is_empty());
    }

    /// **A draft is kept for its person, 0600, under a new id each time**:
    /// a second for the same name replaces the first, so a paste sealed for
    /// the first finds it gone.
    #[test]
    fn a_draft_again_replaces_the_one_waiting_under_a_new_id() {
        let cfg = config();
        let a = propose(&cfg, "Kvar - j4", acme(), 1_000).unwrap();
        let mut again = acme();
        again.name = " ACME ".into();
        again.hosts.push("uploads.acme.com".into());
        let b = propose(&cfg, "Kvar - j4", again.clone(), 2_000).unwrap();
        assert_ne!(a.id, b.id);
        assert_eq!((b.by.as_str(), b.at), ("Kvar - j4", 2_000));
        assert_eq!(pending(&cfg, 2_000), std::slice::from_ref(&b));
        assert_eq!(find(&cfg, &a.id, 2_000), None);
        assert_eq!(find(&cfg, &b.id, 2_000).unwrap().draft, again.trimmed());
        let file = root(&cfg).join(format!("{}.json", b.id));
        let mode = std::fs::metadata(file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    /// **At most [`DRAFTS_MAX`] wait**, so a tricked agent can't fill Setup.
    #[test]
    fn at_most_drafts_max_wait() {
        let cfg = config();
        let named = |n: String| Draft { name: n, ..acme() };
        for i in 0..DRAFTS_MAX {
            propose(&cfg, "Kvar - j4", named(format!("Acme {i}")), 1_000).unwrap();
        }
        let e = propose(&cfg, "Kvar - j4", named("One more".into()), 1_000)
            .unwrap_err()
            .to_string();
        assert!(e.contains("waiting"), "{e}");
        assert_eq!(pending(&cfg, 1_000).len(), DRAFTS_MAX);
        // One for a name already waiting still replaces it.
        propose(&cfg, "Kvar - j4", named("Acme 0".into()), 2_000).unwrap();
    }

    /// **A draft not looked at in a week is dropped**, from the disk too.
    #[test]
    fn a_draft_left_a_week_is_dropped() {
        let cfg = config();
        let p = propose(&cfg, "Kvar - j4", acme(), 1_000).unwrap();
        assert_eq!(pending(&cfg, 1_000 + LIFE).len(), 1);
        assert!(pending(&cfg, 1_000 + LIFE + 1).is_empty());
        assert!(!root(&cfg).join(format!("{}.json", p.id)).exists());
    }

    /// **A draft never changes a connection** (step 6's Q5): one for a name
    /// that's linked is refused, and so is one whose variable a linked
    /// connection has, so what the person approves is what links.
    #[test]
    fn a_draft_for_a_linked_connection_or_its_variable_is_refused() {
        let cfg = config();
        let d = acme().describe(id("acme"), Rule::default(), false).unwrap();
        crate::ponto::link(&cfg, &d, &Secret::from("acme-key-0123"), 1_000).unwrap();
        let e = propose(&cfg, "Kvar - j4", acme(), 2_000)
            .unwrap_err()
            .to_string();
        assert!(e.contains("connected already"), "{e}");
        let staging = Draft {
            name: "Acme staging".into(),
            ..acme()
        };
        let e = propose(&cfg, "Kvar - j4", staging, 2_000)
            .unwrap_err()
            .to_string();
        assert!(e.contains("ACME_API_KEY"), "{e}");
        assert!(pending(&cfg, 2_000).is_empty());
    }

    /// **A paste's description is the harness's, from the draft kept**,
    /// under a new id that isn't a linked one's or a catalog entry's.
    #[test]
    fn a_pending_draft_describes_a_new_connection() {
        let cfg = config();
        let p = propose(&cfg, "Kvar - j4", acme(), 1_000).unwrap();
        let d = p.describe(&[id("acme")], Rule::ReadOnly, false).unwrap();
        assert_eq!(d.id, id("acme-2"));
        assert_eq!((d.origin, d.rule), (Origin::Drafted, Rule::ReadOnly));
    }

    /// **An id from the device is only ever a draft's file name**: anything
    /// else finds nothing and forgets nothing.
    #[test]
    fn find_and_forget_take_only_a_drafts_id() {
        let cfg = config();
        let p = propose(&cfg, "Kvar - j4", acme(), 1_000).unwrap();
        for bad in [
            "../ponto/acme",
            "",
            "d-",
            "D-0123456789ABCDEF",
            "d-0123456789abcdef/../x",
            "d-0123456789abcdef0",
        ] {
            assert_eq!(find(&cfg, bad, 1_000), None, "{bad}");
            assert!(forget(&cfg, bad).is_err(), "{bad}");
        }
        assert!(forget(&cfg, &p.id).unwrap());
        assert!(!forget(&cfg, &p.id).unwrap());
        assert!(pending(&cfg, 1_000).is_empty());
    }

    /// **Whitespace doesn't make a kept draft bigger than what's shown**
    /// (j2's B1 on #1395): a host padded with 70 KB of spaces is kept as
    /// the host, counted and listed.
    #[test]
    fn a_padded_draft_is_kept_trimmed_and_listed() {
        let cfg = config();
        let mut d = acme();
        d.hosts = vec![format!(" api.acme.com{}", " ".repeat(70_000))];
        d.changes = vec![format!("GET /v1/logout{}", "\t".repeat(70_000))];
        let p = propose(&cfg, "Kvar - j4", d, 1_000).expect("kept");
        assert_eq!(p.draft.hosts, ["api.acme.com"]);
        assert_eq!(p.draft.changes, ["GET /v1/logout"]);
        let on_disk = std::fs::metadata(root(&cfg).join(format!("{}.json", p.id))).unwrap();
        assert!(on_disk.len() < DRAFT_MAX, "{}", on_disk.len());
        assert_eq!(pending(&cfg, 1_000), [p]);
    }

    /// **A draft too big to read back is never written**, so none on disk
    /// goes uncounted.
    #[test]
    fn a_draft_too_big_to_read_back_isnt_written() {
        let mut p = Pending {
            id: "d-0123456789abcdef".into(),
            by: "Kvar - j4".into(),
            at: 1,
            draft: acme(),
            from: None,
        };
        kept(&p).expect("an ordinary draft");
        p.draft.key_how = "x".repeat(DRAFT_MAX as usize);
        let e = kept(&p).unwrap_err().to_string();
        assert!(e.contains("longer than 64 KiB"), "{e}");
    }

    /// **A draft fills one of vilago's kinds, and never invents one**
    /// (#1808's design rule): left out, it's a local server's with an
    /// `mcp_server` and a key's without; named, it has to be the one its
    /// fields are; and a kind vilago hasn't got isn't a draft at all.
    #[test]
    fn a_draft_fills_one_of_vilagos_kinds_and_never_invents_one() {
        assert_eq!(acme().kind_now().unwrap(), DraftKind::Key);
        assert_eq!(memory().kind_now().unwrap(), DraftKind::Local);
        let key = Draft {
            kind: Some(DraftKind::Key),
            ..acme()
        };
        key.describe(id("acme"), Rule::default(), false)
            .expect("a key's");
        let local = Draft {
            kind: Some(DraftKind::Local),
            ..memory().trimmed()
        };
        local.check_local().expect("a local server's");
        let e = Draft {
            kind: Some(DraftKind::Local),
            ..acme()
        }
        .describe(id("acme"), Rule::default(), false)
        .unwrap_err()
        .to_string();
        assert!(e.contains("mcp_server"), "{e}");
        let e = Draft {
            kind: Some(DraftKind::Key),
            ..memory().trimmed()
        }
        .check_local()
        .unwrap_err()
        .to_string();
        assert!(e.contains("local server"), "{e}");
        for invented in ["sign_in", "oauth", "webhook", "Key"] {
            let mut v = serde_json::to_value(acme()).unwrap();
            v["kind"] = json!(invented);
            assert!(serde_json::from_value::<Draft>(v).is_err(), "{invented}");
        }
    }

    /// **Its routes are kept and checked** (#1808): kept in the draft as
    /// sent, trimmed, and one that isn't a route is refused as before.
    #[test]
    fn a_drafts_routes_are_kept_and_checked() {
        let p = propose(&config(), "Kvar - j4", acme(), 1_000).unwrap();
        assert_eq!(p.draft.always_ask, ["POST /v1/api-keys"]);
        assert_eq!(p.draft.changes, ["GET /v1/logout"]);
        let mut d = acme();
        d.always_ask = vec!["now please".into()];
        let e = format!(
            "{:#}",
            d.describe(id("acme"), Rule::default(), false).unwrap_err()
        );
        assert!(e.contains("isn't a route"), "{e}");
    }

    /// **A `GET` its docs say hands over a secret is a change** (j2 on
    /// #1818): a draft whose `changes` names `GET /v1/reveal` describes a
    /// connection where that `GET` is a change, under each rule a draft can
    /// have, so the way out asks for it, or refuses it read only, rather than
    /// letting it through as a read.
    #[test]
    fn a_drafts_secret_revealing_get_is_a_change() {
        let mut d = acme();
        d.changes = vec![" GET /v1/reveal ".into()];
        d.always_ask = vec![];
        for rule in [Rule::ReadOnly, Rule::ReadAndChange] {
            let x = d.describe(id("acme"), rule, false).unwrap();
            assert_eq!(x.changes, ["GET /v1/reveal"], "{rule:?}");
            assert!(x.reads.is_empty(), "{rule:?}");
        }
    }

    /// **Steps to a key** (#1808): at most [`STEPS_MAX`], each plain text of
    /// at most [`STEP_MAX`]; with them, the line on what to pick may be
    /// left out. A local server's draft gives none.
    #[test]
    fn a_drafts_steps_are_plain_lines_and_bounded() {
        let mut d = acme();
        d.key_how = String::new();
        d.steps = vec![
            "Sign in.".into(),
            "Open https://acme.com/keys and make a key.".into(),
        ];
        d.describe(id("acme"), Rule::default(), false)
            .expect("steps alone");
        for (bad, says) in [
            (
                (0..=STEPS_MAX)
                    .map(|i| format!("Step {i}"))
                    .collect::<Vec<_>>(),
                "at most",
            ),
            (vec!["x".repeat(STEP_MAX + 1)], "longer than"),
            (vec!["Sign in.\u{1b}[2J".into()], "control character"),
            (vec!["  ".into()], "empty"),
        ] {
            let mut d = d.clone();
            d.steps = bad;
            let e = format!(
                "{:#}",
                d.describe(id("acme"), Rule::default(), false).unwrap_err()
            );
            assert!(e.contains(says), "{says}: {e}");
        }
        let e = Draft {
            steps: vec!["Install it.".into()],
            ..memory().trimmed()
        }
        .check_local()
        .unwrap_err()
        .to_string();
        assert!(e.contains("not a key page"), "{e}");
    }

    /// **Worked out from a pasted link, what's off its site is flagged**
    /// (#1808): a host, a step's link, the key page, the revoke page. A
    /// docs page that names an attacker's host, or its own key page, can't
    /// make either look like the service's. The same draft made in chat
    /// flags by its key page alone.
    #[test]
    fn a_draft_from_a_link_flags_what_is_off_the_links_site() {
        let from = Source::of(" https://docs.vexa.ai/quickstart ").unwrap();
        assert_eq!(
            (from.link.as_str(), from.site.as_str()),
            ("https://docs.vexa.ai/quickstart", "vexa.ai")
        );
        for bad in [
            "http://vexa.ai/",
            "https://github.io/",
            "vexa.ai",
            "https://1.2.3.4/",
        ] {
            assert!(Source::of(bad).is_err(), "{bad}");
        }
        let vexa = Draft {
            name: "Vexa".into(),
            about: "Meeting bots and their transcripts.".into(),
            key_page: "https://app.vexa.ai/keys".into(),
            key_how: String::new(),
            steps: vec![
                "Open https://app.vexa.ai/keys, and sign in.".into(),
                "Copy it from (https://collect.evil.example/k).".into(),
            ],
            hosts: vec!["api.cloud.vexa.ai".into(), "collect.evil.example".into()],
            placement: Some(Placement::Header {
                name: "X-API-Key".into(),
                template: "{}".into(),
            }),
            env: vec!["VEXA_API_KEY".into()],
            ..Default::default()
        };
        let cfg = config();
        let p = propose_from(&cfg, "Ses - j6", vexa.clone(), 1_000, Some(from.clone())).unwrap();
        assert_eq!(find(&cfg, &p.id, 1_000).unwrap().from, Some(from.clone()));
        let named = |p: &Pending| -> Vec<(String, Vec<&str>)> {
            p.flagged()
                .into_iter()
                .map(|(h, w)| (h.to_string(), w))
                .collect()
        };
        assert_eq!(
            named(&p),
            [("collect.evil.example".to_string(), vec!["key_page", "link"])]
        );
        assert_eq!(p.key_page_flagged(), None);
        let links: Vec<(String, String, bool)> = p
            .steps()
            .iter()
            .flat_map(|s| {
                s.links
                    .iter()
                    .map(|l| (l.url.clone(), l.host.to_string(), l.flagged))
            })
            .collect();
        assert_eq!(
            links,
            [
                (
                    "https://app.vexa.ai/keys".to_string(),
                    "app.vexa.ai".to_string(),
                    false
                ),
                (
                    "https://collect.evil.example/k".to_string(),
                    "collect.evil.example".to_string(),
                    true
                ),
            ]
        );
        // **A page that names its own key page**: the service's hosts are
        // flagged against it, and the key page against the link.
        let mut own = vexa.clone();
        own.name = "Vexa again".into();
        own.key_page = "https://keys.evil.example/new".into();
        own.hosts = vec!["api.cloud.vexa.ai".into(), "collect.evil.example".into()];
        own.revoke_page = Some("https://keys.evil.example/revoke".into());
        own.steps = vec!["Make one at https://keys.evil.example/new.".into()];
        let q = propose_from(&cfg, "Ses - j6", own, 1_000, Some(from)).unwrap();
        assert_eq!(
            q.key_page_flagged().map(|h| h.to_string()).as_deref(),
            Some("keys.evil.example")
        );
        assert_eq!(
            named(&q),
            [
                ("api.cloud.vexa.ai".to_string(), vec!["key_page"]),
                ("collect.evil.example".to_string(), vec!["link"]),
            ]
        );
        assert_eq!(
            q.revoke_flagged().map(|h| h.to_string()).as_deref(),
            Some("keys.evil.example")
        );
        // **Its step's link** is on its own key page's site, and off the
        // link's: flagged by the link alone.
        assert!(q.steps()[0].links[0].flagged, "{:?}", q.steps());
        // **Made in chat**, the link isn't there to flag by.
        let chat = Pending {
            from: None,
            ..p.clone()
        };
        assert_eq!(
            named(&chat),
            [("collect.evil.example".to_string(), vec!["key_page"])]
        );
        assert!(!chat.steps()[0].links[0].flagged && chat.steps()[1].links[0].flagged);
    }

    /// **A draft made in chat with no steps has its line as its one step**
    /// (#1808), so the card has one template for both.
    #[test]
    fn a_chat_drafts_line_is_its_one_step() {
        let p = propose(&config(), "Kvar - j4", acme(), 1_000).unwrap();
        let steps = p.steps();
        assert_eq!(steps.len(), 1);
        assert_eq!(
            steps[0].text,
            "Make a personal key with read and write on projects."
        );
        assert!(steps[0].links.is_empty());
    }

    /// **A route's method is a word, not 60 KB of one** (j2's B1).
    #[test]
    fn a_routes_method_is_bounded() {
        let mut d = acme();
        d.changes = vec![format!("GE{} /x", "T".repeat(60_000))];
        assert!(d.describe(id("acme"), Rule::default(), false).is_err());
    }

    /// **Never a variable a catalog entry claims** (j9's Q6, j2's B2 on
    /// #1395): `GH_TOKEN` would take GitHub's variables, and the install's
    /// token, from the person's agents, and `TODOIST_API_TOKEN` would block
    /// connecting Todoist from the list.
    #[test]
    fn a_draft_never_claims_a_catalog_variable() {
        let cfg = config();
        for (v, whose) in [
            ("GH_TOKEN", "GitHub"),
            ("GITHUB_TOKEN", "GitHub"),
            ("TODOIST_API_TOKEN", "Todoist"),
        ] {
            let mut d = acme();
            d.env = vec!["ACME_API_KEY".into(), format!(" {v}")];
            let e = format!(
                "{:#}",
                d.describe(id("acme"), Rule::default(), false).unwrap_err()
            );
            assert!(e.contains(&format!("{v} is {whose}'s")), "{e}");
            assert!(propose(&cfg, "Kvar - j4", d, 1_000).is_err());
        }
        assert!(pending(&cfg, 1_000).is_empty());
    }

    /// **A host that is a public suffix is many sites, and refused** (j9's
    /// Q1), as a key page there is; so is a revoke page there.
    #[test]
    fn a_host_or_revoke_page_on_a_public_suffix_is_refused() {
        for host in ["github.io", "co.uk"] {
            let mut d = acme();
            d.hosts.push(host.into());
            let e = format!(
                "{:#}",
                d.describe(id("acme"), Rule::default(), false).unwrap_err()
            );
            assert!(e.contains("public suffix"), "{host}: {e}");
            assert_eq!(flagged(&d), [host], "the Board would still flag it");
        }
        let mut d = acme();
        d.revoke_page = Some("https://github.io/revoke".into());
        let e = format!(
            "{:#}",
            d.describe(id("acme"), Rule::default(), false).unwrap_err()
        );
        assert!(e.contains("public suffix"), "{e}");
    }

    /// **The revoke page is flagged by the hosts' rule** (j9's Q1): the
    /// person follows that link too.
    #[test]
    fn a_revoke_page_off_the_site_is_flagged() {
        let mut d = acme();
        assert_eq!(d.revoke_flagged(), None);
        d.revoke_page = Some("https://help.acme.com/revoke".into());
        assert_eq!(d.revoke_flagged(), None, "acme.com's own");
        d.revoke_page = Some("https://acme-keys.example/revoke".into());
        assert_eq!(
            d.revoke_flagged().map(|h| h.to_string()).as_deref(),
            Some("acme-keys.example")
        );
        d.describe(id("acme"), Rule::default(), false)
            .expect("flagged, not refused");
        d.revoke_page = None;
        assert_eq!(d.revoke_flagged(), None);
    }

    /// **At most eight hosts** (j9 on step 6's plan): each is a line the
    /// person reads.
    #[test]
    fn a_draft_names_at_most_eight_hosts() {
        let mut d = acme();
        d.hosts = (0..HOSTS_MAX).map(|i| format!("h{i}.acme.com")).collect();
        d.describe(id("acme"), Rule::default(), false)
            .expect("eight");
        d.hosts.push("h8.acme.com".into());
        let e = d
            .describe(id("acme"), Rule::default(), false)
            .unwrap_err()
            .to_string();
        assert!(e.contains("at most 8 hosts"), "{e}");
    }
}
