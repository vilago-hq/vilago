//! **One step of an install, confined** (Ponto steps 10b2 and 10b3): npm's
//! install, and uv's environment, install and bytecode, each a process of
//! its own, confined as a server is (j2's B3 on #1477).
//!
//! - **It writes only the server's new directory.** What's only for the
//!   install, a home and temporary files among it, is in a folder there,
//!   which its caller removes after.
//! - **It reads its runtimes**, `/usr`, the system's OpenSSL config and,
//!   where it reaches anything, the install's CA.
//! - **Its one way out is a grant that reaches the hosts it names and
//!   nothing else**, reading only, with no key, taken back as it ends. A
//!   step that names none has no grant and no port at all.
//! - No listening, its environment cleared, and [`STEP_WITHIN`] at most.

use super::{dies_with_the_harness, end, exited, spawn};
use anyhow::{bail, Context as _, Result};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use vilago_core::HumanId;
use vilago_proxy::{Call, CallMode, Grant, HostPort, Secret};

/// How long one step may take, its downloads included.
pub(super) const STEP_WITHIN: Duration = Duration::from_secs(300);
/// The most of a step's output a failure quotes.
const SAID_MAX: usize = 1500;
/// How long its output is waited for once it's ended.
const SAID_WITHIN: Duration = Duration::from_secs(5);

/// **The way out a step is given**: its proxy's URL, naming its grant, and
/// the install's CA bundle. None for a step that reaches nothing.
pub(super) struct Given {
    pub(super) way_out: Option<(String, PathBuf)>,
}

impl Given {
    /// The URL its grant is reached at.
    pub(super) fn url(&self) -> &str {
        self.way_out.as_ref().map_or("", |(u, _)| u.as_str())
    }

    /// The CA bundle its way out's certificates verify against.
    pub(super) fn bundle(&self) -> &Path {
        self.way_out
            .as_ref()
            .map_or(Path::new("/dev/null"), |(_, b)| b.as_path())
    }
}

/// **One step**: whose install, where it writes, what it reads and reaches,
/// and how it's named when it fails.
pub(super) struct Step<'a> {
    pub(super) home: &'a Path,
    pub(super) person: &'a HumanId,
    pub(super) id: &'a str,
    /// The server's new directory, the one it writes.
    pub(super) dir: &'a Path,
    /// What's only for the install, in `dir`: its home and temp files.
    pub(super) scratch: &'a Path,
    /// Its runtimes' directories, read-only, each one's `bin` on its `PATH`;
    /// or a program, read-only, as itself.
    pub(super) reads: Vec<PathBuf>,
    /// The hosts it may reach, on 443. None: no network at all.
    pub(super) reach: Vec<&'static str>,
    /// What runs, as a person reads it: `npm`, `uv`, `Python`.
    pub(super) what: &'static str,
    /// What it does: `install @x/y@1.2.3`.
    pub(super) doing: String,
    /// Which of its output's lines say why it failed.
    pub(super) says_why: fn(&str) -> bool,
}

