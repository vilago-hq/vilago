//! **A connection by hand** (the design's "Where a description comes from",
//! 3): the person's own form, for a service the catalog doesn't have.
//!
//! **The harness writes the description from the form's fields**, so what
//! the person had no way to choose is the harness's: a web API, a pasted
//! token, `origin: by_hand` and terms not checked, with no revocation
//! endpoint. [`Description::check`] then refuses "read and change freely",
//! which only a catalog entry is offered.
//!
//! **Or a remote MCP server** (step 9c): given its `https://` address, the
//! server is the connection, and the address's host its one host.
//!
//! **Or a local one** (step 10a3): a program the harness installs in the
//! server's own directory, at its exact version, and runs there in a
//! sandbox of its own. Its key goes to the hosts the form names, through
//! the way out, and nowhere else.

use super::{
    catalog, Binary, Description, Engine, Host, Id, Kind, Origin, Placeholder, Placement,
    PrivateHost, Rule, Shape, Terms, TestRequest, ID_MAX,
};
use anyhow::{Context as _, Result};
use serde::Deserialize;

/// **What the form asks**, as the person typed it, and as the Tasks app
/// seals it beside the key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Form {
    pub name: String,
    pub about: String,
    /// Host names, such as `api.example.com`.
    pub hosts: Vec<String>,
    /// Their own host, as `http://name:port`.
    pub private_host: Option<String>,
    pub placement: Option<Placement>,
    /// The variables agents find the placeholder in.
    pub env: Vec<String>,
    /// A `GET` that only works with the key, such as `/api/me`.
    pub test_path: Option<String>,
    /// **A remote MCP server's address**, `https://mcp.example.com/mcp`
    /// (step 9c): the connection is that server.
    pub mcp_url: Option<String>,
    /// **A local MCP server's program** (step 10a3): the connection is that
    /// server, run on the install.
    pub local: Option<Local>,
}

/// **A program the harness installs and runs as an MCP server** (step 10a3),
/// as the person typed it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Local {
    /// mise's name for it: `github:github/github-mcp-server`.
    pub tool: String,
    /// Its exact version: `0.20.1`.
    pub version: String,
    /// Its program's name, then its arguments: `github-mcp-server`,
    /// `stdio`. The harness finds the program in what it installed.
    pub command: Vec<String>,
    /// **The values its environment is given**, each `NAME=value`, with
    /// `{key}` where its key goes.
    pub env: Vec<String>,
    /// Other hosts it reaches, each `host:port`.
    pub reach: Vec<String>,
    /// **Installed now, though its version is under a week old** (step
    /// 10b4): its person said so. Its dependencies are then the newest its
    /// ranges allow, not a week's.
    pub now: bool,
}

impl Local {
    /// **Its kind**: the program by its name, the values by theirs, and its
    /// key somewhere in them.
    fn kind(&self) -> anyhow::Result<Kind> {
        let mut command: Vec<String> = self.command.iter().map(|a| a.trim().to_string()).collect();
        command.retain(|a| !a.is_empty());
        // **An MCPB bundle's manifest says what runs** (step 10b4b), so its
        // person names nothing.
        if self.tool.trim().starts_with("mcpb:") && !command.is_empty() {
            anyhow::bail!("its bundle's manifest says how it starts: leave that empty");
        }
        // **Its program by name**: the harness finds it in what it installed,
        // so it's a name, never a path.
        let named = command
            .first()
            .map_or(self.tool.trim().starts_with("mcpb:"), |p| {
                p != "." && p != ".." && !p.contains('/') && p.bytes().all(|b| b.is_ascii_graphic())
            });
        if !named {
            anyhow::bail!(
                "say its program's name, such as github-mcp-server, as its release names it"
            );
        }
        let mut env = std::collections::BTreeMap::new();
        for line in self.env.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
            let (k, v) = line
                .split_once('=')
                .with_context(|| format!("{line:?} isn't NAME=value"))?;
            if env
                .insert(k.trim().to_string(), v.trim().to_string())
                .is_some()
            {
                anyhow::bail!("{} is given twice", k.trim());
            }
        }
        // **{key} nowhere is a server that takes none** (step 10c2): it's
        // connected with no key pasted ([`Description::keyless`]).
        // **Its program's name, kept** (step 10b5): an update installs by it.
        // A bundle's command is empty here, so it has none.
        let program = command.first().cloned();
        Ok(Kind::LocalMcp {
            command,
            env,
            reach: self
                .reach
                .iter()
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty())
                .collect(),
            any_host: false,
            binary: Some(Binary {
                tool: self.tool.trim().to_string(),
                version: self.version.trim().to_string(),
            }),
            runtime: None,
            tree: None,
            // **Its "now", kept** (step 10b5): its update's card says it again.
            program,
            now: self.now,
            dir: None,
        })
    }
}

