//! **Which of agent-browser's Chrome arguments the harness passes** (#1110
//! LLD §4.3). An agent chooses them (`AGENT_BROWSER_ARGS`, `--args`), and
//! some make Chrome run a program of the caller's choosing
//! (`--renderer-cmd-prefix`, `--gpu-launcher`, `--utility-cmd-prefix`).
//! Chrome now runs outside the agent's sandbox, so an allowlist: the
//! arguments agent-browser builds itself (`cli/src/native/cdp/chrome.rs`,
//! `build_chrome_args`), and nothing else. Read from 0.39.1 (#1110), and
//! again from 0.44.0 (#2007), which adds two: `--disable-renderer-
//! backgrounding` and the `WebMCP` feature. **The nightly tool update runs a
//! new agent-browser's launch through [`read`] and [`moves_traffic`]**
//! (`toolupdate`), so one that adds another is held back, not let through.

use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

/// What agent-browser asked for: the profile folder it made, where the
/// harness writes `DevToolsActivePort`, and the arguments passed on.
#[derive(Debug, PartialEq)]
pub struct Read {
    pub profile: PathBuf,
    pub pass: Vec<String>,
}

/// Passed exactly as given.
const EXACT: &[&str] = &[
    "--disable-background-networking",
    "--disable-backgrounding-occluded-windows",
    "--disable-component-update",
    "--disable-default-apps",
    "--disable-dev-shm-usage",
    "--disable-hang-monitor",
    "--disable-popup-blocking",
    "--disable-prompt-on-repost",
    // **0.44.0's** (#2007): a background tab's renderer isn't given less of
    // the CPU. Scheduling alone: nothing it reaches, runs or trusts changes.
    "--disable-renderer-backgrounding",
    "--disable-sync",
    "--disable-vulkan-surface",
    "--enable-unsafe-swiftshader",
    "--enable-unsafe-webgpu",
    "--headless",
    "--hide-scrollbars",
    "--ignore-certificate-errors",
    "--metrics-recording-only",
    "--no-default-browser-check",
    "--no-first-run",
    "--start-maximized",
    "--use-mock-keychain",
];

/// Passed with whatever value they carry.
const VALUED: &[&str] = &[
    "--disable-features=",
    "--enable-features=",
    "--force-webrtc-ip-handling-policy=",
    "--headless=",
    "--password-store=",
    "--proxy-bypass-list=",
    "--proxy-server=",
    "--use-angle=",
    "--use-vulkan=",
    "--use-webgpu-adapter=",
    "--window-size=",
];

/// Dropped: the harness gives its own (`--remote-debugging-pipe`, and
/// `--no-sandbox` in the container).
const REPLACED: &[&str] = &["--remote-debugging-port=", "--no-sandbox"];

/// agent-browser's arguments, read: one absolute `--user-data-dir`, then
/// each argument passed, dropped, or refused with its name.
pub fn read(given: &[String]) -> Result<Read> {
    let mut profile: Option<PathBuf> = None;
    let mut pass = Vec::new();
    for a in given {
        if let Some(p) = a.strip_prefix("--user-data-dir=") {
            if profile.is_some() {
                bail!("--user-data-dir was given twice");
            }
            if !Path::new(p).is_absolute() {
                bail!("--user-data-dir={p} is not an absolute path");
            }
            profile = Some(PathBuf::from(p));
        } else if a == "--user-data-dir" {
            bail!("the profile must be given as --user-data-dir=<folder>");
        } else if REPLACED
            .iter()
            .any(|r| a == r || (r.ends_with('=') && a.starts_with(r)))
        {
            // The harness's own goes in its place.
        } else if EXACT.contains(&a.as_str()) || VALUED.iter().any(|v| a.starts_with(v)) {
            pass.push(a.clone());
        } else {
            let name = a.split('=').next().unwrap_or(a);
            bail!(
                "{name} isn't passed to Chrome: the harness passes only agent-browser's own \
                 arguments (#1110)"
            );
        }
    }
    let Some(profile) = profile else {
        bail!("Chrome needs --user-data-dir=<folder>, which agent-browser gives it");
    };
    Ok(Read { profile, pass })
}

/// **agent-browser's own features** (0.39.1's `build_chrome_args`, and
/// 0.44.0's): the network service pair, WebMCP's three (on by default), and
/// WebGPU's Vulkan. Any other may change what Chrome trusts, and features
/// can't all be known, so a Chrome given another can't take a login. Judged
/// one by one: 2b-2's trial found WebMCP's, which a whole-list match had
/// missed. **0.44.0 adds `WebMCP`** (#2007), the page API that WebMCP's
/// other two test and show in DevTools: a page offering its tools, which
/// moves no traffic and trusts no certificate. The relay still refuses
/// WebMCP's DevTools calls (`filter::ALLOWED`).
const OWN_ENABLED: &[&str] = &[
    "NetworkService",
    "NetworkServiceInProcess",
    "WebMCP",
    "WebMCPTesting",
    "DevToolsWebMCPSupport",
    "Vulkan",
];
const OWN_DISABLED: &[&str] = &["Translate"];

