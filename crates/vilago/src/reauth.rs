//! Renewing a claude-code agent's setup-token from its person's one-to-one.
//!
//! #258. A claude-code agent with `oauth_token_file` runs on a token from
//! `claude setup-token` (#262). That token lasts a year and can be revoked; when
//! it stops working the agent cannot answer, and until now the only remedy was a
//! terminal on the host. This lets the agent's own person renew it by replying
//! in a one-to-one.
//!
//! **The vendor's CLI does the OAuth, not the harness.** Running the PKCE flow
//! here would mean presenting Claude Code's `client_id` from software that is
//! not Claude Code, which #258 records as a terms question and not ours to
//! settle. Instead `claude setup-token` runs under a pseudo-terminal; the
//! harness relays the authorize URL it prints and types back the code the
//! person pastes. Nothing here speaks to the authorization server.
//!
//! **The person's desktop is unreachable from it, by construction.** Probing
//! this flow opened the operator's browser twice. `BROWSER=/bin/true` and
//! unsetting `DISPLAY` did not stop it, and a PATH stand-in for `xdg-open` was
//! never called -- so the mechanism is not one a shim can be trusted to catch.
//! The CLI therefore runs in private user, mount and PID namespaces where
//! `/run/user` (the session bus and the Wayland socket) and `/tmp/.X11-unix`
//! are empty tmpfs mounts, with an emptied environment. If that isolation
//! cannot be set up, the renewal refuses rather than running without it.
//!
//! **What stays reachable, and why that is a stated limit rather than a gap.**
//! Every route to the desktop on this host is a filesystem socket under one of
//! those mounts -- X11 in `/tmp/.X11-unix`, Wayland and the session bus in
//! `/run/user/$UID`, and xdg-desktop-portal (which is how a URL gets opened) is
//! reachable only through that session bus. Two things remain: abstract unix
//! sockets, and the SYSTEM bus at `/run/dbus/system_bus_socket`. Neither opens
//! a browser. Abstract sockets can only be removed with a network namespace,
//! which would also remove the network the OAuth exchange needs. MEASURED by
//! `deploy` reviewing #268: the only listening abstract socket on the host was
//! 1Password's. Hiding the destinations beats intercepting the opener because
//! the destinations can be enumerated and the opener could not.
//!
//! **Inside the container image, no namespaces** (#770; Yuki, 2026-10-03).
//! Docker's default seccomp profile refuses a new user namespace, MEASURED on
//! base, and the container has no desktop session for them to hide: no
//! `/run/user`, no X11 socket, no session bus. There the CLI runs under
//! `script` with an emptied environment, as [`token_at_a_terminal`] runs it,
//! in a process group of its own. The image says it is the container with
//! `VILAGO_IN_CONTAINER=1`; see [`Isolation::here`].

use anyhow::{bail, Context as _, Result};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// **Moved to `isolation`** (#1585), and re-exported for the callers that
// import them from here.
pub use crate::isolation::Isolation;
#[cfg(test)]
pub(crate) use crate::isolation::IN_CONTAINER;

/// What the person types to ask for a new token.
pub const ASK: &str = "renew login";

/// How long a started renewal waits for the pasted code before giving up.
pub const WAITS: Duration = Duration::from_secs(15 * 60);

/// How long the CLI gets to print the authorize URL.
const URL_WITHIN: Duration = Duration::from_secs(30);

/// How long the CLI gets to exchange the code and print the token.
const TOKEN_WITHIN: Duration = Duration::from_secs(90);

/// **How long after the code its Enter is typed, on its own.** Claude Code
/// 2.1.288 takes a long run of input arriving at once as a paste, and an
/// Enter inside it as part of the pasted text: the code was echoed and never
/// submitted, and Yuki's sign-in on home waited out `TOKEN_WITHIN` (2026-10-04).
/// MEASURED by `deploy` offline, with a code of a real one's shape (104
/// characters): code and Enter in one write, not submitted; the code, 0.5 s,
/// then the Enter alone, submitted. Shorter pauses were not tried.
const ENTER_AFTER: Duration = Duration::from_millis(500);

/// **How long to wait for the CLI to echo the code before pressing Enter
/// anyway** (#815). `ENTER_AFTER` alone is a guess at how soon the CLI reads:
/// on a busy machine it read later, the code and the Enter arrived in one
/// read, and the Enter was taken as pasted text (a home gate under a
/// mutation sweep, 2026-10-04). So the Enter waits for the echo, which comes
/// only once the CLI has read the code. A CLI that never echoes still gets
/// its Enter after this long, as before #815.
///
/// **The same in a test build** (#2030). Tests had 2 s of their own, and a
/// gate under load outlasted it: the Enter went before the stand-in had read
/// the code, and both came in one read. A stand-in that echoes is waited for
/// as long as the harness waits for Claude; only the test of a CLI that never
/// echoes shortens it, on its own renewal ([`Renewal::echo_within`]).
/// MEASURED on build, 25 Nov, the whole `vilago` suite with 16 busy loops in
/// its container: each stand-in's echo came 25 to 54 ms after the code, and
/// the late reader's at 1.5 s, its sleep then.
const ECHO_WITHIN: Duration = Duration::from_secs(10);

/// **Whether `after`, what the CLI printed since the code was typed, shows
/// it read the code**: Claude Code 2.1.288, in raw mode, draws a run of `*`
/// and then the code's last characters (MEASURED by `deploy` offline,
/// 2026-10-04: `**BBBBBB` for a code ending in Bs). A program in the
/// terminal's cooked mode gets the terminal's own echo, which is the code
/// itself. Either one counts.
///
/// **Only for a code of at least [`ECHO_MIN`] characters** (planner, on
/// #818): for a shorter one, its eight stars or six-character tail could be
/// almost anything the CLI prints, so it is never taken as echoed, and its
/// Enter waits for `ECHO_WITHIN`. Real codes are over 100 characters.
fn echoed(after: &[u8], code: &str) -> bool {
    let n = code.chars().count();
    if n < ECHO_MIN {
        return false;
    }
    let text = visible(after);
    let stars = "*".repeat(8);
    let tail: String = code.chars().skip(n - 6).collect();
    text.contains(&stars) || text.contains(&tail)
}

/// The shortest code whose echo [`echoed`] looks for.
const ECHO_MIN: usize = 16;

/// Exit code the isolation wrapper uses when it cannot hide the session.
const NO_ISOLATION: i32 = 97;

/// The prefix of a `claude setup-token` token.
const TOKEN_PREFIX: &str = "sk-ant-oat01-";

/// Hides the person's session from everything below it, then runs the CLI
/// under `script` for a pseudo-terminal.
///
/// `$1` is the scratch directory, `$2` the command `script` runs, `$3` the
/// variable naming the CLI's config directory ([`Login`]). The terminal
/// is made 1000 columns wide before the CLI starts, so nothing it prints --
/// the token in particular -- is wrapped across rows, which a full-screen UI
/// otherwise does at 80.
const ISOLATE: &str = r#"
mount -t tmpfs none /run/user || exit 97
if [ -d /tmp/.X11-unix ]; then mount -t tmpfs none /tmp/.X11-unix || exit 97; fi
exec env -i HOME="$1" "$3=$1/cfg" PATH=/usr/bin:/bin TERM=xterm-256color \
    script -qfec "$2" /dev/null
"#;

/// Whether a message may start or finish a renewal at all.
///
/// All three, and none is a formality. `first`: only the account that claimed
/// the message acts, or every copy would start its own login. `one_to_one`: in
/// a group the words are conversation and the link would be shown to everyone
/// in it. `from_its_person`: a renewal writes the token every agent on it will
/// use, so nobody but the agent's own person may start or finish one.
///
/// A function rather than an inline condition so it can be tested by what it
/// DOES. A source check of the inline form missed `owner || true`, because the
/// owner check was still there to be found.
pub fn may_renew(first: bool, one_to_one: bool, from_its_person: bool) -> bool {
    first && one_to_one && from_its_person
}

/// Whether `text` is the request to start a renewal.
pub fn is_the_ask(text: &str) -> bool {
    text.trim().eq_ignore_ascii_case(ASK)
}

/// Whether `text` could be a pasted authorization code.
///
/// One unbroken run of characters. Anything with a space in it is a person
/// talking, not pasting, and is left to reach the agent as usual -- a renewal
/// that swallowed "hi, are you there?" as a failed code would be worse than
/// one that ignored it.
pub fn looks_like_a_code(text: &str) -> bool {
    let t = text.trim();
    (16..=2048).contains(&t.len()) && !t.chars().any(char::is_whitespace)
}

