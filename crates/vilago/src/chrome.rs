//! **`vilago chrome`: agent-browser's browser, which the harness runs**
//! (#1110 LLD §4.1). agent-browser runs it through the `chrome` shim
//! (`cli::write_shims`; `AGENT_BROWSER_EXECUTABLE_PATH` in the container,
//! `prompt::cli_env`). It asks the harness for a Chrome with `chrome_start`,
//! over the turn's tool socket, as `mxr` asks for mail. The harness starts
//! Chrome outside the agent's sandbox, in a domain of its own
//! (`vilago_browser`), and writes where its relay is into agent-browser's
//! `DevToolsActivePort`. This then holds the relay's hold until Chrome ends.
//! agent-browser takes this process for Chrome, and kills it to close it.
//! Until #1110 this execed Chrome itself in a second Landlock domain
//! (#1067); that domain is `vilago_browser::domain` now.

use anyhow::{bail, Context as _, Result};
use std::io::{Read as _, Write as _};
use std::path::Path;

/// What the shim asked: `chrome [--no-sandbox] [--verbose] -- <Chrome's
/// arguments>`.
#[derive(Debug, Default, PartialEq)]
struct Asked {
    verbose: bool,
    chrome_args: Vec<String>,
}

fn parse(argv: &[String]) -> Result<Asked> {
    let mut asked = Asked::default();
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            // The shim still says it in the container (#1067). The harness
            // decides now, and gives Chrome its own.
            "--no-sandbox" => {}
            "--verbose" => asked.verbose = true,
            "--" => {
                asked.chrome_args = it.by_ref().cloned().collect();
                return Ok(asked);
            }
            other => bail!("unknown argument {other:?}: Chrome's own go after `--`"),
        }
    }
    bail!("no `--` before Chrome's arguments")
}

/// What `chrome_start` answers: the relay's port, and the hold key.
#[derive(Debug, PartialEq)]
struct Started {
    port: u16,
    hold: String,
}

fn started(text: &str) -> Result<Started> {
    let v: serde_json::Value =
        serde_json::from_str(text).with_context(|| format!("not chrome_start's answer: {text}"))?;
    let port = v["port"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .context("chrome_start named no port")?;
    let hold = v["hold"]
        .as_str()
        .filter(|h| h.len() == 32 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .context("chrome_start named no hold")?;
    Ok(Started {
        port,
        hold: hold.to_string(),
    })
}

/// **`vilago chrome`**: ask for a Chrome and hold it, or say why not. The
/// status is 1 either way, as Chrome's would be once it is gone.
pub(crate) fn launch(argv: &[String]) -> i32 {
    match ask(argv) {
        Err(e) => {
            eprintln!("vilago chrome: {e:#}. Chrome was not started.");
            1
        }
        Ok(s) => {
            hold(&s);
            eprintln!("vilago chrome: Chrome ended.");
            1
        }
    }
}

fn ask(argv: &[String]) -> Result<Started> {
    let asked = parse(argv)?;
    let pointer = std::env::var_os(crate::cli::TOOLS_POINTER)
        .filter(|p| !p.is_empty())
        .context("there is no turn to ask: agent-browser runs this inside an agent's turn")?;
    let text = crate::cli::tools_call(
        Path::new(&pointer),
        "chrome_start",
        &serde_json::json!({ "args": asked.chrome_args }),
    )?;
    let s = started(&text)?;
    if asked.verbose {
        eprintln!(
            "vilago chrome: the harness started Chrome; its relay is on 127.0.0.1:{}",
            s.port
        );
    }
    Ok(s)
}

/// **Hold until Chrome ends**: the relay answers the hold, and closes it
/// when Chrome ends.
fn hold(s: &Started) {
    let Ok(mut c) = std::net::TcpStream::connect(("127.0.0.1", s.port)) else {
        return;
    };
    if write!(
        c,
        "GET /vilago/hold/{} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        s.hold
    )
    .is_err()
    {
        return;
    }
    let mut sink = Vec::new();
    let _ = c.read_to_end(&mut sink);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_shims_arguments_are_read_and_chromes_are_passed_whole() {
        let a = parse(&args(&[
            "--no-sandbox",
            "--",
            "--user-data-dir=/p",
            "--home",
            "x",
        ]))
        .unwrap();
        assert!(!a.verbose);
        assert_eq!(a.chrome_args, args(&["--user-data-dir=/p", "--home", "x"]));
        assert!(parse(&args(&["--verbose", "--"])).unwrap().verbose);
        assert!(
            parse(&args(&["--user-data-dir=/p"])).is_err(),
            "Chrome's come after --"
        );
        assert!(
            parse(&args(&["--without", "udp", "--"])).is_err(),
            "the trial's narrowing is gone"
        );
    }

    #[test]
    fn chrome_starts_answer_is_read_or_refused() {
        let ok = started(r#"{"port":40001,"hold":"0123456789abcdef0123456789abcdef"}"#).unwrap();
        assert_eq!(
            ok,
            Started {
                port: 40001,
                hold: "0123456789abcdef0123456789abcdef".into()
            }
        );
        for bad in [
            r#"{"port":40001}"#,
            r#"{"port":70000,"hold":"0123456789abcdef0123456789abcdef"}"#,
            r#"{"port":1,"hold":"short"}"#,
            "not json",
        ] {
            assert!(started(bad).is_err(), "{bad}");
        }
    }

    /// Chrome's devices are ones every agent has (#1067): the check that
    /// went from `vilago_browser`, which can't see `DEV_NODES`.
    #[test]
    fn chrome_devices_are_an_agents() {
        for dev in vilago_browser::domain::DEVICES {
            assert!(crate::turn::DEV_NODES.contains(&dev), "{dev}");
        }
    }

    #[test]
    fn the_container_is_named_alike_on_both_sides() {
        assert_eq!(vilago_browser::IN_CONTAINER, crate::reauth::IN_CONTAINER);
    }
}
