//! **PR 1 in an image, without a turn** (#1110; an example, not shipped).
//! agent-browser runs this as its browser (`AGENT_BROWSER_EXECUTABLE_PATH`).
//! It does what `chrome_start` and `vilago chrome` do together: the host
//! starts Chrome, writes `DevToolsActivePort`, and this holds. The tool
//! socket between them is the launcher test's (`vilago/tests/chrome_launcher.rs`).
//!
//! **`trial fetch` first**, as the harness's keeper fetches at boot: a
//! first launch that fetched Chrome itself would take far longer than
//! agent-browser waits for a browser (MEASURED in the first trial, #1110).

use std::io::{Read as _, Write as _};

fn main() {
    let home = std::path::PathBuf::from(std::env::var("TRIAL_HOME").expect("TRIAL_HOME"));
    if std::env::args().nth(1).as_deref() == Some("fetch") {
        match vilago_browser::copy::fetch(&home.join("chrome")) {
            Ok(v) => {
                eprintln!("trial: fetched Chrome {v}");
                std::process::exit(0)
            }
            Err(e) => {
                eprintln!("trial: fetch failed: {e:#}");
                std::process::exit(1)
            }
        }
    }
    let args: Vec<String> = std::env::args().skip_while(|a| a != "--").skip(1).collect();
    let ws = std::path::PathBuf::from(std::env::var("TRIAL_WS").expect("TRIAL_WS"));
    let asked = vilago_browser::host::Asked {
        instance: "trial",
        turn: "trial",
        workspace: &ws,
        chrome_args: &args,
    };
    match vilago_browser::host::start(&home, asked) {
        Err(e) => {
            eprintln!("trial: {e:#}");
            std::process::exit(1)
        }
        Ok(s) => {
            eprintln!(
                "trial: Chrome started; the relay is on 127.0.0.1:{}",
                s.port
            );
            let mut c = std::net::TcpStream::connect(("127.0.0.1", s.port)).unwrap();
            write!(c, "GET /vilago/hold/{} HTTP/1.1\r\nHost: x\r\n\r\n", s.hold).unwrap();
            let mut sink = Vec::new();
            let _ = c.read_to_end(&mut sink);
            eprintln!("trial: Chrome ended");
            std::process::exit(1)
        }
    }
}