/// The authorize URL, from the OSC-8 hyperlink the CLI draws around it.
///
/// **From the escape sequence, not the visible text.** The visible copy is
/// wrapped and redrawn and arrives in pieces; the hyperlink's target is one
/// unbroken string. MEASURED 2026-09-23: exactly one distinct OSC-8 target in
/// a capture, 346 characters, all eight OAuth parameters present.
pub fn url_in(out: &[u8]) -> Option<String> {
    const OPEN: &[u8] = b"\x1b]8;";
    let mut i = 0;
    while let Some(at) = find(&out[i..], OPEN) {
        let start = i + at + OPEN.len();
        // `params ; URI` -- the URI starts after the next `;`.
        let semi = start + find(&out[start..], b";")?;
        let uri_start = semi + 1;
        let end = uri_start
            + out[uri_start..]
                .iter()
                .position(|&b| b == 0x07 || b == 0x1b)?;
        let uri = &out[uri_start..end];
        if uri.starts_with(b"https://") {
            return std::str::from_utf8(uri).ok().map(str::to_string);
        }
        i = end;
    }
    None
}

/// Where a codex device sign-in sends the person (#986).
const CODEX_DEVICE_URL: &str = "https://auth.openai.com/codex/device";

/// **A codex device sign-in's link and one-time code** (#986), from the text
/// with escapes removed: the link, and the code on its own line after "one-time
/// code". `None` until both are there, or if the link is not OpenAI's.
///
/// MEASURED 2026-10-10, `codex login --device-auth` (codex-cli 0.155.1) under
/// `script`: plain text in colour and no OSC-8 hyperlink, so unlike
/// [`url_in`] this reads the visible text; the code `XXXX-XXXXX`.
pub fn device_in(out: &[u8]) -> Option<(String, String)> {
    let text = visible(out);
    let url = text[text.find("https://")?..].split_whitespace().next()?;
    if url != CODEX_DEVICE_URL {
        return None;
    }
    let after = &text[text.find("one-time code")?..];
    // Only a whole line (#986 review): one still being printed could be a
    // code cut short, served for the 15 minutes the sign-in waits.
    let rest = &after[after.find('\n')? + 1..];
    let code = rest
        .split_inclusive('\n')
        .filter(|l| l.ends_with('\n'))
        .map(str::trim)
        .find(|l| !l.is_empty())?;
    is_device_code(code).then(|| (url.to_string(), code.to_string()))
}

/// `XXXX-XXXXX`: four capitals or digits, a dash, and four to six more.
fn is_device_code(s: &str) -> bool {
    let ok = |p: &str| {
        p.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    };
    s.split_once('-')
        .is_some_and(|(a, b)| a.len() == 4 && (4..=6).contains(&b.len()) && ok(a) && ok(b))
}

/// **Which sign-in a [`Renewal`] runs.**
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Login {
    /// `claude setup-token`: a link; then the code the person pastes is
    /// typed in ([`Renewal::finish`]), and it prints a token.
    ClaudeSetupToken,
    /// `codex login --device-auth` (#986): a link and a one-time code the
    /// person enters on OpenAI's page; it then finishes by itself, writing
    /// `auth.json` into its `CODEX_HOME` ([`Renewal::signed_in`]). Stored in a
    /// file, never a keyring: `-c cli_auth_credentials_store=file`, which is
    /// taken as the string `file` (MEASURED: accepted by 0.155.1).
    CodexDeviceAuth,
}

impl Login {
    /// What follows the binary on its command line.
    fn args(self) -> &'static str {
        match self {
            Login::ClaudeSetupToken => "setup-token",
            Login::CodexDeviceAuth => "login --device-auth -c cli_auth_credentials_store=file",
        }
    }

    /// The variable that points the CLI at its config directory.
    fn config_var(self) -> &'static str {
        match self {
            Login::ClaudeSetupToken => "CLAUDE_CONFIG_DIR",
            Login::CodexDeviceAuth => "CODEX_HOME",
        }
    }

    /// The link -- and for codex the code -- once the CLI has printed them.
    fn ready(self, out: &[u8]) -> Option<(String, Option<String>)> {
        match self {
            Login::ClaudeSetupToken => url_in(out).map(|u| (u, None)),
            Login::CodexDeviceAuth => device_in(out).map(|(u, c)| (u, Some(c))),
        }
    }
}

