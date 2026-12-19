//! **The DevTools relay** (#1110 LLD §4.4): agent-browser's one way to its
//! Chrome. Chrome speaks DevTools on a pipe (`--remote-debugging-pipe`:
//! JSON messages ended by a NUL, read on its fd 3, written on its fd 4), so
//! it listens on no port at all. The relay listens on 127.0.0.1, on a port
//! the kernel picks, and serves one WebSocket at a time at
//! `/devtools/browser/<key>`, a 128-bit key that only the owning agent's
//! `DevToolsActivePort` holds. Every call passes [`crate::filter`]. Another
//! agent can dial the port, but without the key it gets a 404.
//!
//! **The hold** (`/vilago/hold/<hold>`) is the launcher's connection. While
//! it is open, Chrome is wanted. When it closes (agent-browser killed the
//! launcher), the relay ends, and so does its Chrome. A relay with no hold
//! within [`Options::hold_wait`] ends too.
//!
//! **An unused Chrome ends** (#1835): one whose client has sent nothing for
//! [`Options::idle`] ([`IDLE`]), with none of its calls waiting for Chrome's
//! answer and no call of the harness's under way, ends as a closed hold ends
//! it ([`Ended::Idle`]). A WebSocket ping isn't use: agent-browser sends one
//! every 30 seconds.
//!
//! **A robot check takes no input from the client** (#1836): from what
//! Chrome tells agent-browser of its targets and frames, the relay knows
//! which frames show a known check ([`filter::CHALLENGES`]), and refuses
//! clicks, keys and typing into them, saying why ([`Checks`]). For a check
//! the page can't go on without, the page around it is refused too.
//! Scrolling, screenshots and reads pass.
//!
//! **Nothing one connection does holds up another, or fills the harness**
//! (the review of PR 1): each connection says what it wants on a task of its
//! own, and what waits for a slow reader, the client or Chrome, is bounded
//! by [`Options::backlog`]. Past it the client is dropped; it can connect
//! again.

use crate::cookies::Cookie;
use crate::filter::HARNESS_IDS;
use crate::filter::{self, Verdict};
use anyhow::{bail, Context as _, Result};
use futures::{SinkExt as _, StreamExt as _};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::unix::pipe;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, Notify};
use tokio_tungstenite::tungstenite::{handshake::server, http, Message};

/// Why a relay ended. Each one ends its Chrome.
#[derive(Debug, PartialEq)]
pub enum Ended {
    /// The launcher's hold closed.
    HoldClosed,
    /// No hold came within [`Options::hold_wait`].
    NoHold,
    /// Chrome closed its pipe: it exited.
    ChromeClosed,
    /// Chrome sent one message bigger than agent-browser takes
    /// ([`MESSAGE_MAX`]).
    TooBig,
    /// [`Relay::stop`].
    Stopped,
    /// **Unused for [`Options::idle`]** (#1835): the client sent nothing,
    /// none of its calls waited for Chrome's answer, and no call of the
    /// harness's was under way.
    Idle,
}

/// **How long a Chrome may sit unused before it ends** (#1835; Yuki,
/// 2026-11-20, an idea from opencode browse on #1730). A work turn can run
/// for three hours, and a Chrome opened in its first minutes held its memory,
/// and any website login it took, until the turn ended.
pub const IDLE: Duration = Duration::from_secs(600);

/// **How often an idle clock held past its time looks again**: a call under
/// way holds it, and nothing says when that call is answered.
const IDLE_RECHECK: Duration = Duration::from_secs(1);

pub struct Options {
    pub hold_wait: Duration,
    /// **How long an unused Chrome lives** (#1835): [`IDLE`], but in tests.
    pub idle: Duration,
    /// The most, in bytes, that waits for a slow reader in either direction:
    /// Chrome's messages for the client, or the client's calls for Chrome.
    /// A client is dropped when a message finds this much already waiting,
    /// so one message of any size still passes an empty queue.
    pub backlog: usize,
    /// **How late each connection's first look at what it wants is**, zero
    /// but in tests (#1252): standing in for a busy host, which polled a
    /// routing task half a second late.
    pub first_look_after: Duration,
}

pub struct Relay {
    pub port: u16,
    pub key: String,
    pub hold: String,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    harness: Harness,
}

struct Paths {
    drive: String,
    hold: String,
}

/// The most of a request's first line read before it is routed.
const HEAD_MAX: usize = 1024;
/// How long a connection has to say what it wants.
const HEAD_WAIT: Duration = Duration::from_secs(5);
/// **The most connections the relay routes at once** (deploy's review of
/// #1131): each may wait [`HEAD_WAIT`] to say what it wants, on a task and a
/// descriptor of the harness's. Past this, the oldest is closed to make room
/// (the final review of PR 2a, I1), once it has had [`GRACE`] to say what it
/// wants.
pub const ROUTING_MAX: usize = 64;

/// **How long a connection is routed before it may be closed to make room**
/// (#1252). At [`ROUTING_MAX`] the oldest is closed only once it is this old;
/// until then the relay accepts nothing more, and newcomers wait in the
/// kernel's queue, first come, first served. A client that says what it wants
/// at once, as the launcher and agent-browser do, is routed long before.
///
/// Before, the oldest was closed at every accept. A refilling flood -- each
/// connection opened again the moment it is closed, silent or sending a byte
/// -- turns accepts as fast as the relay can, and a busy host polled a routing
/// task half a second late (#1249's gate, load 6), so the launcher's hold was
/// closed before its first line was read.
///
/// **What it promises, and what not** (deploy, reviewing #1252): a client the
/// relay has accepted is never closed to make room before it has had GRACE to
/// say what it wants, however fast connections come and whatever they send. A
/// newcomer is promised no slot within any time: a flood with more connects
/// pending than the listen backlog holds overflows it, and the kernel then
/// makes new connects wait on SYN retries (1 s, 3 s, ...). Anything on the
/// machine can slow a local port so.
pub const GRACE: Duration = Duration::from_secs(1);

/// **How long the relay stops accepting after running out** (deploy's
/// reviews of #1131 and #1146): out of descriptors or memory, an accept
/// fails at once, again and again. Only accepting stops; holds, drives and
/// a stop go on.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

/// Whether a failed accept ran out of something, and so is worth a pause.
fn worth_a_pause(e: &std::io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::EMFILE | libc::ENFILE | libc::ENOBUFS | libc::ENOMEM)
    )
}
/// **The most of one message from Chrome the relay holds** (deploy's review
/// of PR 1): agent-browser's WebSocket takes no more (tungstenite's
/// default). A bigger one ends the relay, and so its Chrome, rather than the
/// harness holding gigabytes of it.
pub const MESSAGE_MAX: usize = 64 << 20;

/// How long the harness waits for one of its own calls.
pub const HARNESS_WAIT: Duration = Duration::from_secs(10);

/// **What this Chrome may still do** (#1110 PR 2b, gate 2).
#[derive(Default)]
struct Policy {
    /// What it was started with, or took, that changes where its traffic
    /// goes or which certificates it trusts: it can't take a login.
    moved: Option<String>,
    /// It holds a website login: it refuses whatever would move its traffic.
    holds: bool,
}

/// Why a Chrome that moved its traffic takes no website login (gate 2).
fn moved_refusal(what: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "this browser was started with {what}, or was given it, so it can't take a website \
         login; close it (agent-browser close), then open the site again without it"
    )
}

