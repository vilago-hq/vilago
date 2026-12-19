//! **SSH connections** (Ponto step 17a; the design's "Step 17: the SSH
//! broker"): a key the harness made, and the servers it may sign in to,
//! each with the users it may sign in as and its host keys, pinned.
//!
//! **Kept beside the other connections, not among them:** under
//! `ponto-ssh/<id>/` in the person's capabilities config, which only the
//! harness reads (#455). An SSH connection has no host its key goes to, no
//! placement and no placeholder: the key never leaves the harness's broker
//! (`vilago ssh-agent`), which signs with it only for a pinned server. So it
//! isn't a [`super::Description`], and nothing that reads those reads this.
//!
//! **Its id is unique across both**, so `vilago:<id>`, which the broker
//! names its key with, is one connection's.

use super::{plain_text, private_dir, read_bounded, Id};
use crate::Secret;
use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The folder, beside [`super::FOLDER`], in the person's capabilities config.
pub const FOLDER: &str = "ponto-ssh";
const CONNECTION: &str = "connection.json";
const KEY: &str = "key";
const LINKED_AT: &str = "linked-at";
/// The most servers, users per server and host keys per server one has.
pub const SERVERS_MAX: usize = 8;
pub const USERS_MAX: usize = 8;
pub const HOST_KEYS_MAX: usize = 8;
/// **The host key types the broker verifies** (`ssh_broker`): ECDSA on
/// P-521, security keys and certificates aren't among them.
pub const HOST_KEY_TYPES: [&str; 4] = [
    "ssh-ed25519",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ssh-rsa",
];

/// **An SSH connection**, as its person set it up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SshConnection {
    pub id: Id,
    /// What its person calls it: "Home server".
    pub name: String,
    pub servers: Vec<SshServer>,
    /// **Used in groups too**, as any connection's switch (question 7):
    /// off, it's used in its person's one-to-ones only.
    #[serde(default)]
    pub groups: bool,
}

/// **A server it may sign in to.**
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SshServer {
    /// The name agents use: `ssh home`, `git clone home:repo`.
    pub name: String,
    /// Where it is: a name or an IP address, a private one included.
    pub address: String,
    #[serde(default = "port_22")]
    pub port: u16,
    /// The users it may sign in as there.
    pub users: Vec<String>,
    /// **Its host keys, pinned**, each as `known_hosts` gives it: the key's
    /// type, a space, then its blob in base64. The broker signs only where
    /// the server proves it holds one.
    pub host_keys: Vec<String>,
}

fn port_22() -> u16 {
    22
}

/// A name agents use, or a user: lower case, digits and `-`, `_` or `.`.
fn word(what: &str, s: &str, max: usize, more: &[u8]) -> Result<()> {
    let ok = !s.is_empty()
        && s.len() <= max
        && s.starts_with(|c: char| c.is_ascii_lowercase() || (more.contains(&b'_') && c == '_'))
        && s.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || more.contains(&b)
        });
    if !ok {
        bail!(
            "{s:?} isn't {what}: lower-case letters, digits and -{}, starting with a letter, \
             at most {max}",
            if more.is_empty() { "" } else { " _ ." }
        );
    }
    Ok(())
}

/// **Where a server is**: a name, or an IPv4 or IPv6 address, with nothing
/// OpenSSH would read as a token (`%`) or a second word.
pub fn check_address(a: &str) -> Result<()> {
    let ok = !a.is_empty()
        && a.len() <= 253
        && !a.starts_with(['-', '.'])
        && a.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b':');
    if !ok {
        bail!("{a:?} isn't a server's address: a name such as home.example.com, or an IP address");
    }
    Ok(())
}

/// **A pinned host key's line**: a type the broker verifies, then base64.
/// That its blob names the same type, and verifies, the harness checks
/// with the broker's own parser before linking.
pub fn check_host_key(line: &str) -> Result<()> {
    let mut parts = line.split(' ');
    let (Some(kind), Some(b64), None) = (parts.next(), parts.next(), parts.next()) else {
        bail!("a host key is its type, one space, then its base64, as known_hosts has it");
    };
    if !HOST_KEY_TYPES.contains(&kind) {
        bail!(
            "a host key of type {kind:?}, which the broker can't check: {}",
            HOST_KEY_TYPES.join(", ")
        );
    }
    if b64.is_empty()
        || b64.len() > 2048
        || !b64
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=')
    {
        bail!("a {kind} host key whose blob isn't base64");
    }
    Ok(())
}

