//! **A local server's newer version, looked for, then installed beside it
//! on a yes** (Ponto step 10b5; the design's "Updates", Yuki's answer to
//! question 17). The nightly update (#808) leaves servers alone.
//!
//! - **Looked for once a day**, on the housekeeping tick, for each of a
//!   person's servers the harness installed by name: an npm package's newest
//!   on npm's registry and a PyPI package's on PyPI, each through the way out
//!   on a grant that reaches that one host, reading, with no key
//!   (`fetch`); a program's newest through the servers' own mise. A bundle's
//!   newer entry is the registry's to give (10c). Each look hashes its tree
//!   again too, so a change since it was installed is seen (j2's note on
//!   #1493).
//! - **A deprecated install is said** (j2's N3 on #1505): where npm's
//!   maintainers deprecated the version installed, the look keeps their
//!   words, and its page offers npm's `latest` even where its number is
//!   lower. That's when it is: the MCP project's own servers moved from
//!   date versions, deprecated, to 1.0.0 and on.
//! - **Kept beside the connection**, `<home>/mcp-updates/<person>/<id>.json`:
//!   what the last look found, and the description the last update
//!   replaced, which Back puts back. None of it is a secret.
//! - **Installed beside it** (`ponto_setup::update`), into `<id>.<n>`
//!   ([`next_dir`]): the connection moves to it once it has listed its
//!   tools, and stays where it was until then, or when it fails.

use super::{fetch, install, install_dir, installed_in, npm};
use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use vilago_core::ponto::{Binary, Description, Kind};
use vilago_core::HumanId;

/// **How often each server is looked for**: a day.
pub(crate) const LOOK_EVERY: u64 = 24 * 3600;
/// The most of a registry's answer read: npm's whole document for a
/// package, which has every version's publish time.
const ANSWER_MAX: u64 = 32 << 20;

/// **A newer version**, and when it was published, where its registry says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Newer {
    pub(crate) version: String,
    /// Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) published: Option<u64>,
}

/// **Its registry deprecated the version installed** (j2's N3 on #1505):
/// which version, so an update since doesn't show it, and npm's words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Deprecated {
    pub(crate) version: String,
    pub(crate) said: String,
}

/// **What one look found** in a server's registry.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Looked {
    /// Its newest, where its registry says: none for a bundle.
    pub(super) newest: Option<Newer>,
    /// **npm's words deprecating the version installed**, none if it isn't.
    pub(super) deprecated: Option<String>,
    /// **Its newest is deprecated too**: then nothing lower is offered.
    pub(super) newest_deprecated: bool,
}

/// The most of npm's words on a deprecation kept: a line on its page.
const SAID_MAX: usize = 200;

/// **npm's words deprecating `version`**, where it does, as one line of at
/// most [`SAID_MAX`] characters. An empty one undoes a deprecation, as npm
/// reads it, and one of only spaces is still one.
fn deprecation(doc: &serde_json::Value, version: &str) -> Option<String> {
    let said = doc["versions"][version]["deprecated"]
        .as_str()
        .filter(|s| !s.is_empty())?;
    let line: String = said
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    Some(match line.chars().count() {
        0 => "no reason given".to_string(),
        n if n > SAID_MAX => line.chars().take(SAID_MAX - 1).chain(['…']).collect(),
        _ => line,
    })
}

/// **What's kept of a server's updates.**
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Kept {
    /// When it was last looked for, Unix seconds.
    #[serde(default)]
    pub(crate) looked_at: u64,
    /// The newer version that look found, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) newer: Option<Newer>,
    /// **Why that look found nothing**, in words: none when it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) said: Option<String>,
    /// **Its tree changed since it was installed**, as that look found.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) changed: bool,
    /// **Its registry deprecated the version installed**, as that look
    /// found (j2's N3 on #1505).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) deprecated: Option<Deprecated>,
    /// **The description the last update replaced**, in the folder it
    /// named, which Back puts back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) previous: Option<Description>,
}

/// Where `person`'s connection `id`'s are kept.
fn path(home: &Path, person: &HumanId, id: &str) -> PathBuf {
    home.join("mcp-updates")
        .join(&person.0)
        .join(format!("{id}.json"))
}

/// One change to what's kept at a time.
static KEEPING: Mutex<()> = Mutex::new(());

/// **What's kept for `person`'s `id`**: nothing yet, or none that can be
/// read, is none.
pub(crate) fn kept(home: &Path, person: &HumanId, id: &str) -> Kept {
    std::fs::read(path(home, person, id))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// **What's kept, changed by `f`** and written whole.
pub(crate) fn change(
    home: &Path,
    person: &HumanId,
    id: &str,
    f: impl FnOnce(&mut Kept),
) -> Result<()> {
    let _one = KEEPING.lock().unwrap_or_else(|e| e.into_inner());
    let mut k = kept(home, person, id);
    f(&mut k);
    let p = path(home, person, id);
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
    }
    let json = serde_json::to_vec_pretty(&k).context("writing what's kept of its updates")?;
    vilago_core::atomic::replace(&p, &json, Some(0o600))
}