/// **The harness's own page sessions** (agent-driven logins, LLD
/// 2026-10-24): what it attached to, and what it holds. No message of
/// theirs reaches the client.
#[derive(Default)]
struct Sessions {
    /// Targets the harness is attaching to now: Chrome tells of the attach
    /// (`Target.attachedToTarget`) before it answers it.
    attaching: HashSet<String>,
    /// **Attach events held back** while the harness attaches to their
    /// target (#1239's review, F1), by target: its session's and the
    /// message. The attach's answer names the harness's; any other is a
    /// client's own attach at that moment, and goes to it.
    waiting: HashMap<String, Vec<(String, String)>>,
    /// The sessions it holds, until Chrome says they're detached.
    held: HashSet<String>,
}

/// **The attach events a harness attach's answer releases** (#1239's
/// review, F1): its own session, named by the answer, is held, and every
/// other event held back for that target -- a client's attach at the same
/// moment -- goes to the client as it came. And the target is no longer
/// being attached to, in the relay's own order (#1241's review): a client's
/// attach told after this answer, in the same read, is the client's, not
/// held back and dropped when `Harness::attach` wakes.
///
/// **Rare, and known** (#1241's review): the agent is inside its own
/// `site_login` call while the harness attaches, so a client attaching to
/// the same page then is unusual. When it does, client first, it gets its
/// attach's answer before its held-back event. A client that looks the
/// session up on the answer (Puppeteer's `createSession`, Playwright's
/// `newCDPSession`) is affected: its lookup finds no session yet. One that
/// creates sessions from the event isn't. And a harness attach that fails or
/// times out drops what was held back with it.
fn released(sessions: &Mutex<Sessions>, answer: &Value) -> Vec<String> {
    let Some(mine) = answer["result"]["sessionId"].as_str() else {
        return Vec::new();
    };
    let mut s = sessions.lock().unwrap_or_else(|e| e.into_inner());
    let Some(target) = s
        .waiting
        .iter()
        .find(|(_, held)| held.iter().any(|(id, _)| id == mine))
        .map(|(t, _)| t.clone())
    else {
        return Vec::new();
    };
    s.attaching.remove(&target);
    s.held.insert(mine.to_string());
    s.waiting
        .remove(&target)
        .unwrap_or_default()
        .into_iter()
        .filter(|(id, _)| id != mine)
        .map(|(_, msg)| msg)
        .collect()
}

/// **Why a client's call into `session` is refused**, if it is: the session
/// is one of the harness's own. Its id never reaches a client, and this holds
/// if one were guessed (#1239's review, F4).
fn harness_session(sessions: &Mutex<Sessions>, session: Option<&str>) -> Option<String> {
    let s = sessions.lock().unwrap_or_else(|e| e.into_inner());
    session
        .filter(|id| s.held.contains(*id))
        .map(|_| "that session is the harness's own".to_string())
}

/// **Whether a message from Chrome is about a session of the harness's
/// own**, and so never the client's: one in it, the event of its attach, or
/// that of its detach. Both events are noted here.
fn harness_own(sessions: &Mutex<Sessions>, v: &Value) -> bool {
    let mut s = sessions.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(id) = v.get("sessionId").and_then(Value::as_str) {
        if s.held.contains(id) {
            return true;
        }
    }
    let p = &v["params"];
    match v.get("method").and_then(Value::as_str) {
        Some("Target.attachedToTarget") => {
            let target = p["targetInfo"]["targetId"].as_str().unwrap_or_default();
            match p["sessionId"].as_str() {
                // Told after the answer: already the harness's.
                Some(id) if s.held.contains(id) => true,
                // Held back till the attach's answer says whose it is
                // ([`released`]).
                Some(id) if s.attaching.contains(target) => {
                    s.waiting
                        .entry(target.to_string())
                        .or_default()
                        .push((id.to_string(), v.to_string()));
                    true
                }
                _ => false,
            }
        }
        Some("Target.detachedFromTarget") => {
            p["sessionId"].as_str().is_some_and(|id| s.held.remove(id))
        }
        _ => false,
    }
}

/// **The robot checks showing in this Chrome** (#1836), from what Chrome
/// tells agent-browser. agent-browser attaches to every cross-site frame of
/// each page it drives, in that page's session (`Target.setAutoAttach`,
/// flatten), and clicks into such a frame in the frame's own session
/// (agent-browser 0.43.0, read). A cross-site frame's target id is its
/// frame's.
#[derive(Default)]
struct Checks {
    /// Each session Chrome told of, and the target it's on.
    targets: HashMap<String, String>,
    /// Each cross-site frame's target, and the target of the document it's
    /// in, when Chrome said.
    within: HashMap<String, Option<String>>,
    /// Each frame showing a robot check, by its id, with the target of the
    /// document it's in.
    showing: HashMap<String, (Option<String>, &'static filter::Challenge)>,
}

impl Checks {
    /// **What Chrome said**, noted: a frame attached, navigated, detached or
    /// destroyed.
    fn saw(&mut self, v: &Value) {
        let p = &v["params"];
        let session = v.get("sessionId").and_then(Value::as_str);
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        match v.get("method").and_then(Value::as_str) {
            Some("Target.attachedToTarget") => {
                let info = &p["targetInfo"];
                let (Some(s), Some(t)) = (p["sessionId"].as_str(), info["targetId"].as_str())
                else {
                    return;
                };
                self.targets.insert(s.to_string(), t.to_string());
                if info["type"] == "iframe" {
                    let within = session.and_then(|s| self.targets.get(s)).cloned();
                    self.within.insert(t.to_string(), within);
                    self.at(t, &text(&info["url"]));
                }
            }
            Some("Target.targetInfoChanged") => {
                let info = &p["targetInfo"];
                let t = text(&info["targetId"]);
                if self.within.contains_key(&t) {
                    self.at(&t, &text(&info["url"]));
                }
            }
            // **Its target goes with its last session** (j2's review of
            // #1839): a page can have more than one, and the harness opens
            // its own on each page it fills or reads, then detaches it.
            Some("Target.detachedFromTarget") => {
                if let Some(t) = p["sessionId"].as_str().and_then(|s| self.targets.remove(s)) {
                    if !self.targets.values().any(|x| *x == t) {
                        self.gone(&t);
                    }
                }
            }
            Some("Target.targetDestroyed") => {
                let t = text(&p["targetId"]);
                self.targets.retain(|_, x| *x != t);
                self.gone(&t);
            }
            // A frame's address, with its fragment, which Chrome gives apart.
            Some("Page.frameNavigated") => {
                let Some(t) = session.and_then(|s| self.targets.get(s)).cloned() else {
                    return;
                };
                let f = &p["frame"];
                let id = text(&f["id"]);
                let address = text(&f["url"]) + &text(&f["urlFragment"]);
                if id == t {
                    // The target's own document.
                    self.at(&t, &address);
                } else {
                    // A frame in its process, in its document or below.
                    self.mark(&id, Some(t), &address);
                }
            }
            // Gone, unless it only moved to a process of its own, as its
            // target's attach will tell.
            Some("Page.frameDetached") if p["reason"] != "swap" => {
                self.showing.remove(&text(&p["frameId"]));
            }
            _ => {}
        }
    }