impl SshConnection {
    /// **Whether it can be kept and used**, said in words its person reads.
    pub fn check(&self) -> Result<()> {
        plain_text("its name", &self.name, 80)?;
        if self.servers.is_empty() || self.servers.len() > SERVERS_MAX {
            bail!("{} has no server, or more than {SERVERS_MAX}", self.name);
        }
        for (i, s) in self.servers.iter().enumerate() {
            word("a server's name", &s.name, 40, &[])?;
            if self.servers[..i].iter().any(|o| o.name == s.name) {
                bail!("{} names {} twice", self.name, s.name);
            }
            check_address(&s.address)?;
            if s.port == 0 {
                bail!("{}'s port is 0", s.name);
            }
            if s.users.is_empty() || s.users.len() > USERS_MAX {
                bail!("{} names no user, or more than {USERS_MAX}", s.name);
            }
            for (j, u) in s.users.iter().enumerate() {
                word("a user", u, 32, b"_.")?;
                if s.users[..j].contains(u) {
                    bail!("{} names {u} twice", s.name);
                }
            }
            if s.host_keys.is_empty() || s.host_keys.len() > HOST_KEYS_MAX {
                bail!("{} pins no host key, or more than {HOST_KEYS_MAX}", s.name);
            }
            for (j, k) in s.host_keys.iter().enumerate() {
                check_host_key(k).with_context(|| format!("{}'s host key", s.name))?;
                if s.host_keys[..j].contains(k) {
                    bail!("{} pins one host key twice", s.name);
                }
            }
        }
        Ok(())
    }
}

/// **A linked SSH connection**: what it is, its key's 32-byte seed in hex,
/// and when it was first linked. `{:?}` shows the seed as redacted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Linked {
    pub connection: SshConnection,
    pub seed: Secret,
    pub linked_at: u64,
}

pub fn root(capabilities_config: &Path) -> PathBuf {
    capabilities_config.join(FOLDER)
}

/// A seed: 32 bytes, in lower-case hex.
fn check_seed(seed: &Secret) -> Result<()> {
    let s = seed.expose();
    if s.len() != 64
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        bail!("an SSH key's seed is 32 bytes in lower-case hex");
    }
    Ok(())
}

/// **Link an SSH connection, with the key the harness made for it**, or
/// give a linked one a new description, keeping its key (`seed` none).
/// Refused: one [`SshConnection::check`] refuses, an id another connection
/// of the person's has, a new one with no key, and a key for one that has
/// one already, since a key is made once and only taken back with it.
pub fn link(
    capabilities_config: &Path,
    c: &SshConnection,
    seed: Option<&Secret>,
    now: u64,
) -> Result<Linked> {
    c.check()?;
    if let Some(s) = seed {
        check_seed(s)?;
    }
    if super::root(capabilities_config)
        .join(c.id.as_str())
        .symlink_metadata()
        .is_ok()
    {
        bail!("another of your connections is called {} already", c.id);
    }
    let root = root(capabilities_config);
    private_dir(&root)?;
    let _one_at_a_time = crate::atomic::Locked::take(&root)?;
    let dir = root.join(c.id.as_str());
    let had = read_one(&dir, c.id.as_str()).ok();
    let seed = match (seed, &had) {
        (Some(_), Some(_)) => bail!("{} has its key already", c.id),
        (None, None) => bail!("{} has no key yet", c.id),
        (Some(s), None) => s.clone(),
        (None, Some(h)) => h.seed.clone(),
    };
    private_dir(&dir)?;
    let json = serde_json::to_vec_pretty(c).context("writing an SSH connection")?;
    crate::atomic::replace(&dir.join(CONNECTION), &json, Some(0o600))?;
    let linked_at = match &had {
        Some(h) => h.linked_at,
        None => {
            crate::atomic::replace(
                &dir.join(LINKED_AT),
                now.to_string().as_bytes(),
                Some(0o600),
            )?;
            now
        }
    };
    // **The key last**: until it's there, the connection isn't linked.
    if had.is_none() {
        crate::atomic::replace(&dir.join(KEY), seed.expose().as_bytes(), Some(0o600))?;
    }
    Ok(Linked {
        connection: c.clone(),
        seed,
        linked_at,
    })
}