impl Form {
    /// **The description this form makes**, as connection `id` with the
    /// person's rule and groups switch, or what's wrong with the form.
    pub fn describe(&self, id: Id, rule: Rule, groups: bool) -> Result<Description> {
        let hosts = self
            .hosts
            .iter()
            .map(|h| Host::parse(h.trim()))
            .collect::<Result<Vec<_>>>()?;
        let private_host = self
            .private_host
            .as_deref()
            .map(|h| PrivateHost::parse(h.trim()))
            .transpose()?;
        let placement = self
            .placement
            .clone()
            .context("the form doesn't say where the key goes")?;
        // **An MCP server by hand** (step 9c): its address's host is its one
        // host. Agents call its tools through the harness, so they see no
        // variable for it, and its check is listing them.
        let mcp = self
            .mcp_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty());
        let (kind, hosts) = match (mcp, &self.local) {
            (Some(_), Some(_)) => {
                anyhow::bail!(
                    "an MCP server is at an address or a program on this machine, not both"
                )
            }
            // **A local MCP server by hand** (step 10a3): its key goes to the
            // hosts named, through the server. Agents call its tools through
            // the harness, so they see no variable, and its check is listing
            // them.
            (None, Some(l)) => {
                if private_host.is_some() {
                    anyhow::bail!(
                        "a program's MCP server reaches its hosts through the way out, not on \
                         your own network"
                    );
                }
                if !self.env.is_empty() {
                    anyhow::bail!(
                        "agents call an MCP server's tools through the harness, so it names no \
                         variables"
                    );
                }
                if self.test_path.is_some() {
                    anyhow::bail!(
                        "an MCP server is checked by listing its tools, so it takes no path"
                    );
                }
                (l.kind()?, hosts)
            }
            (None, None) => (Kind::WebApi, hosts),
            (Some(url), None) => {
                let host = super::https_host(url).context("its MCP server's address")?;
                if private_host.is_some() {
                    anyhow::bail!(
                        "an MCP server is reached at its https:// address, not on your own network"
                    );
                }
                if hosts.iter().any(|h| *h != host) {
                    anyhow::bail!("an MCP server's key goes only to its own address, {host}");
                }
                if !self.env.is_empty() {
                    anyhow::bail!(
                        "agents call an MCP server's tools through the harness, so it names no \
                         variables"
                    );
                }
                if self.test_path.is_some() {
                    anyhow::bail!(
                        "an MCP server is checked by listing its tools, so it takes no path"
                    );
                }
                (
                    Kind::RemoteMcp {
                        url: url.to_string(),
                    },
                    vec![host],
                )
            }
        };
        let d = Description {
            id,
            name: self.name.trim().to_string(),
            about: self.about.trim().to_string(),
            kind,
            engine: Engine::Token,
            hosts,
            private_host,
            placement,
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
            // **No lists by hand**: what a change is goes by the method.
            always_ask: vec![],
            reads: vec![],
            changes: vec![],
            groups,
            revoke: None,
            also: vec![],
            graphql: None,
            terms: Terms::NotChecked,
            origin: Origin::ByHand,
            asks: Default::default(),
        };
        d.check()?;
        Ok(d)
    }
}