    /// Target `t`'s own document is at `address` now.
    fn at(&mut self, t: &str, address: &str) {
        let within = self.within.get(t).cloned().flatten();
        self.mark(t, within, address);
    }

    fn mark(&mut self, frame: &str, within: Option<String>, address: &str) {
        match filter::challenge(address) {
            Some(c) => {
                self.showing.insert(frame.to_string(), (within, c));
            }
            None => {
                self.showing.remove(frame);
            }
        }
    }

    /// Target `t` went, and with it what showed in it.
    fn gone(&mut self, t: &str) {
        self.within.remove(t);
        self.showing.remove(t);
        self.showing
            .retain(|_, (within, _)| within.as_deref() != Some(t));
    }

    /// **Why a client's call is refused, if it is**: input into a frame
    /// showing a robot check, or into the page around one it can't go on
    /// without.
    fn refuses(
        &self,
        method: &str,
        params: Option<&Value>,
        session: Option<&str>,
    ) -> Option<String> {
        if !filter::is_input(method, params) {
            return None;
        }
        let t = self.targets.get(session?)?;
        if let Some((_, c)) = self.showing.get(t) {
            return Some(filter::robot_check_refusal(c, false));
        }
        self.showing
            .values()
            .find(|(within, c)| c.whole_page && within.as_deref() == Some(t.as_str()))
            .map(|(_, c)| filter::robot_check_refusal(c, true))
    }
}

/// **The harness's way into a relay's Chrome** (#1110 PR 2b):
/// - calls of its own, with ids no client may use
///   ([`filter::HARNESS_IDS`]), whose answers come back here before any
///   scrub, and never reach the client;
/// - page sessions of its own ([`Harness::attach`]), whose messages never
///   reach the client either;
/// - gate 2: a Chrome holding a website login refuses what would move its
///   traffic, and one that moved it can't take a login.
#[derive(Clone)]
pub struct Harness {
    to_chrome: mpsc::UnboundedSender<String>,
    to_chrome_waiting: Arc<AtomicUsize>,
    answers: Arc<Mutex<HashMap<i64, std::sync::mpsc::Sender<Value>>>>,
    next: Arc<AtomicI64>,
    policy: Arc<Mutex<Policy>>,
    sessions: Arc<Mutex<Sessions>>,
    hidden: Arc<Mutex<Hidden>>,
    clock: Arc<Clock>,
    checks: Arc<Mutex<Checks>>,
    /// **The gate a press that would pay goes to** (#2040), once the harness
    /// has set one: with none, nothing is looked at.
    pay: Arc<Mutex<Option<Arc<dyn crate::pay::PayGate>>>>,
}

/// **What the idle clock reads** (#1835).
struct Clock {
    /// When the client last used this Chrome: its last call, or the answer
    /// to one it waited for. Before either, when the relay started.
    last: Mutex<std::time::Instant>,
    /// The client's calls that Chrome hasn't answered yet, by id. While one
    /// waits, the Chrome is in use.
    waiting: Mutex<HashSet<i64>>,
    /// The harness's own calls under way ([`Harness::call_in`]): logins,
    /// fills, keeps. They aren't use, but one under way holds the clock.
    harness: AtomicUsize,
}

impl Clock {
    fn new() -> Clock {
        Clock {
            last: Mutex::new(std::time::Instant::now()),
            waiting: Mutex::default(),
            harness: AtomicUsize::new(0),
        }
    }

    /// A message from the client: it's using this Chrome.
    fn used(&self) {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = std::time::Instant::now();
    }

    /// The client's call `id` went to Chrome, and waits for its answer.
    fn waits(&self, id: i64) {
        self.waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id);
    }

    /// Chrome answered `id`: a client's call it waited for is use, as the
    /// call was.
    fn answered(&self, id: i64) {
        let was = self
            .waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        if was {
            self.used();
        }
    }

    /// The client went: nothing of its waits now.
    fn gone(&self) {
        self.waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// **`None` once this Chrome has been unused for `idle`**, with nothing
    /// under way; otherwise how long till the clock should be looked at
    /// again.
    fn look(&self, idle: Duration) -> Option<Duration> {
        let unused = self
            .last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed();
        if unused < idle {
            return Some(idle - unused);
        }
        let waiting = !self
            .waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty();
        if waiting || self.harness.load(Ordering::SeqCst) > 0 {
            return Some(IDLE_RECHECK.min(idle));
        }
        None
    }
}

/// **A call of the harness's under way**, counted on the idle clock from
/// its start till it returns, however it returns.
struct UnderWay<'a>(&'a Clock);

impl<'a> UnderWay<'a> {
    fn new(c: &'a Clock) -> UnderWay<'a> {
        c.harness.fetch_add(1, Ordering::SeqCst);
        UnderWay(c)
    }
}

impl Drop for UnderWay<'_> {
    fn drop(&mut self) {
        self.0.harness.fetch_sub(1, Ordering::SeqCst);
    }
}

/// **What the relay hides from the client** (deploy's review of #1239, H1):
/// a password the harness filled, as written and as a JSON string holds it,
/// from just before the fill till this Chrome closes.
#[derive(Default)]
struct Hidden(Vec<zeroize::Zeroizing<String>>);

/// What a hidden password reads as, to the client.
pub const HIDDEN: &str = "[the login's password, hidden]";

/// **`out` with every hidden password masked**, only inside its strings,
/// keys and values both (deploy's review of #1239, follow-up): a password
/// that reads as JSON's own structure (`","`, `":`) or a common key
/// (`value`) mustn't corrupt a message, which would break agent-browser
/// for the rest of the turn. A message that holds no hidden password, in
/// any form, passes as it was, unparsed. One that can't be parsed -- Chrome
/// sends JSON, so never -- is masked as text, as it was before.
fn masked(hidden: &Mutex<Hidden>, out: String) -> String {
    let h = hidden.lock().unwrap_or_else(|e| e.into_inner());
    let secrets: Vec<&str> =
        h.0.iter()
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .collect();
    let escaped = |s: &str| {
        let quoted = serde_json::to_string(s).unwrap_or_default();
        quoted[1..quoted.len().saturating_sub(1).max(1)].to_string()
    };
    if !secrets
        .iter()
        .any(|s| out.contains(s) || out.contains(&escaped(s)))
    {
        return out;
    }
    let Ok(mut v) = serde_json::from_str::<Value>(&out) else {
        let mut out = out;
        for s in &secrets {
            for form in [escaped(s), s.to_string()] {
                out = out.replace(&form, HIDDEN);
            }
        }
        return out;
    };
    mask_strings(&mut v, &secrets);
    v.to_string()
}