/// **The person's SSH connections**, by id. One whose directory this build
/// can't read is left out, and said in what's returned beside them.
pub fn load(capabilities_config: &Path) -> (Vec<Linked>, Vec<(String, String)>) {
    let mut found = Vec::new();
    let mut skipped = Vec::new();
    for e in std::fs::read_dir(root(capabilities_config))
        .into_iter()
        .flatten()
        .flatten()
    {
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        match read_one(&e.path(), &name) {
            Ok(l) => found.push(l),
            Err(why) => skipped.push((name, format!("{why:#}"))),
        }
    }
    found.sort_by(|a, b| a.connection.id.cmp(&b.connection.id));
    (found, skipped)
}

/// **Which of its person's agents may use SSH connection `id`** (#1708), as
/// any connection's list ([`super::agents_in`]): `None` is every one.
pub fn agents_of(capabilities_config: &Path, id: &Id) -> Option<Vec<String>> {
    super::agents_in(&root(capabilities_config).join(id.as_str()))
}

/// **Name which of its person's agents may use SSH connection `id`**
/// (#1708), one change at a time; `None` is every one of them.
pub fn set_agents(capabilities_config: &Path, id: &Id, agents: Option<&[String]>) -> Result<()> {
    let root = root(capabilities_config);
    let dir = root.join(id.as_str());
    if !dir.is_dir() {
        bail!("{id} isn't connected");
    }
    let _one_at_a_time = crate::atomic::Locked::take(&root)?;
    super::write_agents_in(&dir, agents)
}

/// **Forget SSH connection `id`**: its key first, so a crash between leaves
/// leftovers [`load`] skips, then its directory. Whether there was one.
pub fn unlink(capabilities_config: &Path, id: &Id) -> Result<bool> {
    let root = root(capabilities_config);
    let dir = root.join(id.as_str());
    if dir.symlink_metadata().is_err() {
        return Ok(false);
    }
    let _one_at_a_time = crate::atomic::Locked::take(&root)?;
    super::remove_if_there(&dir.join(KEY))?;
    std::fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))?;
    Ok(true)
}

