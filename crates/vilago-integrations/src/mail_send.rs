//! **Sending mail through mxr's SMTP, on the person's yes** (#471).
//!
//! Yuki, 2026-09-28: the send goes through mxr, never a connection of the
//! harness's own -- signing, chatmail's refusal of unencrypted SMTP and his
//! chatmail server being off the internet all depend on it.
//!
//! **A one-shot instance per send, which no turn can reach.** mxr's safety
//! policy is daemon-wide and a client's profile is its own claim (planner,
//! MEASURED on base with 0.6.40), so a daemon that may send must be one no
//! agent talks to. For each approved mail the harness writes a send-only
//! account under the person's `capabilities/config/mxr-send/` -- a directory
//! no turn is granted (#455) -- and runs `mxr compose` with
//! `MXR_DAEMON_ADDR=cmd://<mxr> daemon --stdio`: the daemon is a child on a
//! pipe, binds no socket, and is gone when the send returns.
//!
//! A Gmail account has a `send` provider and no `sync`: Gmail files its own
//! Sent copy. **An iCloud account has an IMAP `sync` too** (#1017 §4): iCloud
//! keeps no copy of mail sent over SMTP (MEASURED 2026-10-12), and mxr files
//! one itself through that section after a send (`append_sent`). A `--stdio`
//! daemon runs no sync loop, so nothing is fetched.
//!
//! **Nothing about the mail is on a command line.** Any same-uid process can
//! read another's argv from `/proc`, and turns are granted `/proc` (the #115
//! class). So the To, Cc, Subject and body go in a draft file in the same
//! harness-only directory, and `EDITOR=cp <draft>` hands it to mxr: with no
//! body flags, compose writes its own draft, runs `$EDITOR` on its path and
//! parses the whole of it back (MEASURED by planner; `shell_words`-split in
//! mxr's `spawn_editor`). Argv and environment carry only paths.
//!
//! **Confined, like vdirsyncer** ([`crate::calendar::tool_sandbox`]):
//! read-only to the instance's config and mxr's install, read-write to its
//! data and scratch directories only.

use anyhow::{bail, Context as _, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;
use vilago_core::actions::MailSend;

/// The send instance's name: it scopes the secret's service, `vsend/...`, and
/// mxr's defaults, apart from the read daemon's (`vread`, #449).
const INSTANCE: &str = "vsend";
/// The name the account's password is kept under in `secrets.toml`, for either
/// kind (#1017; deploy, on #1028).
const PASSWORD_REF: &str = "vilago-mail";
/// **What compose says when it did not reach the daemon it started in
/// time** (mxr 0.6.160, `client/src/selected_daemon.rs:150`): nothing was
/// sent, so it is tried once more.
const HANDSHAKE_TIMED_OUT: &str = "connect/authentication/status handshake timed out";
/// **How long compose may take, its daemon's start included** (#471): two
/// minutes, and six for iCloud (#1017; the PR 1 review). After an iCloud
/// send mxr files the Sent copy before it answers (`ingest_sent_message`),
/// with IMAP limits of its own -- 30 s to log in, 300 s and more for the
/// APPEND -- so a hung APPEND ends in mxr, which then says the mail went,
/// rather than here, which could only say that it may have gone.
fn send_within(home: &Path, service: crate::connections::Service) -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(d) = *sends(home)
        .send_within
        .lock()
        .unwrap_or_else(|e| e.into_inner())
    {
        return d;
    }
    let _ = home;
    match service {
        crate::connections::Service::Icloud => Duration::from_secs(360),
        _ => Duration::from_secs(120),
    }
}
/// The most of mxr's output kept.
const OUTPUT_CAP: usize = 64 * 1024;

/// The send instance's directory, under the person's harness-only config.
pub fn send_dir(home: &Path, person: &vilago_core::HumanId) -> PathBuf {
    vilago_core::home::capabilities_config_dir(home, &person.0).join("mxr-send")
}

/// **What the question is asked with**: the mail with the person's own
/// address as its From -- the mail account the agent named, Gmail or iCloud,
/// else their main one across both (#985, #1017) -- and its kind. `Err` says
/// mail is not set up, or the account named is not one of theirs, so nobody
/// is asked about a mail that cannot go.
pub fn prepare(
    home: &Path,
    person: &vilago_core::HumanId,
    mut m: MailSend,
    named: Option<&str>,
) -> Result<MailSend> {
    use crate::connections::{resolve_mail, Chosen, Service, Use};
    // **A reply goes from the account that holds the mail it answers**, to the
    // people on its thread, with its subject: all read from the mail, none
    // from the agent (#2019).
    let mut account = named.map(str::to_string);
    if let Some(r) = &m.reply {
        let facts = crate::mail_read::reply_facts(home, person, &r.message_id)
            .map_err(|e| vilago_tools::refused(format!("{e:#}")))?;
        account = Some(facts.account.clone());
        m = fill_reply(m, &facts)?;
    }
    let named = account.as_deref();
    let from = match resolve_mail(home, person, named, Use::Write) {
        Ok(Chosen::One(l)) => l,
        Ok(Chosen::All(_)) => return Err(vilago_tools::refused("name one account to send from")),
        // About the account named (deploy's review of #1227, m2).
        Err(why) => {
            return Err(vilago_tools::refused_of(
                named.unwrap_or(""),
                why.to_string(),
            ))
        }
    };
    m.from_kind = (from.service == Service::Icloud).then(|| from.service.kind().to_string());
    m.from = Some(from.id);
    Ok(m)
}

/// **A reply, filled in from the mail it answers** (#2019): to the sender and
/// no one else, `Re:` and its subject, and the thread's headers. `Err` when
/// the mail is the person's own (nothing to answer) or the result can't go.
pub fn fill_reply(mut m: MailSend, f: &crate::mail_read::ReplyFacts) -> Result<MailSend> {
    let Some(r) = m.reply.as_mut() else {
        return Ok(m);
    };
    if f.from == f.account.to_lowercase() {
        return Err(vilago_tools::refused(
            "that mail is from your person, so there is nobody to reply to",
        ));
    }
    let subject = f.subject.trim();
    m.subject = if subject.is_empty() {
        "Re: (no subject)".to_string()
    } else if subject.to_lowercase().starts_with("re:") {
        subject
            .chars()
            .take(vilago_core::actions::MAX_LINE_CHARS)
            .collect()
    } else {
        format!("Re: {subject}")
            .chars()
            .take(vilago_core::actions::MAX_LINE_CHARS)
            .collect()
    };
    m.to = vec![f.from.clone()];
    m.cc = Vec::new();
    // The thread is its first mail, as `References` names it.
    r.thread = f
        .references
        .first()
        .cloned()
        .filter(|t| !t.is_empty())
        .or_else(|| Some(f.message_id_header.clone()).filter(|t| !t.is_empty()))
        .unwrap_or_else(|| r.message_id.clone());
    r.in_reply_to = f.message_id_header.clone();
    let mut refs = f.references.clone();
    if !f.message_id_header.is_empty() && !refs.contains(&f.message_id_header) {
        refs.push(f.message_id_header.clone());
    }
    r.references = refs;
    r.name = f
        .name
        .clone()
        .unwrap_or_else(|| f.from.clone())
        .chars()
        .take(40)
        .collect();
    m.check_filled_reply()
        .map_err(|why| vilago_tools::refused(format!("I cannot ask for that: {why}.")))?;
    Ok(m)
}