/// Every string in `v`, keys and values, with each of `secrets` masked.
fn mask_strings(v: &mut Value, secrets: &[&str]) {
    let mask = |s: &str| {
        secrets
            .iter()
            .fold(s.to_string(), |s, secret| s.replace(secret, HIDDEN))
    };
    match v {
        Value::String(s) => {
            if secrets.iter().any(|secret| s.contains(secret)) {
                *s = mask(s);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|v| mask_strings(v, secrets)),
        Value::Object(m) => {
            let old = std::mem::take(m);
            for (k, mut v) in old {
                mask_strings(&mut v, secrets);
                m.insert(mask(&k), v);
            }
        }
        _ => {}
    }
}

impl Harness {
    /// **One call to Chrome**, answered within `within`, or why not. The
    /// error names the method, never the call's parameters.
    pub fn call(&self, method: &str, params: Value, within: Duration) -> Result<Value> {
        self.call_in(None, method, params, within)
    }

    /// [`Harness::call`], in one of the harness's own page sessions
    /// ([`Harness::attach`]), or the browser's when `None`.
    pub fn call_in(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
        within: Duration,
    ) -> Result<Value> {
        // Not use, but the clock waits for it (#1835).
        let _under_way = UnderWay::new(&self.clock);
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = std::sync::mpsc::channel();
        self.answers().insert(id, tx);
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let msg = msg.to_string();
        let n = msg.len();
        self.to_chrome_waiting.fetch_add(n, Ordering::SeqCst);
        if self.to_chrome.send(msg).is_err() {
            self.to_chrome_waiting.fetch_sub(n, Ordering::SeqCst);
            self.answers().remove(&id);
            bail!("this browser has closed");
        }
        let got = rx.recv_timeout(within);
        self.answers().remove(&id);
        let v = match got {
            Ok(v) => v,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                bail!(
                    "the browser didn't answer {method} within {} s",
                    within.as_secs()
                )
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                bail!("this browser has closed")
            }
        };
        if let Some(e) = v.get("error") {
            bail!(
                "the browser refused {method}: {}",
                e.get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("no reason given")
            );
        }
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    }

    /// **A page session of the harness's own on `target`** (agent-driven
    /// logins, LLD 2026-10-24): no message of it reaches the client, its
    /// attach's and detach's events included. [`Harness::detach`] it after.
    pub fn attach(&self, target: &str) -> Result<String> {
        self.sessions().attaching.insert(target.to_string());
        let r = self.call(
            "Target.attachToTarget",
            json!({"targetId": target, "flatten": true}),
            HARNESS_WAIT,
        );
        let mut s = self.sessions();
        s.attaching.remove(target);
        // Its answer released what the relay held back ([`released`]); an
        // attach that failed holds nothing back.
        s.waiting.remove(target);
        let id = r?
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| anyhow::anyhow!("the browser didn't attach to the page"))?;
        // Should Chrome tell of the attach after it answers it.
        s.held.insert(id.clone());
        Ok(id)
    }

    /// **The session `id` detached**, its event kept from the client. **One
    /// whose detach times out stays held** (#1239's review, F2): it may still
    /// be attached, and what it says mustn't reach the client. That lasts
    /// till this Chrome closes, with the relay.
    pub fn detach(&self, id: &str) {
        let _ = self.call(
            "Target.detachFromTarget",
            json!({"sessionId": id}),
            HARNESS_WAIT,
        );
    }

    /// **Hide `secret` from the client** (deploy's review of #1239, H1): from
    /// now till this Chrome closes, the relay masks it in every message
    /// Chrome sends agent-browser. Called before the password goes in, so no
    /// message after it shows it.
    pub fn hide(&self, secret: &str) {
        let mut h = self.hidden.lock().unwrap_or_else(|e| e.into_inner());
        if !h.0.iter().any(|s| s.as_str() == secret) {
            h.0.push(zeroize::Zeroizing::new(secret.to_string()));
        }
    }

    /// **Hold a press that would pay for `gate`'s answer** (#2040): from now
    /// on, a mouse press, an Enter or Space, or a script's click that the page
    /// shows to be paying is put to it ([`crate::pay`]).
    pub fn set_pay_gate(&self, gate: Arc<dyn crate::pay::PayGate>) {
        *self.pay.lock().unwrap_or_else(|e| e.into_inner()) = Some(gate);
    }

    fn pay_gate(&self) -> Option<Arc<dyn crate::pay::PayGate>> {
        self.pay.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// **A client's call, past the pay gate** (#2040): `Ok` to pass it on,
    /// `Err` the refusal to give back in its place. The page is asked and
    /// the gate put to on a thread of their own, so the relay goes on
    /// answering Chrome meanwhile.
    async fn past_the_pay_gate(&self, passed: String) -> std::result::Result<String, String> {
        let Some(gate) = self.pay_gate() else {
            return Ok(passed);
        };
        let Ok(v) = serde_json::from_str::<Value>(&passed) else {
            return Ok(passed);
        };
        let Some(how) = crate::pay::candidate(
            v.get("method").and_then(Value::as_str).unwrap_or_default(),
            v.get("params"),
        ) else {
            return Ok(passed);
        };
        let Some(session) = v
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            return Ok(passed);
        };
        let (h, s) = (self.clone(), session.clone());
        let held =
            tokio::task::spawn_blocking(move || crate::pay::check(&h, gate.as_ref(), &s, how))
                .await
                .ok()
                .flatten();
        match held {
            None => Ok(passed),
            Some(said) => Err(json!({
                "id": v.get("id").cloned().unwrap_or(Value::Null),
                "sessionId": session,
                "error": {"code": -32000, "message": said},
            })
            .to_string()),
        }
    }

    /// Whether `id` is a page session of the harness's own: a client may
    /// not call into it.
    pub fn holds(&self, id: &str) -> bool {
        self.sessions().held.contains(id)
    }

    /// **Why a client's call is refused as input into a robot check**, if it
    /// is ([`Checks`], #1836).
    fn robot_check(
        &self,
        method: &str,
        params: Option<&Value>,
        session: Option<&str>,
    ) -> Option<String> {
        self.checks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .refuses(method, params, session)
    }

    /// Why a client's call into `session` is refused, if it is
    /// ([`harness_session`]).
    fn refuses_into(&self, session: Option<&str>) -> Option<String> {
        harness_session(&self.sessions, session)
    }

    /// **This Chrome was started with `what`** (gate 2): it can't take a
    /// login.
    pub fn moved(&self, what: &str) {
        let mut p = self.policy();
        if p.moved.is_none() {
            p.moved = Some(what.to_string());
        }
    }

    /// Whether it holds a website login.
    pub fn holds_session(&self) -> bool {
        self.policy().holds
    }

    /// **Take a website login, or why not** (gate 2): refused if anything
    /// moved its traffic. From here on, it refuses whatever would.
    pub fn take_session(&self) -> Result<()> {
        let mut p = self.policy();
        if let Some(what) = &p.moved {
            return Err(moved_refusal(what));
        }
        p.holds = true;
        Ok(())
    }

    /// **Whether it could take a website login now** (gate 2), without
    /// taking one: `site_login` asks before a login it couldn't use.
    pub fn could_take_session(&self) -> Result<()> {
        match &self.policy().moved {
            Some(what) => Err(moved_refusal(what)),
            None => Ok(()),
        }
    }

    /// **`cookies` into every browser context this Chrome has now**: the
    /// default one, and each one `Target.getBrowserContexts` names. Only
    /// into a Chrome that took the login ([`Harness::take_session`]).
    pub fn put_cookies(&self, cookies: &[Cookie]) -> Result<()> {
        if !self.holds_session() {
            bail!("this browser hasn't taken a website login");
        }
        let r = self.call("Target.getBrowserContexts", json!({}), HARNESS_WAIT)?;
        let cookies = Value::Array(cookies.iter().map(Cookie::param).collect());
        // Chrome's own words could quote a value (the final review of 2b-1,
        // M2), so the error is the harness's.
        let put = |params: Value| {
            self.call("Storage.setCookies", params, HARNESS_WAIT)
                .map_err(|_| anyhow::anyhow!("the browser didn't take the login's cookies"))
        };
        put(json!({ "cookies": cookies }))?;
        for c in r
            .get("browserContextIds")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            put(json!({ "cookies": cookies, "browserContextId": c }))?;
        }
        Ok(())
    }

    /// **Why this Chrome refuses a client's call that passed the filter**: one
    /// that moves its traffic, while it holds a login. Before a login such a
    /// call passes, and marks it.
    fn admit(&self, method: &str, params: Option<&Value>) -> Option<String> {
        let what = filter::moves_traffic(method, params)?;
        let mut p = self.policy();
        if p.holds {
            return Some(format!(
                "{what} isn't passed to a browser holding a website login"
            ));
        }
        if p.moved.is_none() {
            p.moved = Some(what);
        }
        None
    }

    fn policy(&self) -> MutexGuard<'_, Policy> {
        self.policy.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn answers(&self) -> MutexGuard<'_, HashMap<i64, std::sync::mpsc::Sender<Value>>> {
        self.answers.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sessions(&self) -> MutexGuard<'_, Sessions> {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// `a == b`, taking as long whatever the first difference is: the paths