/// Whether each feature in a `--enable-features` or `--disable-features`
/// value is one of `own`.
fn only_own(value: &str, own: &[&str]) -> bool {
    value
        .split(',')
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .all(|f| own.contains(&f))
}

/// **Why a Chrome started with these arguments can't take a website login**
/// (Yuki, 2026-10-20, gate 2): one changes where its traffic goes, or which
/// certificates it trusts. `None` when none does. The PAC and
/// host-resolver flags never pass [`read`] at all.
pub fn moves_traffic(pass: &[String]) -> Option<String> {
    pass.iter().find_map(|a| {
        let name = a.split('=').next().unwrap_or(a);
        if a == "--ignore-certificate-errors"
            || a.starts_with("--proxy-server=")
            || a.starts_with("--proxy-bypass-list=")
        {
            Some(name.to_string())
        } else if a
            .strip_prefix("--enable-features=")
            .is_some_and(|v| !only_own(v, OWN_ENABLED))
            || a.strip_prefix("--disable-features=")
                .is_some_and(|v| !only_own(v, OWN_DISABLED))
        {
            Some(format!("{name} other than agent-browser's own"))
        } else {
            None
        }
    })
}

/// **What a person's Chrome of `version` says it is** (#t71, GameChanger,
/// 2026-10-25): its user agent, `Chrome/<major>.0.0.0` as Chrome gives it,
/// and `navigator.webdriver` off. Headless Chrome says `HeadlessChrome` and
/// sets `navigator.webdriver`, and a site may refuse it what it gives a
/// person: GameChanger's API answered a signed-in headless Chrome 403, and
/// the same login loaded the account with these two (MEASURED 2026-10-25,
/// agent-browser 0.39.1). The harness's own, each its own argument; an
/// agent's are refused by [`read`]. Yuki's call: a site that refuses headless
/// browsers on purpose is a terms question, and he chose this.
pub fn as_a_persons(version: &str) -> [String; 2] {
    let major = version.split('.').next().unwrap_or(version);
    [
        format!(
            "--user-agent=Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/{major}.0.0.0 Safari/537.36"
        ),
        "--disable-blink-features=AutomationControlled".to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    /// **What agent-browser 0.44.0 passes for a headless launch in the
    /// container** (#2007), as `build_chrome_args` builds it: MEASURED
    /// 2026-11-25, against a stand-in `chrome` that kept its argv, with
    /// `--no-sandbox` and `--disable-dev-shm-usage`, which it adds in a
    /// container. 0.43.0's is the same less `--disable-renderer-backgrounding`
    /// and the `WebMCP` feature ([`agent_browsers_0_43`]).
    fn agent_browsers() -> Vec<String> {
        s(&[
            "--remote-debugging-port=0",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-backgrounding-occluded-windows",
            "--disable-renderer-backgrounding",
            "--disable-component-update",
            "--disable-default-apps",
            "--disable-hang-monitor",
            "--disable-popup-blocking",
            "--disable-prompt-on-repost",
            "--disable-sync",
            "--disable-features=Translate",
            "--enable-features=NetworkService,NetworkServiceInProcess,WebMCP,WebMCPTesting,DevToolsWebMCPSupport",
            "--metrics-recording-only",
            "--password-store=basic",
            "--use-mock-keychain",
            "--headless=new",
            "--hide-scrollbars",
            "--enable-unsafe-swiftshader",
            "--user-data-dir=/ws/.tmp/agent-browser-chrome-1",
            "--window-size=1280,720",
            "--no-sandbox",
            "--disable-dev-shm-usage",
        ])
    }

    /// **What agent-browser 0.43.0 passes**, MEASURED as 0.44.0's was: what
    /// runs until the pin on 0.43.0 is lifted (#2007), so it still passes.
    fn agent_browsers_0_43() -> Vec<String> {
        agent_browsers()
            .into_iter()
            .filter(|a| a != "--disable-renderer-backgrounding")
            .map(|a| a.replace(",WebMCP,", ","))
            .collect()
    }

    /// **0.43.0's and 0.44.0's own arguments each pass** (#2007), and
    /// neither moves Chrome's traffic, so either one's Chrome can take a
    /// website login.
    #[test]
    fn agent_browser_0_43s_and_0_44s_own_arguments_pass_and_take_a_login() {
        for (v, given) in [
            ("0.43.0", agent_browsers_0_43()),
            ("0.44.0", agent_browsers()),
        ] {
            let r = read(&given).unwrap_or_else(|e| panic!("{v}: {e:#}"));
            assert_eq!(r.pass.len(), given.len() - 3, "{v}");
            assert_eq!(moves_traffic(&r.pass), None, "{v}");
        }
        assert_eq!(agent_browsers_0_43().len(), agent_browsers().len() - 1);
    }

    #[test]
    fn agent_browsers_own_arguments_pass_but_the_port_and_sandbox_flag() {
        let r = read(&agent_browsers()).unwrap();
        assert_eq!(r.profile, PathBuf::from("/ws/.tmp/agent-browser-chrome-1"));
        assert!(!r
            .pass
            .iter()
            .any(|a| a.starts_with("--remote-debugging-port")));
        assert!(
            !r.pass.iter().any(|a| a == "--no-sandbox"),
            "the harness gives its own"
        );
        assert!(!r.pass.iter().any(|a| a.starts_with("--user-data-dir")));
        assert_eq!(r.pass.len(), agent_browsers().len() - 3);
    }

    #[test]
    fn an_argument_that_runs_a_program_is_refused_by_name() {
        for bad in [
            "--renderer-cmd-prefix=/bin/sh -c x",
            "--gpu-launcher=/bin/sh",
            "--utility-cmd-prefix=x",
            "--load-extension=/ws/ext",
            "--allow-file-access-from-files",
            "--remote-debugging-address=0.0.0.0",
        ] {
            let mut a = agent_browsers();
            a.push(bad.into());
            let e = format!("{:#}", read(&a).unwrap_err());
            assert!(e.contains(bad.split('=').next().unwrap()), "{e}");
            assert!(e.contains("isn't passed to Chrome"), "{e}");
        }
    }

    /// **The harness says its Chrome is a person's Chrome of its version**
    /// (#t71): the major of the copy that runs, no `HeadlessChrome`, and
    /// `navigator.webdriver` off.
    #[test]
    fn the_harness_says_its_chrome_is_a_persons_of_its_version() {
        let [ua, blink] = as_a_persons("155.0.8059.84");
        assert_eq!(
            ua,
            "--user-agent=Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/155.0.0.0 Safari/537.36"
        );
        assert_eq!(blink, "--disable-blink-features=AutomationControlled");
        assert!(as_a_persons("156.0.1.2")[0].contains(" Chrome/156.0.0.0 "));
    }

    /// **Only the harness says it** (deploy's review): an agent's user agent
    /// or blink features are refused by name, so no turn can say its Chrome
    /// is something else, or put `navigator.webdriver` back.
    #[test]
    fn an_agent_cant_say_what_its_chrome_is() {
        for bad in [
            "--user-agent=HeadlessChrome",
            "--disable-blink-features=Other",
            "--enable-blink-features=AutomationControlled",
        ] {
            let mut a = agent_browsers();
            a.push(bad.into());
            let e = format!("{:#}", read(&a).unwrap_err());
            assert!(e.contains(bad.split('=').next().unwrap()), "{e}");
            assert!(e.contains("isn't passed to Chrome"), "{e}");
        }
    }

    #[test]
    fn chrome_needs_one_absolute_profile() {
        let e = |v: &[&str]| format!("{:#}", read(&s(v)).unwrap_err());
        assert!(e(&["--headless=new"]).contains("agent-browser gives it"));
        assert!(e(&["--user-data-dir=rel"]).contains("not an absolute path"));
        assert!(e(&["--user-data-dir=/a", "--user-data-dir=/b"]).contains("twice"));
        assert!(e(&["--user-data-dir", "/a"]).contains("--user-data-dir=<folder>"));
    }

    #[test]
    fn agent_browsers_own_arguments_dont_move_traffic() {
        assert_eq!(moves_traffic(&read(&agent_browsers()).unwrap().pass), None);
    }

    /// **WebGPU's preset** (`--enable-webgpu`): Vulkan, agent-browser's own.
    #[test]
    fn agent_browsers_webgpu_features_dont_move_traffic() {
        let mut a = agent_browsers();
        for x in a.iter_mut().filter(|x| x.starts_with("--enable-features=")) {
            x.push_str(",Vulkan");
        }
        assert_eq!(moves_traffic(&read(&a).unwrap().pass), None);
    }

    #[test]
    fn a_proxy_a_certificate_override_or_other_features_move_traffic() {
        for (extra, named) in [
            ("--ignore-certificate-errors", "--ignore-certificate-errors"),
            ("--proxy-server=http://10.0.0.1:443", "--proxy-server"),
            ("--proxy-bypass-list=<-loopback>", "--proxy-bypass-list"),
            (
                "--enable-features=NetworkService,Other",
                "--enable-features",
            ),
            ("--disable-features=Translate,Other", "--disable-features"),
        ] {
            let mut a = agent_browsers();
            a.push(extra.into());
            let why = moves_traffic(&read(&a).unwrap().pass).unwrap_or_default();
            assert!(why.contains(named), "{extra}: {why:?}");
        }
    }
}