/// A string as TOML writes one: quoted and escaped.
fn toml_string(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

/// **The send instance's config**: what every mxr of ours is told
/// ([`crate::mail_read::MXR_SETTINGS`]), then its account, the password by
/// name from `secrets.toml`:
/// - Gmail: SMTP with implicit TLS on 465 (mxr: `use_tls` with port 465),
///   and no `sync`;
/// - iCloud: Apple's SMTP on 587, where mxr's `use_tls` is STARTTLS and
///   required (lettre's `starttls_relay`), and an IMAP `sync` by the same
///   password ref, only so mxr files the Sent copy. Its `sync_since` is
///   ignored by mxr 0.6.160, and nothing syncs it: the instance's daemon is
///   a stdio one, which syncs only when asked (read in mxr's source), and
///   `compose` never asks.
fn config_toml(service: crate::connections::Service, account: &str, today: &str) -> String {
    let a = toml_string(account);
    #[cfg(any(test, feature = "test-support"))]
    if FAKE_SEND.with(|f| f.get()) {
        return fake_send_config(account);
    }
    let head = format!(
        "{}\n[accounts.person]\nname = \"person\"\nemail = {a}\n\n",
        crate::mail_read::MXR_SETTINGS
    );
    match service {
        crate::connections::Service::Icloud => format!(
            "{head}[accounts.person.send]\ntype = \"smtp\"\nhost = \"smtp.mail.me.com\"\n\
             port = 587\nusername = {a}\npassword_ref = \"{PASSWORD_REF}\"\nuse_tls = true\n\n\
             [accounts.person.sync]\ntype = \"imap\"\nhost = \"imap.mail.me.com\"\nport = 993\n\
             username = {a}\npassword_ref = \"{PASSWORD_REF}\"\nuse_tls = true\n\
             sync_since = \"{today}\"\n"
        ),
        _ => format!(
            "{head}[accounts.person.send]\ntype = \"smtp\"\nhost = \"smtp.gmail.com\"\nport = 465\n\
             username = {a}\npassword_ref = \"{PASSWORD_REF}\"\nuse_tls = true\n"
        ),
    }
}

// **mxr's own `fake` send provider, in a test only**: the real mxr, confined,
// through the whole path, with nothing leaving the machine. Per thread, so a
// test that sets it cannot change another's send. **Kept a thread's, not an
// install's** (#1700): it's read where the instance's config is written,
// from the service and account alone (`config_toml`), which tests call with
// no home.
#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static FAKE_SEND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The password, where the instance looks for it: `<instance>/<ref>`.
fn secrets_toml(account: &str, password: &str) -> String {
    format!(
        "[[secret]]\nservice = \"{INSTANCE}/{PASSWORD_REF}\"\naccount = {}\nsecret = {}\n",
        toml_string(account),
        toml_string(password)
    )
}

/// **The draft mxr parses**: YAML frontmatter -- each value JSON-quoted,
/// which YAML reads as a double-quoted string whatever `:` or `"` a subject
/// holds -- then the body as the person read it.
fn draft(m: &MailSend) -> Result<String> {
    let q = |s: &str| serde_json::to_string(s).expect("a string serialises");
    let from = m.from.as_deref().context("a mail to send has no From")?;
    let mut s = format!("---\nto: {}\n", q(&m.to.join(", ")));
    if !m.cc.is_empty() {
        s += &format!("cc: {}\n", q(&m.cc.join(", ")));
    }
    // **A reply's thread** (#2019), by the names mxr's compose frontmatter
    // gives it (`in-reply-to`, `references`).
    if let Some(r) = &m.reply {
        if !r.in_reply_to.is_empty() {
            s += &format!("in-reply-to: {}\n", q(&r.in_reply_to));
        }
        if !r.references.is_empty() {
            s += &format!(
                "references: [{}]\n",
                r.references
                    .iter()
                    .map(|x| q(x))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    s += &format!(
        "subject: {}\nfrom: {}\n---\n{}\n",
        q(&m.subject),
        q(from),
        m.body
    );
    Ok(s)
}

/// `path` as one POSIX shell word: mxr splits `$EDITOR` with `shell_words`.
fn shell_word(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
}

/// Where mxr is: the pinned install (#446, #462), or a test's stand-in.
fn mxr_bin(home: &Path) -> Result<PathBuf> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some((bin, _)) = test_mxr(home) {
        return Ok(bin);
    }
    crate::captools::installed_or_installing(home)
}

/// **What sending keeps per install** (#1661, step 8 in #1673), in the
/// install's registry where each was a static, each by the same key: the
/// tests' stand-ins, by home, and the send locks ([`send_lock`]).
#[derive(Default)]
struct Sends {
    #[cfg(any(test, feature = "test-support"))]
    stand_ins: std::sync::Mutex<std::collections::HashMap<PathBuf, (PathBuf, PathBuf)>>,
    /// **A send's deadline, shortened in a test** (B19 on #1537), for this
    /// install's sends. A thread's before #1700.
    #[cfg(any(test, feature = "test-support"))]
    send_within: std::sync::Mutex<Option<Duration>>,
    /// **A live test's look at the instance's store** (#1017 §10.2): this
    /// install's data directory kept after the send, for the test to measure
    /// and then remove. A thread's before #1700.
    #[cfg(any(test, feature = "test-support"))]
    keep_data: std::sync::Mutex<bool>,
    locks: std::sync::Mutex<SendLocks>,
}

/// [`send_lock`]'s, by home and person.
type SendLocks = std::collections::HashMap<(PathBuf, String), std::sync::Arc<std::sync::Mutex<()>>>;

fn sends(home: &Path) -> &'static Sends {
    vilago_core::install::Install::of(home).get::<Sends>()
}

#[cfg(any(test, feature = "test-support"))]
fn test_map(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, (PathBuf, PathBuf)>> {
    &sends(home).stand_ins
}

#[cfg(any(test, feature = "test-support"))]
fn test_mxr(home: &Path) -> Option<(PathBuf, PathBuf)> {
    test_map(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
        .cloned()
}

/// **The send instance's store, made before compose, on the harness's own
/// deadline** (mxr 0.6.160). compose gives the `cmd://` daemon it starts 5 s
/// to answer (`SETUP_TIMEOUT` in mxr's `client/src/selected_daemon.rs`, not
/// settable), and the store is new for each send. MEASURED on home under
/// load: a new store took 1 to 28 s to answer, one already made 0.06 to
/// 0.12 s. So a stdio daemon of the same instance, with the same environment
/// and sandbox, makes it and answers a `Ping` first, within
/// [`crate::mail_read::FIRST_OPEN_WITHIN`] (deploy's review of PR B: one took
/// 69 s on a loaded home, past [`crate::mail_read::Conn`]'s 60), then is
/// closed. Nothing is sent if it fails.
fn make_store(
    mxr: &Path,
    env: &[(&str, std::ffi::OsString)],
    sandbox: &vilago_sandbox::BuiltSandbox,
    stderr_at: &Path,
    secret: &str,
) -> Result<()> {
    use std::os::unix::process::CommandExt as _;
    let shake = crate::mail_read::handshake_for(mxr, env, sandbox)?;
    let stderr =
        crate::mail_read::harness_file(stderr_at).context("making the store's stderr file")?;
    let mut cmd = std::process::Command::new(mxr);
    cmd.args(["daemon", "--stdio"])
        .env_clear()
        .envs(env.iter().cloned())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(stderr)
        // Its own group, so the stop set can signal what it starts.
        .process_group(0);
    sandbox.confine(&mut cmd);
    let mut child = Reaped(
        cmd.spawn()
            .with_context(|| format!("starting {} to make its store", mxr.display()))?,
    );
    let _group = vilago_core::children::SPAWNED.hold(child.0.id() as i32);
    let (Some(stdin), Some(stdout)) = (child.0.stdin.take(), child.0.stdout.take()) else {
        bail!("mxr started without its pipes");
    };
    let conn = crate::mail_read::Conn::over(stdout, stdin);
    // A new store: as long as the reader gives a store its mxr hasn't
    // opened (MEASURED: up to 69 s on a loaded home, past Conn's 60 s).
    // Its handshake first, at its IPC protocol (#2041): compose's own
    // client says its own to the daemon it starts.
    let made = conn
        .shake(shake, crate::mail_read::FIRST_OPEN_WITHIN)
        .and_then(|()| {
            conn.ask_within(
                &crate::mail_read::Req::Ping,
                crate::mail_read::FIRST_OPEN_WITHIN,
            )
        });
    // Its stdin closed, a stdio daemon ends: a few seconds, then it is killed
    // with its group and reaped ([`Reaped`]), as it is on a panic too.
    drop(conn);
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while matches!(child.0.try_wait(), Ok(None)) && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(child);
    made.map(|_| ()).map_err(|e| {
        // mxr's last words, with the password taken out should it be there
        // (deploy's review of PR B, m4).
        let said = crate::mail_read::tail_of(stderr_at, 8 << 10);
        let said = match secret {
            "" => said,
            pw => said.replace(pw, "<password>"),
        };
        let tail: Vec<&str> = said.lines().rev().take(6).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        e.context(format!("mxr did not make its store: {}", tail.join(" ")))
    })
}

/// **A child killed with its group and reaped when dropped**, panic or not
/// (deploy's review of PR B, n1): the store's daemon, which leads its group,
/// and a purge's in the reader's store (#1216).
pub struct Reaped(pub std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            // SAFETY: kill(2) on our own child's group, which it leads.
            unsafe { libc::kill(-(self.0.id() as i32), libc::SIGKILL) };
        }
        let _ = self.0.wait();
    }
}

/// **A stand-in mxr's `daemon --stdio`**, for a test's shell stand-in to
/// begin with: it notes the run in `$STANDIN_LOG/order` and the store it was
/// given in `daemon-data`, then answers each request with a `Pong` in mxr's
/// frames until its stdin ends, and notes that it ended; `--version` says
/// 0.6.160's, unless the stand-in says its own before. **By the protocol
/// in `$STANDIN_LOG/protocol`**, where there is one (#2041): at 32 or
/// later, as mxr from 0.6.235, it refuses anything before a `DeclareClient`
/// of `cli` at that protocol from a `cli` source, and ends, and notes
/// `declared` once it is; below 32 it ends at a `DeclareClient`, a request
/// it can't decode. `config show`
/// prints the config it was given as JSON. Both need python3 3.11 or later
/// (`tomllib`), and say so when it is missing (deploy's review of PR B, n5).
/// Anything else falls through to the stand-in's own compose.
#[cfg(any(test, feature = "test-support"))]
pub const STANDIN_DAEMON: &str = r#"[ "$1" = --version ] && { echo 'mxr 0.6.160 (Mixer)'; exit 0; }
case "$1" in daemon|config)
  python3 -c 'import tomllib' 2> /dev/null || {
    echo "this stand-in mxr needs python3 3.11 or later (tomllib), and there is none here" >&2
    exit 97
  } ;;
esac
if [ "$1" = daemon ]; then
  echo daemon >> "$STANDIN_LOG/order"
  printf '%s\n' "$MXR_DATA_DIR" > "$STANDIN_LOG/daemon-data"
  exec python3 -c '
import json, os, struct, sys
i, o = sys.stdin.buffer, sys.stdout.buffer
at = os.environ["STANDIN_LOG"] + "/protocol"
proto = int(open(at).read()) if os.path.exists(at) else 0
declared = proto < 32
while True:
    h = i.read(4)
    if len(h) < 4:
        break
    f = json.loads(i.read(struct.unpack(">I", h)[0]))
    cmd = f["payload"].get("cmd")
    if cmd == "DeclareClient" and 0 < proto < 32:
        break
    r = {"type": "Response", "status": "Ok", "data": {"kind": "Pong"}}
    if not declared:
        p = f["payload"]
        declared = cmd == "DeclareClient" and p.get("kind") == f.get("source") == "cli" and p.get("protocol_version") == proto
        if declared:
            open(os.environ["STANDIN_LOG"] + "/order", "a").write("declared\n")
            r["data"] = {"kind": "Ack"}
        else:
            r = {"type": "Response", "status": "Error", "message": "send DeclareClient with matching source and IPC protocol %d before ordinary requests" % proto}
    b = json.dumps({"id": f["id"], "payload": r}).encode()
    o.write(struct.pack(">I", len(b)) + b)
    o.flush()
    if not declared:
        break
open(os.environ["STANDIN_LOG"] + "/order", "a").write("daemon done\n")
'
fi
if [ "$1" = config ]; then
  exec python3 -c '
import json, os, tomllib
print(json.dumps(tomllib.load(open(os.environ["MXR_CONFIG_DIR"] + "/config.toml", "rb"))))
'
fi
"#;

/// This home sends with the stand-in `bin`, which may write what it saw into
/// `log` -- granted to it in a test, and in a test only.
#[cfg(any(test, feature = "test-support"))]
pub fn send_with(home: &Path, bin: &Path, log: &Path) {
    test_map(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(home.to_path_buf(), (bin.to_path_buf(), log.to_path_buf()));
}

/// **One send at a time for each person** (#1017; the final review): every
/// send writes the person's one instance directory -- its config, the
/// password's copy and the draft -- so a second beside the first could go
/// with the other's account or the other's draft, or delete them under it.
fn send_lock(home: &Path, person: &vilago_core::HumanId) -> std::sync::Arc<std::sync::Mutex<()>> {
    sends(home)
        .locks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry((home.to_path_buf(), person.0.clone()))
        .or_default()
        .clone()
}

/// [`send_once`], never sent before: what the tests send with.
#[cfg(any(test, feature = "test-support"))]
pub fn send(home: &Path, person: &vilago_core::HumanId, m: &MailSend) -> Result<String> {
    send_once(home, person, m, || Ok(false), || Ok(true))
}

/// What a send cut off mid-way says: it may have gone.
const MAY_HAVE_GONE: &str = "the harness stopped while sending this, so it may have gone out; \
     look in your Sent folder before asking again";

/// **What a compose cut off from outside says** (B19 on #1537): killed at
/// its deadline, or ended by a signal -- a stop's, say. It was marked started,
/// so SMTP may have taken the mail by then: "not sent" would have the person
/// ask again, and it would go twice. `None` for a compose that ended by
/// itself.
fn cut_off(ran: &vilago_core::child::Ran) -> Option<String> {
    use std::os::unix::process::ExitStatusExt;
    if ran.timed_out {
        return Some(format!(
            "the send had no answer within {}s and was stopped, so it may have gone out; \
             look in your Sent folder before asking again",
            ran.deadline.unwrap_or_default().as_secs()
        ));
    }
    (ran.stopped || ran.status.signal().is_some()).then(|| {
        format!(
            "the send was cut off ({}) before it said how it went, so it may have gone out; \
             look in your Sent folder before asking again",
            ran.status
        )
    })
}

/// **compose never reached its daemon** (deploy's review of PR B, n8;
/// #1218): its own error line -- not one of the daemon's, which shares its
/// stderr -- is the handshake timeout, and it printed no send report.
fn never_reached(ran: &vilago_core::child::Ran) -> bool {
    String::from_utf8_lossy(&ran.stderr)
        .lines()
        .any(|l| l.trim_start().starts_with("Error:") && l.contains(HANDSHAKE_TIMED_OUT))
        && !String::from_utf8_lossy(&ran.stdout).contains("\"action\"")
}

/// **A group killed when dropped** (#1218): compose's, once compose has
/// ended and been reaped -- the daemon it started over `cmd://` is in it,
/// and may still be opening its store.
struct KillGroup(i32);

impl Drop for KillGroup {
    fn drop(&mut self) {
        // SAFETY: kill(2) on the group our own child led.
        unsafe { libc::kill(-self.0, libc::SIGKILL) };
    }
}

/// **Send `m`, which the person said yes to**, and say what happened, for the
/// room. Blocking. Everything the send wrote is removed afterwards, the
/// password's copy and the draft included, whether or not it went.
///
/// **As its From** (#985): the linked account whose address the person was
/// shown, with that account's password -- not whichever is main now. One no
/// longer linked sends nothing.
///
/// **At most once** (#471): `started` marks it as started, and says whether
/// it was already -- it may have gone out then, and nothing is sent. It is
/// asked just before compose, once the store is made (deploy's review of PR
/// B, n7), so a harness stopped before that never sent it. `was_started`
/// asks the same without marking, first (#1218): a send already cut off says
/// so before any work of its own -- its account looked up, mxr's config read,
/// a store of minutes made.
pub fn send_once(
    home: &Path,
    person: &vilago_core::HumanId,
    m: &MailSend,
    was_started: impl FnOnce() -> Result<bool>,
    started: impl FnOnce() -> Result<bool>,
) -> Result<String> {
    let mut started = Some(started);
    let lock = send_lock(home, person);
    let _one_at_a_time = lock.lock().unwrap_or_else(|e| e.into_inner());
    if was_started()? {
        bail!(MAY_HAVE_GONE);
    }
    let from = m.from.as_deref().context("a mail to send has no From")?;
    let service = match m.from_kind.as_deref() {
        None => crate::connections::Service::Google,
        Some(k) => match crate::connections::Service::of_kind(k).filter(|s| s.is_mail()) {
            Some(s) => s,
            None => bail!("{k:?} is not a kind of mail account; nothing was sent"),
        },
    };
    // Nothing linked at all is said as not set up.
    if crate::connections::mail_linked(home, person).is_empty() {
        bail!(
            "Mail is not set up for {}: ask for the Setup card with set_up",
            person.0
        );
    }
    let Some(l) = crate::connections::find(home, person, service, &from.trim().to_lowercase())
    else {
        bail!("{from} isn't linked any more; nothing was sent");
    };
    let (account, password) = crate::connections::mail_credentials(&l)?;
    let mxr = mxr_bin(home)?;
    let dir = send_dir(home, person);
    let (cfg, data, run) = (dir.join("config"), dir.join("data"), dir.join("run"));
    // A fresh instance each time: nothing of an earlier send is read.
    for d in [&data, &run] {
        let _ = std::fs::remove_dir_all(d);
    }
    for d in [&cfg, &data, &run] {
        std::fs::create_dir_all(d).with_context(|| format!("making {}", d.display()))?;
    }
    let secrets = cfg.join("secrets.toml");
    // Beside the instance's folders, where mxr cannot write (deploy's review
    // of PR B): a file in `run` could be a link it left.
    let store_stderr = dir.join("mxr-store.stderr");
    let prepared = run.join("prepared.md");
    let result = (|| -> Result<String> {
        let today = chrono::Utc::now()
            .date_naive()
            .format("%Y-%m-%d")
            .to_string();
        vilago_core::atomic::write_private(
            &cfg.join("config.toml"),
            &config_toml(service, &account, &today),
        )?;
        vilago_core::atomic::write_private(&secrets, &secrets_toml(&account, password.expose()))?;
        vilago_core::atomic::write_private(&prepared, &draft(m)?)?;

        // mxr's lease beside the store, granted as that one file (mxr 0.6.160).
        let lease = crate::mail_read::mxr_lease(&data)?;
        let sb = crate::calendar::tool_sandbox(&mxr, &[&data, &run], &[&cfg], true)?
            .rw_file_exact(&lease);
        #[cfg(any(test, feature = "test-support"))]
        let sb = match test_mxr(home) {
            Some((_, log)) => sb.rw(log),
            None => sb,
        };
        let sandbox = sb.build().context("confining mxr")?;
        #[allow(unused_mut)] // a test adds its stand-in's log
        let mut env = instance_env(&cfg, &data, &run, &secrets);
        #[cfg(any(test, feature = "test-support"))]
        if let Some((_, log)) = test_mxr(home) {
            env.push(("STANDIN_LOG", log.into_os_string()));
        }
        crate::mail_read::check_mxr_config(&mxr, &env, &sandbox, &["person"])?;
        make_store(&mxr, &env, &sandbox, &store_stderr, password.expose())?;
        // **At most once** (#471): marked as started only now, just before
        // compose, which may send it.
        let started = started.take().context("a send asked twice")?;
        if !started()? {
            bail!(MAY_HAVE_GONE);
        }
        let compose = || -> Result<vilago_core::child::Ran> {
            let mut cmd = compose_cmd(&mxr, &env, &prepared);
            sandbox.confine(&mut cmd);
            // **Its group held for a stop, and killed once it has ended**
            // (#1218): the daemon it started is in it.
            let ran = vilago_core::child::run_keeping_held(
                cmd,
                None,
                Some(send_within(home, service)),
                vilago_core::child::Keep {
                    head: OUTPUT_CAP,
                    tail: 0,
                    copy: None,
                    marker: None,
                },
                |pid| {
                    (
                        vilago_core::children::SPAWNED.hold(pid as i32),
                        KillGroup(pid as i32),
                    )
                },
                None,
            )
            .context("running mxr")?;
            // **Cut off, it may have gone** (B19 on #1537). Not `complete`:
            // its own output is read whole though the daemon it left may
            // still hold the pipes (#1218), which a handshake timeout leaves.
            if let Some(why) = cut_off(&ran) {
                bail!(why);
            }
            Ok(ran)
        };
        let mut ran = compose()?;
        // **Once more on compose's own handshake timeout** (deploy's review
        // of PR B, n8): it never reached its daemon, so nothing went.
        if !ran.status.success() && never_reached(&ran) {
            eprintln!("vilago: mail: compose did not reach its daemon in time; trying once more");
            ran = compose()?;
        }
        // mxr's words, with the password taken out should it ever appear.
        let said = |b: &[u8]| {
            let text = String::from_utf8_lossy(b);
            let text = match password.expose() {
                "" => text.into_owned(),
                pw => text.replace(pw, "<password>"),
            };
            text.trim().to_string()
        };
        if !ran.status.success() {
            let err = said(&ran.stderr);
            let tail: Vec<&str> = err.lines().rev().take(6).collect();
            let tail: Vec<&str> = tail.into_iter().rev().collect();
            bail!("the mail was not sent ({}): {}", ran.status, tail.join(" "));
        }
        let out = said(&ran.stdout);
        // **One JSON object, printed across many lines** -- MEASURED with the
        // real mxr 0.6.40 and its fake provider -- so the whole of what it
        // said is read, from its first `{`, and not one line of it.
        let sent: serde_json::Value = out
            .find('{')
            .and_then(|i| serde_json::from_str(&out[i..]).ok())
            .with_context(|| format!("mxr said it sent, but not in a form I can read: {out}"))?;
        if sent.get("action").and_then(|a| a.as_str()) != Some("send") {
            bail!("mxr did not report a send: {out}");
        }
        Ok(format!(
            "Sent \"{}\" to {} from {account}.",
            vilago_core::text::one_line(&m.subject, 120),
            m.to.iter()
                .chain(&m.cc)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ))
    })();
    // The password's copy, the draft and mxr's local copy of the mail go,
    // whatever happened: the person's Sent folder is Gmail's to keep.
    let _ = std::fs::remove_file(&secrets);
    let _ = std::fs::remove_file(&store_stderr);
    let _ = std::fs::remove_dir_all(&run);
    #[cfg(any(test, feature = "test-support"))]
    let keep = *sends(home)
        .keep_data
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    #[cfg(not(any(test, feature = "test-support")))]
    let keep = false;
    if !keep {
        let _ = std::fs::remove_dir_all(&data);
        if let Ok(lease) = crate::mail_read::mxr_lease_path(&data) {
            let _ = std::fs::remove_file(lease);
        }
    }
    result
}

/// **The send instance's environment**, and nothing else: its folders, the
/// OS keychain and mxr's activity log off.
fn instance_env(
    cfg: &Path,
    data: &Path,
    run: &Path,
    secrets: &Path,
) -> Vec<(&'static str, std::ffi::OsString)> {
    let p = |p: &Path| p.as_os_str().to_os_string();
    vec![
        ("PATH", "/usr/bin:/bin".into()),
        ("HOME", p(run)),
        ("XDG_RUNTIME_DIR", p(run)),
        ("TMPDIR", p(run)),
        ("MXR_INSTANCE", INSTANCE.into()),
        ("MXR_KEYCHAIN", "off".into()),
        ("MXR_ACTIVITY", "off".into()),
        ("MXR_CONFIG_DIR", p(cfg)),
        ("MXR_DATA_DIR", p(data)),
        ("MXR_SECRETS_PATH", p(secrets)),
        ("MXR_SOCKET_PATH", p(&run.join("mxr.sock"))),
    ]
}

/// **`mxr compose` of the draft `prepared`**, its daemon a child on a pipe
/// (the module doc), not yet confined.
fn compose_cmd(
    mxr: &Path,
    env: &[(&str, std::ffi::OsString)],
    prepared: &Path,
) -> std::process::Command {
    let mut cmd = std::process::Command::new(mxr);
    cmd.args(["compose", "--yes", "--no-signature", "--format", "json"])
        .env_clear()
        .envs(env.iter().cloned())
        .env(
            "MXR_DAEMON_ADDR",
            format!("cmd://{} daemon --stdio", mxr.display()),
        )
        .env("EDITOR", format!("cp {}", shell_word(prepared)));
    cmd
}

/// **A new mxr's send instance, made, started and sending** (#2025): what a
/// send does, in `dir`, with a made-up account on mxr's own `fake` send
/// provider, so nothing leaves the machine, every command confined by
/// `sandbox` -- the check's, with no network. MEASURED with mxr 0.6.160 in
/// the image with no network, 2026-11-25: its store made in 3.4 s, and
/// compose printing its send's JSON, `"action": "send"`.
pub fn check_send_instance(
    mxr: &Path,
    dir: &Path,
    sandbox: &vilago_sandbox::BuiltSandbox,
) -> Result<()> {
    let (cfg, data, run) = (dir.join("config"), dir.join("data"), dir.join("run"));
    for d in [&cfg, &data, &run] {
        std::fs::create_dir_all(d).with_context(|| format!("making {}", d.display()))?;
    }
    let account = "check@example.com";
    let secrets = cfg.join("secrets.toml");
    vilago_core::atomic::write_private(&cfg.join("config.toml"), &fake_send_config(account))?;
    vilago_core::atomic::write_private(&secrets, &secrets_toml(account, CHECK_PASSWORD))?;
    let prepared = run.join("prepared.md");
    let m = MailSend {
        to: vec!["someone@example.invalid".into()],
        cc: Vec::new(),
        subject: "a new mxr's check".into(),
        body: "Nothing: mxr's fake provider sends nowhere.".into(),
        from: Some(account.into()),
        from_kind: None,
        reply: None,
    };
    vilago_core::atomic::write_private(&prepared, &draft(&m)?)?;
    crate::mail_read::mxr_lease(&data)?;
    let env = instance_env(&cfg, &data, &run, &secrets);
    crate::mail_read::check_mxr_config(mxr, &env, sandbox, &["person"])?;
    make_store(
        mxr,
        &env,
        sandbox,
        &dir.join("mxr-store.stderr"),
        CHECK_PASSWORD,
    )?;
    let mut cmd = compose_cmd(mxr, &env, &prepared);
    sandbox.confine(&mut cmd);
    let ran = vilago_core::child::run(cmd, None, Some(CHECK_SEND_WITHIN), Some(OUTPUT_CAP))
        .context("running mxr compose")?;
    if ran.timed_out {
        bail!("compose didn't finish its send");
    }
    let out = String::from_utf8_lossy(&ran.stdout);
    if !ran.status.success() {
        let err = String::from_utf8_lossy(&ran.stderr);
        let tail: Vec<&str> = err.lines().rev().take(3).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        bail!("compose didn't send ({}): {}", ran.status, tail.join(" "));
    }
    let sent: serde_json::Value = out
        .find('{')
        .and_then(|i| serde_json::from_str(&out[i..]).ok())
        .context("compose said it sent, but not in a form a send reads")?;
    if sent.get("action").and_then(|a| a.as_str()) != Some("send") {
        bail!("compose didn't report a send");
    }
    Ok(())
}

/// **How long a check's compose may take**: a Gmail send's.
const CHECK_SEND_WITHIN: Duration = Duration::from_secs(120);

/// The made-up password a check's send instance is given.
const CHECK_PASSWORD: &str = "not-a-password";

/// **A send instance's config with mxr's own `fake` send provider**: what
/// every mxr of ours is told, then the account.
fn fake_send_config(account: &str) -> String {
    format!(
        "{}\n[accounts.person]\nname = \"person\"\nemail = {}\n\n\
         [accounts.person.send]\ntype = \"fake\"\n",
        crate::mail_read::MXR_SETTINGS,
        toml_string(account)
    )
}

// **Shared by mail_send's tests and vilago's live mail tests** (#1633):
// those drive vilago's approval flow, so they are in vilago's
// `integrations_tests`. Moved out of `tests` as they were, and built for
// tests only.
#[cfg(any(test, feature = "test-support"))]
pub const PASSWORD: &str = "abcdefghijklmnop";

/// Yuki's home with Gmail & Gcal set up, as a Setup card leaves it.
#[cfg(any(test, feature = "test-support"))]
pub fn set_up(tag: &str) -> (PathBuf, vilago_core::HumanId) {
    let home = vilago_core::test_support::scratch(&format!("mail-send-{tag}"));
    let yuki = vilago_core::HumanId("yuki".into());
    crate::connections::link_google(&home, &yuki, "yuki@gmail.com", PASSWORD).unwrap();
    (home, yuki)
}

#[cfg(any(test, feature = "test-support"))]
pub fn a_mail() -> MailSend {
    MailSend {
        to: vec!["sam@example.org".into()],
        cc: vec!["kim@example.org".into()],
        subject: "Re: \"lunch\": Tuesday?".into(),
        body: "Hi Sam,\n\nTuesday at noon?\n\n---\nYuki".into(),
        from: Some("yuki@gmail.com".into()),
        from_kind: None,
        reply: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A stand-in for mxr's compose, doing what planner MEASURED it does**:
    /// with no body flags it writes a draft of its own under
    /// `$XDG_RUNTIME_DIR`, runs `$EDITOR` on that path, and parses what is
    /// there. It records its argv, its environment, the draft it got, the
    /// secrets file and its mode, the config, and whether it could read the
    /// person's own password file -- into `log`, the one place a test grants
    /// it. With `log/fail` present it fails as an SMTP refusal does, naming
    /// the password, which the harness must not repeat.
    fn a_mxr(home: &Path) -> (PathBuf, PathBuf) {
        let bin_dir = home.join("tools").join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let log = home.join("standin-log");
        std::fs::create_dir_all(&log).unwrap();
        let bin = bin_dir.join("mxr");
        vilago_core::test_support::write_script(
            &bin,
            &(format!("#!/bin/sh\n{STANDIN_DAEMON}")
                + r#"L="$STANDIN_LOG"
echo compose >> "$L/order"
for a in "$@"; do printf '%s\n' "$a"; done > "$L/argv"
env | sort > "$L/env"
mkdir -p "$XDG_RUNTIME_DIR/mxr"
d="$XDG_RUNTIME_DIR/mxr/draft.md"
printf 'the draft mxr made\n' > "$d"
eval "$EDITOR \"\$d\"" || { echo "editor failed" >&2; exit 3; }
cp "$d" "$L/draft"
cp "$MXR_SECRETS_PATH" "$L/secrets"
stat -c %a "$MXR_SECRETS_PATH" > "$L/secrets-mode"
cp "$MXR_CONFIG_DIR/config.toml" "$L/config"
if cat "$MXR_CONFIG_DIR/../../google-app-password" > /dev/null 2>&1 \
  || cat "$MXR_CONFIG_DIR/../../google/yuki@gmail.com/app-password" > /dev/null 2>&1; then
  echo reached > "$L/original"
else
  echo refused > "$L/original"
fi
if [ -e "$L/fail" ]; then
  pw=$(sed -n 's/^secret = "\(.*\)"$/\1/p' "$MXR_SECRETS_PATH")
  echo "Error: Provider error: SMTP send failed: 535 5.7.8 not accepted for $pw" >&2
  exit 1
fi
printf '{\n  "account_id": "a",\n  "action": "send",\n  "draft_id": "d",\n  "local_message_id": "m",\n  "to": [\n    "x"\n  ]\n}\n'
"#),
        )
        .unwrap();
        send_with(home, &bin, &log);
        (bin, log)
    }

    /// Yuki's home with Gmail and the iCloud account jexample@mac.com (#1017).
    fn with_icloud(tag: &str) -> (PathBuf, vilago_core::HumanId) {
        let (home, yuki) = set_up(tag);
        crate::connections::link_icloud(&home, &yuki, "jexample@mac.com", "abcd-efgh-ijkl-mnop")
            .unwrap();
        (home, yuki)
    }

    fn from_icloud() -> MailSend {
        MailSend {
            from: Some("jexample@mac.com".into()),
            from_kind: Some("icloud".into()),
            reply: None,
            ..a_mail()
        }
    }

    /// **A mail from iCloud is asked with its kind, and main is across both**
    /// (#1017 §4).
    #[test]
    fn a_mail_from_icloud_carries_its_kind_and_main_is_across_both() {
        let (home, yuki) = with_icloud("icloud-prepare");
        let m = || MailSend {
            from: None,
            ..a_mail()
        };
        let asked = |named| {
            let p = prepare(&home, &yuki, m(), named).unwrap();
            (p.from, p.from_kind)
        };
        assert_eq!(
            asked(Some("JExample@Mac.com")),
            (Some("jexample@mac.com".into()), Some("icloud".into()))
        );
        assert_eq!(asked(None), (Some("yuki@gmail.com".into()), None));
        crate::connections::set_main(
            &home,
            &yuki,
            crate::connections::Service::Icloud,
            "jexample@mac.com",
        )
        .unwrap();
        assert_eq!(
            asked(None),
            (Some("jexample@mac.com".into()), Some("icloud".into()))
        );
    }

    /// **The send's store is made before compose, on the harness's own
    /// deadline** (mxr 0.6.160): compose gives its `cmd://` daemon 5 s, and a
    /// fresh store took up to 28 s to make on a loaded home (MEASURED). A
    /// stdio daemon of the same instance makes it first and is asked Ping.
    #[test]
    fn a_send_makes_its_store_before_compose() {
        let (home, yuki) = set_up("send-store-first");
        let (_, log) = a_mxr(&home);
        send(&home, &yuki, &a_mail()).unwrap();
        assert_eq!(
            read(&log.join("order")),
            "daemon\ndaemon done\ncompose\n",
            "compose began before the store's daemon had ended"
        );
        assert_eq!(
            read(&log.join("daemon-data")).trim(),
            send_dir(&home, &yuki).join("data").display().to_string(),
            "a store other than compose's"
        );
    }

    /// A stand-in mxr at `home`: `head`, then [`STANDIN_DAEMON`], then `tail`.
    fn a_mxr_of(home: &Path, head: &str, tail: &str) -> PathBuf {
        let log = home.join("standin-log");
        std::fs::create_dir_all(&log).unwrap();
        let bin = home.join("tools/bin/mxr");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        vilago_core::test_support::write_script(
            &bin,
            &format!("#!/bin/sh\n{head}{STANDIN_DAEMON}{tail}"),
        )
        .unwrap();
        send_with(home, &bin, &log);
        log
    }

    /// **A send to an mxr from IPC protocol 32 on declares itself first, at
    /// that mxr's protocol** (#2041), before its store's `Ping`, and goes:
    /// 0.6.251 at 32, 0.6.253 at 33, 0.6.259 at 34, 0.6.284 at 35 and
    /// 0.6.312 at 36 (#2201). One to an mxr before it isn't sent the
    /// request, which would end its daemon.
    #[test]
    fn a_send_declares_itself_to_an_mxr_at_its_protocol_and_only_to_one() {
        for (version, proto, declared) in [
            ("0.6.251", "32", true),
            ("0.6.253", "33", true),
            ("0.6.259", "34", true),
            ("0.6.284", "35", true),
            ("0.6.312", "36", true),
            ("0.6.160", "25", false),
        ] {
            let (home, yuki) = set_up(&format!("send-protocol-{proto}"));
            let log = a_mxr_of(
                &home,
                &format!("[ \"$1\" = --version ] && {{ echo 'mxr {version} (Mixer)'; exit 0; }}\n"),
                r#"echo compose >> "$STANDIN_LOG/order"
printf '{"action": "send"}\n'
"#,
            );
            std::fs::write(log.join("protocol"), proto).unwrap();
            send(&home, &yuki, &a_mail()).unwrap_or_else(|e| panic!("{version}: {e:#}"));
            let order = read(&log.join("order"));
            let want = if declared {
                "daemon\ndeclared\ndaemon done\ncompose\n"
            } else {
                "daemon\ndaemon done\ncompose\n"
            };
            assert_eq!(order, want, "{version}");
        }
    }

    /// **A send whose config mxr reads as its defaults is refused** (deploy's
    /// review of PR B, M2), before any mxr runs: no store, no compose.
    #[test]
    fn a_send_whose_config_mxr_reads_as_its_defaults_is_refused() {
        let (home, yuki) = set_up("send-defaults");
        let log = a_mxr_of(
            &home,
            r#"if [ "$1" = config ]; then echo '{"accounts": {}, "search": {"semantic": {"enabled": true}}}'; exit 0; fi
"#,
            r#"echo compose >> "$STANDIN_LOG/order"
printf '{"action": "send"}\n'
"#,
        );
        let e = format!("{:#}", send(&home, &yuki, &a_mail()).unwrap_err());
        assert!(e.contains("did not read its config as written"), "{e}");
        assert!(
            !log.join("order").exists(),
            "mxr ran: {}",
            read(&log.join("order"))
        );
    }

    /// **compose's handshake timeout is tried once more** (deploy's review of
    /// PR B, n8): it never reached its daemon, so nothing went. Any other
    /// failure is not tried again.
    #[test]
    fn a_compose_that_could_not_reach_its_daemon_is_tried_once_more() {
        for (first, sent) in [
            (
                "connect/authentication/status handshake timed out after 5 seconds",
                true,
            ),
            ("SMTP send failed: 554 refused", false),
        ] {
            let (home, yuki) = set_up(if sent { "send-retry" } else { "send-no-retry" });
            let log = a_mxr_of(
                &home,
                "",
                &format!(
                    r#"L="$STANDIN_LOG"
echo compose >> "$L/order"
if [ ! -e "$L/once" ]; then : > "$L/once"; echo 'Error: IPC error: {first}' >&2; exit 1; fi
printf '{{"action": "send"}}\n'
"#
                ),
            );
            let got = send(&home, &yuki, &a_mail());
            let composes = read(&log.join("order")).matches("compose").count();
            if sent {
                got.unwrap();
                assert_eq!(composes, 2);
            } else {
                assert!(got.is_err());
                assert_eq!(composes, 1, "an SMTP refusal was tried again");
            }
        }
    }

    /// **A send already started says so before any work** (#1218): no mxr
    /// is run -- neither its config read nor a store made, which may take
    /// minutes -- and it is not marked again.
    #[test]
    fn a_send_already_started_says_so_before_any_work() {
        let (home, yuki) = set_up("send-was-started");
        let (_, log) = a_mxr(&home);
        let e = format!(
            "{:#}",
            send_once(
                &home,
                &yuki,
                &a_mail(),
                || Ok(true),
                || panic!("marked again")
            )
            .unwrap_err()
        );
        assert!(e.contains("may have gone out"), "{e}");
        assert!(
            !log.join("order").exists(),
            "mxr ran: {}",
            read(&log.join("order"))
        );
    }

    /// **A started send cut off may have gone** (B19 on #1537): compose
    /// ended by a signal -- a stop's -- or killed at its deadline, once the
    /// send was marked started, may have handed the mail to SMTP. It is said
    /// so, never "not sent", which would have it asked for again; and it is
    /// not tried again.
    #[test]
    fn a_started_send_killed_or_timed_out_may_have_gone() {
        for (tag, compose, within) in [
            ("send-killed", "kill -TERM $$\nsleep 5\n", None),
            (
                "send-timed-out",
                "exec sleep 30\n",
                Some(Duration::from_secs(1)),
            ),
        ] {
            let (home, yuki) = set_up(tag);
            let log = a_mxr_of(
                &home,
                "",
                &format!("echo compose >> \"$STANDIN_LOG/order\"\n{compose}"),
            );
            *sends(&home).send_within.lock().unwrap() = within;
            let got = send(&home, &yuki, &a_mail());
            *sends(&home).send_within.lock().unwrap() = None;
            let e = format!("{:#}", got.unwrap_err());
            assert!(
                e.contains("may have gone out") && !e.contains("not sent"),
                "{tag}: {e}"
            );
            let composes = read(&log.join("order")).matches("compose").count();
            assert_eq!(composes, 1, "{tag}: tried again");
        }
    }

    /// **compose is tried again only on its own handshake timeout** (deploy's
    /// review of PR B, n8; #1218): even when the daemon it left still holds
    /// its output, which a handshake timeout leaves -- and that daemon's
    /// group is gone after. Not when it printed a send report, which may have
    /// gone, nor on a line of the daemon's that names the timeout beside
    /// compose's own other error.
    #[test]
    fn compose_is_tried_again_only_on_its_own_handshake_timeout() {
        let timeout = "connect/authentication/status handshake timed out after 5 seconds";
        for (tag, first, retried) in [
            (
                "send-retry-held",
                format!(
                    "sleep 30 & echo $! > \"$L/sleeper\"; echo 'Error: IPC error: {timeout}' >&2; exit 1"
                ),
                true,
            ),
            (
                "send-retry-reported",
                format!(
                    "printf '{{\"action\": \"send\"}}\\n'; echo 'Error: IPC error: {timeout}' >&2; exit 1"
                ),
                false,
            ),
            (
                "send-retry-daemons",
                format!(
                    "echo 'mxr daemon: {timeout}' >&2; echo 'Error: SMTP send failed: 554 refused' >&2; exit 1"
                ),
                false,
            ),
        ] {
            let (home, yuki) = set_up(tag);
            let log = a_mxr_of(
                &home,
                "",
                &format!(
                    r#"L="$STANDIN_LOG"
echo compose >> "$L/order"
if [ ! -e "$L/once" ]; then : > "$L/once"; {first}; fi
printf '{{"action": "send"}}\n'
"#
                ),
            );
            let got = send(&home, &yuki, &a_mail());
            let composes = read(&log.join("order")).matches("compose").count();
            if retried {
                got.expect(tag);
                assert_eq!(composes, 2, "{tag}");
                let pid: u32 = read(&log.join("sleeper")).trim().parse().unwrap();
                // **Waited for, and ended once it's a zombie or being
                // reaped** (#2100).
                assert!(
                    vilago_core::test_support::gone_within(pid, Duration::from_secs(5)),
                    "{tag}: what compose left running outlived it"
                );
            } else {
                assert!(got.is_err(), "{tag}");
                assert_eq!(composes, 1, "{tag}: tried again");
            }
        }
    }

    /// **Not a regular file at the lease: one send refused, the next sent**
    /// (deploy's review of PR B, n2): the clean-up removes what is there
    /// without making a lease of its own.
    #[test]
    fn a_fifo_at_the_lease_spoils_one_send_not_every_send() {
        let (home, yuki) = set_up("send-fifo-lease");
        a_mxr(&home);
        let lease = send_dir(&home, &yuki).join(".data.mxr-workspace.lock");
        std::fs::create_dir_all(lease.parent().unwrap()).unwrap();
        let c = std::ffi::CString::new(lease.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: mkfifo(3) on a path this test owns.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(send(&home, &yuki, &a_mail()).is_err());
        send(&home, &yuki, &a_mail()).expect("the next send");
    }

    /// **Marked as started only once its store is made** (deploy's review of
    /// PR B, n7): a harness stopped while the store was made never sent the
    /// mail, so asking again sends it.
    #[test]
    fn a_send_is_marked_started_only_once_its_store_is_made() {
        let (home, yuki) = set_up("send-started");
        let (_, log) = a_mxr(&home);
        let order = log.join("order");
        send_once(
            &home,
            &yuki,
            &a_mail(),
            || Ok(false),
            || {
                let mut f = std::fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(&order)?;
                std::io::Write::write_all(&mut f, b"started\n")?;
                Ok(true)
            },
        )
        .unwrap();
        assert_eq!(read(&order), "daemon\ndaemon done\nstarted\ncompose\n");
        let e = format!(
            "{:#}",
            send_once(&home, &yuki, &a_mail(), || Ok(false), || Ok(false)).unwrap_err()
        );
        assert!(e.contains("may have gone out"), "{e}");
    }

    /// **Why the store wasn't made is kept, without the password** (deploy's
    /// review of PR B, m4): the tail of mxr's stderr, the password taken out.
    #[test]
    fn a_store_not_made_says_why_without_the_password() {
        let (home, yuki) = set_up("send-store-stderr");
        a_mxr_of(
            &home,
            r#"if [ "$1" = daemon ]; then pw=$(sed -n 's/^secret = "\(.*\)"$/\1/p' "$MXR_SECRETS_PATH"); echo "Error: the store broke near $pw" >&2; exit 2; fi
"#,
            r#"echo compose >> "$STANDIN_LOG/order"
"#,
        );
        let e = format!("{:#}", send(&home, &yuki, &a_mail()).unwrap_err());
        assert!(e.contains("the store broke near <password>"), "{e}");
        assert!(!e.contains(PASSWORD), "{e}");
    }

    /// **A send instance is told what the reader is** (mxr 0.6.160): nothing
    /// past sending -- no model, nothing fetched, no stores the harness never
    /// reads.
    #[test]
    fn each_send_config_turns_off_all_mxr_would_do_past_sending() {
        for service in [
            crate::connections::Service::Google,
            crate::connections::Service::Icloud,
        ] {
            let text = config_toml(service, "yuki@example.com", "2026-10-12");
            let v: toml::Value = toml::from_str(&text).expect(&text);
            crate::mail_read::assert_mxr_quiet(&v);
        }
    }

    /// **The send config mxr reads is the one written** (mxr 0.6.160): see
    /// `mail_read`'s test of the same name. Needs mxr, named by
    /// `VILAGO_TEST_MXR`.
    #[test]
    #[ignore = "runs mxr; set VILAGO_TEST_MXR and run by hand"]
    fn the_send_config_mxr_reads_is_the_one_written() {
        let mxr =
            std::path::PathBuf::from(std::env::var("VILAGO_TEST_MXR").expect("VILAGO_TEST_MXR"));
        for (service, host) in [
            (crate::connections::Service::Google, "smtp.gmail.com"),
            (crate::connections::Service::Icloud, "smtp.mail.me.com"),
        ] {
            let v = crate::mail_read::mxr_config_shown(
                &mxr,
                &config_toml(service, "yuki@example.com", "2026-10-12"),
            );
            assert_eq!(v["accounts"]["person"]["send"]["host"], host, "{v}");
            crate::mail_read::assert_mxr_quiet_shown(&v);
        }
    }

    /// **An iCloud send instance** (#1017 §4): Apple's SMTP on 587 with
    /// STARTTLS required, and an IMAP section from `today` that is there only
    /// so mxr files the Sent copy, both by the one password ref.
    #[test]
    fn an_icloud_instance_is_587_with_tls_and_an_imap_section() {
        let text = config_toml(
            crate::connections::Service::Icloud,
            "jexample@mac.com",
            "2026-10-12",
        );
        assert_eq!(
            text.strip_prefix(crate::mail_read::MXR_SETTINGS),
            Some(
                "\n[accounts.person]\nname = \"person\"\nemail = \"jexample@mac.com\"\n\n\
                 [accounts.person.send]\ntype = \"smtp\"\nhost = \"smtp.mail.me.com\"\nport = 587\n\
                 username = \"jexample@mac.com\"\npassword_ref = \"vilago-mail\"\nuse_tls = true\n\n\
                 [accounts.person.sync]\ntype = \"imap\"\nhost = \"imap.mail.me.com\"\nport = 993\n\
                 username = \"jexample@mac.com\"\npassword_ref = \"vilago-mail\"\nuse_tls = true\n\
                 sync_since = \"2026-10-12\"\n"
            )
        );
    }

    /// **An iCloud send logs in as its From, keeps the password once and off
    /// every command line, and says where it went from** (#1017 §4).
    #[test]
    fn an_icloud_send_logs_in_as_its_from_and_says_so() {
        let (home, yuki) = with_icloud("icloud-send");
        let (_, log) = a_mxr(&home);
        assert_eq!(
            send(&home, &yuki, &from_icloud()).unwrap(),
            "Sent \"Re: \"lunch\": Tuesday?\" to sam@example.org, kim@example.org from \
             jexample@mac.com."
        );
        let conf = read(&log.join("config"));
        assert!(
            conf.contains("host = \"smtp.mail.me.com\"\nport = 587\n"),
            "{conf}"
        );
        assert!(
            conf.contains("host = \"imap.mail.me.com\"\nport = 993\n"),
            "{conf}"
        );
        let secrets = read(&log.join("secrets"));
        assert_eq!(secrets.matches("[[secret]]").count(), 1, "{secrets}");
        assert!(
            secrets.contains("account = \"jexample@mac.com\""),
            "{secrets}"
        );
        assert!(
            secrets.contains("secret = \"abcd-efgh-ijkl-mnop\""),
            "{secrets}"
        );
        let (argv, env) = (read(&log.join("argv")), read(&log.join("env")));
        assert!(
            !argv.contains("abcd-efgh") && !env.contains("abcd-efgh"),
            "readable from /proc"
        );
    }

    /// A stand-in mxr that takes its draft, waits a second, then records the
    /// account its config sends as and the From of the draft it sends.
    const SLOW_STANDIN: &str = r#"L="$STANDIN_LOG"
mkdir -p "$XDG_RUNTIME_DIR/mxr"
d="$XDG_RUNTIME_DIR/mxr/draft.md"
eval "$EDITOR \"\$d\"" || exit 3
sleep 1
c=$(sed -n 's/^email = "\(.*\)"$/\1/p' "$MXR_CONFIG_DIR/config.toml")
f=$(sed -n 's/^from: "\(.*\)"$/\1/p' "$d")
echo "config=$c draft=$f" >> "$L/seen"
printf '{"action": "send"}\n'
"#;

    /// **Two sends for one person go one at a time** (#1017; the final
    /// review): they share the person's one instance directory, so a second
    /// beside the first could go with the other's account -- an iCloud mail
    /// through Gmail's -- or with the other's draft.
    #[test]
    fn two_sends_for_one_person_go_one_at_a_time() {
        let (home, yuki) = with_icloud("two-at-once");
        let log = home.join("standin-log");
        std::fs::create_dir_all(&log).unwrap();
        let bin = home.join("tools").join("bin").join("mxr");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        vilago_core::test_support::write_script(
            &bin,
            &format!("#!/bin/sh\n{STANDIN_DAEMON}{SLOW_STANDIN}"),
        )
        .unwrap();
        send_with(&home, &bin, &log);
        let first = {
            let (home, yuki) = (home.clone(), yuki.clone());
            std::thread::spawn(move || send(&home, &yuki, &from_icloud()))
        };
        std::thread::sleep(Duration::from_millis(300));
        let second = send(&home, &yuki, &a_mail());
        let first = first.join().unwrap();
        assert!(first.is_ok() && second.is_ok(), "{first:?} {second:?}");
        let seen = read(&log.join("seen"));
        let mut went: Vec<&str> = seen
            .lines()
            .map(|l| {
                let (c, d) = l
                    .strip_prefix("config=")
                    .and_then(|l| l.split_once(" draft="))
                    .unwrap_or_else(|| panic!("{seen}"));
                assert_eq!(c, d, "a draft sent as another account: {seen}");
                c
            })
            .collect();
        went.sort();
        assert_eq!(went, ["jexample@mac.com", "yuki@gmail.com"], "{seen}");
    }

    /// **An iCloud send outlasts mxr's own IMAP limits** (#1017; the PR 1
    /// review): after the send, mxr files the Sent copy before it answers, in
    /// at most 30 s to log in and 300 s for the APPEND, so a hung APPEND ends
    /// in mxr -- which then says the mail went -- and not here.
    #[test]
    fn an_icloud_send_outlasts_mxrs_own_imap_limits() {
        use crate::connections::Service;
        let home = vilago_core::test_support::scratch("mail-send-within");
        assert!(send_within(&home, Service::Icloud) >= Duration::from_secs(30 + 300 + 30));
        assert_eq!(
            send_within(&home, Service::Google),
            Duration::from_secs(120)
        );
    }

    /// **A From no longer linked as its kind sends nothing** (#1017; Review
    /// Focus 2): gone, it is said and mxr never runs; and an iCloud address
    /// is never looked up among Google's, nor a kind it does not know.
    #[test]
    fn an_icloud_from_no_longer_linked_sends_nothing() {
        let (home, yuki) = with_icloud("icloud-gone");
        let (_, log) = a_mxr(&home);
        let as_gmail = MailSend {
            from_kind: None,
            reply: None,
            ..from_icloud()
        };
        let e = format!("{:#}", send(&home, &yuki, &as_gmail).unwrap_err());
        assert!(
            e.contains("jexample@mac.com isn't linked any more; nothing was sent"),
            "{e}"
        );
        let yahoo = MailSend {
            from_kind: Some("yahoo".into()),
            reply: None,
            ..from_icloud()
        };
        let e = format!("{:#}", send(&home, &yuki, &yahoo).unwrap_err());
        assert!(e.contains("not a kind of mail account"), "{e}");
        crate::connections::unlink(
            &home,
            &yuki,
            crate::connections::Service::Icloud,
            "jexample@mac.com",
        )
        .unwrap();
        let e = format!("{:#}", send(&home, &yuki, &from_icloud()).unwrap_err());
        assert!(
            e.contains("jexample@mac.com isn't linked any more; nothing was sent"),
            "{e}"
        );
        assert!(!log.join("argv").exists(), "mxr ran");
    }

    fn read(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    }

    /// **A mail asked from a named account is from it** (#985), main's
    /// when none is named; `all`, or an account not linked, is refused.
    #[test]
    fn a_mail_from_a_named_account_is_from_it() {
        let (home, yuki) = set_up("from-named");
        crate::connections::link_google(&home, &yuki, "yuki@work.x.com", "qrstuvwxyzabcdef")
            .unwrap();
        let m = || MailSend {
            from: None,
            ..a_mail()
        };
        assert_eq!(
            prepare(&home, &yuki, m(), None).unwrap().from.as_deref(),
            Some("yuki@gmail.com")
        );
        assert_eq!(
            prepare(&home, &yuki, m(), Some("YUKI@work.x.com"))
                .unwrap()
                .from
                .as_deref(),
            Some("yuki@work.x.com")
        );
        for bad in ["all", "nobody@x.com"] {
            let e = format!("{:#}", prepare(&home, &yuki, m(), Some(bad)).unwrap_err());
            assert!(
                e.contains("only for reading")
                    || e.contains("yuki@gmail.com (main), yuki@work.x.com"),
                "{bad}: {e}"
            );
        }
    }

    /// **A mail is sent as its From** (#985): the account whose address the
    /// person was shown, with that account's password -- not whichever is
    /// main. One no longer linked sends nothing.
    #[test]
    fn a_send_logs_in_as_its_from() {
        let (home, yuki) = set_up("as-from");
        crate::connections::link_google(&home, &yuki, "yuki@work.x.com", "qrstuvwxyzabcdef")
            .unwrap();
        let (_, log) = a_mxr(&home);
        let m = MailSend {
            from: Some("Yuki@Work.X.com".into()),
            ..a_mail()
        };
        send(&home, &yuki, &m).unwrap();
        let secrets = read(&log.join("secrets"));
        assert!(
            secrets.contains("account = \"yuki@work.x.com\""),
            "{secrets}"
        );
        assert!(
            secrets.contains("secret = \"qrstuvwxyzabcdef\""),
            "{secrets}"
        );
        let conf = read(&log.join("config"));
        assert!(conf.contains("email = \"yuki@work.x.com\""), "{conf}");

        std::fs::remove_file(log.join("argv")).unwrap();
        let gone = MailSend {
            from: Some("gone@x.com".into()),
            ..a_mail()
        };
        let e = format!("{:#}", send(&home, &yuki, &gone).unwrap_err());
        assert!(
            e.contains("gone@x.com isn't linked any more; nothing was sent"),
            "{e}"
        );
        assert!(!log.join("argv").exists(), "mxr ran");
    }

    /// **A mail goes through mxr with nothing of it on a command line**: argv
    /// is the compose flags alone and the environment holds only paths, so
    /// no other process can read who it is to or what it says; mxr parses the
    /// draft the harness wrote, values quoted; the password reaches it in a
    /// 0600 file under the instance's own name; the account can send and not
    /// sync; mxr cannot read the person's own password file; and nothing of
    /// the send is left behind.
    #[test]
    fn a_mail_is_sent_through_mxr_with_nothing_of_it_on_a_command_line() {
        let (home, yuki) = set_up("send");
        let (bin, log) = a_mxr(&home);
        let m = a_mail();

        assert_eq!(
            send(&home, &yuki, &m).unwrap(),
            "Sent \"Re: \"lunch\": Tuesday?\" to sam@example.org, kim@example.org from yuki@gmail.com."
        );

        let argv = read(&log.join("argv"));
        assert_eq!(argv, "compose\n--yes\n--no-signature\n--format\njson\n");
        let env = read(&log.join("env"));
        for private in [
            "sam@example.org",
            "kim@example.org",
            "lunch",
            "Tuesday",
            "noon",
            PASSWORD,
        ] {
            assert!(
                !argv.contains(private) && !env.contains(private),
                "{private:?} is readable from /proc"
            );
        }
        let dir = send_dir(&home, &yuki);
        for want in [
            "MXR_INSTANCE=vsend".to_string(),
            "MXR_KEYCHAIN=off".to_string(),
            "MXR_ACTIVITY=off".to_string(),
            format!("MXR_DAEMON_ADDR=cmd://{} daemon --stdio", bin.display()),
            format!("EDITOR=cp '{}'", dir.join("run/prepared.md").display()),
        ] {
            assert!(env.lines().any(|l| l == want), "{want} not in\n{env}");
        }

        let got = read(&log.join("draft"));
        assert_eq!(
            got,
            draft(&m).unwrap(),
            "mxr parsed a draft other than ours"
        );
        assert!(
            got.starts_with(
                "---\nto: \"sam@example.org\"\ncc: \"kim@example.org\"\n\
                 subject: \"Re: \\\"lunch\\\": Tuesday?\"\nfrom: \"yuki@gmail.com\"\n---\n"
            ),
            "{got}"
        );

        assert_eq!(read(&log.join("secrets-mode")).trim(), "600");
        let secrets = read(&log.join("secrets"));
        assert!(
            secrets.contains("service = \"vsend/vilago-mail\""),
            "{secrets}"
        );
        assert!(
            secrets.contains("account = \"yuki@gmail.com\""),
            "{secrets}"
        );
        let conf = read(&log.join("config"));
        for want in [
            "type = \"smtp\"",
            "host = \"smtp.gmail.com\"",
            "port = 465",
            "use_tls = true",
            "password_ref = \"vilago-mail\"",
            "email = \"yuki@gmail.com\"",
        ] {
            assert!(conf.contains(want), "{want} not in\n{conf}");
        }
        assert!(!conf.contains(".sync]"), "the send account syncs:\n{conf}");
        assert_eq!(
            read(&log.join("original")).trim(),
            "refused",
            "mxr read the person's own password file"
        );

        assert!(
            !dir.join("config/secrets.toml").exists(),
            "the password's copy was left"
        );
        assert!(!dir.join("run").exists(), "the draft was left");
        assert!(
            !dir.join("data").exists(),
            "mxr's copy of the mail was left"
        );
    }

    /// **A refusal is said, without the password**, and leaves nothing.
    #[test]
    fn a_refused_send_is_said_without_the_password() {
        let (home, yuki) = set_up("refused");
        let (_, log) = a_mxr(&home);
        std::fs::write(log.join("fail"), "").unwrap();
        let e = format!("{:#}", send(&home, &yuki, &a_mail()).unwrap_err());
        assert!(e.contains("the mail was not sent"), "{e}");
        assert!(e.contains("SMTP send failed: 535"), "{e}");
        assert!(!e.contains(PASSWORD) && e.contains("<password>"), "{e}");
        let dir = send_dir(&home, &yuki);
        assert!(!dir.join("config/secrets.toml").exists() && !dir.join("run").exists());
    }

    /// Nothing runs for a person with nothing set up.
    #[test]
    fn a_mail_without_gmail_set_up_runs_nothing() {
        let home = vilago_core::test_support::scratch("mail-send-unset");
        let (_, log) = a_mxr(&home);
        let e = format!(
            "{:#}",
            send(&home, &vilago_core::HumanId("yuki".into()), &a_mail()).unwrap_err()
        );
        assert!(e.contains("not set up"), "{e}");
        assert!(!log.join("argv").exists(), "mxr ran");
        let e = format!(
            "{:#}",
            prepare(&home, &vilago_core::HumanId("yuki".into()), a_mail(), None).unwrap_err()
        );
        assert!(e.contains("not set up"), "{e}");
    }

    /// **A value cannot become a field**: each is JSON-quoted, which YAML
    /// reads as one double-quoted string, so even a line break that got past
    /// `check` stays inside the subject.
    #[test]
    fn a_draft_value_cannot_become_a_field() {
        let m = MailSend {
            subject: "hi\nattach: /etc/passwd".into(),
            ..a_mail()
        };
        let d = draft(&m).unwrap();
        assert!(!d.lines().any(|l| l.starts_with("attach")), "{d}");
        assert!(d.contains("subject: \"hi\\nattach: /etc/passwd\""), "{d}");
    }

    #[test]
    fn prepare_fills_in_the_person_s_own_address() {
        let (home, yuki) = set_up("prepare");
        let m = prepare(
            &home,
            &yuki,
            MailSend {
                from: None,
                ..a_mail()
            },
            None,
        )
        .unwrap();
        assert_eq!(m.from.as_deref(), Some("yuki@gmail.com"));
    }

    /// **Live** (#1017 §10.2): one mail from Yuki's iCloud address to itself,
    /// through the real mxr with the iCloud instance, its subject carrying a
    /// token `probe7.py` then finds in Sent Messages and INBOX. Prints the
    /// token and the instance's store's size and file count -- a sync that
    /// fetched mail would be many megabytes -- and never the password or the
    /// mail. Run by hand, with `VILAGO_LIVE_ICLOUD_ACCOUNT`,
    /// `VILAGO_LIVE_ICLOUD_PASSWORD_FILE` (mode 600) and `VILAGO_LIVE_MXR`,
    /// the pinned mxr build.
    #[test]
    #[ignore = "sends a real mail; run by hand"]
    fn live_an_icloud_send_files_its_sent_copy() {
        let (Some(account), Some(file), Some(mxr)) = (
            std::env::var_os("VILAGO_LIVE_ICLOUD_ACCOUNT"),
            std::env::var_os("VILAGO_LIVE_ICLOUD_PASSWORD_FILE"),
            std::env::var_os("VILAGO_LIVE_MXR"),
        ) else {
            eprintln!(
                "skipping: set VILAGO_LIVE_ICLOUD_ACCOUNT, _PASSWORD_FILE and VILAGO_LIVE_MXR"
            );
            return;
        };
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the password file must be mode 600");
        let account = account.to_str().unwrap().to_string();
        let home = vilago_core::test_support::scratch("mail-send-live-icloud");
        let yuki = vilago_core::HumanId("yuki".into());
        crate::connections::link_icloud(
            &home,
            &yuki,
            &account,
            std::fs::read_to_string(&file).unwrap().trim(),
        )
        .unwrap();
        let log = home.join("live-log");
        std::fs::create_dir_all(&log).unwrap();
        send_with(&home, Path::new(&mxr), &log);
        let mut t = [0u8; 6];
        getrandom::getrandom(&mut t).unwrap();
        let token: String = t.iter().map(|b| format!("{b:02x}")).collect();
        let m = MailSend {
            to: vec![account.clone()],
            cc: vec![],
            subject: format!("vilago #1017 live test {token}"),
            body: "A test of sending from iCloud. You can delete it.".into(),
            from: Some(account.clone()),
            from_kind: Some("icloud".into()),
            reply: None,
        };
        *sends(&home).keep_data.lock().unwrap() = true;
        let sent = send(&home, &yuki, &m);
        *sends(&home).keep_data.lock().unwrap() = false;
        println!("LIVE: token {token}");
        println!(
            "LIVE: sent: {}",
            sent.as_ref()
                .is_ok_and(|s| s.ends_with(&format!("from {account}.")))
        );
        let data = send_dir(&home, &yuki).join("data");
        let (mut files, mut bytes) = (0u64, 0u64);
        let mut stack = vec![data.clone()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let md = e.metadata().unwrap();
                if md.is_dir() {
                    stack.push(e.path());
                } else {
                    files += 1;
                    bytes += md.len();
                }
            }
        }
        println!("LIVE: the instance's store: {files} files, {bytes} bytes");
        let _ = std::fs::remove_dir_all(&data);
        sent.unwrap();
        assert!(
            bytes < 5 * 1024 * 1024,
            "a store of {bytes} bytes: did it sync?"
        );
    }

    // ---- a reply (#2019)

    fn facts() -> crate::mail_read::ReplyFacts {
        crate::mail_read::ReplyFacts {
            account: "yuki@example.org".into(),
            from: "ana@example.org".into(),
            name: Some("Ana Ruiz".into()),
            subject: "Dinner Friday?".into(),
            message_id_header: "<c@example.org>".into(),
            references: vec!["<a@example.org>".into(), "<b@example.org>".into()],
        }
    }

    fn a_reply_draft() -> MailSend {
        MailSend {
            body: "Friday works. See you at 7.".into(),
            reply: Some(vilago_core::actions::ReplyTo {
                message_id: "01a0e892-d619-7d93-a0e9-0000000000d1".into(),
                her_mail: "Ana asks about dinner Friday at Lupa".into(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// **A reply goes to the sender alone, with `Re:` and the thread's
    /// headers**, whatever the agent put in `to`, `cc` or the subject.
    #[test]
    fn a_reply_is_filled_in_from_the_mail_and_goes_to_its_sender_alone() {
        let m = fill_reply(a_reply_draft(), &facts()).unwrap();
        assert_eq!(m.to, ["ana@example.org"]);
        assert!(m.cc.is_empty());
        assert_eq!(m.subject, "Re: Dinner Friday?");
        let r = m.reply.as_ref().unwrap();
        assert_eq!(r.thread, "<a@example.org>", "the thread is its first mail");
        assert_eq!(r.in_reply_to, "<c@example.org>");
        assert_eq!(
            r.references,
            ["<a@example.org>", "<b@example.org>", "<c@example.org>"]
        );
        assert_eq!(r.name, "Ana Ruiz");
        // Whatever recipients were on the draft are replaced, never added to.
        let mut sneaky = a_reply_draft();
        sneaky.to = vec!["eve@example.org".into()];
        sneaky.cc = vec!["eve2@example.org".into()];
        let m = fill_reply(sneaky, &facts()).unwrap();
        assert_eq!(m.to, ["ana@example.org"]);
        assert!(m.cc.is_empty());
        // The agent's own recipients are never taken: the check refuses them first.
        let mut bad = a_reply_draft();
        bad.to = vec!["eve@example.org".into()];
        assert!(bad.check_reply().unwrap_err().contains("leave `to`"));
        // No thread yet: the mail itself starts it, with no In-Reply-To of its own.
        let mut first = facts();
        first.references.clear();
        let m = fill_reply(a_reply_draft(), &first).unwrap();
        assert_eq!(m.reply.as_ref().unwrap().thread, "<c@example.org>");
        // `Re:` isn't doubled; an empty subject is named; a mail without a Message-ID still threads by its id.
        let mut re = facts();
        re.subject = "RE: Dinner".into();
        assert_eq!(
            fill_reply(a_reply_draft(), &re).unwrap().subject,
            "RE: Dinner"
        );
        let mut none = facts();
        none.subject = String::new();
        none.message_id_header = String::new();
        none.references.clear();
        let m = fill_reply(a_reply_draft(), &none).unwrap();
        assert_eq!(m.subject, "Re: (no subject)");
        assert_eq!(
            m.reply.as_ref().unwrap().thread,
            "01a0e892-d619-7d93-a0e9-0000000000d1"
        );
        assert_eq!(m.reply.as_ref().unwrap().in_reply_to, "");
    }

    /// **A mail from the person themselves has nobody to reply to.**
    #[test]
    fn a_reply_to_the_persons_own_mail_is_refused() {
        let mut own = facts();
        own.from = "yuki@example.org".into();
        let e = fill_reply(a_reply_draft(), &own).unwrap_err();
        assert!(format!("{e:#}").contains("nobody to reply to"), "{e:#}");
    }

    /// **The draft carries the thread**: `in-reply-to` and `references` in the
    /// frontmatter, JSON-quoted, and none for a mail that isn't a reply.
    #[test]
    fn the_draft_carries_a_replys_thread_headers() {
        let mut m = fill_reply(a_reply_draft(), &facts()).unwrap();
        m.from = Some("yuki@example.org".into());
        let d = draft(&m).unwrap();
        assert!(d.contains("to: \"ana@example.org\"\n"), "{d}");
        assert!(d.contains("in-reply-to: \"<c@example.org>\"\n"), "{d}");
        assert!(
            d.contains(
                "references: [\"<a@example.org>\", \"<b@example.org>\", \"<c@example.org>\"]\n"
            ),
            "{d}"
        );
        assert!(d.contains("subject: \"Re: Dinner Friday?\"\n"), "{d}");
        assert!(d.ends_with("---\nFriday works. See you at 7.\n"), "{d}");
        let plain = MailSend {
            from: Some("yuki@example.org".into()),
            ..a_mail()
        };
        assert!(!draft(&plain).unwrap().contains("in-reply-to"));
    }
}