/// A setup-token in the CLI's output, read from the text with escapes removed.
pub fn token_in(out: &[u8]) -> Option<String> {
    let text = visible(out);
    let at = text.find(TOKEN_PREFIX)?;
    let tok: String = text[at..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    // A prefix with a handful of characters after it is a truncated or
    // redrawn fragment, not a token. The one minted on 2026-09-23 was 108.
    (tok.len() >= TOKEN_PREFIX.len() + 40).then_some(tok)
}

/// **What the CLI said when it could not sign in with a code**: its `OAuth
/// error: ...` line, without the `Press Enter to retry.` after it, at most
/// 200 characters, anything token-shaped cut to its prefix. `None` when
/// there is none.
///
/// MEASURED 2026-10-04 with Claude Code 2.1.288 in the container image, run
/// offline with a made-up code: it printed `OAuth error: getaddrinfo
/// EAI_AGAIN platform.claude.com` and `Press Enter to retry.`, and kept
/// running.
pub fn oauth_error_in(out: &[u8]) -> Option<String> {
    let text = visible(out);
    let at = text.find("OAuth error")?;
    let line = text[at..].lines().next().unwrap_or_default();
    let line = line.split("Press Enter").next().unwrap_or_default().trim();
    Some(masked(&line.chars().take(200).collect::<String>()))
}

/// **The end of what the CLI printed, for a message or a log line**: its
/// last 160 characters on one line, the CLI's echo of the code (a run of `*`
/// with the code's last characters after it, MEASURED by `deploy` on home)
/// as `[the code]`, and any token cut to its prefix ([`masked`]).
fn quoted(text: &str) -> String {
    let flat: String = text
        .split_whitespace()
        .map(|w| if w.contains("***") { "[the code]" } else { w })
        .collect::<Vec<_>>()
        .join(" ");
    let tail: String = flat
        .chars()
        .rev()
        .take(160)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if tail.is_empty() {
        "it printed nothing".into()
    } else {
        format!("it said \"{}\"", masked(&tail))
    }
}

/// `text` with every `sk-ant-` token cut to its prefix: for a message or a log
/// line made from what the CLI printed, which could hold one.
pub fn masked(text: &str) -> String {
    const SECRET: &str = "sk-ant-";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(SECRET) {
        out.push_str(&rest[..at]);
        out.push_str(SECRET);
        out.push('…');
        let after = &rest[at + SECRET.len()..];
        let n = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .unwrap_or(after.len());
        rest = &after[n..];
    }
    out.push_str(rest);
    out
}

/// The printable text of terminal output: CSI, OSC and two-byte escapes
/// removed, carriage returns dropped.
pub fn visible(out: &[u8]) -> String {
    let mut s = Vec::with_capacity(out.len());
    let mut i = 0;
    while i < out.len() {
        match out[i] {
            0x1b if out.get(i + 1) == Some(&b'[') => {
                // CSI: parameters then one final byte in 0x40..=0x7e.
                i += 2;
                while i < out.len() && !(0x40..=0x7e).contains(&out[i]) {
                    i += 1;
                }
                // **Anything but a colour is a break in the text.** A
                // full-screen UI moves to its next line with a cursor
                // sequence, not a newline, so dropping it joined the lines:
                // MEASURED on `base` 2026-09-24, setup stored the token with
                // "Store" -- the start of the CLI's next line, "Store this
                // token securely." -- run onto its end, 113 characters for a
                // 108-character token, and claude answered 401. A colour
                // (`m`) can sit right against the token and is dropped.
                if out.get(i) != Some(&b'm') {
                    s.push(b'\n');
                }
                i += 1;
            }
            0x1b if out.get(i + 1) == Some(&b']') => {
                // OSC: up to BEL or ESC \.
                i += 2;
                while i < out.len() && out[i] != 0x07 && out[i] != 0x1b {
                    i += 1;
                }
                if out.get(i) == Some(&0x1b) {
                    i += 1;
                }
                i += 1;
            }
            0x1b => i += 2,
            b'\r' => i += 1,
            b => {
                s.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&s).into_owned()
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Quote `s` for `sh`.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// A `claude setup-token` that has printed its URL and is waiting for a code.
///
/// Dropping it kills the process and removes its scratch directory, so an
/// abandoned renewal leaves nothing behind -- the code it was waiting for can
/// no longer be redeemed, because the verifier that goes with it lived only in
/// that process.
pub struct Renewal {
    child: Child,
    isolation: Isolation,
    stdin: Option<ChildStdin>,
    out: Arc<Mutex<Vec<u8>>>,
    dir: PathBuf,
    /// When the URL was sent, for [`WAITS`].
    pub started: Instant,
    /// The authorize URL to send the person.
    pub url: String,
    /// The one-time code the person enters there, for a device sign-in
    /// ([`Login::CodexDeviceAuth`]).
    pub code: Option<String>,
    /// How long [`Renewal::finish`] waits for the code's echo:
    /// [`ECHO_WITHIN`].
    echo_within: Duration,
}

impl Renewal {
    /// Start the CLI under this process's isolation ([`Isolation::here`])
    /// and wait for its authorize URL.
    pub fn start(bin: &Path, scratch: &Path) -> Result<Renewal> {
        Renewal::start_with(bin, scratch, Isolation::here())
    }

    /// Start the CLI under `isolation` and wait for its authorize URL.
    ///
    /// `scratch` is a directory the harness owns; a fresh subdirectory under it
    /// is the CLI's `HOME` and `CLAUDE_CONFIG_DIR` and is removed on drop.
    pub fn start_with(bin: &Path, scratch: &Path, isolation: Isolation) -> Result<Renewal> {
        Renewal::start_login(bin, scratch, isolation, Login::ClaudeSetupToken)
    }

    /// Start `login` under `isolation`, and wait for its link (and code).
    ///
    /// `scratch` is a directory the harness owns; a fresh subdirectory under it
    /// is the CLI's `HOME`, its `cfg` the CLI's config directory, and it is
    /// removed on drop.
    pub fn start_login(
        bin: &Path,
        scratch: &Path,
        isolation: Isolation,
        login: Login,
    ) -> Result<Renewal> {
        let dir = scratch.join(format!("renewal-{}-{}", std::process::id(), rand_ish()));
        std::fs::create_dir_all(dir.join("cfg"))
            .with_context(|| format!("making {}", dir.display()))?;
        let run = format!(
            "stty cols 1000 rows 50 2>/dev/null; exec {} {}",
            sh_quote(&bin.display().to_string()),
            login.args()
        );
        // **`-p --fork --kill-child`: the kernel reaps the whole login.**
        // Without a PID namespace, killing this process killed `script` and
        // left the CLI it had forked running: `claude setup-token` ignores the
        // terminal hang-up, so it was reparented to the user's systemd and
        // kept a half-finished OAuth flow open indefinitely. Found by `deploy`
        // reviewing #268 -- the test passed alone and failed under load,
        // because my fake login, unlike the real one, died on the hang-up.
        //
        // With `-p --fork` the wrapper is PID 1 of a namespace of its own, and
        // when a namespace's init dies the kernel kills everything in it.
        // `--kill-child` is what makes killing THIS process kill that init;
        // `--fork` alone leaves it running. MEASURED 2026-09-23, killing the
        // outer process with a hang-up-ignoring login forked by `script`:
        // `-Urm` left 1 process, `-Urmp --fork` left 1, and
        // `-Urmp --fork --kill-child` left 0.
        let mut cmd = match isolation {
            Isolation::Namespaces => {
                let mut c = Command::new("unshare");
                c.args(["-Urmp", "--fork", "--kill-child", "sh", "-c", ISOLATE, "sh"])
                    .arg(&dir)
                    .arg(&run)
                    .arg(login.config_var());
                c
            }
            // The same environment `ISOLATE` gives it. `script` starts the CLI
            // in a session of its own, so the drop finds the login by its
            // `HOME` rather than by a process group.
            Isolation::Container => {
                let mut c = Command::new("script");
                c.args(["-qfec", &run, "/dev/null"])
                    .env_clear()
                    .env("HOME", &dir)
                    .env(login.config_var(), dir.join("cfg"))
                    .env("PATH", "/usr/bin:/bin")
                    .env("TERM", "xterm-256color");
                c
            }
        };
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // The wrapper's own complaints -- `unshare` refused, a mount
            // failed. The CLI's output goes through the pseudo-terminal to
            // stdout, so nothing it prints, the token included, arrives here.
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| match isolation {
                Isolation::Namespaces => "starting `unshare` to isolate the login",
                Isolation::Container => "starting `script` to give the login a terminal",
            })?;
        let stdin = child.stdin.take();
        let mut stdout = child.stdout.take().context("no stdout from the login")?;
        let out = Arc::new(Mutex::new(Vec::new()));
        let sink = out.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = stdout.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if let Ok(mut o) = sink.lock() {
                    o.extend_from_slice(&buf[..n]);
                }
            }
        });
        let mut r = Renewal {
            child,
            isolation,
            stdin,
            out,
            dir,
            started: Instant::now(),
            url: String::new(),
            code: None,
            echo_within: ECHO_WITHIN,
        };
        let deadline = Instant::now() + URL_WITHIN;
        loop {
            if let Some((u, code)) = r.snapshot().and_then(|o| login.ready(&o)) {
                r.url = u;
                r.code = code;
                r.started = Instant::now();
                return Ok(r);
            }
            if let Some(status) = r.child.try_wait()? {
                let why = r.wrapper_said();
                if status.code() == Some(NO_ISOLATION) {
                    bail!(
                        "could not hide the desktop session from the login, so it was \
                         not started -- it would otherwise open a browser on the host"
                    );
                }
                bail!("the login exited before printing a link ({status}){why}");
            }
            if Instant::now() > deadline {
                bail!("the login printed no link within {}s", URL_WITHIN.as_secs());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// **Whether a device sign-in has finished** ([`Login::CodexDeviceAuth`]):
    /// `None` while it waits for the person, and the bytes of the `auth.json`
    /// it wrote once it exits 0. Not waiting: it is asked again until it
    /// answers or [`WAITS`] has passed. An exit that is not 0, or one that
    /// left no login, is an error saying what the CLI said last.
    pub fn signed_in(&mut self) -> Result<Option<Vec<u8>>> {
        let Some(status) = self.child.try_wait()? else {
            return Ok(None);
        };
        if !status.success() {
            let why = self.wrapper_said();
            bail!(
                "the sign-in ended without signing in ({status}); {}{why}",
                self.said_last()
            );
        }
        let auth = self.dir.join("cfg").join("auth.json");
        std::fs::read(&auth)
            .map(Some)
            .with_context(|| format!("the sign-in ended but left no login; {}", self.said_last()))
    }

    /// **A shorter wait for the echo**, for the test of a CLI that never
    /// echoes (#2030): every other renewal waits [`ECHO_WITHIN`].
    #[cfg(test)]
    pub(crate) fn echo_within(mut self, wait: Duration) -> Renewal {
        self.echo_within = wait;
        self
    }

    /// Type `code` into the waiting CLI, and store the token it prints.
    ///
    /// The token is written to `token_file` with mode 0600, through a
    /// temporary file and a rename so a reader never sees half of one. It is
    /// not returned and not logged.
    pub fn finish(mut self, code: &str, token_file: &Path) -> Result<()> {
        let mut stdin = self.stdin.take().context("the login's input is closed")?;
        // What the CLI prints from here on is its answer to this code.
        let typed_at = self.snapshot().map_or(0, |o| o.len());
        let code = code.trim();
        stdin
            .write_all(code.as_bytes())
            .context("typing the code into the login")?;
        stdin.flush().ok();
        // **The Enter after the CLI has read the code** (#815): its echo,
        // and at least `ENTER_AFTER` after the code, so that the two never
        // arrive in one read however late the CLI reads.
        let typed = Instant::now();
        loop {
            let read = self
                .snapshot()
                .is_some_and(|o| echoed(o.get(typed_at..).unwrap_or_default(), code));
            // `ENTER_AFTER` after the code even once it is echoed: in raw
            // mode the echo already means the CLI read the code, so no test
            // here holds this minimum (planner, on #818). It stays because
            // the code, 0.5 s, then the Enter is what was MEASURED to work
            // with 2.1.288; an Enter at once after the echo was not tried.
            if read && typed.elapsed() >= ENTER_AFTER {
                break;
            }
            if typed.elapsed() >= self.echo_within {
                eprintln!(
                    "vilago: the login did not echo the code within {}s; pressing Enter anyway",
                    self.echo_within.as_secs_f32()
                );
                break;
            }
            if self.child.try_wait()?.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        // A CLI that has already ended cannot take an Enter: what it printed
        // is read below, as a refusal or a token.
        if let Err(e) = stdin.write_all(b"\r") {
            if self.child.try_wait()?.is_none() {
                return Err(e).context("pressing Enter in the login");
            }
        }
        stdin.flush().ok();
        let deadline = Instant::now() + TOKEN_WITHIN;
        let token = loop {
            if let Some(t) = self.snapshot().as_deref().and_then(token_in) {
                break t;
            }
            // **A refused sign-in does not end the CLI.** It prints `OAuth
            // error: ...` and waits for Enter to retry, so waiting for it to
            // exit waited out `TOKEN_WITHIN` and the person heard nothing for
            // 90 s (Yuki on home, 2026-10-04).
            if let Some(why) = self
                .snapshot()
                .and_then(|o| oauth_error_in(o.get(typed_at..).unwrap_or_default()))
            {
                bail!("the sign-in was refused: {why}");
            }
            if self.child.try_wait()?.is_some() {
                // Give the reader a moment to drain what was printed last.
                std::thread::sleep(Duration::from_millis(200));
                if let Some(t) = self.snapshot().as_deref().and_then(token_in) {
                    break t;
                }
                bail!("the code was not accepted: {}", self.said_last());
            }
            if Instant::now() > deadline {
                bail!(
                    "no token within {}s of the code: {}",
                    TOKEN_WITHIN.as_secs(),
                    self.said_last()
                );
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        write_secret(token_file, &token)
    }

    /// What the isolation wrapper wrote to stderr, for an early exit.
    fn wrapper_said(&mut self) -> String {
        let mut s = String::new();
        if let Some(mut e) = self.child.stderr.take() {
            let _ = e.read_to_string(&mut s);
        }
        let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
        if s.is_empty() {
            String::new()
        } else {
            format!(": {}", s.chars().take(200).collect::<String>())
        }
    }

    fn snapshot(&self) -> Option<Vec<u8>> {
        self.out.lock().ok().map(|o| o.clone())
    }

    /// The end of what the CLI printed, for an error message: [`quoted`].
    fn said_last(&self) -> String {
        quoted(&self.snapshot().map(|o| visible(&o)).unwrap_or_default())
    }
}

impl Drop for Renewal {
    fn drop(&mut self) {
        if self.isolation == Isolation::Container {
            // **Everything running with this renewal's `HOME`.** With no PID
            // namespace to take the login down with its init, the CLI is in a
            // session `script` made for it, out of reach of this group. It and
            // whatever it started inherit the `HOME` set above, a directory
            // made for this renewal alone, so that finds them wherever they
            // were reparented and whatever session they moved to.
            for _ in 0..5 {
                let running = running_with_home(&self.dir);
                if running.is_empty() {
                    break;
                }
                for pid in running {
                    // SAFETY: a plain signal to a pid read from /proc.
                    unsafe {
                        libc::kill(pid, libc::SIGKILL);
                    }
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let _ = self.child.kill();
        // **Bounded, never `wait()`.** A drop runs wherever the renewal is let
        // go of -- including inside the harness's message handling -- and an
        // unbounded wait there would stall it on a process that ignored the
        // kill. The mutation sweep found this: with the kill removed, `wait()`
        // hung the test instead of failing it. Anything still running after
        // the bound is left to the service's `KillMode=control-group`.
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// **The processes running with `HOME` set to `dir`**, from `/proc`. Only this
/// user's processes are readable, which are the only ones a renewal starts.
fn running_with_home(dir: &Path) -> Vec<i32> {
    let want = format!("HOME={}", dir.display());
    let Ok(procs) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    procs
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
        .filter(|pid| *pid != std::process::id() as i32)
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/environ"))
                .is_ok_and(|env| env.split(|b| *b == 0).any(|v| v == want.as_bytes()))
        })
        .collect()
}

/// **The same exchange at a terminal: how `vilago setup` gets a Claude token.**
///
/// `claude setup-token` runs under `script`, attached to the terminal setup is
/// running in, so the person sees the CLI's own link and pastes the code into
/// it themselves. `script` also writes what the CLI printed to a file in a
/// private directory beside `token_file`. The token is read out of that record
/// with [`token_in`], stored by [`write_secret`] with mode 0600, and the
/// record is removed whether or not a token was found.
///
/// **No namespaces, unlike a [`Renewal`] on a host.** Those exist so a login the harness
/// starts cannot open a browser on the host's desktop while its person is
/// somewhere else. At a terminal, the person running setup is the one logging
/// in. And they are not always available: MEASURED 2026-09-24 on Ubuntu 24.04
/// (`base`), `kernel.apparmor_restrict_unprivileged_userns=1` makes `unshare
/// -U` fail writing `uid_map`, so a [`Renewal`] cannot start there at all.
///
/// The CLI gets an empty environment apart from `PATH` and `TERM`, and a
/// fresh `HOME` and `CLAUDE_CONFIG_DIR`, so the host's own login is neither
/// used nor changed. `stdin` is the terminal in setup and a file in the tests.
pub fn token_at_a_terminal(bin: &Path, token_file: &Path, stdin: Stdio) -> Result<()> {
    let secrets = token_file
        .parent()
        .context("the token file has no directory")?;
    sweep_interrupted(secrets);
    let dir = secrets.join(format!(
        ".setup-token-{}-{}",
        std::process::id(),
        rand_ish()
    ));
    std::fs::create_dir_all(dir.join("cfg"))
        .with_context(|| format!("making {}", dir.display()))?;
    let _removed = RemovedOnDrop(dir.clone());
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let record = dir.join("typescript");
    let run = format!("exec {} setup-token", sh_quote(&bin.display().to_string()));
    let status = Command::new("script")
        .args(["-qfec", &run])
        .arg(&record)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env(
            "TERM",
            std::env::var_os("TERM").unwrap_or_else(|| "xterm-256color".into()),
        )
        .env("HOME", &dir)
        .env("CLAUDE_CONFIG_DIR", dir.join("cfg"))
        .stdin(stdin)
        .status()
        .context("running `script` to give `claude setup-token` a terminal")?;
    let printed = std::fs::read(&record).unwrap_or_default();
    let Some(token) = token_in(&printed) else {
        bail!("`claude setup-token` exited ({status}) without printing a token");
    };
    write_secret(token_file, &token)
}

/// **Remove what an interrupted run left behind.** A Ctrl-C during `claude
/// setup-token` ends setup without running [`RemovedOnDrop`], and the record
/// it leaves holds the token (found by `deploy` reviewing #311). So each run
/// first removes every `.setup-token-<pid>-*` directory whose process is gone.
/// One whose process is still running is another setup in the same home, and
/// is left for it to remove.
fn sweep_interrupted(secrets: &Path) {
    let Ok(entries) = std::fs::read_dir(secrets) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = name
            .strip_prefix(".setup-token-")
            .and_then(|rest| rest.split('-').next())
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        if !Path::new(&format!("/proc/{pid}")).exists() {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// **Sweep what a stopped run left in `renewing/`** (#990 review): a
/// sign-in's directory (`renewal-<pid>-…`, its login in `cfg/`) or a check's
/// (`checking-<pid>-…`, `codex-check-<pid>-…`) whose process has gone. A
/// sign-in's directory goes with it when it is dropped; a kill or a crash
/// skips that, and left a login here for good. Run at boot.
/// **Sweep what a stopped run left in `renewing/`** (#990 review): a
/// sign-in's directory (`renewal-<pid>-…`, its login in `cfg/`) or a check's
/// (`checking-<pid>-…`, `codex-check-<pid>-…`). A sign-in's directory goes
/// with it when it is dropped; a kill or a crash skips that, and left a login
/// here for good. Run at boot, before this run makes any of its own: what is
/// older than this run, and is not a live process's, is swept.
pub fn sweep_renewing(home: &Path) {
    sweep_renewing_before(home, started());
}

/// When this run started, as near as it matters: the first time it is asked,
/// which is the boot sweep.
fn started() -> std::time::SystemTime {
    static S: std::sync::OnceLock<std::time::SystemTime> = std::sync::OnceLock::new();
    *S.get_or_init(std::time::SystemTime::now)
}

/// [`sweep_renewing`], for what was made before `cutoff`.
///
/// **This run's pid is no exemption** (#990 minors review): in the container
/// the harness is PID 1 on every start, so what a crashed run left carries
/// this run's pid. What this run made is newer than `cutoff`; what a live
/// other process holds -- a pid that is not this one and is running -- is
/// left.
pub fn sweep_renewing_before(home: &Path, cutoff: std::time::SystemTime) {
    let Ok(entries) = std::fs::read_dir(home.join("renewing")) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = ["renewal-", "codex-check-", "checking-"]
            .iter()
            .find_map(|p| name.strip_prefix(p))
            .and_then(|rest| rest.split('-').next())
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        let older = e
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t < cutoff);
        let held = pid != std::process::id() && Path::new(&format!("/proc/{pid}")).exists();
        if older && !held {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Removes a directory when dropped, however the function holding it returns.
struct RemovedOnDrop(PathBuf);

impl Drop for RemovedOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Write `token` to `path` as a 0600 file, atomically.
///
/// Through `vilago_core::atomic`, like every other file replaced by rename.
/// This used to hand-roll the write to a fixed `.{file}.renewing` temp with no
/// lock: a renewal killed between the sync and the rename left a 0600 copy of
/// the token there until the next renewal, which can be a year away (#270).
/// It also set the mode only at creation, which the umask filters -- under
/// `umask 0277` that is 0400, not the 0600 this promised.
fn write_secret(path: &Path, token: &str) -> Result<()> {
    let dir = path.parent().context("the token file has no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
    vilago_core::atomic::replace(path, format!("{token}\n").as_bytes(), Some(0o600))
}

/// Enough to keep two scratch directory names apart within one process.
fn rand_ish() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const URL: &str = "https://claude.com/cai/oauth/authorize?code=true&state=abc123";
    pub(crate) const TOKEN: &str =
        "sk-ant-oat01-TESTONLY-abcdefghijklmnopqrstuvwxyz0123456789-ABCDEFGHIJ";

    /// The shapes a real capture had: an OSC-8 open with an id parameter and a
    /// BEL terminator, visible text, and the closing OSC-8 with an EMPTY target
    /// -- which must not be mistaken for the link.
    #[test]
    fn the_url_comes_from_the_hyperlink_not_the_visible_text() {
        let bel = format!("\x1b]8;id=ssht12;{URL}\x07https://claude.com/cai/oa\x1b]8;;\x07");
        assert_eq!(url_in(bel.as_bytes()).as_deref(), Some(URL));
        // ESC \ as the terminator instead of BEL.
        let st = format!("junk\x1b]8;;\x1b\\\x1b]8;id=1;{URL}\x1b\\text");
        assert_eq!(
            url_in(st.as_bytes()).as_deref(),
            Some(URL),
            "skip the empty close"
        );
        // Visible text alone is not enough: that is the redrawn, wrapped copy.
        assert_eq!(url_in(URL.as_bytes()), None);
    }

    #[test]
    fn a_token_is_read_whole_through_escapes_and_a_fragment_is_not_a_token() {
        let framed = format!("\x1b[2K\x1b[1mYour token:\x1b[22m \x1b[36m{TOKEN}\x1b[39m\r\n");
        assert_eq!(token_in(framed.as_bytes()).as_deref(), Some(TOKEN));
        // A redraw that cut it short.
        assert_eq!(token_in(b"sk-ant-oat01-abc\r\n"), None);
        assert_eq!(token_in(b"nothing here"), None);
    }

    /// Every combination: only all three open the renewal.
    #[test]
    fn only_the_claiming_copy_in_a_one_to_one_from_its_person_may_renew() {
        for first in [false, true] {
            for one_to_one in [false, true] {
                for person in [false, true] {
                    assert_eq!(
                        may_renew(first, one_to_one, person),
                        first && one_to_one && person,
                        "first={first} one_to_one={one_to_one} person={person}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_code_is_one_unbroken_run_and_talk_is_not() {
        assert!(looks_like_a_code("AbCdEf0123456789#state-xyz"));
        assert!(
            !looks_like_a_code("hi, are you there?"),
            "talk must reach the agent"
        );
        assert!(!looks_like_a_code("short"));
        assert!(is_the_ask("  Renew Login \n"));
        assert!(!is_the_ask("please renew login"));
    }

    /// The behavioural tests below catch a dropped `env -i` only when the test
    /// process HAS desktop variables to leak, which a headless runner does not.
    /// So the wrapper is also checked for it directly -- and for both hidden
    /// mounts failing closed rather than being skipped.
    #[test]
    fn the_wrapper_empties_the_environment_and_fails_closed() {
        assert!(
            ISOLATE.contains("exec env -i "),
            "the environment reaches the login"
        );
        assert!(ISOLATE.contains("mount -t tmpfs none /run/user || exit 97"));
        assert!(ISOLATE.contains("mount -t tmpfs none /tmp/.X11-unix || exit 97"));
        assert_eq!(
            NO_ISOLATION, 97,
            "the refusal code and the wrapper disagree"
        );
    }

    /// What the fake codex writes as its login.
    pub(crate) const CODEX_AUTH: &str = r#"{"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{"id_token":"i","access_token":"a","refresh_token":"r","account_id":"acct-1"},"last_refresh":"2026-10-10T00:00:00Z"}"#;

    /// The same login refreshed, as the fake's `refreshes` writes it.
    pub(crate) const CODEX_AUTH_LATER: &str = r#"{"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{"id_token":"i","access_token":"a2","refresh_token":"r2","account_id":"acct-1"},"last_refresh":"2026-10-10T01:00:00Z"}"#;

    /// How many times the fake codex in `dir` was run as `what` ("login
    /// --device-auth", "debug models", "exec --json").
    pub(crate) fn codex_runs(dir: &Path, what: &str) -> usize {
        std::fs::read_to_string(dir.join("runs"))
            .unwrap_or_default()
            .lines()
            .filter(|l| *l == what)
            .count()
    }

    /// **A stand-in `codex`** (#986). Each run is a line in `<dir>/runs`.
    /// - `login --device-auth`: prints what 0.155.1 printed (MEASURED), waits
    ///   for `<dir>/go` -- the person entering the code -- and takes it
    ///   away; then `expired` says so and exits 1, and anything else writes
    ///   [`CODEX_AUTH`] into its `CODEX_HOME` and exits 0.
    /// - `debug models`: three models, the top listed one `gpt-top`, from a
    ///   `CODEX_HOME` holding a login.
    /// - `exec`: one reply; `refused` fails as a ChatGPT login codex could not
    ///   refresh does (MEASURED, #587); `refreshes` writes a later login
    ///   first, as a refresh during the check would.
    pub(crate) fn fake_codex_in(dir: &Path, behaviour: &str, isolation: Isolation) -> PathBuf {
        let p = dir.join(format!("fake-codex-{behaviour}-{isolation:?}"));
        let body = format!(
            r#"#!/bin/sh
echo "$1 $2" >> '{runs}'
case "$1 $2" in
  "debug models")
    case "$*" in *"cli_auth_credentials_store=file"*) ;; *) echo "not stored in a file" >&2; exit 2 ;; esac
    [ -s "$CODEX_HOME/auth.json" ] || {{ echo "not logged in" >&2; exit 1; }}
    echo '{{"models":[{{"slug":"gpt-hidden","visibility":"hide","priority":1}},{{"slug":"gpt-other","visibility":"list","priority":9}},{{"slug":"gpt-top","visibility":"list","priority":4}}]}}'
    exit 0 ;;
  "exec --json")
    case "$*" in *"cli_auth_credentials_store=file"*) ;; *) echo "not stored in a file" >&2; exit 2 ;; esac
    echo '{{"type":"thread.started","thread_id":"t"}}'
    case "{behaviour}" in
      refused) echo '{{"type":"turn.failed","error":{{"message":"Your access token could not be refreshed. Please log out and sign in again."}}}}'; exit 1 ;;
      refreshes) printf '%s' '{later}' > "$CODEX_HOME/auth.json" ;;
    esac
    echo '{{"type":"item.completed","item":{{"id":"i","type":"agent_message","text":"OK"}}}}'
    echo '{{"type":"turn.completed"}}'
    exit 0 ;;
  "login --device-auth") ;;
  *) exit 2 ;;
esac
case "$*" in *"cli_auth_credentials_store=file"*) ;; *) echo "not stored in a file"; exit 2 ;; esac
if {isolated}; then
  echo NOT-ISOLATED; exit 3
fi
printf '\nFollow these steps to sign in with ChatGPT using device code authorization:\n\n'
printf '1. Open this link in your browser and sign in to your account\n   \033[94mhttps://auth.openai.com/codex/device\033[0m\n\n'
printf '2. Enter this one-time code \033[90m(expires in 15 minutes)\033[0m\n   \033[94mABCD-EFG23\033[0m\n\n'
while [ ! -e '{go}' ]; do sleep 0.05; done
rm -f '{go}'
case "{behaviour}" in
  expired) echo "Error logging in with device code: device code expired"; exit 1 ;;
  *) printf '%s' '{auth}' > "$CODEX_HOME/auth.json"; echo "Successfully logged in"; exit 0 ;;
esac
"#,
            isolated = not_isolated(isolation, "CODEX_HOME"),
            go = dir.join("go").display(),
            runs = dir.join("runs").display(),
            auth = CODEX_AUTH,
            later = CODEX_AUTH_LATER,
        );
        vilago_core::test_support::write_script(&p, &body).unwrap();
        p
    }

    /// A shell test true when the login is NOT isolated as `isolation`
    /// promises, with its config directory in `var`.
    fn not_isolated(isolation: Isolation, var: &str) -> String {
        match isolation {
            Isolation::Namespaces => {
                r#"[ -n "$(ls -A /run/user 2>/dev/null)" ] || [ -n "$DBUS_SESSION_BUS_ADDRESS$WAYLAND_DISPLAY$DISPLAY$XDG_RUNTIME_DIR" ]"#.to_string()
            }
            // And in this test process's own user namespace, not a new one:
            // the namespace's identity, not its id map, which in a rootless
            // container is never the full range (deploy, reviewing #783).
            //
            // **The environment, read with `env`, not `$SHELL`.** Where
            // `/bin/sh` is bash, bash sets `SHELL` itself when it was not
            // given one, unexported: `$SHELL` was set in an emptied
            // environment, so every container login on home said it was not
            // isolated (MEASURED 2026-10-03; base's and the gate image's
            // `/bin/sh` is dash, which sets nothing).
            Isolation::Container => {
                let ours = std::fs::read_link("/proc/self/ns/user")
                    .expect("this process's user namespace")
                    .display()
                    .to_string();
                format!(
                    r#"env | grep -qE '^(DBUS_SESSION_BUS_ADDRESS|WAYLAND_DISPLAY|DISPLAY|XDG_RUNTIME_DIR|CARGO_MANIFEST_DIR|USER|LOGNAME|SHELL)=' || [ ! -d "$HOME/cfg" ] || [ "${var}" != "$HOME/cfg" ] || [ "$(readlink /proc/self/ns/user)" != '{ours}' ]"#
                )
            }
        }
    }

    /// A stand-in for `claude` that behaves like `setup-token` -- or doesn't.
    ///
    /// The `hang` login ignores SIGHUP and SIGTERM, as the real CLI evidently
    /// does. An earlier version died on the hang-up like a plain shell, so the
    /// abandoned-renewal test passed alone and failed under load -- the fake
    /// was more cooperative than the thing it stood in for.
    ///
    /// It REFUSES to print a link unless it can see it is isolated: `/run/user`
    /// empty and no desktop variables. So every test that gets a link has also
    /// proved the isolation was in place.
    ///
    /// In the container there is no `/run/user` to hide, so what it checks
    /// there is the environment: no desktop variables, nothing the test
    /// process had (`CARGO_MANIFEST_DIR`, which `cargo test` sets, and the
    /// usual login variables), and a `HOME` made for this renewal.
    pub(crate) fn fake_in(dir: &Path, behaviour: &str, isolation: Isolation) -> PathBuf {
        let p = dir.join(format!("fake-claude-{behaviour}-{isolation:?}"));
        let isolated = not_isolated(isolation, "CLAUDE_CONFIG_DIR");
        let body = format!(
            r#"#!/bin/sh
[ "$1" = setup-token ] || exit 2
if {isolated}; then
  echo NOT-ISOLATED; exit 3
fi
case "{behaviour}" in
  no-link) exit 0 ;;
  # Raw before the link, as 2.1.288 is: its screen is drawn in raw mode, so
  # a code typed once the link is up is never echoed by the terminal.
  paste-aware|paste-aware-late|silent) stty raw -echo ;;
esac
printf '\033]8;id=x;{URL}\033\\open link\033]8;;\033\\\n'
case "{behaviour}" in
  hang) trap '' HUP TERM; sleep 600; exit 0 ;;
  paste-aware|paste-aware-late|silent)
    # As 2.1.288 does: input arriving in one read is a paste, and an Enter
    # in it is not a press. Raw, so a read returns what has arrived; and it
    # draws a `*` for each character it read, as 2.1.288 does. `late` reads
    # 3 s after the code: past `ENTER_AFTER`, as a CLI on a busy machine did
    # (#815), and past the 2 s a test build once gave the echo, which a gate
    # under load outlasted (#2030). `silent` draws nothing.
    [ "{behaviour}" = paste-aware-late ] && sleep 3
    first=$(dd bs=4096 count=1 2>/dev/null)
    case "$first" in *"$(printf '\r')"*) echo "the Enter came inside the pasted code"; exit 1 ;; esac
    [ "{behaviour}" = silent ] || printf '%s' "$first" | sed 's/./*/g'
    enter=$(dd bs=1 count=1 2>/dev/null)
    [ "$enter" = "$(printf '\r')" ] || {{ echo "no Enter after the code"; exit 1; }}
    printf '\033[2KYour token: \033[36m{TOKEN}\033[39m\n'; exit 0 ;;