/// **A new connection's id**, from its name: `my-service`, then
/// `my-service-2` and on. Never one of `taken` or a catalog entry's, so a
/// new connection never replaces a linked one, and a hand-made "GitHub"
/// leaves `github` for the catalog's.
pub fn fresh_id(name: &str, taken: &[Id]) -> Id {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    if !slug.starts_with(|c: char| c.is_ascii_lowercase()) {
        slug.insert_str(0, "c-");
    }
    // Room for a `-` and a number.
    slug.truncate(ID_MAX - 4);
    let slug = slug.trim_end_matches('-');
    let catalog: Vec<Id> = catalog::entries().iter().map(|e| e.id().clone()).collect();
    let free = |id: &Id| !taken.contains(id) && !catalog.contains(id);
    (1..)
        .map(|n| match n {
            1 => slug.to_string(),
            n => format!("{slug}-{n}"),
        })
        .filter_map(|s| Id::parse(&s).ok())
        .find(free)
        .expect("one of endless numbered ids is free")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> Form {
        Form {
            name: " Forgejo at work ".into(),
            about: "Our issues.".into(),
            hosts: vec!["Code.Example.COM ".into()],
            private_host: None,
            placement: Some(Placement::Header {
                name: "Authorization".into(),
                template: "token {}".into(),
            }),
            env: vec!["FORGEJO_TOKEN".into()],
            test_path: Some("/api/v1/user".into()),
            mcp_url: None,
            local: None,
        }
    }

    /// **A program's MCP server by hand** (step 10a3): installed at its
    /// version, its program by name and its key where `{key}` is, going to
    /// the hosts named. What the form can't say of one is refused.
    #[test]
    fn a_programs_mcp_server_by_hand_is_installed_at_its_version() {
        let local = || Form {
            name: "GitHub's MCP server".into(),
            hosts: vec!["api.github.com".into()],
            env: vec![],
            test_path: None,
            local: Some(Local {
                tool: " github:github/github-mcp-server ".into(),
                version: "0.20.1".into(),
                command: vec!["github-mcp-server".into(), "stdio".into(), " ".into()],
                env: vec![
                    "GITHUB_PERSONAL_ACCESS_TOKEN={key}".into(),
                    " GITHUB_TOOLSETS = repos,issues ".into(),
                ],
                reach: vec!["uploads.github.com:443".into()],
                now: false,
            }),
            ..form()
        };
        let d = local()
            .describe(id("gh-local"), Rule::default(), false)
            .unwrap();
        let Kind::LocalMcp {
            command,
            env,
            reach,
            any_host,
            binary,
            program,
            now,
            ..
        } = &d.kind
        else {
            panic!("{:?}", d.kind)
        };
        assert_eq!(command, &["github-mcp-server", "stdio"]);
        // **Kept for its update** (step 10b5).
        assert_eq!(program.as_deref(), Some("github-mcp-server"));
        assert!(!now);
        assert_eq!(env["GITHUB_PERSONAL_ACCESS_TOKEN"], "{key}");
        assert_eq!(env["GITHUB_TOOLSETS"], "repos,issues");
        assert_eq!(reach, &["uploads.github.com:443"]);
        assert!(!any_host);
        assert_eq!(
            binary,
            &Some(Binary {
                tool: "github:github/github-mcp-server".into(),
                version: "0.20.1".into()
            })
        );
        assert_eq!(d.hosts, vec![Host::parse("api.github.com").unwrap()]);
        assert!(d.test.is_none() && d.placeholder.env.is_empty());
        assert_eq!((d.origin, d.terms), (Origin::ByHand, Terms::NotChecked));
        let refused = |f: Form| {
            format!(
                "{:#}",
                f.describe(id("g"), Rule::default(), false).unwrap_err()
            )
        };
        let with = |change: &dyn Fn(&mut Local)| {
            let mut f = local();
            change(f.local.as_mut().unwrap());
            f
        };
        for (f, says) in [
            (with(&|l| l.version = "latest".into()), "exact version"),
            (with(&|l| l.version.clear()), "exact version"),
            (
                with(&|l| l.command = vec!["bin/server".into()]),
                "program's name",
            ),
            (
                with(&|l| l.command = vec!["/usr/bin/node".into()]),
                "program's name",
            ),
            (with(&|l| l.command.clear()), "program's name"),
            (with(&|l| l.env = vec!["TOKEN".into()]), "NAME=value"),
            (
                with(&|l| l.env.push("GITHUB_TOOLSETS=all".into())),
                "given twice",
            ),
            (
                with(&|l| l.env = vec!["HTTPS_PROXY={key}".into()]),
                "harness's",
            ),
            (
                with(&|l| l.reach = vec!["uploads.github.com".into()]),
                "reaches",
            ),
        ] {
            let said = refused(f);
            assert!(said.contains(says), "{says:?}: {said}");
        }
        // **{key} nowhere: a server that takes no key** (step 10c2), with
        // no host needed for it.
        let mut keyless = with(&|l| l.env = vec!["MEMORY_FILE_PATH=~/memory.jsonl".into()]);
        keyless.hosts.clear();
        let d = keyless.describe(id("g"), Rule::default(), false).unwrap();
        assert!(d.keyless() && d.hosts.is_empty());
        // **Its key in an argument** is as good as in a value.
        let mut f = with(&|l| {
            l.env.clear();
            l.command = vec!["server".into(), "--token={key}".into()];
        });
        f.describe(id("g"), Rule::default(), false).unwrap();
        // **"Now" is kept on it** (step 10b5; j2's N1 on #1493).
        let d = with(&|l| l.now = true)
            .describe(id("g"), Rule::default(), false)
            .unwrap();
        assert!(matches!(d.kind, Kind::LocalMcp { now: true, .. }));
        // **An MCPB bundle names nothing that runs** (step 10b4b): its
        // manifest says, once it's installed. Its key goes in a value.
        let bundle = |command: Vec<String>| {
            with(&|l| {
                l.tool = "mcpb:https://github.com/o/r/releases/download/v1/x.mcpb".into();
                l.version = "ab".repeat(32);
                l.command = command.clone();
                l.env = vec!["api_key={key}".into()];
            })
        };
        let d = bundle(vec![" ".into()])
            .describe(id("g"), Rule::default(), false)
            .unwrap();
        let Kind::LocalMcp {
            command,
            env,
            program,
            ..
        } = &d.kind
        else {
            panic!("{:?}", d.kind)
        };
        assert!(command.is_empty() && program.is_none());
        assert_eq!(env["api_key"], "{key}");
        let said = refused(bundle(vec!["node".into()]));
        assert!(
            said.contains("its bundle's manifest says how it starts"),
            "{said}"
        );
        let mut both = local();
        both.mcp_url = Some("https://api.githubcopilot.com/mcp/".into());
        assert!(refused(both).contains("not both"));
        f = local();
        f.private_host = Some("http://nas.local:8080".into());
        assert!(refused(f).contains("own network"));
        let mut f = local();
        f.env = vec!["GH_TOKEN".into()];
        assert!(refused(f).contains("no variables"));
        let mut f = local();
        f.test_path = Some("/user".into());
        assert!(refused(f).contains("listing its tools"));
        let mut f = local();
        f.hosts.clear();
        assert!(refused(f).contains("no host"));
    }

    /// **An MCP server by hand** (step 9c): the server is the connection,
    /// its address's host its one host, with no variables and no check
    /// path; anything else the form says of where the key goes is refused.
    #[test]
    fn an_mcp_server_by_hand_is_its_one_host() {
        let mcp = || Form {
            name: "GitHub's MCP server".into(),
            hosts: vec![],
            env: vec![],
            test_path: None,
            mcp_url: Some(" https://api.githubcopilot.com/mcp/ ".into()),
            ..form()
        };
        let d = mcp()
            .describe(id("gh-mcp"), Rule::default(), false)
            .unwrap();
        assert_eq!(
            d.kind,
            Kind::RemoteMcp {
                url: "https://api.githubcopilot.com/mcp/".into()
            }
        );
        assert_eq!(d.hosts, vec![Host::parse("api.githubcopilot.com").unwrap()]);
        assert!(d.test.is_none() && d.placeholder.env.is_empty());
        assert_eq!((d.origin, d.terms), (Origin::ByHand, Terms::NotChecked));
        // Its own host typed too is the same one.
        let mut f = mcp();
        f.hosts = vec!["api.githubcopilot.com".into()];
        assert_eq!(
            f.describe(id("g"), Rule::default(), false)
                .unwrap()
                .hosts
                .len(),
            1
        );
        let refused = |f: Form| {
            format!(
                "{:#}",
                f.describe(id("g"), Rule::default(), false).unwrap_err()
            )
        };
        let mut f = mcp();
        f.mcp_url = Some("http://api.githubcopilot.com/mcp/".into());
        assert!(refused(f).contains("https://"));
        let mut f = mcp();
        f.hosts = vec!["evil.example.com".into()];
        assert!(refused(f).contains("only to its own address, api.githubcopilot.com"));
        let mut f = mcp();
        f.private_host = Some("http://nas.local:8080".into());
        assert!(refused(f).contains("own network"));
        let mut f = mcp();
        f.env = vec!["GH_TOKEN".into()];
        assert!(refused(f).contains("no variables"));
        let mut f = mcp();
        f.test_path = Some("/me".into());
        assert!(refused(f).contains("listing its tools"));
        let mut f = mcp();
        f.mcp_url = Some("  ".into());
        assert!(
            refused(f).contains("no host"),
            "a blank address is no MCP server, and then no host"
        );
    }

    fn id(s: &str) -> Id {
        Id::parse(s).unwrap()
    }

    /// **What the person couldn't choose is the harness's**: a web API, a
    /// token, by hand, terms not checked.
    #[test]
    fn a_form_makes_a_hand_made_description() {
        let d = form()
            .describe(id("forgejo-at-work"), Rule::ReadOnly, true)
            .unwrap();
        assert_eq!(d.name, "Forgejo at work");
        assert_eq!(d.hosts, vec![Host::parse("code.example.com").unwrap()]);
        assert_eq!((d.kind, d.engine), (Kind::WebApi, Engine::Token));
        assert_eq!((d.origin, d.terms), (Origin::ByHand, Terms::NotChecked));
        assert_eq!((d.rule, d.groups), (Rule::ReadOnly, true));
        assert_eq!(d.test.unwrap().path, "/api/v1/user");
        assert_eq!(d.placeholder.env, vec!["FORGEJO_TOKEN".to_string()]);

        // Their own host, with no public one.
        let mut f = form();
        f.hosts.clear();
        f.private_host = Some("http://forgejo.lan:3000".into());
        let d = f.describe(id("f"), Rule::default(), false).unwrap();
        assert_eq!(
            d.private_host.unwrap().to_string(),
            "http://forgejo.lan:3000"
        );
    }

    /// **A form says what's wrong**, and never makes what only the catalog
    /// may.
    #[test]
    fn a_form_is_refused_for_what_its_missing_or_cant_say() {
        let refused = |f: Form, rule: Rule| f.describe(id("f"), rule, false).unwrap_err();
        // **By hand, it may change freely** (#2039, D8).
        form()
            .describe(id("f"), Rule::ReadAndChange, false)
            .unwrap();
        let mut f = form();
        f.hosts = vec!["https://code.example.com/api".into()];
        assert!(format!("{:#}", refused(f, Rule::default())).contains("code.example.com"));
        let mut f = form();
        f.hosts.clear();
        assert!(format!("{:#}", refused(f, Rule::default())).contains("no host"));
        let mut f = form();
        f.placement = None;
        assert!(format!("{:#}", refused(f, Rule::default())).contains("where the key goes"));
        let mut f = form();
        f.private_host = Some("http://8.8.8.8:80".into());
        assert!(format!("{:#}", refused(f, Rule::default())).contains("private"));
        let mut f = form();
        f.name = "  ".into();
        refused(f, Rule::default());
    }

    #[test]
    fn a_fresh_id_is_never_taken_or_the_catalogs() {
        assert_eq!(
            fresh_id("Forgejo at work!", &[]).as_str(),
            "forgejo-at-work"
        );
        assert_eq!(
            fresh_id("Forgejo at work", &[id("forgejo-at-work")]).as_str(),
            "forgejo-at-work-2"
        );
        assert_eq!(
            fresh_id("x", &[id("x"), id("x-2")]).as_str(),
            "x-3",
            "the next free number"
        );
        assert_eq!(
            fresh_id("GitHub", &[]).as_str(),
            "github-2",
            "github is the catalog's"
        );
        assert_eq!(fresh_id("2nd brain", &[]).as_str(), "c-2nd-brain");
        assert_eq!(fresh_id("日本", &[]).as_str(), "c", "no letters it can use");
        assert_eq!(fresh_id("", &[]).as_str(), "c");
        let long = fresh_id(&"a".repeat(100), &[]);
        assert!(long.as_str().len() <= ID_MAX - 4, "{long}");
        let next = fresh_id(&"a".repeat(100), std::slice::from_ref(&long));
        assert_eq!(next.as_str(), format!("{long}-2"));
    }
}