/// **Forgets `person`'s `id`'s**, on Disconnect.
pub(crate) fn forget(home: &Path, person: &HumanId, id: &str) {
    let _one = KEEPING.lock().unwrap_or_else(|e| e.into_inner());
    match std::fs::remove_file(path(home, person, id)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            println!(
                "vilago: mcp: {}'s {id}: its updates weren't forgotten: {e}",
                person.0
            )
        }
        _ => {}
    }
}

/// **The folder its next update goes in**: `<id>.<n>`, one past the one it's
/// in, or `<id>.1` from `<id>`.
pub(crate) fn next_dir(d: &Description) -> String {
    let id = d.id.as_str();
    let n = installed_in(d)
        .strip_prefix(id)
        .and_then(|r| r.strip_prefix('.'))
        .and_then(|n| n.parse::<u32>().ok())
        .unwrap_or(0);
    format!("{id}.{}", n + 1)
}

/// **A version's release, as numbers**, and whether it's a pre-release:
/// `v1.2.3` is `[1, 2, 3]`; `1.2.0-rc.1` and `2.0a1` are pre-releases.
fn release(v: &str) -> (Vec<u64>, bool) {
    let v = v.trim_start_matches('v');
    let end = v
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(v.len());
    let nums = v[..end]
        .split('.')
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse().ok())
        .collect();
    let rest = &v[end..];
    let pre = !rest.is_empty() && !rest.starts_with('+') && !rest.starts_with("post");
    (nums, pre)
}

/// **Whether `v` is a pre-release**: `1.2.0-rc.1`, `2.0a1`; not a build or
/// a post-release (Ponto step 10c4).
pub(crate) fn prerelease(v: &str) -> bool {
    release(v).1
}

/// **Whether `a` is newer than `b`**: by its release's numbers, then a
/// release after its own pre-release.
pub(crate) fn newer_than(a: &str, b: &str) -> bool {
    let ((mut x, a_pre), (mut y, b_pre)) = (release(a), release(b));
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    x > y || (x == y && b_pre && !a_pre)
}

/// **Whether `a` is offered in place of `installed`**: newer by its
/// numbers, or, where `installed` is deprecated, any other (j2's N3 on
/// #1505), since its maintainers moved on to it though its number is lower.
pub(crate) fn offered(a: &str, installed: &str, deprecated: bool) -> bool {
    newer_than(a, installed)
        || deprecated && a.trim_start_matches('v') != installed.trim_start_matches('v')
}

/// When an RFC 3339 time was, Unix seconds.
fn unix(t: &str) -> Option<u64> {
    chrono::DateTime::parse_from_rfc3339(t)
        .ok()
        .and_then(|t| u64::try_from(t.timestamp()).ok())
}

/// **What `b`'s registry says is its newest**, and when it was published:
/// npm's `latest`, PyPI's version, or mise's newest of a program. None for
/// a bundle, whose newer one the registry gives (10c). **And on npm,
/// whether `b`'s version is deprecated**, and its newest too.
pub(super) fn newest(
    get: &mut dyn fetch::Get,
    home: &Path,
    mise: Option<&Path>,
    b: &Binary,
) -> Result<Looked> {
    let (mut deprecated, mut newest_deprecated) = (None, false);
    let found = if b.mcpb().is_some() {
        return Ok(Looked::default());
    } else if let Some(name) = b.npm() {
        let v = fetch::json(
            get,
            &format!("https://registry.npmjs.org/{}", name.replace('/', "%2f")),
            ANSWER_MAX,
        )?;
        let latest = v["dist-tags"]["latest"]
            .as_str()
            .context("npm's registry names no latest version")?
            .to_string();
        let published = v["time"][&latest].as_str().and_then(unix);
        deprecated = deprecation(&v, &b.version);
        newest_deprecated = deprecation(&v, &latest).is_some();
        Newer {
            version: latest,
            published,
        }
    } else if let Some(name) = b.pypi() {
        let v = fetch::json(
            get,
            &format!("https://pypi.org/pypi/{name}/json"),
            ANSWER_MAX,
        )?;
        let version = v["info"]["version"]
            .as_str()
            .context("PyPI names no version")?
            .to_string();
        let published = v["urls"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|u| u["upload_time_iso_8601"].as_str().and_then(unix))
            .min();
        Newer { version, published }
    } else {
        let mise = mise.context("this machine has no mise, which looks for a program's newest")?;
        // **The servers' own mise**, made if it isn't yet: it runs there.
        let root = npm::runtimes(home);
        std::fs::create_dir_all(&root).with_context(|| format!("making {}", root.display()))?;
        let own = vilago_core::mise::Own::new(&root);
        let version = own
            .latest(mise, &b.tool)
            .with_context(|| format!("mise couldn't say which {} is the newest", b.tool))?;
        Newer {
            version,
            published: None,
        }
    };
    Binary {
        tool: b.tool.clone(),
        version: found.version.clone(),
    }
    .check()
    .with_context(|| {
        format!(
            "its registry's newest, {:?}, isn't one version",
            found.version
        )
    })?;
    Ok(Looked {
        newest: Some(found),
        deprecated,
        newest_deprecated,
    })
}