impl Step<'_> {
    /// **Runs what `make` builds**, confined as above, to its end. `make`
    /// gives its program and arguments; its environment, its stdio and its
    /// confinement are set here.
    pub(super) fn run(&self, make: impl FnOnce(&Given) -> Command) -> Result<()> {
        let mut sb = vilago_sandbox::Sandbox::new().ro("/usr");
        for r in &self.reads {
            sb = sb.ro(r);
        }
        for p in ["/etc/localtime", "/etc/ssl/openssl.cnf", "/lib", "/lib64"] {
            if Path::new(p).exists() {
                sb = sb.ro(p);
            }
        }
        // **A grant for its hosts alone**, held as it runs.
        let mut lease = None;
        let given = if self.reach.is_empty() {
            Given { way_out: None }
        } else {
            let (addr, trust) = crate::proxy::way_out(self.home).with_context(|| {
                format!(
                    "{} reaches its index through the way out, which isn't running",
                    self.what
                )
            })?;
            let turn = format!(
                "install.{}.{}.{}",
                self.person.0,
                self.id,
                &crate::proxy::random_hex()[..12]
            );
            let secret = Secret::new(crate::proxy::random_hex());
            lease = Some(crate::proxy::grant_call(
                self.home,
                Grant {
                    turn: turn.clone(),
                    secret: secret.clone(),
                    entries: vec![],
                    allowed: vec![],
                    pasted: Vec::new(),
                    call: Some(Call {
                        mode: CallMode::Reads,
                        reach: self
                            .reach
                            .iter()
                            .map(|h| HostPort {
                                host: (*h).into(),
                                port: 443,
                            })
                            .collect(),
                        any_host: false,
                    }),
                },
            )?);
            sb = sb.ro(&trust).connect_tcp(addr.port());
            let url = format!("http://{turn}:{}@{addr}", secret.expose());
            let bundle = crate::proxy::way_out_vars(&url, "", &trust)
                .into_iter()
                .find(|(k, _)| *k == "SSL_CERT_FILE")
                .map(|(_, v)| PathBuf::from(v))
                .context("the way out names no CA bundle")?;
            Given {
                way_out: Some((url, bundle)),
            }
        };
        let sb = sb
            .rw_dir_exact(self.dir)
            .rw("/dev/null")
            .rw("/dev/urandom")
            .own_proc()
            .no_listening()
            .build()
            .context("the install's sandbox")?;
        let mut path: Vec<String> = self
            .reads
            .iter()
            .filter(|r| r.is_dir())
            .map(|r| r.join("bin").display().to_string())
            .collect();
        path.push("/usr/bin:/bin".into());
        let mut cmd = make(&given);
        // **Its environment cleared** (j2's R3 on #1477): npm reads
        // `npm_config_*`, and uv `UV_*`, which no flag covers.
        cmd.env_clear()
            .env("PATH", path.join(":"))
            .env("HOME", self.scratch.join("home"))
            .env("TMPDIR", self.scratch.join("tmp"))
            .env("LANG", "C.UTF-8")
            .current_dir(self.dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some((url, _)) = &given.way_out {
            if let Some(trust) = crate::proxy::way_out(self.home).map(|(_, t)| t) {
                cmd.envs(crate::proxy::way_out_vars(url, "", &trust));
            }
        }
        dies_with_the_harness(&mut cmd);
        vilago_sandbox::below_the_harness(&mut cmd);
        sb.confine(&mut cmd);
        let mut child = spawn(cmd).with_context(|| format!("starting {}", self.what))?;
        let out = kept(child.stdout.take().map(|s| Box::new(s) as _));
        let err = kept(child.stderr.take().map(|s| Box::new(s) as _));
        let started = Instant::now();
        let status = loop {
            // **Its whole group ends with it** (j2's F1 on #1493): anything it
            // left running is killed before the harness reads the tree, and
            // before it's reaped, so its id can't be another's yet.
            if exited(child.id()) {
                end(child.id());
                break child
                    .wait()
                    .with_context(|| format!("waiting for {}", self.what))?;
            }
            if started.elapsed() > STEP_WITHIN {
                end(child.id());
                let _ = child.wait();
                bail!(
                    "{} didn't {} within {} s",
                    self.what,
                    self.doing,
                    STEP_WITHIN.as_secs()
                );
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        drop(lease);
        // **What it said, waited for a moment at most**: one that left its
        // pipes open in something outside its group can't hold the harness.
        let (out, err) = (
            out.recv_timeout(SAID_WITHIN).unwrap_or_default(),
            err.recv_timeout(SAID_WITHIN).unwrap_or_default(),
        );
        if !status.success() {
            let text = String::from_utf8_lossy(&err).into_owned() + &String::from_utf8_lossy(&out);
            let lines: Vec<&str> = text.lines().filter(|l| (self.says_why)(l)).collect();
            let why = if lines.is_empty() {
                text.trim().to_string()
            } else {
                lines.join("\n")
            };
            let why: String = why.chars().take(SAID_MAX).collect();
            bail!(
                "{} couldn't {} ({status}). It said:\n{}",
                self.what,
                self.doing,
                vilago_core::theirs::quoted(&why).trim_end()
            );
        }
        Ok(())
    }
}

/// **What a step writes**, read to its end on a thread of its own, its end
/// kept, which is what says why.
fn kept(r: Option<Box<dyn std::io::Read + Send>>) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        if let Some(mut r) = r {
            let mut buf = [0u8; 8192];
            while let Ok(n) = r.read(&mut buf) {
                if n == 0 {
                    break;
                }
                kept.extend_from_slice(&buf[..n]);
                if kept.len() > 64 * 1024 {
                    kept.drain(..kept.len() - 32 * 1024);
                }
            }
        }
        let _ = tx.send(kept);
    });
    rx
}