/// carry the keys.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// **Where each running relay listens, by its two paths** (Ponto step 16b):
/// a command in a network namespace of its own reaches its Chrome through
/// the harness, which finds the relay by the path asked for ([`port_for`]).
/// A relay's paths go when it ends.
static LISTENING: Mutex<Vec<Listening>> = Mutex::new(Vec::new());

/// One of a running relay's paths, its port, and whose it is
/// ([`Relay::owned_by`]).
struct Listening {
    path: String,
    port: u16,
    owner: Option<String>,
}

fn listening() -> MutexGuard<'static, Vec<Listening>> {
    LISTENING.lock().unwrap_or_else(|e| e.into_inner())
}

/// **The port of `owner`'s running relay that serves `path`**: its
/// `/devtools/browser/<key>` or its `/vilago/hold/<hold>`, compared whole
/// and in constant time, as the relay compares them. **Only `owner`'s**
/// (j2's N2 on #1423): another agent's relay isn't found by its path, even
/// with its key. `None` for any other.
pub fn port_for(path: &[u8], owner: &str) -> Option<u16> {
    listening()
        .iter()
        .find(|l| l.owner.as_deref() == Some(owner) && same(l.path.as_bytes(), path))
        .map(|l| l.port)
}

impl Relay {
    /// Listen, and serve on a thread of its own with its own runtime, so the
    /// relay depends on nothing of the harness's but this call. `ended` is
    /// called once, on that thread, when the relay ends.
    pub fn start(
        to_chrome: OwnedFd,
        from_chrome: OwnedFd,
        opts: Options,
        ended: Box<dyn FnOnce(Ended) + Send>,
    ) -> Result<Relay> {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).context("bind the relay")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let key = crate::random_hex(16)?;
        let hold = crate::random_hex(16)?;
        let paths = Paths {
            drive: format!("/devtools/browser/{key}"),
            hold: format!("/vilago/hold/{hold}"),
        };
        // By their paths, never their port: a relay that ends frees its port
        // for the next before it forgets.
        let mine = [paths.drive.clone(), paths.hold.clone()];
        listening().extend(mine.iter().map(|p| Listening {
            path: p.clone(),
            port,
            owner: None,
        }));
        let forget = move |mine: &[String]| listening().retain(|l| !mine.contains(&l.path));
        let theirs = mine.clone();
        // Calls for Chrome, the client's and the harness's, in one queue.
        let (queue_tx, queue_rx) = mpsc::unbounded_channel::<String>();
        let harness = Harness {
            to_chrome: queue_tx,
            to_chrome_waiting: Arc::default(),
            answers: Arc::default(),
            next: Arc::new(AtomicI64::new(HARNESS_IDS)),
            policy: Arc::default(),
            sessions: Arc::default(),
            hidden: Arc::default(),
            clock: Arc::new(Clock::new()),
            checks: Arc::default(),
            pay: Arc::default(),
        };
        let h = harness.clone();
        let (stop_tx, stop_rx) = oneshot::channel();
        let thread = std::thread::Builder::new()
            .name("chrome-relay".into())
            .spawn(move || {
                let why = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt.block_on(serve(
                        listener,
                        to_chrome,
                        from_chrome,
                        queue_rx,
                        h.clone(),
                        paths,
                        opts,
                        stop_rx,
                    )),
                    Err(e) => {
                        eprintln!("vilago: a Chrome relay could not start: {e}");
                        Ended::Stopped
                    }
                };
                // Nothing will answer now: the harness's waits end at once.
                h.answers().clear();
                forget(&theirs);
                ended(why);
            });
        let thread = match thread {
            Ok(t) => t,
            Err(e) => {
                forget(&mine);
                return Err(e).context("start the relay's thread");
            }
        };
        Ok(Relay {
            port,
            key,
            hold,
            stop: Some(stop_tx),
            thread: Some(thread),
            harness,
        })
    }

    /// **Whose relay this is** (j2's N2 on #1423): the agent instance whose
    /// wall finds it by its paths ([`port_for`]). One owned by nobody is
    /// found by no wall.
    pub fn owned_by(&self, owner: &str) {
        let mine = [self.path(), format!("/vilago/hold/{}", self.hold)];
        for l in listening().iter_mut().filter(|l| mine.contains(&l.path)) {
            l.owner = Some(owner.to_string());
        }
    }

    /// Where agent-browser dials: the path with the key.
    pub fn path(&self) -> String {
        format!("/devtools/browser/{}", self.key)
    }

    /// The harness's way into this relay's Chrome.
    pub fn harness(&self) -> Harness {
        self.harness.clone()
    }

    /// End it, and wait for its thread, unless this is that thread.
    pub fn stop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        if let Some(t) = self.thread.take() {
            if t.thread().id() != std::thread::current().id() {
                let _ = t.join();
            }
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop();
    }
}

enum Route {
    Drive,
    Hold,
    Nothing,
}

/// **The connected client**: where Chrome's messages go, how many bytes of
/// them wait, and the word that drops it.
struct Client {
    tx: mpsc::UnboundedSender<String>,
    waiting: Arc<AtomicUsize>,
    drop_it: Arc<Notify>,
}

/// `out` for the client, unless [`Options::backlog`] already waits for it:
/// then the client is told to go.
fn give(c: &Client, out: String, backlog: usize) {
    if c.waiting.load(Ordering::SeqCst) >= backlog {
        c.drop_it.notify_one();
    } else {
        c.waiting.fetch_add(out.len(), Ordering::SeqCst);
        let _ = c.tx.send(out);
    }
}