fn read_one(dir: &Path, name: &str) -> Result<Linked> {
    let text = read_bounded(&dir.join(CONNECTION), 64 * 1024)
        .context("no SSH connection this build reads")?;
    let connection: SshConnection = serde_json::from_str(&text)
        .context("an SSH connection this build doesn't read: an older or newer build's")?;
    connection
        .check()
        .context("an SSH connection this build won't use")?;
    if connection.id.as_str() != name {
        bail!(
            "its connection is {}'s, in another's directory",
            connection.id
        );
    }
    let raw = read_bounded(&dir.join(KEY), 66).context("no key: not linked, or not finished")?;
    let seed = Secret::from(raw.trim_end_matches(['\n', '\r']));
    check_seed(&seed).context("its key isn't one the broker can use")?;
    let linked_at = read_bounded(&dir.join(LINKED_AT), 32)
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0);
    Ok(Linked {
        connection,
        seed,
        linked_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOx0wd4m4zEhSYV0hQGZ6Yk4sT3U5HtnN4vT5bTq3H3S";

    fn home() -> SshConnection {
        SshConnection {
            id: Id::parse("home").unwrap(),
            name: "Home server".into(),
            servers: vec![SshServer {
                name: "home".into(),
                address: "100.101.102.103".into(),
                port: 22,
                users: vec!["jexample".into()],
                host_keys: vec![ED.into()],
            }],
            groups: false,
        }
    }

    fn seed(n: u8) -> Secret {
        Secret::from(format!("{n:02x}").repeat(32).as_str())
    }

    fn refused(change: impl FnOnce(&mut SshConnection), why: &str) {
        let mut c = home();
        change(&mut c);
        let e = format!("{:#}", c.check().expect_err(why));
        assert!(e.contains(why), "{e:?} for {why:?}");
    }

    /// **What's checked**, each alone: the names, the address, the port,
    /// the users and the host keys.
    #[test]
    fn an_ssh_connection_is_checked() {
        home().check().unwrap();
        refused(|c| c.servers.clear(), "no server");
        refused(|c| c.servers.push(c.servers[0].clone()), "names home twice");
        refused(
            |c| c.servers[0].name = "Home".into(),
            "isn't a server's name",
        );
        refused(|c| c.servers[0].name = "-x".into(), "isn't a server's name");
        refused(
            |c| c.servers[0].address = "-oProxyCommand=x".into(),
            "isn't a server's address",
        );
        refused(
            |c| c.servers[0].address = "-oProxyCommand".into(),
            "isn't a server's address",
        );
        refused(
            |c| c.servers[0].address = "home %h".into(),
            "isn't a server's address",
        );
        refused(
            |c| c.servers[0].address = "a\nb".into(),
            "isn't a server's address",
        );
        refused(|c| c.servers[0].port = 0, "port is 0");
        refused(|c| c.servers[0].users.clear(), "names no user");
        refused(
            |c| c.servers[0].users = vec!["root -x".into()],
            "isn't a user",
        );
        refused(
            |c| c.servers[0].users = vec!["a".into(), "a".into()],
            "names a twice",
        );
        refused(|c| c.servers[0].host_keys.clear(), "pins no host key");
        refused(
            |c| c.servers[0].host_keys = vec![ED.into(), ED.into()],
            "one host key twice",
        );
        refused(
            |c| c.servers[0].host_keys = vec!["ssh-dss AAAAB3NzaC1kc3M=".into()],
            "can't check",
        );
        refused(
            |c| c.servers[0].host_keys = vec!["ssh-ed25519 AA AA".into()],
            "one space",
        );
        refused(
            |c| c.servers[0].host_keys = vec!["ssh-ed25519 AA$A".into()],
            "isn't base64",
        );
        refused(|c| c.name = " ".into(), "its name is empty");
        let mut ok = home();
        ok.servers[0].users = vec!["_svc".into(), "git.bot".into()];
        ok.servers[0].address = "fd7a:115c:a1e0::1".into();
        ok.check().unwrap();
    }

    /// **Linked, loaded and forgotten**, its key made once and kept when
    /// it's described again, and its id one no other connection has.
    #[test]
    fn it_is_linked_loaded_and_unlinked() {
        let cfg = crate::test_support::scratch("ponto-ssh-link");
        let id = Id::parse("home").unwrap();
        assert!(
            link(&cfg, &home(), None, 5).is_err(),
            "a new one with no key"
        );
        let l = link(&cfg, &home(), Some(&seed(1)), 5).unwrap();
        assert_eq!(l.seed, seed(1));
        assert!(
            link(&cfg, &home(), Some(&seed(2)), 6).is_err(),
            "a second key"
        );
        let mut more = home();
        more.servers[0].users.push("git".into());
        let again = link(&cfg, &more, None, 7).unwrap();
        assert_eq!((again.seed.clone(), again.linked_at), (seed(1), 5));
        let (all, skipped) = load(&cfg);
        assert_eq!(all, vec![again]);
        assert!(skipped.is_empty());
        let key = std::fs::metadata(root(&cfg).join("home").join(KEY)).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(key.permissions().mode() & 0o777, 0o600);
        assert!(unlink(&cfg, &id).unwrap());
        assert!(!unlink(&cfg, &id).unwrap());
        assert!(load(&cfg).0.is_empty());
        // An ordinary connection's id is taken.
        std::fs::create_dir_all(super::super::root(&cfg).join("home")).unwrap();
        let e = format!("{:#}", link(&cfg, &home(), Some(&seed(1)), 5).unwrap_err());
        assert!(e.contains("called home already"), "{e}");
    }

    /// **A directory it can't read is left out, and said**: no key yet, a
    /// bad seed, and another's connection in its directory.
    #[test]
    fn what_it_cant_read_is_left_out_and_said() {
        let cfg = crate::test_support::scratch("ponto-ssh-skip");
        link(&cfg, &home(), Some(&seed(1)), 5).unwrap();
        let dir = root(&cfg).join("home");
        std::fs::write(dir.join(KEY), "not hex").unwrap();
        let (all, skipped) = load(&cfg);
        assert!(all.is_empty());
        assert!(
            skipped[0].1.contains("isn't one the broker can use"),
            "{skipped:?}"
        );
        std::fs::remove_file(dir.join(KEY)).unwrap();
        assert!(load(&cfg).1[0].1.contains("no key"));
        std::fs::write(dir.join(KEY), seed(1).expose()).unwrap();
        std::fs::rename(&dir, root(&cfg).join("other")).unwrap();
        assert!(load(&cfg).1[0].1.contains("another's directory"));
    }
}