/// **Looks once for `person`'s `d`**, and keeps what it found: a version
/// newer than its own, or why there's none to say, whether its own is
/// deprecated, with its registry's current one then offered though it's
/// lower, unless that's deprecated too, and whether its tree changed since
/// it was installed.
pub(super) fn look(
    home: &Path,
    person: &HumanId,
    d: &Description,
    get: &mut dyn fetch::Get,
    mise: Option<&Path>,
) -> Result<()> {
    let Kind::LocalMcp {
        binary: Some(b),
        tree,
        ..
    } = &d.kind
    else {
        bail!("{} isn't a program the harness installed", d.name);
    };
    let found = newest(get, home, mise, b);
    let changed = tree.as_ref().is_some_and(|t| {
        install::tree_hash(&install_dir(home, person, &installed_in(d))).map_or(true, |h| h != *t)
    });
    change(home, person, d.id.as_str(), |k| {
        k.looked_at = vilago_core::now();
        k.changed = changed;
        match found {
            Ok(l) => {
                let lower_too = l.deprecated.is_some() && !l.newest_deprecated;
                k.newer = l
                    .newest
                    .filter(|n| offered(&n.version, &b.version, lower_too));
                k.deprecated = l.deprecated.map(|said| Deprecated {
                    version: b.version.clone(),
                    said,
                });
                k.said = None;
            }
            Err(e) => {
                k.newer = None;
                k.deprecated = None;
                k.said = Some(format!("{e:#}"));
            }
        }
    })
}

/// **Looks for `person`'s `d` now**, through the way out and the servers'
/// own `mise`, and keeps what it found.
pub(crate) fn look_for(
    home: &Path,
    person: &HumanId,
    d: &Description,
    mise: Option<&Path>,
) -> Result<()> {
    let mut get = fetch::getter("look", home, person, d.id.as_str());
    look(home, person, d, &mut *get, mise)
}

/// **Each person's servers due a look**, looked for: those the harness
/// installed by a name it keeps, last looked for a day ago or more.
fn look_all(home: &Path, mise: Option<&Path>) {
    let Ok(people) = std::fs::read_dir(home.join("mcp-servers")) else {
        return;
    };
    for p in people.flatten() {
        let Some(name) = p.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let person = HumanId(name);
        // **The servers for everyone are the store's** (#1830).
        let cfg = crate::ponto_shared::cfg_of(home, &person);
        for c in vilago_core::ponto::load(&cfg).connections {
            let d = &c.description;
            let id = d.id.as_str();
            // **Only those an update can install by name** (j2's N2 on
            // #1497): not a bundle, nor one installed before 10b5.
            let installed = matches!(&d.kind,
                Kind::LocalMcp { binary: Some(b), program: Some(_), .. } if b.mcpb().is_none());
            if !installed || kept(home, &person, id).looked_at + LOOK_EVERY > vilago_core::now() {
                continue;
            }
            if let Err(e) = look_for(home, &person, d, mise) {
                println!(
                    "vilago: mcp: {}'s {id}: its newer version wasn't looked for: {e:#}",
                    person.0
                );
            }
        }
    }
}

/// **What MCP updates keep per install** (#1661, step 7 in #1672), in the
/// install's registry where each was a static, each by the same key.
#[derive(Default)]
struct Looks {
    /// **When each home looks again**, at most once an hour.
    next: Mutex<Option<std::collections::HashMap<PathBuf, std::time::Instant>>>,
    /// **One look at a time, per home.**
    looking: vilago_core::held::Held<PathBuf>,
}

fn looks(home: &Path) -> &'static Looks {
    vilago_core::install::Install::of(home).get::<Looks>()
}

/// **The day's look, on the housekeeping tick**: at most once an hour, with
/// the way out running, each server due one is looked for in the
/// background. Returns at once.
pub(crate) fn on_tick(home: &Path) {
    let now = std::time::Instant::now();
    {
        let mut next = looks(home).next.lock().unwrap_or_else(|e| e.into_inner());
        let next = next.get_or_insert_with(Default::default);
        if next.get(home).is_some_and(|t| *t > now) {
            return;
        }
        next.insert(
            home.to_path_buf(),
            now + std::time::Duration::from_secs(3600),
        );
    }
    if crate::proxy::way_out(home).is_none() {
        return;
    }
    let Some(looking) = looks(home).looking.claim(home.to_path_buf()) else {
        return;
    };
    let (home, mise) = (home.to_path_buf(), vilago_core::mise::bin());
    tokio::task::spawn_blocking(move || {
        let _looking = looking;
        look_all(&home, mise.as_deref());
    });
}

#[cfg(test)]
mod tests;