#[allow(clippy::too_many_arguments)]
async fn serve(
    listener: std::net::TcpListener,
    to_chrome: OwnedFd,
    from_chrome: OwnedFd,
    mut queue: mpsc::UnboundedReceiver<String>,
    harness: Harness,
    paths: Paths,
    opts: Options,
    mut stop: oneshot::Receiver<()>,
) -> Ended {
    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
        return Ended::Stopped;
    };
    let (Ok(mut writer), Ok(mut reader)) = (
        pipe::Sender::from_owned_fd(to_chrome),
        pipe::Receiver::from_owned_fd(from_chrome),
    ) else {
        return Ended::ChromeClosed;
    };
    let client: Arc<Mutex<Option<Client>>> = Arc::default();
    let busy = Arc::new(AtomicBool::new(false));
    let backlog = opts.backlog;
    // Chrome's messages, scrubbed, to whoever is connected.
    let c = Arc::clone(&client);
    let answers = Arc::clone(&harness.answers);
    let sessions = Arc::clone(&harness.sessions);
    let hidden = Arc::clone(&harness.hidden);
    let clock = Arc::clone(&harness.clock);
    let checks = Arc::clone(&harness.checks);
    let mut from_chrome = tokio::spawn(async move {
        let mut buf = Vec::new();
        let mut chunk = vec![0u8; 1 << 16];
        // How much of `buf` is known to hold no NUL: each byte is looked at
        // once, however a message comes in.
        let mut seen = 0;
        loop {
            match reader.read(&mut chunk).await {
                Ok(0) | Err(_) => return Ended::ChromeClosed,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
            while let Some(i) = buf[seen..].iter().position(|&b| b == 0).map(|i| i + seen) {
                seen = 0;
                let msg: Vec<u8> = buf.drain(..=i).collect();
                let Ok(text) = std::str::from_utf8(&msg[..i]) else {
                    continue;
                };
                let Ok(v) = serde_json::from_str::<Value>(text) else {
                    continue;
                };
                // The harness's answers go to it, whole, and never to the client.
                if let Some(id) = v
                    .get("id")
                    .and_then(Value::as_i64)
                    .filter(|i| *i >= HARNESS_IDS)
                {
                    // An attach's answer releases a client's attach event
                    // held back with its own (#1239's review, F1).
                    let theirs = released(&sessions, &v);
                    if let Some(tx) = answers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id)
                    {
                        let _ = tx.send(v);
                    }
                    if !theirs.is_empty() {
                        if let Some(cl) = c.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                            // By the one path every message to the client takes:
                            // scrubbed, then masked (#1241's review).
                            for msg in theirs {
                                let out = filter::from_chrome(&msg).unwrap_or_default();
                                give(cl, masked(&hidden, out), backlog);
                            }
                        }
                    }
                    continue;
                }
                // The answer to a client's call it waited for (#1835).
                if let Some(id) = v.get("id").and_then(Value::as_i64) {
                    clock.answered(id);
                }
                // What it says of frames, for the robot checks (#1836).
                checks.lock().unwrap_or_else(|e| e.into_inner()).saw(&v);
                // Nor does anything of the harness's own page sessions.
                if harness_own(&sessions, &v) {
                    continue;
                }
                // A filled password reaches no client (deploy's review of
                // #1239, H1): a page's value read back, a console line.
                let out = masked(&hidden, filter::scrubbed(v));
                if let Some(cl) = c.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                    give(cl, out, backlog);
                }
            }
            seen = buf.len();
            if seen > MESSAGE_MAX {
                return Ended::TooBig;
            }
        }
    });
    // Calls that passed, to Chrome, in order; `to_chrome_waiting` bytes of
    // them not yet taken by Chrome.
    let w = Arc::clone(&harness.to_chrome_waiting);
    tokio::spawn(async move {
        while let Some(m) = queue.recv().await {
            let n = m.len();
            let mut b = m.into_bytes();
            b.push(0);
            let written = writer.write_all(&b).await;
            w.fetch_sub(n, Ordering::SeqCst);
            if written.is_err() {
                return;
            }
        }
    });
    let to_chrome = ToChrome {
        tx: harness.to_chrome.clone(),
        waiting: Arc::clone(&harness.to_chrome_waiting),
        backlog,
    };
    let paths = Arc::new(paths);
    let (routed_tx, mut routed_rx) = mpsc::unbounded_channel::<(Route, TcpStream)>();
    let (hold_tx, mut hold_rx) = mpsc::unbounded_channel::<()>();
    // Connections being routed, oldest first, with when each was accepted.
    let mut routing: std::collections::VecDeque<(tokio::time::Instant, tokio::task::AbortHandle)> =
        std::collections::VecDeque::new();
    let first_look_after = opts.first_look_after;
    // When the oldest routing connection is past GRACE: armed while the relay
    // is full and none is (#1252).
    let room_at = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(room_at);
    let no_hold = tokio::time::sleep(opts.hold_wait);
    tokio::pin!(no_hold);
    let mut held = false;
    let accept_pause = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(accept_pause);
    let mut paused = false;
    // **The idle clock** (#1835): looked at when it could have run out.
    let idle = opts.idle;
    let clock = Arc::clone(&harness.clock);
    let idle_look = tokio::time::sleep(idle);
    tokio::pin!(idle_look);
    loop {
        // **Room for one more** (#1252): under the cap, or the oldest past
        // GRACE, which the next accept closes. Otherwise nothing is accepted
        // until it is, or until a routing connection is routed.
        routing.retain(|(_, h)| !h.is_finished());
        let room = routing.len() < ROUTING_MAX
            || routing.front().is_some_and(|(at, _)| at.elapsed() >= GRACE);
        if !room {
            if let Some((at, _)) = routing.front() {
                room_at.as_mut().reset(*at + GRACE);
            }
        }
        tokio::select! {
            _ = &mut stop => return Ended::Stopped,
            why = &mut from_chrome => return why.unwrap_or(Ended::ChromeClosed),
            _ = hold_rx.recv() => return Ended::HoldClosed,
            _ = &mut no_hold, if !held => return Ended::NoHold,
            _ = &mut idle_look => match clock.look(idle) {
                None => return Ended::Idle,
                Some(next) => idle_look.as_mut().reset(tokio::time::Instant::now() + next),
            },
            _ = &mut accept_pause, if paused => paused = false,
            _ = &mut room_at, if !room => {}
            accepted = listener.accept(), if !paused && room => {
                let stream = match accepted {
                    Ok((s, _)) => s,
                    Err(e) => {
                        if worth_a_pause(&e) {
                            accept_pause
                                .as_mut()
                                .reset(tokio::time::Instant::now() + ACCEPT_PAUSE);
                            paused = true;
                        }
                        continue;
                    }
                };
                routing.retain(|(_, h)| !h.is_finished());
                if routing.len() >= ROUTING_MAX {
                    // Past GRACE, as `room` said: its task, and with it its
                    // connection, is dropped.
                    if let Some((_, oldest)) = routing.pop_front() {
                        oldest.abort();
                    }
                }
                // Routed on a task of its own: a connection that says nothing
                // for [`HEAD_WAIT`] holds up only itself.
                let (p, tx) = (Arc::clone(&paths), routed_tx.clone());
                let task = tokio::spawn(async move {
                    let r = route(&stream, &p, first_look_after).await;
                    let _ = tx.send((r, stream));
                });
                routing.push_back((tokio::time::Instant::now(), task.abort_handle()));
            }
            Some((r, stream)) = routed_rx.recv() => match r {
                Route::Hold if !held => {
                    held = true;
                    tokio::spawn(hold(stream, hold_tx.clone()));
                }
                Route::Drive if !busy.swap(true, Ordering::SeqCst) => {
                    tokio::spawn(drive(stream, paths.drive.clone(), Arc::clone(&busy),
                        Arc::clone(&client), to_chrome.clone(), harness.clone()));
                }
                _ => {
                    tokio::spawn(not_found(stream));
                }
            },
        }
    }
}