esac
read code
case "{behaviour}" in
  good)     printf '\033[2KYour token: \033[36m{TOKEN}\033[39m\n'; exit 0 ;;
  reject)   echo "Invalid code: $code"; exit 1 ;;
  oauth-error) printf '\033[31mOAuth error: Request failed with status code 400\033[39m\nPress Enter to retry.\n'; trap '' HUP TERM; sleep 600; exit 0 ;;
  fragment) printf 'sk-ant-oat01-abc\n'; exit 1 ;;
esac
"#
        );
        vilago_core::test_support::write_script(&p, &body).unwrap();
        p
    }

    /// A stand-in `claude setup-token` for the terminal path: it prints a
    /// link, reads one line, and prints a token only for `the-code`.
    fn fake_at_a_terminal(dir: &Path) -> PathBuf {
        let p = dir.join("fake-claude-terminal");
        vilago_core::test_support::write_script(
            &p,
            &format!(
                "#!/bin/sh\n[ \"$1\" = setup-token ] || exit 2\n\
                 echo 'Open {URL}'\nread code\n\
                 [ \"$code\" = the-code ] || {{ echo \"Invalid code: $code\"; exit 1; }}\n\
                 printf 'Your token: {TOKEN}\\n'\n"
            ),
        )
        .unwrap();
        p
    }

    fn typed(dir: &Path, line: &str) -> std::process::Stdio {
        let f = dir.join("typed");
        std::fs::write(&f, format!("{line}\n")).unwrap();
        std::process::Stdio::from(std::fs::File::open(f).unwrap())
    }

    fn leftovers(secrets: &Path) -> Vec<String> {
        std::fs::read_dir(secrets)
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.starts_with(".setup-token-"))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// **At a terminal, the code the person types becomes a stored token**,
    /// mode 0600, and the record of what the CLI printed is gone.
    #[test]
    fn a_token_minted_at_a_terminal_is_stored_and_its_record_removed() {
        use std::os::unix::fs::PermissionsExt;
        let d = scratch("terminal-good");
        let bin = fake_at_a_terminal(&d);
        let file = d.join("secrets/claude-oauth-token");
        token_at_a_terminal(&bin, &file, typed(&d, "the-code")).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), TOKEN);
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(
            leftovers(&d.join("secrets")).is_empty(),
            "the record of the login, token included, was left behind"
        );
    }

    /// **An interrupted run's record is removed by the next run**, and a
    /// running one's is not. A dead process's leftover holds a token, so it
    /// goes; a live process's is another setup still working.
    #[test]
    fn the_next_run_removes_what_an_interrupted_one_left() {
        let d = scratch("terminal-sweep");
        let bin = fake_at_a_terminal(&d);
        let secrets = d.join("secrets");
        // A pid far above any `pid_max`, so nothing is running as it.
        let dead = secrets.join(".setup-token-4294967294-1");
        let live = secrets.join(format!(".setup-token-{}-1", std::process::id()));
        for dir in [&dead, &live] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("typescript"), format!("Your token: {TOKEN}")).unwrap();
        }
        token_at_a_terminal(
            &bin,
            &secrets.join("claude-oauth-token"),
            typed(&d, "the-code"),
        )
        .unwrap();
        assert!(
            !dead.exists(),
            "an interrupted run's record, token and all, was kept"
        );
        assert!(
            live.exists(),
            "a running setup's record was removed from under it"
        );
    }

    /// **The token ends where its line does, however the next line is drawn.**
    /// What the CLI printed on base: the token, then a cursor movement to the
    /// next row, then "Store this token securely." -- with no newline between.
    #[test]
    fn a_token_ends_at_a_cursor_movement_and_keeps_its_colour() {
        let out = format!(
            "\x1b[2K \x1b[1mYour OAuth token (valid for 1 year):\x1b[22m\x1b[1B\x1b[2K \
             \x1b[36m{TOKEN}\x1b[39m\x1b[2B\x1b[1GStore this token securely."
        );
        assert_eq!(token_in(out.as_bytes()).as_deref(), Some(TOKEN));
        // And colour inside a line joins nothing it should not.
        let coloured = format!("Your token: \x1b[36m{TOKEN}\x1b[39m\n");
        assert_eq!(token_in(coloured.as_bytes()).as_deref(), Some(TOKEN));
    }

    /// A wrong code stores nothing, says so, and still leaves no record.
    #[test]
    fn a_wrong_code_at_a_terminal_stores_nothing_and_leaves_no_record() {
        let d = scratch("terminal-bad");
        let bin = fake_at_a_terminal(&d);
        let file = d.join("secrets/claude-oauth-token");
        let e = token_at_a_terminal(&bin, &file, typed(&d, "not-it")).unwrap_err();
        assert!(
            format!("{e:#}").contains("without printing a token"),
            "{e:#}"
        );
        assert!(
            !file.exists(),
            "a token file was written for a refused code"
        );
        assert!(leftovers(&d.join("secrets")).is_empty());
    }

    pub(crate) fn scratch(name: &str) -> PathBuf {
        vilago_core::test_support::scratch(&format!("vilago-reauth-{name}"))
    }

    /// **`Renewal::start` takes the mode from the process** (#770). Run in a
    /// child copy of this test binary with `VILAGO_IN_CONTAINER=1`, it starts
    /// in the container's mode: the variable cannot be set in this process,
    /// whose tests run in parallel threads.
    #[test]
    fn start_runs_the_containers_way_when_the_image_says_so() {
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "reauth::tests::started_the_way_this_process_says",
                "--ignored",
                "--test-threads=1",
            ])
            .env(IN_CONTAINER, "1")
            .output()
            .unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{said}");
        assert!(said.contains("1 passed"), "the child ran no test: {said}");
    }

    /// Run by the test above, in a process with `VILAGO_IN_CONTAINER=1`.
    #[test]
    #[ignore = "run by start_runs_the_containers_way_when_the_image_says_so"]
    fn started_the_way_this_process_says() {
        let d = scratch("started-here");
        let r = Renewal::start(&fake_in(&d, "good", Isolation::Container), &d).expect("start");
        assert_eq!(r.isolation, Isolation::Container);
        drop(r);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_renewal_relays_the_link_types_the_code_and_stores_the_token_0600() {
        relays_the_link_and_stores_the_token(Isolation::Namespaces);
    }

    /// **The same renewal in the container** (#770): no namespaces, and it
    /// runs wherever the tests do, base's host included.
    #[test]
    fn a_container_renewal_relays_its_link_and_stores_its_token() {
        relays_the_link_and_stores_the_token(Isolation::Container);
    }

    fn relays_the_link_and_stores_the_token(isolation: Isolation) {
        let d = scratch(&format!("good-{isolation:?}"));
        let r = Renewal::start_with(&fake_in(&d, "good", isolation), &d, isolation)
            .expect("isolated start");
        assert_eq!(r.url, URL);
        let file = d.join("secrets/claude-oauth-token");
        r.finish("pasted-code-0123456789", &file).expect("finish");
        assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), TOKEN);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600,
            "the token file must be readable by the harness alone"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_rejected_code_writes_nothing_and_says_what_the_login_said() {
        a_rejected_code_writes_nothing(Isolation::Namespaces);
    }

    #[test]
    fn a_container_renewal_given_a_wrong_code_writes_nothing() {
        a_rejected_code_writes_nothing(Isolation::Container);
    }

    fn a_rejected_code_writes_nothing(isolation: Isolation) {
        let d = scratch(&format!("reject-{isolation:?}"));
        let file = d.join("secrets/claude-oauth-token");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "the-old-token\n").unwrap();

        let r =
            Renewal::start_with(&fake_in(&d, "reject", isolation), &d, isolation).expect("start");
        let e = format!(
            "{:#}",
            r.finish("wrong-code-0123456789", &file).unwrap_err()
        );
        assert!(
            e.contains("not accepted") && e.contains("Invalid code"),
            "{e}"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "the-old-token\n",
            "a failed renewal must leave the working token alone"
        );

        // A cut-short token is a failure too, not a token.
        let r =
            Renewal::start_with(&fake_in(&d, "fragment", isolation), &d, isolation).expect("start");
        assert!(r.finish("code-0123456789abcdef", &file).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "the-old-token\n");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **A refused sign-in is said at once, in the CLI's words** (Yuki on
    /// home, 2026-10-04): the CLI prints `OAuth error: ...` and waits for
    /// Enter instead of exiting, and the code's answer was the 90 s
    /// `TOKEN_WITHIN` and then silence. The token already there is kept.
    #[test]
    fn a_refused_sign_in_is_said_at_once_not_after_the_token_wait() {
        let isolation = Isolation::Container;
        let d = scratch("oauth-error");
        let file = d.join("secrets/claude-oauth-token");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "the-old-token\n").unwrap();
        let r = Renewal::start_with(&fake_in(&d, "oauth-error", isolation), &d, isolation)
            .expect("start");
        let started = Instant::now();
        let e = format!(
            "{:#}",
            r.finish("code-0123456789abcdef", &file).unwrap_err()
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "waited {:?}",
            started.elapsed()
        );
        assert_eq!(
            e,
            "the sign-in was refused: OAuth error: Request failed with status code 400"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "the-old-token\n");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The error line is read from what the CLI printed after the code, its
    /// colours and the retry prompt taken off; and anything shaped like a
    /// token in what is quoted is cut to its prefix.
    #[test]
    fn what_the_cli_said_is_quoted_without_a_token() {
        let printed = b"\x1b[31mOAuth error: getaddrinfo EAI_AGAIN platform.claude.com\x1b[39m\x1b[1BPress Enter to retry.";
        assert_eq!(
            oauth_error_in(printed).as_deref(),
            Some("OAuth error: getaddrinfo EAI_AGAIN platform.claude.com")
        );
        assert_eq!(
            oauth_error_in(b"Press Enter to retry. Paste code here if prompted >"),
            None
        );
        assert_eq!(
            masked("token sk-ant-oat01-AbC_12-x. Store, and sk-ant-api03-Z9 too"),
            "token sk-ant-…. Store, and sk-ant-… too"
        );
        assert_eq!(masked("no secret here"), "no secret here");
        assert_eq!(
            oauth_error_in(b"OAuth error: bad sk-ant-oat01-AbCdEf0123 given").as_deref(),
            Some("OAuth error: bad sk-ant-… given")
        );
    }

    /// **The Enter is typed on its own, after the code** (Yuki's sign-in on
    /// home, 2026-10-04): a login that takes input arriving at once as a
    /// paste, as 2.1.288 does, refuses an Enter inside it. A code of a real
    /// one's length.
    #[test]
    fn the_enter_is_typed_apart_from_the_code() {
        let isolation = Isolation::Container;
        let d = scratch("paste-aware");
        let file = d.join("secrets/claude-oauth-token");
        let r = Renewal::start_with(&fake_in(&d, "paste-aware", isolation), &d, isolation)
            .expect("start");
        let code = format!("{}#{}", "A".repeat(60), "B".repeat(43));
        r.finish(&code, &file).expect("the code was submitted");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("{TOKEN}\n")
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **The Enter waits for a CLI that reads late** (#815, #2030): one that
    /// reads 3 s after the code, as on a busy machine, still gets the Enter in
    /// a read of its own, because the Enter waits for the echo. With the Enter
    /// on `ENTER_AFTER` alone, or after a test build's own 2 s with no echo,
    /// code and Enter arrive in its one late read, and the sign-in fails: the
    /// gate of #2028, under load.
    #[test]
    fn the_enter_waits_for_a_cli_that_reads_late() {
        let isolation = Isolation::Container;
        let d = scratch("paste-aware-late");
        let file = d.join("secrets/claude-oauth-token");
        let r = Renewal::start_with(&fake_in(&d, "paste-aware-late", isolation), &d, isolation)
            .expect("start");
        let code = format!("{}#{}", "A".repeat(60), "B".repeat(43));
        r.finish(&code, &file)
            .expect("the code was submitted after a late read");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("{TOKEN}\n")
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **A CLI that never echoes still gets its Enter** (#815), after the
    /// wait for the echo, as it did on `ENTER_AFTER` alone before. A wait of
    /// 1 s, so this test isn't [`ECHO_WITHIN`] long (#2030).
    #[test]
    fn a_cli_that_never_echoes_still_gets_its_enter() {
        let isolation = Isolation::Container;
        let d = scratch("silent");
        let file = d.join("secrets/claude-oauth-token");
        let wait = Duration::from_secs(1);
        let r = Renewal::start_with(&fake_in(&d, "silent", isolation), &d, isolation)
            .expect("start")
            .echo_within(wait);
        let started = Instant::now();
        r.finish("code-0123456789abcdef", &file)
            .expect("the Enter was pressed without an echo");
        assert!(
            started.elapsed() >= wait,
            "pressed after {:?}, before its wait",
            started.elapsed()
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("{TOKEN}\n")
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// What counts as the CLI having read the code: a run of `*` as 2.1.288
    /// draws it, or the code's last characters, as a terminal's own echo
    /// gives them. Nothing printed, or something else, is not.
    #[test]
    fn the_echo_of_a_code_is_its_stars_or_its_tail() {
        let code = format!("{}#{}", "A".repeat(60), "B".repeat(43));
        assert!(echoed(b"\x1b[2K> ********\x1b[1B", &code));
        assert!(echoed(b"> **BBBBBB", &code));
        assert!(echoed(
            b"the-code-0123456789abcdef\r\n",
            "the-code-0123456789abcdef"
        ));
        assert!(!echoed(b"", &code));
        assert!(!echoed(b"Paste code here if prompted > ", &code));
        assert!(!echoed(b"*******", &code), "seven stars are not eight");
        assert!(!echoed(b"anything", ""));
        // A code under `ECHO_MIN` is never taken as echoed, whatever is
        // printed: its stars or its tail could be anything.
        assert!(!echoed(b"> ****************", "abc12345"));
        assert!(!echoed(b"> abc12345", "abc12345"));
    }

    /// What is quoted from the CLI keeps its echo of the code out: the run of
    /// `*` and the code's last characters after it.
    #[test]
    fn the_codes_echo_is_not_quoted() {
        let q = quoted("Paste code here if prompted >\n ****************************BBBBBB\n");
        assert_eq!(q, "it said \"Paste code here if prompted > [the code]\"");
        assert_eq!(quoted(" \n "), "it printed nothing");
        assert!(quoted("x sk-ant-oat01-AbCdEf0123 y").contains("sk-ant-… y"));
    }

    /// What `codex login --device-auth` printed under `script`, MEASURED
    /// 2026-10-10 with codex-cli 0.155.1 (the code replaced): plain text in
    /// colour, no OSC-8 hyperlink.
    const CODEX_DEVICE: &[u8] = b"\r\nWelcome to Codex [v\x1b[90m0.155.1\x1b[0m]\r\n\x1b[90mOpenAI's command-line coding agent\x1b[0m\r\n\r\nFollow these steps to sign in with ChatGPT using device code authorization:\r\n\r\n1. Open this link in your browser and sign in to your account\r\n   \x1b[94mhttps://auth.openai.com/codex/device\x1b[0m\r\n\r\n2. Enter this one-time code \x1b[90m(expires in 15 minutes)\x1b[0m\r\n   \x1b[94mABCD-EFG23\x1b[0m\r\n\r\n\x1b[90mContinue only if you started this login in Codex. If a website or another person gave you this code, cancel.\x1b[0m\r\n";

    /// **A codex device sign-in's link and code** (#986), from its text.
    #[test]
    fn device_in_reads_the_link_and_the_code_codex_prints() {
        assert_eq!(
            device_in(CODEX_DEVICE),
            Some((
                "https://auth.openai.com/codex/device".to_string(),
                "ABCD-EFG23".to_string()
            ))
        );
        // Not yet the code: still waiting.
        let half = &CODEX_DEVICE[..CODEX_DEVICE.len() / 2];
        assert_eq!(device_in(half), None);
        // Another host's link is no sign-in of OpenAI's.
        let other =
            String::from_utf8_lossy(CODEX_DEVICE).replace("auth.openai.com", "auth.example.com");
        assert_eq!(device_in(other.as_bytes()), None);
        // Claude's sign-in is not a device sign-in.
        let claude = format!("\x1b]8;id=x;{URL}\x1b\\open link\x1b]8;;\x1b\\\n");
        assert_eq!(device_in(claude.as_bytes()), None);
        // Something that is not a code where the code goes.
        let odd = String::from_utf8_lossy(CODEX_DEVICE).replace("ABCD-EFG23", "see below");
        assert_eq!(device_in(odd.as_bytes()), None);
    }

    /// **A code is read only once its line is whole** (#986 review): one
    /// still being printed could be cut short, and a code cut short would be
    /// served for the 15 minutes the sign-in waits.
    #[test]
    fn a_code_still_being_printed_is_not_read() {
        let whole = CODEX_DEVICE;
        let at = whole.windows(10).position(|w| w == b"ABCD-EFG23").unwrap();
        assert_eq!(device_in(&whole[..at + 9]), None, "a code cut short");
        assert_eq!(device_in(&whole[..at + 10]), None, "no end of its line yet");
        assert!(device_in(&whole[..at + 16]).is_some(), "its line ended");
    }

    /// **A codex device sign-in** (#986): its link and code, then -- once the
    /// person has entered the code and the CLI exits -- the login it wrote
    /// into its `CODEX_HOME`, under both isolations.
    #[test]
    fn a_codex_device_sign_in_gives_its_link_and_code_then_the_login() {
        for isolation in [Isolation::Namespaces, Isolation::Container] {
            let d = scratch(&format!("codex-good-{isolation:?}"));
            let bin = fake_codex_in(&d, "good", isolation);
            let mut r = Renewal::start_login(&bin, &d, isolation, Login::CodexDeviceAuth)
                .unwrap_or_else(|e| panic!("{isolation:?}: {e:#}"));
            assert_eq!(r.url, "https://auth.openai.com/codex/device");
            assert_eq!(r.code.as_deref(), Some("ABCD-EFG23"));
            assert!(
                r.signed_in().unwrap().is_none(),
                "signed in before the code"
            );
            std::fs::write(d.join("go"), "").unwrap();
            let until = Instant::now() + Duration::from_secs(20);
            let got = loop {
                if let Some(b) = r.signed_in().unwrap() {
                    break b;
                }
                assert!(Instant::now() < until, "{isolation:?}: never signed in");
                std::thread::sleep(Duration::from_millis(50));
            };
            assert_eq!(String::from_utf8(got).unwrap(), CODEX_AUTH, "{isolation:?}");
            drop(r);
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// **A codex sign-in that ends without one is an error** (#986), with
    /// what it said.
    #[test]
    fn a_codex_sign_in_that_fails_is_an_error() {
        for isolation in [Isolation::Namespaces, Isolation::Container] {
            let d = scratch(&format!("codex-expired-{isolation:?}"));
            let bin = fake_codex_in(&d, "expired", isolation);
            let mut r = Renewal::start_login(&bin, &d, isolation, Login::CodexDeviceAuth)
                .unwrap_or_else(|e| panic!("{isolation:?}: {e:#}"));
            std::fs::write(d.join("go"), "").unwrap();
            let until = Instant::now() + Duration::from_secs(20);
            let e = loop {
                match r.signed_in() {
                    Ok(None) => {}
                    Ok(Some(_)) => panic!("{isolation:?}: signed in"),
                    Err(e) => break format!("{e:#}"),
                }
                assert!(Instant::now() < until, "{isolation:?}: never ended");
                std::thread::sleep(Duration::from_millis(50));
            };
            assert!(e.contains("device code expired"), "{isolation:?}: {e}");
            drop(r);
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// **What a stopped run left in `renewing/` is swept** (#990 review): a
    /// sign-in's or a check's directory -- a login in it -- made before this
    /// run started, whose process has gone. One a live process still holds,
    /// one this run made, and anything else, are left.
    #[test]
    fn a_stopped_runs_sign_in_directories_are_swept() {
        let home = scratch("sweep-renewing");
        let r = home.join("renewing");
        let dead = 999_999_999u32;
        let gone = [
            format!("renewal-{dead}-1"),
            format!("codex-check-{dead}-0"),
            format!("checking-{dead}-0"),
        ];
        // A live process that is not this one: pid 1, the container's init
        // or the host's.
        let held = ["renewal-1-7".to_string()];
        for n in gone.iter().chain(&held) {
            std::fs::create_dir_all(r.join(n).join("cfg")).unwrap();
            std::fs::write(r.join(n).join("cfg").join("auth.json"), "x").unwrap();
        }
        std::fs::create_dir_all(r.join("something-else")).unwrap();
        let after = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        sweep_renewing_before(&home, after);
        for n in &gone {
            assert!(!r.join(n).exists(), "{n} was left");
        }
        assert!(r.join(&held[0]).exists(), "a live process's was swept");
        assert!(r.join("something-else").exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    /// **This run's pid is no exemption** (#990 minors review): in the
    /// container the harness is PID 1 on every start, so what a crashed run
    /// left carries this run's pid. Made before this run started, it is
    /// swept; made since, it is this run's own and is left.
    #[test]
    fn a_crashed_runs_directory_with_this_runs_pid_is_swept_too() {
        let home = scratch("sweep-same-pid");
        let r = home.join("renewing");
        let me = std::process::id();
        let theirs = r.join(format!("renewal-{me}-1"));
        std::fs::create_dir_all(theirs.join("cfg")).unwrap();
        let after = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        sweep_renewing_before(&home, after);
        assert!(
            !theirs.exists(),
            "a crashed run's directory with this pid was left"
        );
        let ours = r.join(format!("codex-check-{me}-0"));
        std::fs::create_dir_all(&ours).unwrap();
        sweep_renewing_before(&home, std::time::UNIX_EPOCH);
        assert!(ours.exists(), "this run's own was swept");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_login_that_prints_no_link_is_an_error_not_a_wait() {
        for isolation in [Isolation::Namespaces, Isolation::Container] {
            let d = scratch(&format!("nolink-{isolation:?}"));
            let e = format!(
                "{:#}",
                Renewal::start_with(&fake_in(&d, "no-link", isolation), &d, isolation)
                    .err()
                    .expect("must fail")
            );
            assert!(e.contains("before printing a link"), "{isolation:?}: {e}");
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// Dropping a renewal kills the login and removes its directory. An
    /// abandoned one must not leave a process waiting, or a HOME with a
    /// half-configured CLI in it.
    #[test]
    fn an_abandoned_renewal_leaves_no_process_and_no_directory() {
        abandoned_leaves_nothing(Isolation::Namespaces);
    }

    /// **The whole login dies on drop with no PID namespace to take it**
    /// (#770): the hang fake ignores the hang-up and runs `sleep` under it,
    /// in the session `script` made, which the process group does not reach.
    #[test]
    fn an_abandoned_container_renewal_leaves_nothing_running() {
        abandoned_leaves_nothing(Isolation::Container);
    }

    fn abandoned_leaves_nothing(isolation: Isolation) {
        let d = scratch(&format!("hang-{isolation:?}"));
        let login = fake_in(&d, "hang", isolation);
        let r = Renewal::start_with(&login, &d, isolation).expect("start");
        let dir = r.dir.clone();
        let pid = r.child.id();
        assert!(dir.exists());
        drop(r);
        assert!(!dir.exists(), "the scratch directory survived the drop");
        let alive = std::path::Path::new(&format!("/proc/{pid}")).exists()
            && !std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .unwrap_or_default()
                .contains(") Z ");
        assert!(!alive, "the login process survived the drop");
        // And nothing BENEATH it: the fake login is a child of `script`, and
        // killing `script` is only enough if the pseudo-terminal hang-up takes
        // its session with it. Matched on the fake's own path, which is unique
        // to this test run.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let needle = login.display().to_string();
        let left: Vec<String> = std::fs::read_dir("/proc")
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .chars()
                    .all(|c| c.is_ascii_digit())
            })
            .filter_map(|e| std::fs::read(e.path().join("cmdline")).ok())
            .map(|c| String::from_utf8_lossy(&c).replace('\0', " "))
            .filter(|c| c.contains(&needle))
            .collect();
        assert!(
            left.is_empty(),
            "the login's children outlived it: {left:?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