/// **Where a client's calls go**: Chrome's queue, and how many bytes of it
/// wait for Chrome.
#[derive(Clone)]
struct ToChrome {
    tx: mpsc::UnboundedSender<String>,
    waiting: Arc<AtomicUsize>,
    backlog: usize,
}

/// The request's first line, peeked (the WebSocket handshake reads it again),
/// first looked at `first_look_after` in (zero but in tests).
async fn route(stream: &TcpStream, paths: &Paths, first_look_after: Duration) -> Route {
    if !first_look_after.is_zero() {
        tokio::time::sleep(first_look_after).await;
    }
    let mut buf = [0u8; HEAD_MAX];
    let line = tokio::time::timeout(HEAD_WAIT, async {
        loop {
            // `peek` waits for its first bytes, so a client that writes at
            // once is routed at once; only the rest of a line that comes in
            // pieces waits between looks.
            let n = stream.peek(&mut buf).await.ok()?;
            if n == 0 {
                return None;
            }
            if let Some(i) = buf[..n].windows(2).position(|w| w == b"\r\n") {
                return Some(buf[..i].to_vec());
            }
            if n == HEAD_MAX {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .ok()
    .flatten();
    let Some(line) = line else {
        return Route::Nothing;
    };
    let mut parts = line.split(|&b| b == b' ');
    match (parts.next(), parts.next()) {
        (Some(b"GET"), Some(p)) if same(p, paths.drive.as_bytes()) => Route::Drive,
        (Some(b"GET"), Some(p)) if same(p, paths.hold.as_bytes()) => Route::Hold,
        _ => Route::Nothing,
    }
}

async fn not_found(mut stream: TcpStream) {
    let _ = stream
        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await;
    let _ = stream.shutdown().await;
}

/// The launcher's hold: its head read and answered, then nothing until it
/// closes.
async fn hold(mut stream: TcpStream, closed: mpsc::UnboundedSender<()>) {
    let mut head = Vec::new();
    let mut b = [0u8; 512];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 8192 {
        match stream.read(&mut b).await {
            Ok(0) | Err(_) => {
                let _ = closed.send(());
                return;
            }
            Ok(n) => head.extend_from_slice(&b[..n]),
        }
    }
    let _ = stream
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nheld\n")
        .await;
    while let Ok(n) = stream.read(&mut b).await {
        if n == 0 {
            break;
        }
    }
    let _ = closed.send(());
}

/// agent-browser's WebSocket: each call through the filter to Chrome, or
/// its refusal back; Chrome's messages back through the client slot. The
/// client is dropped when it stops reading, or sends faster than Chrome
/// reads, past [`Options::backlog`]. Each call passes the filter, then this
/// Chrome's gate 2 ([`Harness`]).
async fn drive(
    stream: TcpStream,
    drive_path: String,
    busy: Arc<AtomicBool>,
    client: Arc<Mutex<Option<Client>>>,
    to_chrome: ToChrome,
    harness: Harness,
) {
    // tungstenite's handshake callback fixes this shape: its error is the
    // refusal itself, an `http::Response`, which can't be boxed.
    #[allow(clippy::result_large_err)]
    let check = move |req: &server::Request, resp: server::Response| {
        if same(req.uri().path().as_bytes(), drive_path.as_bytes())
            && req.headers().get("origin").is_none()
        {
            Ok(resp)
        } else {
            Err(http::Response::builder()
                .status(http::StatusCode::NOT_FOUND)
                .body(None)
                .expect("a 404"))
        }
    };
    if let Ok(ws) = tokio_tungstenite::accept_hdr_async(stream, check).await {
        let (mut sink, mut source) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let me = Client {
            tx,
            waiting: Arc::default(),
            drop_it: Arc::default(),
        };
        let (waiting, drop_it) = (Arc::clone(&me.waiting), Arc::clone(&me.drop_it));
        let w = Arc::clone(&waiting);
        let writer = tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                let n = m.len();
                let sent = sink.send(Message::Text(m)).await;
                w.fetch_sub(n, Ordering::SeqCst);
                if sent.is_err() {
                    break;
                }
            }
        });
        let mine = Client {
            tx: me.tx.clone(),
            waiting,
            drop_it: Arc::clone(&drop_it),
        };
        *client.lock().unwrap_or_else(|e| e.into_inner()) = Some(me);
        loop {
            let msg = tokio::select! {
                _ = drop_it.notified() => break,
                m = source.next() => match m {
                    Some(Ok(m)) => m,
                    _ => break,
                },
            };
            let text = match msg {
                Message::Text(t) => t,
                Message::Binary(b) => match String::from_utf8(b) {
                    Ok(t) => t,
                    Err(_) => continue,
                },
                Message::Close(_) => break,
                // A ping isn't use (#1835): agent-browser pings every 30
                // seconds, used or not.
                _ => continue,
            };
            harness.clock.used();
            // Not into a page session of the harness's own (agent-driven
            // logins): its id never reaches a client, and this holds if one
            // were guessed. Nor input into a robot check (#1836).
            let verdict = filter::to_chrome_with(&text, |m, p, s| {
                harness
                    .refuses_into(s)
                    .or_else(|| harness.robot_check(m, p, s))
                    .or_else(|| harness.admit(m, p))
            });
            match verdict {
                Verdict::Pass(passed) => {
                    // **A press that would pay waits for its gate** (#2040).
                    let passed = match harness.past_the_pay_gate(passed).await {
                        Ok(p) => p,
                        Err(reply) => {
                            give(&mine, reply, to_chrome.backlog);
                            continue;
                        }
                    };
                    if to_chrome.waiting.load(Ordering::SeqCst) >= to_chrome.backlog {
                        break;
                    }
                    // The filter passes only a call with a client's id.
                    if let Some(id) = serde_json::from_str::<Value>(&passed)
                        .ok()
                        .and_then(|v| v.get("id").and_then(Value::as_i64))
                    {
                        harness.clock.waits(id);
                    }
                    to_chrome.waiting.fetch_add(passed.len(), Ordering::SeqCst);
                    let _ = to_chrome.tx.send(passed);
                }
                Verdict::Refuse(reply) => give(&mine, reply, to_chrome.backlog),
                Verdict::Drop => {}
            }
        }
        harness.clock.gone();
        *client.lock().unwrap_or_else(|e| e.into_inner()) = None;
        // What waited for this client goes with it.
        writer.abort();
    }
    busy.store(false, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Only running out of something is worth a pause** (deploy's review
    /// of #1146, M3): a client that gave up as it was accepted isn't.
    #[test]
    fn only_running_out_pauses_the_accepts() {
        for e in [libc::EMFILE, libc::ENFILE, libc::ENOBUFS, libc::ENOMEM] {
            assert!(worth_a_pause(&std::io::Error::from_raw_os_error(e)), "{e}");
        }
        for e in [libc::ECONNABORTED, libc::EPERM, libc::EINTR] {
            assert!(!worth_a_pause(&std::io::Error::from_raw_os_error(e)), "{e}");
        }
    }

    /// **A filled password never reaches the client** (deploy's review of
    /// #1239, H1): a `Runtime.evaluate` reading the box's value back, a
    /// console line echoing it, and its JSON-escaped form are masked; what
    /// isn't it passes as it was.
    #[test]
    fn a_hidden_password_is_masked_to_the_client() {
        let h = Mutex::new(Hidden::default());
        let pw = r#"pa"ss\word-1"#;
        let plain = json!({"id": 9, "result": {"result": {"type": "string", "value": "nothing"}}})
            .to_string();
        assert_eq!(masked(&h, plain.clone()), plain, "nothing hidden yet");
        h.lock()
            .unwrap()
            .0
            .push(zeroize::Zeroizing::new(pw.to_string()));
        let read =
            json!({"id": 9, "result": {"result": {"type": "string", "value": pw}}}).to_string();
        assert!(
            read.contains(r#"pa\"ss\\word-1"#),
            "JSON escapes it: {read}"
        );
        let console = json!({"method": "Runtime.consoleAPICalled", "sessionId": "S",
            "params": {"type": "log", "args": [{"type": "string", "value": format!("the password is {pw}!")}]}})
        .to_string();
        for m in [read, console] {
            let out = masked(&h, m);
            assert!(
                !out.contains("ss\\\\word") && !out.contains("word-1"),
                "{out}"
            );
            assert!(out.contains(HIDDEN), "{out}");
            assert!(
                serde_json::from_str::<Value>(&out).is_ok(),
                "still JSON: {out}"
            );
        }
        assert_eq!(masked(&h, plain.clone()), plain, "what isn't it passes");
    }

    /// **A password that reads as JSON's structure, or as a key, is masked
    /// only inside strings** (deploy's review of #1239, follow-up): the
    /// message stays the same JSON, its other keys and values as they were.
    #[test]
    fn a_password_shaped_like_json_leaves_the_message_whole() {
        for pw in [r#"",""#, r#"":"#, "value", "type", "{}"] {
            let h = Mutex::new(Hidden::default());
            h.lock()
                .unwrap()
                .0
                .push(zeroize::Zeroizing::new(pw.to_string()));
            let msg = json!({"id": 9, "result": {"result": {"type": "string",
                "value": format!("x{pw}y"), "description": "kept"}}});
            let out: Value = serde_json::from_str(&masked(&h, msg.to_string()))
                .unwrap_or_else(|e| panic!("{pw:?}: not JSON: {e}"));
            assert_eq!(out["id"], 9, "{pw:?}: {out}");
            let r = out["result"]["result"]
                .as_object()
                .expect("the result object");
            assert_eq!(r.len(), 3, "{pw:?}: {out}");
            let values: Vec<&str> = r.values().filter_map(Value::as_str).collect();
            assert!(
                values.contains(&format!("x{HIDDEN}y").as_str()),
                "{pw:?}: {out}"
            );
            assert!(out.to_string().contains("kept"), "{pw:?}: {out}");
            assert!(
                !out.to_string().contains(&format!("x{pw}y")),
                "{pw:?}: {out}"
            );
        }
    }

    /// **A client's own attach at the moment the harness attaches to the
    /// same page is the client's** (#1239's review, F1): both events are held
    /// back, the answer names the harness's, and the other goes to the
    /// client, as it came. One told after the answer is the harness's.
    #[test]
    fn a_clients_attach_beside_the_harness_is_released() {
        let s = Mutex::new(Sessions::default());
        s.lock().unwrap().attaching.insert("T1".into());
        let attached = |session: &str| {
            json!({"method": "Target.attachedToTarget", "params": {
                "sessionId": session, "targetInfo": {"targetId": "T1"}}})
        };
        assert!(harness_own(&s, &attached("client")));
        assert!(harness_own(&s, &attached("mine")));
        let theirs = released(
            &s,
            &json!({"id": HARNESS_IDS, "result": {"sessionId": "mine"}}),
        );
        assert_eq!(theirs, vec![attached("client").to_string()]);
        assert!(s.lock().unwrap().held.contains("mine"));
        assert!(!s.lock().unwrap().held.contains("client"));
        // A client's attach told right after the answer, in the same read and
        // before `attach()` wakes, is the client's (#1241's review).
        assert!(
            !harness_own(&s, &attached("client2")),
            "after the answer, the target isn't being attached to"
        );
        assert!(
            released(&s, &json!({"id": HARNESS_IDS + 1, "result": {"value": 1}})).is_empty(),
            "an answer that names no session releases nothing"
        );
        s.lock().unwrap().attaching.remove("T1");
        assert!(
            harness_own(&s, &attached("mine")),
            "told after the answer: the harness's"
        );
        assert!(
            !harness_own(&s, &attached("client")),
            "a client's attach later: its own"
        );
    }

    /// **A client's call into a harness session is refused** (#1239's
    /// review, F4), by the filter's own path; into its own, or none, it
    /// passes on to the rest.
    #[test]
    fn a_client_call_into_a_harness_session_is_refused() {
        let s = Mutex::new(Sessions::default());
        s.lock().unwrap().held.insert("S-harness".into());
        let call = |session: &str| {
            json!({"id": 3, "method": "Runtime.evaluate", "params": {"expression": "1"},
                "sessionId": session})
            .to_string()
        };
        match filter::to_chrome_with(&call("S-harness"), |_, _, sid| harness_session(&s, sid)) {
            Verdict::Refuse(r) => assert!(r.contains("the harness's own"), "{r}"),
            other => panic!("into the harness's session: {other:?}"),
        }
        assert!(matches!(
            filter::to_chrome_with(&call("S-client"), |_, _, sid| harness_session(&s, sid)),
            Verdict::Pass(_)
        ));
        assert_eq!(harness_session(&s, None), None);
    }

    /// **Nothing of the harness's own page session reaches the client**
    /// (agent-driven logins): its attach's event, which comes before the
    /// answer, what it says, and its detach's event. The client's own
    /// attach, and a session after its detach, pass.
    #[test]
    fn the_harness_sessions_never_reach_the_client() {
        let s = Mutex::new(Sessions::default());
        let attached = |target: &str, session: &str| {
            json!({"method": "Target.attachedToTarget", "params": {
                "sessionId": session, "targetInfo": {"targetId": target}}})
        };
        let in_it = |session: &str| json!({"method": "Page.frameNavigated", "sessionId": session});
        assert!(
            !harness_own(&s, &attached("T1", "client")),
            "the client's own attach"
        );
        s.lock().unwrap().attaching.insert("T1".into());
        assert!(harness_own(&s, &attached("T1", "mine")));
        // Held once the attach's answer names it (#1239's review, F1).
        assert!(released(
            &s,
            &json!({"id": HARNESS_IDS, "result": {"sessionId": "mine"}})
        )
        .is_empty());
        assert!(harness_own(&s, &in_it("mine")));
        assert!(!harness_own(&s, &in_it("client")));
        let detached =
            json!({"method": "Target.detachedFromTarget", "params": {"sessionId": "mine"}});
        assert!(harness_own(&s, &detached));
        assert!(!harness_own(&s, &in_it("mine")), "forgotten once detached");
        assert!(!harness_own(
            &s,
            &json!({"method": "Target.detachedFromTarget", "params": {"sessionId": "client"}})
        ));
    }
}
