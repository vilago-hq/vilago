use crate::children::getrandom;
use crate::codex::HELD_IDLE_SECS;
use crate::prompt::line_speaker;
use crate::turn_spawned::remove_in_agent_dir;
use crate::turn_spawned::room_so_far;
use crate::turn_spawned::write_in_agent_dir;
use crate::turn_spawned::Cli;
use crate::turn_spawned::SpawnedCli;
use crate::turn_types::Who;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use serde::Deserialize;
use serde::Serialize;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::json;
use vilago_core::Actor;
use vilago_core::EventKind;
use vilago_core::InstanceKey;

// **Moved to `children`** (#1615), and re-exported for the callers that
// import them from here.
pub(crate) use crate::children::{short_nonce, SPAWNED};

/// How long a held process gets to exit after SIGTERM before its group is sent
/// SIGKILL.
///
/// The 2s both n-way (`killGrace`) and dc-claude-channel (`close()`) use. Not
/// measured for `claude` here: an idle one has no turn in flight, so this is a
/// ceiling it is not expected to reach.
pub(crate) const END_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// **SIGTERM every spawned CLI group, for a stop with no supervisor** (#434).
///
/// Under systemd's `KillMode=control-group` or a container's PID namespace the
/// spawned `claude` processes go with the harness because they share its
/// cgroup or namespace. A bare detached `vilago run` (#198) has neither, and
/// `stop_without_dropping_a_message` calls `std::process::exit`, which runs no
/// `Drop`, so nothing would signal them and they would orphan. This signals
/// each group the harness still holds, on the way out.
///
/// **Guarded against a reused pid** with `has_exited`, which uses `WNOWAIT`:
/// a group whose leader is no longer our child (its pid handed to a stranger)
/// is skipped, never signalled -- the same care `stop_group` takes. SIGTERM
/// only: the process is exiting and closing these children's stdin anyway, and
/// there is no time to wait out a grace per group before the exit that follows.
pub(crate) fn stop_spawned_agents() {
    for g in SPAWNED.keys() {
        stop_group_id(g);
    }
}

/// SIGTERM the process group `g`, unless its leader is no longer our child.
///
/// Split out so a test can signal one stand-in's group rather than the whole
/// process-wide set, which would reach other tests' stand-ins.
fn stop_group_id(g: i32) {
    // `has_exited` uses `WNOWAIT`, so a reaped-and-reused pid reads as ECHILD
    // (not our child) and is skipped rather than signalled -- `stop_group`'s
    // care against a stranger.
    if !has_exited(g as libc::pid_t) {
        // SAFETY: kill(2) with a negative pid signals a process group.
        unsafe { libc::kill(-g, libc::SIGTERM) };
    }
}

/// The CLI processes being held open, keyed by session id.
///
/// **Process-wide, because `ClaudeCode` is built per turn.** The struct is
/// constructed fresh inside the turn that uses it, so a map on the struct
/// would be dropped at the end of every turn and hold nothing.
///
/// A session id already identifies one (agent, room, phase) -- `session_key`
/// is what mints it -- so keying on it needs nothing added.
pub(crate) fn held_agents() -> &'static std::sync::Mutex<std::collections::HashMap<String, Live>> {
    static HELD: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Live>>> =
        std::sync::OnceLock::new();
    HELD.get_or_init(Default::default)
}

/// A CLI process kept open across turns, and what it was started with.
pub(crate) struct Live {
    /// `None` once `end` has stopped it. Taken rather than flagged, so a second
    /// `end` -- `Drop` calls it after every explicit one -- has no pid to
    /// signal: after the first, that pid may belong to someone else.
    pub(crate) child: Option<std::process::Child>,
    pub(crate) stdin: std::process::ChildStdin,
    /// Lines of `--output-format stream-json`.
    ///
    /// Read by a thread rather than on the turn's own thread so that a dead
    /// child is noticed: when the process exits its stdout closes, the thread
    /// ends, the sender drops, and the receive returns an error at once
    /// instead of waiting out the turn's deadline.
    pub(crate) lines: std::sync::mpsc::Receiver<String>,
    /// **Whether a turn is reading `lines`** (#1302): `say` sets it for the
    /// length of its read, and the stdout thread counts and logs every line
    /// that arrives without one. True from the spawn, because a process is
    /// spawned for the turn about to speak to it.
    pub(crate) waiting: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// How many lines arrived with no turn waiting, for the process's life.
    pub(crate) between: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// What the log calls this process: its session and pid once `hold` has
    /// named it, its pid before.
    pub(crate) label: std::sync::Arc<std::sync::Mutex<String>>,
    /// Drained by a thread, because **a full stderr pipe stops the child**.
    /// The one-shot path never had to think about this: `wait_with_output`
    /// drains both pipes itself.
    pub(crate) errs: std::sync::Arc<std::sync::Mutex<String>>,
    /// **Its stderr was read to its end** (#1523 D4), so a process that's
    /// gone can say all it said there.
    pub(crate) errs_done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Everything the command line was built from, including the system
    /// prompt. A turn that would build a different one cannot reuse this
    /// process -- see `ClaudeCode::built_from`.
    pub(crate) built_from: String,
    /// Removed when the process is, and not before: it is read at startup, so
    /// it has to outlive the exec, and with a held process the exec is not the
    /// end of the turn.
    pub(crate) sys_file: PathBuf,
    /// `sys_file`'s folder as it was written in, for its removal (deploy's
    /// review of #1220).
    pub(crate) sys_dir: Option<std::sync::Arc<vilago_core::atomic::Dir>>,
    /// **The file this process's bridge reads to find the live tool socket.**
    ///
    /// One per PROCESS, minted in `hold`, and the turn that currently owns the
    /// process writes its own socket into it.
    ///
    /// **Not the session key, and the original reason for that is now
    /// historical.** It was that `Answer` and `Work` shared an empty
    /// `session_suffix`, so one pointer per session would have been one
    /// pointer for both -- and those two were the pair that actually ran at
    /// once, on different locks. The later turn to bind would have written the
    /// pointer, and the earlier turn's bridge would then have reached the
    /// later turn's `McpSession`, its `Requester` and its `phase.registry()`:
    /// the stale-Requester escalation the per-turn socket name exists to
    /// prevent, moved one file along. Raised in review on #235.
    ///
    /// #239 split those two, so that particular collision is gone. **Per
    /// process stays** -- it does not depend on which phases share a session,
    /// it depends only on `ask` holding the process for the turn, which is a
    /// property of this file rather than of the phase table. Narrowing it back
    /// to the session key would re-couple the two and buy nothing.
    ///
    /// Sharper than that, from review on #250: `ask` does `m.remove(&session)`
    /// for the turn's length, so if two turns DID share a session key the
    /// first takes the process and the second finds nothing and spawns its
    /// own. Two processes, two pointers. Per process is correct even under a
    /// phase-table regression; per session key would break in exactly that
    /// case.
    ///
    /// **That premise is shared with `live_sessions`** -- both assume the
    /// phase table can regress, and neither relies on it not doing so. They
    /// stand or fall together, so a change that makes one unnecessary should
    /// be checked against the other.
    ///
    /// Safe per process because `ask` REMOVES the process from the map for the
    /// length of the turn, so exactly one turn owns it and can write this.
    pub(crate) pointer: PathBuf,
    /// **The folder `pointer` is in** (#1149), held for as long as the
    /// process is: its sandbox was granted that folder, and no other.
    pub(crate) folder: Option<std::sync::Arc<crate::turn_spawned::PointerFolder>>,
    /// This process's own `--mcp-config`, naming `pointer`.
    ///
    /// Per process rather than the instance's one file, because the pointer it
    /// names is per process.
    pub(crate) mcp_cfg: PathBuf,
    pub(crate) last: std::time::Instant,
    /// **The session it says it's on**, from the `session_id` its lines
    /// carry (#2256 PR 3): a fork's new id, which only the CLI knows.
    pub(crate) session_seen: Option<String>,
    /// Registers this process's group in [`SPAWNED`] for the life of the
    /// `Live`, so a stop can reach it even mid-turn (#434).
    _group: vilago_core::held::Hold<i32>,
}

/// The model API refused this agent's login: its turn ended with HTTP 401.
/// In `vilago-core` since #587, where every runtime makes it; named here so
/// the harness's own uses read as they did.
pub(crate) use vilago_core::LoginRefused;

/// **A held process that's gone** (#1523): its stdin refused the message,
/// or its output closed before it answered -- with what it said on its way
/// out, its stderr and any line on stdout that wasn't the protocol's
/// (CLAUDE.md: capture both streams). **The one failure an inherited
/// process is started again for** (`asks_again`): one that died between
/// turns may have been ended by anything, and a fresh one answers. An
/// error the CLI reports (`is_error`) isn't one: that process answered, had
/// already taken the message, and may have run tools on it.
#[derive(Debug)]
pub(crate) struct Gone {
    pub(crate) why: String,
    /// **It printed nothing on stdout at all**, this turn: what a `--resume`
    /// whose transcript is gone does ([`SessionGone`]).
    pub(crate) silent: bool,
}

impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

impl std::error::Error for Gone {}

/// **A session that couldn't be resumed** (#1523 D4): a freshly started
/// `--resume` the CLI says it couldn't make ([`Unresumed`]), or that died
/// before printing anything on stdout. The turn fails saying why, and its
/// stored handle is forgotten (`Session::forget`): kept, it would fail every
/// turn of that chat, and say nothing.
#[derive(Debug)]
pub(crate) struct SessionGone(pub(crate) String);

impl std::fmt::Display for SessionGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}; its session couldn't be resumed, so the next turn starts a fresh one",
            self.0
        )
    }
}

impl std::error::Error for SessionGone {}

/// **The CLI says it found no session to resume** (#1556's follow-up):
/// what Claude Code 2.1.319 prints for a session whose transcript it pruned
/// (j2, measured on #1556) -- exit 1, and one stdout line, a `result` with
/// `is_error`, `subtype` `error_during_execution`, `num_turns` 0 and the
/// cause in `errors` ("No conversation found with session ID: ..."), the
/// same on stderr. Not silent, so [`Gone::silent`] never caught it. On a
/// freshly started `--resume` it's a [`SessionGone`] ([`gone_session`]);
/// from an inherited process, an error like any other.
#[derive(Debug)]
pub(crate) struct Unresumed(pub(crate) String);

impl std::fmt::Display for Unresumed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unresumed {}

/// **A `result` line's `errors`**, each one line: where the CLI puts an
/// error's cause, not in `result`.
fn errors_of(v: &serde_json::Value) -> Vec<String> {
    v.get("errors")
        .and_then(|e| e.as_array())
        .into_iter()
        .flatten()
        .filter_map(|e| e.as_str())
        .map(|e| vilago_core::text::one_line(e, 300))
        .filter(|e| !e.is_empty())
        .collect()
}

/// **Whether `v` is the CLI saying it found no session to resume**
/// ([`Unresumed`]): an error result that ran no turn during execution, or
/// whose `errors` say so.
fn unresumed(v: &serde_json::Value) -> bool {
    let field = |k: &str| v.get(k).and_then(|x| x.as_str());
    let no_turn = field("subtype") == Some("error_during_execution")
        && v.get("num_turns").and_then(|n| n.as_u64()) == Some(0);
    field("type") == Some("result")
        && v.get("is_error").and_then(|b| b.as_bool()) == Some(true)
        && (no_turn
            || errors_of(v)
                .iter()
                .any(|e| e.contains("No conversation found")))
}

/// `e`, as a [`SessionGone`] when it's a freshly started `--resume` the CLI
/// couldn't make: one it says so of ([`Unresumed`]), or one that died
/// printing nothing.
fn gone_session(e: anyhow::Error, fresh_resume: bool) -> anyhow::Error {
    if !fresh_resume {
        return e;
    }
    let why = match (e.downcast_ref::<Gone>(), e.downcast_ref::<Unresumed>()) {
        (Some(g), _) if g.silent => g.to_string(),
        (_, Some(u)) => u.to_string(),
        _ => return e,
    };
    anyhow::Error::new(SessionGone(why))
}

/// **A held agent was still working when its turn's deadline came** (#585).
///
/// A type, so `ask` can tell it from a process whose output closed: that one
/// is retried once on a fresh process, and this one is not -- a process still
/// working past the phase's ceiling is a turn that ran out of time, and a
/// second process would spend the same time again after the room has moved
/// on.
#[derive(Debug)]
pub(crate) struct ReplyTimedOut(pub(crate) std::time::Duration);

impl std::fmt::Display for ReplyTimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "a held agent was still working after {}s, and was stopped",
            self.0.as_secs()
        )
    }
}

impl std::error::Error for ReplyTimedOut {}

/// **A turn is reading a held process's lines while this lives** (#1302):
/// `Live::waiting` goes back to false however `say` returns.
struct Reading(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Live {
    /// Send one message and read until the CLI reports the turn's result.
    ///
    /// **`sock` is written into this process's pointer first, and that is why
    /// it is an argument rather than something the caller does beforehand.**
    /// A held process outlives the turn that spawned it, so between messages
    /// its pointer still names the socket of whichever turn used it last --
    /// whose server ended with that turn. Doing it here means a message cannot
    /// be sent without it; as a separate statement in `ask` it was a line a
    /// mutation could delete with every test still green, which is how this
    /// ended up here.
    ///
    /// **`within` bounds the whole reply, not each line** (#585): the phase's
    /// ceiling and the grace after it. It was a fixed 3600s given afresh to
    /// every line, so a process that kept printing was never stopped, and
    /// one that went quiet held a triage turn's process for an hour.
    ///
    /// A process that has DIED is noticed at once and not by this: its stdout
    /// closes, the reader thread ends, the channel's sender drops, and the
    /// receive fails immediately. This covers only a process that is alive
    /// and has not finished.
    ///
    /// **`images` go ahead of the text**, one `image` block each (#590): the
    /// Anthropic Messages content shape, which `--input-format stream-json`
    /// passes on. MEASURED 2026-09-30 against Claude Code 2.1.281 (#590): a
    /// picture of a word, sent this way, was answered with the word.
    ///
    /// **A stopped turn ends its own process here** (#1296, step 1): with a
    /// token, the reply is waited for in slices of `stops::SAY_SLICE`, and the
    /// token is looked at between them and once before anything is written.
    /// On a stop, the process is ended -- `stop_group`'s SIGTERM, its grace,
    /// SIGKILL and the reap -- and `Superseded` is returned, which
    /// `asks_again` never retries.
    #[cfg(test)]
    pub(crate) fn say(
        &mut self,
        text: &str,
        images: &[vilago_core::Seen],
        sock: &vilago_mcp::Endpoint,
        within: std::time::Duration,
        stop: Option<&vilago_core::stop::Stop>,
    ) -> Result<String> {
        self.say_seeing(text, images, sock, within, stop, &mut Vec::new())
    }

    /// [`Live::say`], and **every `rate_limit_event` of the turn pushed on
    /// `seen`** (#2256 D9), whether the turn answers or fails: status, type
    /// and reset only, read from the fields (`holds::Rate::of`).
    pub(crate) fn say_seeing(
        &mut self,
        text: &str,
        images: &[vilago_core::Seen],
        sock: &vilago_mcp::Endpoint,
        within: std::time::Duration,
        stop: Option<&vilago_core::stop::Stop>,
        seen: &mut Vec<crate::holds::Rate>,
    ) -> Result<String> {
        use std::io::Write;
        if let Some(why) = stop.and_then(vilago_core::stop::Stop::acted_on) {
            self.end();
            return Err(anyhow::Error::new(why));
        }
        // **This turn's stderr only** (#957): the drain thread appends for the
        // process's life, and an error carried every earlier turn's lines.
        if let Ok(mut e) = self.errs.lock() {
            e.clear();
        }
        // **Nothing printed between turns answers this one** (#1302). A
        // Claude Code process can keep working after its turn's `result` --
        // background work the model started, a scheduled prompt -- and every
        // line it printed then is still queued. The first `result` among them
        // was taken as the next turn's reply: MEASURED on base 2026-10-29,
        // where a row's recorded reply was an earlier turn's. Dropped, and
        // said in the log by count and length only, since a line is the
        // agent's words. Drained again once `waiting` is set, for a line that
        // landed in between; one printed after this point still reads as
        // this turn's, which is why the CLI is also given nothing that keeps
        // working past a turn (`OUTLIVES_A_TURN`).
        // **How many lines it printed this turn** (#1523 D4), the dropped
        // among them: none at all is what a `--resume` that found no
        // transcript does.
        let (mut heard, mut pruned) = self.drain_between_turns();
        self.waiting
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let _reading = Reading(self.waiting.clone());
        let (more, also) = self.drain_between_turns();
        heard += more;
        // **One that said already it has no session to resume** (#1556's
        // follow-up) is answered so, not sent the message: it's exiting.
        if let Some(v) = pruned.take().or(also) {
            return Err(anyhow::Error::new(Unresumed(self.error_said(&v))));
        }
        sock.write_pointer(&self.pointer)
            .with_context(|| format!("point {} at this turn", self.pointer.display()))?;
        // The wire shape `--input-format stream-json` accepts. Built through
        // serde_json rather than formatted, so a message containing a quote or
        // a newline cannot end the JSON early.
        let mut content: Vec<serde_json::Value> = images
            .iter()
            .map(|i| {
                serde_json::json!({
                    "type": "image",
                    "source": {"type": "base64", "media_type": i.media_type, "data": i.base64},
                })
            })
            .collect();
        content.push(serde_json::json!({"type": "text", "text": text}));
        let line = serde_json::json!({
            "type": "user",
            "message": {"role": "user", "content": content},
        });
        if let Err(e) = writeln!(self.stdin, "{line}").and_then(|_| self.stdin.flush()) {
            // **Gone before it took the message, it may have said why**
            // (#1556's follow-up): the real CLI says a session it can't
            // resume is gone, and exits, without reading its input.
            if let Some(v) = self.pruned_on_its_way_out() {
                return Err(anyhow::Error::new(Unresumed(self.error_said(&v))));
            }
            return Err(anyhow::Error::new(Gone {
                why: format!(
                    "a held agent didn't take the message ({e}){}",
                    self.last_words(&[])
                ),
                silent: heard == 0,
            }));
        }
        let until = std::time::Instant::now() + within;
        // **Its stdout lines that weren't the protocol's** (#1523 D4), the
        // first few, cut: said if it dies.
        let mut unparsed: Vec<String> = Vec::new();
        // Whether a line of this reply carried the structured
        // `authentication_failed` code; it comes ahead of the result.
        let mut auth_failed = false;
        // The turn's last rate-limit event (#957): at a usage limit its
        // status is `rejected` and `resetsAt` says when it lifts.
        let mut rate: Option<serde_json::Value> = None;
        loop {
            // **On every pass**, not only when a slice runs out: lines that
            // keep coming less than a slice apart would otherwise hide the
            // stop for as long as they come.
            if let Some(why) = stop.and_then(vilago_core::stop::Stop::acted_on) {
                self.end();
                return Err(anyhow::Error::new(why));
            }
            let left = until.saturating_duration_since(std::time::Instant::now());
            let wait = match stop {
                Some(_) => left.min(crate::stops::SAY_SLICE),
                None => left,
            };
            let line = match self.lines.recv_timeout(wait) {
                Ok(line) => line,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if std::time::Instant::now() < until {
                        continue;
                    }
                    return Err(anyhow::Error::new(ReplyTimedOut(within)));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(anyhow::Error::new(Gone {
                        why: format!(
                            "a held agent stopped answering: its output closed{}",
                            self.last_words(&unparsed)
                        ),
                        silent: heard == 0,
                    }));
                }
            };
            heard += 1;
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
                if unparsed.len() < 5 {
                    unparsed.push(vilago_core::text::one_line(&line, 200));
                }
                continue;
            };
            if v.get("error").and_then(|e| e.as_str()) == Some("authentication_failed") {
                auth_failed = true;
            }
            if let Some(id) = v.get("session_id").and_then(|i| i.as_str()) {
                self.session_seen = Some(id.to_string());
            }
            if v.get("type").and_then(|t| t.as_str()) == Some("rate_limit_event") {
                rate = v.get("rate_limit_info").cloned();
                if let (Some(r), true) = (
                    rate.as_ref().and_then(crate::holds::Rate::of),
                    seen.len() < 16,
                ) {
                    seen.push(r);
                }
                continue;
            }
            if v.get("type").and_then(|t| t.as_str()) != Some("result") {
                continue;
            }
            let said = v
                .get("result")
                .and_then(|r| r.as_str())
                .unwrap_or_default()
                .to_string();
            // **Checked, because the envelope reports failure in a field and
            // not in an exit status.** A held process does not exit between
            // turns, so there is no status to read -- `is_error` is the only
            // thing that says a turn failed, and an unchecked one would hand
            // the room an error string as though the agent had said it.
            if v.get("is_error").and_then(|b| b.as_bool()) == Some(true) {
                let said = self.error_said(&v);
                if login_was_refused(&v, auth_failed) {
                    return Err(anyhow::Error::new(LoginRefused(said)));
                }
                if let Some(r) = claude_refusal(&v, rate.as_ref(), &said) {
                    return Err(anyhow::Error::new(r));
                }
                if unresumed(&v) {
                    return Err(anyhow::Error::new(Unresumed(said)));
                }
                bail!("{said}");
            }
            self.last = std::time::Instant::now();
            return Ok(said);
        }
    }

    /// **What an error result says**: its `result`, its `errors` -- where
    /// the CLI puts the cause (#1556's follow-up) -- and this turn's stderr,
    /// each once, cut to 400 characters.
    fn error_said(&self, v: &serde_json::Value) -> String {
        let errs = self
            .errs
            .lock()
            .map(|e| e.trim().to_string())
            .unwrap_or_default();
        let result = v
            .get("result")
            .and_then(|r| r.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        let mut parts: Vec<String> = Vec::new();
        for p in [result, errors_of(v).join("; "), errs] {
            let p = p.trim();
            if !p.is_empty() && !parts.iter().any(|q| q.contains(p)) {
                parts.push(p.to_string());
            }
        }
        let detail: String = parts.join(" ").chars().take(400).collect();
        format!(
            "agent reported an error: {}",
            if detail.is_empty() {
                "(nothing on either stream)"
            } else {
                &detail
            }
        )
    }

    /// **The result a process that's gone printed saying it has no session
    /// to resume** ([`Unresumed`]), read from what's left of its output: up
    /// to a second, as [`Live::last_words`] gives its stderr.
    fn pruned_on_its_way_out(&self) -> Option<serde_json::Value> {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
        loop {
            let left = until.saturating_duration_since(std::time::Instant::now());
            let line = self.lines.recv_timeout(left).ok()?;
            match serde_json::from_str::<serde_json::Value>(&line) {
                Ok(v) if unresumed(&v) => return Some(v),
                _ => continue,
            }
        }
    }

    /// **What a process that's gone said on its way out** (#1523 D4): the
    /// end of its stderr, read to its end -- its drain thread is given a
    /// moment -- and the lines on stdout that weren't the protocol's. The
    /// cause is there: "No conversation found", a crash, a sandbox refusal.
    fn last_words(&self, unparsed: &[String]) -> String {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while !self.errs_done.load(std::sync::atomic::Ordering::SeqCst)
            && std::time::Instant::now() < until
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let errs = self
            .errs
            .lock()
            .map(|e| e.trim().to_string())
            .unwrap_or_default();
        let mut said = Vec::new();
        if !errs.is_empty() {
            // Its end: where a process says why it stopped.
            let n = errs.chars().count();
            let end: String = errs.chars().skip(n.saturating_sub(600)).collect();
            said.push(format!(
                "on stderr: {}",
                vilago_core::text::one_line(&end, 600)
            ));
        }
        if !unparsed.is_empty() {
            said.push(format!("on stdout: {}", unparsed.join(" | ")));
        }
        if said.is_empty() {
            " -- it said nothing on either stream".into()
        } else {
            format!(" -- {}", said.join("; "))
        }
    }

    /// **Drop every line queued since the last turn** (#1302), and say in
    /// the log how many and how long -- never what they said. How many, and
    /// among them a result saying it has no session to resume ([`Unresumed`],
    /// #1556's follow-up): a fresh `--resume` can print it before it's sent
    /// anything.
    fn drain_between_turns(&mut self) -> (usize, Option<serde_json::Value>) {
        let (mut lines, mut results, mut bytes) = (0usize, 0usize, 0usize);
        let mut pruned = None;
        while let Ok(line) = self.lines.try_recv() {
            lines += 1;
            bytes += line.len();
            let v = serde_json::from_str::<serde_json::Value>(&line).ok();
            if v.as_ref()
                .is_some_and(|v| v.get("type").and_then(|t| t.as_str()) == Some("result"))
            {
                results += 1;
            }
            if let Some(v) = v.filter(unresumed) {
                pruned = Some(v);
            }
        }
        if lines > 0 {
            println!(
                "vilago: {}: dropped {lines} line(s) printed between turns, {results} of them \
                 a result, {bytes} bytes ({} in this process's life)",
                self.label.lock().map(|l| l.clone()).unwrap_or_default(),
                self.between.load(std::sync::atomic::Ordering::SeqCst)
            );
        }
        (lines, pruned)
    }

    /// How many lines this process printed with no turn waiting (#1302).
    #[cfg(test)]
    pub(crate) fn between_turns(&self) -> usize {
        self.between.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Stop the process and everything in its group, and remove the files it
    /// was started with.
    pub(crate) fn end(&mut self) {
        if let Some(mut c) = self.child.take() {
            stop_group(&mut c);
        }
        match (
            &self.sys_dir,
            self.sys_file.file_name().and_then(|n| n.to_str()),
        ) {
            (Some(d), Some(n)) => {
                let _ = d.remove(n);
            }
            _ => remove_in_agent_dir(&self.sys_file),
        }
        let _ = std::fs::remove_file(&self.pointer);
        remove_in_agent_dir(&self.mcp_cfg);
    }
}

/// **Whether a failed `result` is a refused login** (#272, #819), with
/// `auth_failed` saying whether a line ahead of it carried the structured
/// `authentication_failed` code.
///
/// - **The status first.** The envelope carries the API's HTTP status as
///   `api_error_status`, and a refused login is a 401. MEASURED 2026-09-24,
///   Claude Code 2.1.280, a made-up setup-token on the token fd:
///   `"is_error":true,"api_error_status":401`. `claude auth status` cannot
///   tell: with the same made-up token it answered `"loggedIn":true`, because
///   it checks that a token is present and never asks the server (#272).
/// - **An expired or revoked token is a 401 too**, by the docs (READ
///   2026-10-05, not measured). Claude Code's error reference,
///   <https://code.claude.com/docs/en/errors#oauth-token-revoked-or-expired>:
///   both messages "report a rejection the API returned", and a long-lived
///   token in `CLAUDE_CODE_OAUTH_TOKEN` sees them "when that token expires or
///   is revoked". The API's,
///   <https://platform.claude.com/docs/en/api/errors#http-errors>: "401 -
///   `authentication_error`: ... malformed, revoked, or expired". The token
///   fd standing for the variable is an inference: it is the same token.
/// - **With no status, the documented refusal.** Neither page says the
///   envelope sets `api_error_status` for a revoked token, whose `-p` message
///   has no "401" in it. So a result without one is refused if the reply
///   carried `authentication_failed`, or says one of the messages the
///   reference gives for `-p`, the way `codex::login_was_refused` reads its
///   own. A status that is there and is not 401 -- a 500 -- is never one.
fn login_was_refused(result: &serde_json::Value, auth_failed: bool) -> bool {
    /// The reference's `-p` messages: a revoked token, an expired one, and a
    /// saved login that could not be renewed.
    const REFUSED: [&str; 3] = [
        "OAuth token revoked",
        "OAuth token has expired",
        "could not be refreshed",
    ];
    if let Some(status) = result.get("api_error_status").and_then(|n| n.as_u64()) {
        return status == 401;
    }
    let said = result
        .get("result")
        .and_then(|r| r.as_str())
        .unwrap_or_default();
    auth_failed || REFUSED.iter().any(|w| said.contains(w))
}

/// **What a failed `result` says about the service** (#957), with `rate` the
/// turn's last `rate_limit_event`'s `rate_limit_info`. MEASURED 2026-10-10,
/// claude 2.1.291: `{"status":"allowed","resetsAt":1791684000,
/// "rateLimitType":"five_hour",...}`. `rejected` is a usage limit, until
/// `resetsAt`; `allowed_warning` is not, and neither is `rejected` while
/// `overageStatus` is `allowed` or `allowed_warning` -- paid extra usage
/// takes the overflow then, and nothing is cut off (the CLI's own note on the
/// field). Without one, `api_error_status`: 429 a rate limit, 529 overload,
/// 402 credits.
/// Never the result's words: they change between versions, and the image
/// installs the CLI unpinned.
fn claude_refusal(
    result: &serde_json::Value,
    rate: Option<&serde_json::Value>,
    said: &str,
) -> Option<vilago_core::Refused> {
    use vilago_core::Kind;
    let rejected = rate.filter(|r| {
        let field = |k: &str| r.get(k).and_then(|s| s.as_str());
        field("status") == Some("rejected")
            && !matches!(
                field("overageStatus"),
                Some("allowed") | Some("allowed_warning")
            )
    });
    let (kind, until) = match rejected {
        Some(r) => (Kind::UsageLimit, r.get("resetsAt").and_then(|t| t.as_u64())),
        None => match result.get("api_error_status").and_then(|n| n.as_u64())? {
            429 => (Kind::RateLimited, None),
            529 => (Kind::Overloaded, None),
            402 => (Kind::NoCredits, None),
            _ => return None,
        },
    };
    Some(vilago_core::Refused {
        service: vilago_core::Service::Claude,
        kind,
        until,
        raw: said.to_string(),
    })
}

/// **Whether an inherited process that failed gets its one fresh start:
/// only one that's [`Gone`]** (#1523 B4), never a process that was just
/// spawned. Everything else it said answered the turn: one that ran out of
/// time (#585) was working, and a fresh one would spend the ceiling again; a
/// refusal (#957) would be said again; a stopped turn (#1296, step 1) was
/// stopped on purpose. **And an error the CLI reported** -- a 500, a prompt
/// too long -- came after the session had recorded the message, and maybe
/// run tools on it: sent again, it would be a second time.
fn asks_again(e: &anyhow::Error, inherited: bool) -> bool {
    inherited && e.downcast_ref::<Gone>().is_some()
}

/// **A fork that wasn't made** (#2256 PR 3): its process couldn't start, or
/// ended without a word, or said its parent can't be resumed. Not a turn
/// that ran and failed, which is the turn's.
fn fork_failed(e: &anyhow::Error) -> bool {
    match (e.downcast_ref::<Gone>(), e.downcast_ref::<Unresumed>()) {
        (Some(g), _) => g.silent,
        (_, Some(_)) => true,
        _ => e.downcast_ref::<std::io::Error>().is_some() || e.to_string().starts_with("spawning "),
    }
}

/// **Stop a process and every process in its group** (#331).
///
/// SIGTERM to the group; then up to `END_GRACE` for the leader to exit; then
/// SIGKILL to the group and to the leader, and reap. That is
/// `vilago_core::child::end_group`, which a stopped Codex run is ended by too:
/// one sequence, so a fix to it reaches both (deploy's review of #1311, N5).
///
/// - **The group is what reaches the agent's own commands.** Answer and work
///   turns keep the CLI's built-in tools (`Phase::native_tools`), so a Bash
///   `run_in_background` command is a child of the CLI. SIGKILL to the CLI
///   alone left it running until the service stopped.
/// - **The leader is polled with `WNOWAIT`**, which leaves it a zombie until
///   the `wait` at the end. Its pid is the group id, and a zombie's pid is not
///   given to a new process, so the group SIGKILL cannot reach a stranger.
/// - **SIGKILL to the leader as well as the group**, for a child that does not
///   lead a group: every group signal then fails with ESRCH, and without this
///   `wait` would block for ever.
/// - A command that called `setsid` has left the group and is not reached. The
///   service's cgroup still ends it when the service stops.
pub(crate) fn stop_group(c: &mut std::process::Child) {
    let _ = vilago_core::child::end_group(c, END_GRACE);
}

/// Whether `pid`, a child of this process, has exited -- without reaping it,
/// so its pid stays reserved (see `stop_group`). In `vilago_core::child` since
/// step 1b of the supersession design, where Codex's stop uses it too.
pub(crate) use vilago_core::child::has_exited;

impl Drop for Live {
    /// The net under every path that drops one of these without saying so.
    /// `end` is still called explicitly where a process is being replaced,
    /// because there the kill is the point and not a tidy-up.
    fn drop(&mut self) {
        self.end();
    }
}

/// Kill held processes that have gone quiet.
///
/// **Called from the housekeeping tick as well as at the top of a turn**
/// (#330). Called only from a turn, a quiet harness -- overnight, or with only
/// routed and Codex agents talking -- kept every idle process until it
/// stopped, which is exactly when the memory is worth having back.
///
/// **Ended while holding the map lock** -- `retain` drops each one, and `Drop`
/// ends it -- so a turn for the same session cannot start `claude --resume`
/// while the old process is still exiting. A turn that starts meanwhile waits
/// for the lock: up to `END_GRACE` for each process that does not exit on
/// SIGTERM.
///
/// **Not a substitute for shutdown.** The unit is `KillMode=control-group`, so
/// systemd kills held processes with the harness; this is for the ones that
/// outlive their room while the harness keeps running.
pub(crate) fn reap_idle_agents() {
    let Ok(mut m) = held_agents().lock() else {
        return;
    };
    m.retain(|_, l| l.last.elapsed().as_secs() < HELD_IDLE_SECS);
}

/// **Ends every held process whose environment holds `turn`'s grant on the
/// proxy** (j2's t3726), as that grant's lease is dropped. Its credentials
/// stop working then, and nothing can use it again: what it was built from
/// holds them, and the next turn's are new. Kept idle, it only sent refused
/// requests -- on base, Claude Code's telemetry and flags, all night.
/// Ended as `reap_idle_agents` ends one, holding the map's lock.
pub(crate) fn end_held_with_grant(turn: &str) {
    let Ok(mut m) = held_agents().lock() else {
        return;
    };
    m.retain(|_, l| l.grant() != Some(turn));
}

/// The descriptor a spawned claude reads its long-lived token from.
///
/// Named to the CLI by `CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR`. 3 because 0-2
/// are the turn's own stdin, stdout and stderr.
pub(crate) const TOKEN_FD: libc::c_int = 3;

/// The Claude Code CLI as a [`vilago_core::Runtime`].
///
/// **This is the only type that knows the CLI exists.** Everything it needs was
/// prepared by the harness -- the workspace, the confinement, the tool socket --
/// and everything it knows about flags stays here.
pub(crate) struct ClaudeCode {
    /// What it shares with [`Codex`]: the binary, the directories, the model,
    /// the environment and the sandbox.
    pub(crate) cli: SpawnedCli,
    /// **This turn's tool socket and its secret**, written into the held
    /// process's pointer before each message so the bridge dials the server
    /// that belongs to the turn now running. Deliberately NOT part of
    /// `built_from`: it changes every turn, and recycling on it would be no
    /// held process at all.
    pub(crate) sock: vilago_mcp::Endpoint,
    /// Where this instance's sockets live.
    pub(crate) sockdir: PathBuf,
    /// **This turn's own pointer folder** (#1149), granted to its sandbox
    /// alone: `hold` mints the process's pointer in it, and the process holds
    /// it. Not part of `built_from`, any more than `sock` is: every turn has
    /// its own, and recycling on it would be no held process at all.
    pub(crate) ptr: std::sync::Arc<crate::turn_spawned::PointerFolder>,
    /// **Who this turn is for** (#1149), part of `built_from`: a held process
    /// answers for one requester. Its pointer is pointed at each turn it
    /// serves, and a program one turn left running stays in it, so another
    /// person's turn gets a process of its own.
    pub(crate) requester: vilago_tools::Requester,
    /// **And whether anyone present asked for it** (#1180's review, M1), part
    /// of `built_from` too. A fired job runs as the person, with nobody
    /// present, in their one-to-one's session: a program it left running
    /// mustn't be in the process that answers them in person, where tools only
    /// a present person may use are served.
    pub(crate) unattended: bool,
    /// This phase's built-in tool list, as `--tools` takes it, or `None` to
    /// leave the CLI's own default alone. See `Phase::native_tools` (#227).
    ///
    /// Part of `built_from`, unlike `sock`: two turns of different phases are
    /// different sessions and so different held processes anyway, but a held
    /// process must never answer for a phase it was not started for.
    pub(crate) native_tools: Option<&'static str>,
    /// A setup-token handed over on [`TOKEN_FD`] instead of a copied
    /// `.credentials.json`. See `config::Provider::ClaudeCode::oauth_token_file`.
    pub(crate) oauth_token: Option<vilago_core::Secret>,
    /// **The digest of the tools this turn's MCP server serves** (#589),
    /// part of [`ClaudeCode::built_from`]: the CLI reads its tool list once,
    /// when it starts, so a held process started with other tools would not
    /// see a tool granted since. A change restarts it; whether with
    /// `--resume` or a fresh session is `tools_allow_resume`'s call (#421):
    /// an added tool resumes, a changed or removed one starts fresh.
    pub(crate) tools_served: String,
}

impl ClaudeCode {
    /// **Every flag the CLI is spawned with, in one list.**
    ///
    /// Split out so a test can read them without spawning anything:
    /// everything after this at the call site is working directory,
    /// environment, pipes and confinement. MEASURED by a mutation -- while
    /// `--tools` was appended to the `Command` inline, deleting it left the
    /// whole suite green, and it is the entire substance of #227. Same lesson
    /// `bridge_argv` already records one crate over.
    pub(crate) fn argv(
        &self,
        session: &str,
        resume: bool,
        sys_file: &Path,
        mcp_cfg: &Path,
    ) -> Vec<String> {
        // The skills' plugin, only when its manifest is there (see
        // `claude_argv`).
        let plugin = vilago_core::skills::plugin_dir(&self.cli.cfg);
        let plugin = vilago_core::skills::plugin_manifest(&plugin)
            .exists()
            .then_some(plugin);
        claude_argv(
            session,
            resume,
            self.cli.fork,
            sys_file,
            mcp_cfg,
            plugin.as_deref(),
            self.cli.model.as_deref(),
            self.native_tools,
            self.cli.effort.as_ref(),
        )
    }

    /// The process `hold` spawns, built but not started.
    ///
    /// **Split from the spawn so a test can read the real command**, rather
    /// than reading `argv` and trusting that something passes it along.
    /// MEASURED by a mutation: with `hold` assembling flags itself, replacing
    /// `cmd.args(self.argv(..))` with a hand-written list that quietly omits
    /// `--tools` left every test green -- because the tests read `argv` and
    /// nothing read the `Command`. That is the third time in this codebase a
    /// test of the helper missed the call site.
    pub(crate) fn command(
        &self,
        session: &str,
        resume: bool,
        sys_file: &Path,
        mcp_cfg: &Path,
    ) -> std::process::Command {
        // Its own process group, so `Live::end` reaches what it starts (#331);
        // confined, then the token -- all of it in `SpawnedCli::command`.
        self.cli.command(
            "CLAUDE_CONFIG_DIR",
            self.argv(session, resume, sys_file, mcp_cfg),
            self.oauth_token.as_ref(),
        )
    }
}

/// **Claude Code's tools that start work which goes on after the turn's
/// reply** (#1302), withheld from every turn by `--disallowedTools`.
///
/// Each brings the model back later, inside the same held process, after the
/// harness has taken the turn's `result` and closed its tool socket: what it
/// does then has no board, and its own `result` was read as the next turn's.
/// MEASURED 2026-10-29 with claude 2.1.311 against a stub of the API: a
/// `Monitor` and a `CronCreate` each produced a second `result` (8.6 s and
/// 24.4 s after the first), `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS` stopped
/// neither, and this flag removed all six ("No such tool available ... disabled
/// for this session, in subagents as well"). Background Bash and background
/// subagents are not tools; `SpawnedCli::command` turns those off.
///
/// **And the peer messaging, which starts a turn in another process**
/// (deploy's review of #1304, 3). Every process of one agent shares its
/// config folder, and that is what makes them peers: MEASURED 2026-10-29,
/// same binary and stub, two held processes with one `CLAUDE_CONFIG_DIR`
/// and the settings above. `ListAgents` in one listed the other, and a
/// `SendMessage` to it ("in that session's inbox") started a model turn
/// there with no turn of the harness's waiting, a second `result` the moment
/// it arrived -- this failure again, from one of the agent's rooms into
/// another. With
/// separate config folders `ListAgents` found nobody, whether `TMPDIR` was
/// shared or not, so another agent's process is not reachable this way. A
/// `SendMessage` to a finished subagent, a `fork` subagent, and a skill
/// with `context: fork` and `background: true` each ran in the foreground
/// and ended the turn on one `result`; they stay.
pub(crate) const OUTLIVES_A_TURN: [&str; 8] = [
    "Monitor",
    "CronCreate",
    "CronDelete",
    "CronList",
    "ScheduleWakeup",
    "Workflow",
    "SendMessage",
    "ListAgents",
];

/// **The `--settings` of every Claude Code process: hooks off, and
/// auto-compact on** (#2185). A long session compacts rather than fails, and
/// the harness says so itself instead of leaving it to the CLI's default,
/// which a claude update could change, or to the agent's own `.claude.json`,
/// which the agent can write: an `autoCompactEnabled: false` there is what
/// turned it off.
///
/// MEASURED 2026-12-12, claude 2.1.326, against a stub of the API (no model,
/// no key, no cost) that refuses the second turn of a held process with
/// `prompt is too long` and answers the summary request. The CLI then
/// summarises in place, a `compact_boundary` with trigger `auto` is written,
/// and the turn goes on. Under the flags as they were (`--setting-sources ""`
/// and `{"disableAllHooks":true}`):
/// - nothing set: it compacted;
/// - `.claude.json` with `autoCompactEnabled: false`: **it didn't**, and the
///   turn failed with "Prompt is too long";
/// - the same `.claude.json` and `--settings` with `autoCompactEnabled: true`:
///   it compacted, so `--settings` is read for it and beats `.claude.json`;
/// - `--settings` with `false`: it didn't (so the key is read from there);
/// - `DISABLE_AUTO_COMPACT` or `DISABLE_COMPACT` in the environment: it
///   didn't, and the variable beat `--settings` saying on. Neither may reach
///   the process: `SpawnedCli::command` leaves both out.
///
/// **Not measured:** the stub's usage numbers never made the CLI compact
/// before the API's refusal (the account's own feature flags aren't there), so
/// what ran is compaction on the refusal, recorded with trigger `auto`. The
/// threshold path wasn't run: that it reads the same setting and variables
/// is from the names in the CLI's binary, not from a run.
pub(crate) const SETTINGS: &str = "{\"disableAllHooks\":true,\"autoCompactEnabled\":true}";

/// **Every flag a Claude Code process is started with, from its parts**
/// (#1215): [`ClaudeCode::argv`] passes a turn's, and the nightly tool update
/// checks a new claude takes the same (`toolupdate::check`). `plugin` is the
/// skills' plugin, when its manifest is there.
#[allow(clippy::too_many_arguments)]
pub(crate) fn claude_argv(
    session: &str,
    resume: bool,
    fork: bool,
    sys_file: &Path,
    mcp_cfg: &Path,
    plugin: Option<&Path>,
    model: Option<&str>,
    native_tools: Option<&str>,
    effort: Option<&vilago_core::Effort>,
) -> Vec<String> {
    let mut a: Vec<String> = vec![
        "-p".into(),
        // The three that make the process read messages until its stdin
        // closes rather than exit after one. `--verbose` is not optional:
        // without it the CLI refuses `--output-format stream-json` under
        // `--print`.
        "--verbose".into(),
        "--input-format".into(),
        "stream-json".into(),
        "--output-format".into(),
        "stream-json".into(),
        if resume { "--resume" } else { "--session-id" }.into(),
        session.into(),
        "--append-system-prompt-file".into(),
        sys_file.to_string_lossy().into_owned(),
        "--permission-mode".into(),
        "bypassPermissions".into(),
        // Exactly our server and nothing inherited from the operator's own
        // configuration: --strict-mcp-config is what makes the list closed.
        "--strict-mcp-config".into(),
        "--mcp-config".into(),
        // The HELD PROCESS's own config, minted per process in `hold`
        // because the pointer it names is per process -- not a field on
        // this struct.
        mcp_cfg.to_string_lossy().into_owned(),
    ];
    // **A fork of the session resumed** (#2256 PR 3, D4), right after its
    // id: a new id and its own transcript, with the parent's copied in.
    // MEASURED on claude 2.1.352 (D1): the parent's file stayed as it was,
    // and two forks started together got two ids.
    if resume && fork {
        a.insert(8, "--fork-session".into());
    }
    // **Load none of the settings a turn can write** (#405). The config
    // dir and the workspace are both granted the turn read-write, and the
    // user, project and local settings sources live in them. MEASURED
    // 2026-09-27 on claude 2.1.281: a `settings.json` in either, with an
    // `env` block naming `ANTHROPIC_BASE_URL`, sent the login token's
    // Authorization header to a host of the writer's choosing; and a
    // `SessionStart` hook in either ran a command of the writer's choosing.
    // An empty `--setting-sources` refuses all three sources -- managed
    // settings and the `--settings` below still apply -- which closed the
    // redirect. `--settings` with `disableAllHooks` is the belt to that
    // suspenders: no source means no hooks, and this refuses them even if
    // a source is ever added back. The same `--settings` turns auto-compact
    // on, where an agent's `.claude.json` can't turn it off (`SETTINGS`).
    a.push("--setting-sources".into());
    a.push(String::new());
    a.push("--settings".into());
    a.push(SETTINGS.into());
    // **Nothing that keeps working after the turn** (#1302): one joined
    // value, so this variadic flag takes exactly one token.
    a.push("--disallowedTools".into());
    a.push(OUTLIVES_A_TURN.join(","));
    // **The skills, from a read-only plugin instead of the read-write
    // config dir** (#405): dropping the sources above also drops the
    // config dir's skills, so they move to a plugin `seed` writes beside
    // the config dir and the sandbox grants read-only. Added only when the
    // manifest is there, so a seed that failed leaves the agent working
    // without its skills rather than failing the turn on a missing plugin.
    if let Some(plugin) = plugin {
        a.push("--plugin-dir".into());
        a.push(plugin.to_string_lossy().into_owned());
    }
    if let Some(m) = model {
        a.push("--model".into());
        a.push(m.to_string());
    }
    // **The other half of the phase's tool bound** (#227). Absent, a phase
    // narrows the MCP surface and leaves `Bash`, `Read`, `Write` and
    // `Edit` untouched.
    // **`--tools` is VARIADIC**, so it swallows every following token that
    // does not begin with `-`. Raised in review on #240.
    //
    // Safe as written because the only thing appended after it is
    // `effort_args`, which is `["--effort", <level>]` -- `--effort` stops
    // the list -- and `argv` has no trailing positional, since the prompt
    // goes over stdin (#115). But that is an ORDERING property and nothing
    // here enforced it: a flag added below that takes a bare value would
    // be read as another tool name, silently, and the phase bound would
    // widen rather than fail.
    //
    // `no_bare_token_stands_alone_on_the_command_line` pins it.
    a.extend(Cli::Claude.builtin_tools_args(native_tools));
    a.extend(Cli::Claude.effort_args(effort));
    a
}

impl vilago_core::Runtime for ClaudeCode {
    /// **Out of band**: tools arrive over the MCP socket into
    /// `Registry::call`, and `Ask::tools` is `NoTools`. So the caller's
    /// surface counts nothing here and `tool_budget` bounds nothing -- which
    /// is what `TOOL_BUDGET`'s own doc means by "Routed runtimes only", and
    /// what makes `Answer::tool_calls: 0` exact rather than wrong.
    fn tool_reach(&self) -> vilago_core::ToolReach {
        vilago_core::ToolReach::OutOfBand
    }

    fn name(&self) -> &str {
        "claude-code"
    }

    /// The CLI stores the conversation. We hand it a session id and send only
    /// the message that just arrived.
    fn continuity(&self) -> vilago_core::Continuity {
        vilago_core::Continuity::Runtime
    }

    fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
        // **A fork of the trunk** (#2256 PR 3, D4): its own process, never
        // the trunk's held one, which is the trunk's turn's.
        if let (true, Some(parent)) = (self.cli.fork, ask.handle) {
            return self.fork(parent, &ask);
        }
        // A session id we have is resumed; otherwise one is minted and handed
        // back to be stored. `--session-id` REFUSES an id that already has a
        // session, permanently, and reports it as a generic stream error -- so
        // an id is only ever minted when there is nothing to resume.
        let (session, resume) = match ask.handle {
            Some(h) => (h.to_string(), true),
            None => (new_uuid(), false),
        };

        // A runtime that keeps the conversation is sent history only to start
        // it. history_to_send decides that; this just renders what it was given.
        let mut text = room_so_far(ask.history);
        text.push_str(ask.message);

        let built_from = self.built_from(ask.system);
        reap_idle_agents();

        let held = {
            let mut m = held_agents().lock().expect("the held agents");
            match m.remove(&session) {
                // Started from something this turn no longer matches, so it
                // cannot answer this turn. **The system prompt is the one that
                // moves**: `--append-system-prompt-file` is read at startup, so
                // a held process cannot be told that the persona was edited,
                // that a peer joined the room, or that an address changed.
                // `Codex::ask` documents that same freeze as a cost of a
                // resumed thread; here it is recycled instead of lived with.
                Some(mut l) if l.built_from != built_from => {
                    l.end();
                    None
                }
                other => other,
            }
        };
        // **Only an inherited process gets a second chance.** One that was just
        // spawned and will not answer is a real failure -- a bad model name, a
        // missing login -- and retrying it would turn a broken configuration
        // into two spawns on every turn for ever instead of one error.
        let inherited = held.is_some();
        let mut live = match held {
            Some(l) => l,
            None => self.hold(&session, resume, ask.system)?,
        };

        let within = self.cli.deadline();
        let began = std::time::Instant::now();
        let stop = self.cli.stop.as_ref();
        // **What the plan said this turn** (#2256 D9), handed up on every way
        // out of the ask.
        let mut noting = crate::holds::Noting {
            cell: self.cli.rate.as_ref(),
            rates: Vec::new(),
        };
        let said = match live.say_seeing(
            &text,
            ask.images,
            &self.sock,
            within,
            stop,
            &mut noting.rates,
        ) {
            Ok(s) => s,
            // **Not one that ran out of time** (#585): that process was
            // working, and a fresh one would spend the ceiling again.
            // **Nor a refusal** (#957), which the service would only repeat.
            Err(e) if asks_again(&e, inherited) => {
                live.end();
                // **Not for a turn stopped meanwhile** (#1296, step 1): the
                // process died on its own after the stop, and a fresh one
                // would be spawned only for its first look to end it.
                if let Some(why) = stop.and_then(vilago_core::stop::Stop::acted_on) {
                    return Err(anyhow::Error::new(why));
                }
                // **With the time that's left** (#1523 B4): the turn has one
                // ceiling, and the fresh process isn't given a second.
                let left = within.saturating_sub(began.elapsed());
                if left.is_zero() {
                    return Err(e);
                }
                // `--resume`, not `--session-id`: this session had a process,
                // so the CLI has already written its transcript, and minting
                // the same id twice is the permanent refusal named above.
                let mut fresh = self.hold(&session, true, ask.system)?;
                match fresh.say_seeing(&text, ask.images, &self.sock, left, stop, &mut noting.rates)
                {
                    Ok(s) => {
                        live = fresh;
                        s
                    }
                    Err(e) => {
                        fresh.end();
                        return Err(gone_session(e, true));
                    }
                }
            }
            Err(e) => {
                live.end();
                return Err(gone_session(e, resume && !inherited));
            }
        };

        // **A ring note's process isn't kept** (#1023): its config folder
        // goes with the turn.
        if self.cli.throwaway.is_some() {
            live.end();
        } else {
            held_agents()
                .lock()
                .expect("the held agents")
                .insert(session.clone(), live);
        }

        Ok(vilago_core::Answer {
            // **Nothing, and that is not an omission.** This runtime keeps its
            // own conversation and is resumed by id, so it has already stored
            // the turn. Reporting entries here would give the agent two copies
            // of everything it said.
            added: Vec::new(),
            text: said.trim().to_string(),
            // Handed back whether it was minted or resumed: the caller stores
            // it, and storing it after the FIRST successful spawn is what stops
            // a later turn minting the same id twice.
            handle: Some(session),
            // NOT zero-with-a-shrug: this adapter does not read usage, and
            // None says exactly that. The invocation is `--output-format
            // stream-json` (`argv`), not plain text as this comment used to
            // say (#586), and its `result` line may well carry usage -- not
            // checked, because nothing in the harness reads `Answer::usage`:
            // it is not tracked, and the providers keep that record.
            usage: None,
            // Exact. This runtime reaches the registry over MCP and never calls
            // back through Ask::tools, so nothing went through that surface.
            tool_calls: 0,
        })
    }
}

impl ClaudeCode {
    /// **A turn on a fork of `parent`** (#2256 PR 3, D4): `--resume <parent>
    /// --fork-session`, sent the message alone, since the fork holds the
    /// trunk's conversation. Its new id is the one the CLI says, and is
    /// handed back as the row's branch.
    ///
    /// **When the fork can't be made**, a process that ends before saying
    /// anything, the turn starts a new session seeded from the chat, as any
    /// first turn is (the fallback in D4). A refusal, a stop or the ceiling
    /// isn't a fork that failed, and is the turn's.
    fn fork(&self, parent: &str, ask: &vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
        reap_idle_agents();
        let within = self.cli.deadline();
        let began = std::time::Instant::now();
        let stop = self.cli.stop.as_ref();
        // As in `ask`: what the plan said, handed up however this ends.
        let mut noting = crate::holds::Noting {
            cell: self.cli.rate.as_ref(),
            rates: Vec::new(),
        };
        let seen = &mut noting.rates;
        let forked = self.hold(parent, true, ask.system).and_then(|mut live| {
            match live.say_seeing(ask.message, ask.images, &self.sock, within, stop, seen) {
                Ok(said) => Ok((live, said)),
                Err(e) => {
                    live.end();
                    Err(e)
                }
            }
        });
        let (mut live, said, session) = match forked {
            Ok((live, said)) => {
                let id = live.session_seen.clone().filter(|id| id != parent);
                if id.is_none() {
                    println!(
                        "vilago: a forked work session didn't say its own id, so it isn't kept, \
                         and its row's next turn forks again (#2256)"
                    );
                }
                (live, said, id)
            }
            Err(e)
                if fork_failed(&e)
                    && stop.and_then(vilago_core::stop::Stop::acted_on).is_none() =>
            {
                let left = within.saturating_sub(began.elapsed());
                if left.is_zero() {
                    return Err(e);
                }
                println!(
                    "vilago: a work session couldn't be forked, so the turn starts a new one, \
                     seeded from the chat (#2256): {}",
                    vilago_core::text::one_line(&format!("{e:#}"), 200)
                );
                let session = new_uuid();
                let mut text = room_so_far(ask.history);
                text.push_str(ask.message);
                let mut live = self.hold(&session, false, ask.system)?;
                let said = match live.say_seeing(
                    &text,
                    ask.images,
                    &self.sock,
                    left,
                    stop,
                    &mut noting.rates,
                ) {
                    Ok(s) => s,
                    Err(e) => {
                        live.end();
                        return Err(e);
                    }
                };
                (live, said, Some(session))
            }
            Err(e) => return Err(e),
        };
        match &session {
            Some(id) if self.cli.throwaway.is_none() => {
                held_agents()
                    .lock()
                    .expect("the held agents")
                    .insert(id.clone(), live);
            }
            _ => live.end(),
        }
        Ok(vilago_core::Answer {
            added: Vec::new(),
            text: said.trim().to_string(),
            handle: session,
            usage: None,
            tool_calls: 0,
        })
    }

    /// Everything the command line is built from, as one string to compare.
    ///
    /// A held process cannot be rebuilt, so this is what says whether the one
    /// we kept is the one this turn needs. Compared, never parsed.
    ///
    /// **The sandbox is not in here, and that is not an oversight.**
    /// `BuiltSandbox` is the workspace grant plus the room grant, and a session
    /// id is one (agent, room, phase) -- so two turns that agree on this string
    /// are in the same room and were confined the same way.
    ///
    /// **Neither is `sock`**, for the opposite reason: it changes every turn,
    /// and a process recycled every turn is the feature undone. The bridge
    /// reaches the current turn's socket through this process's pointer file
    /// instead -- see `Live::pointer`.
    pub(crate) fn built_from(&self, system: &str) -> String {
        use std::fmt::Write as _;
        let mut s = String::new();
        // \u{1} rather than a space or a comma, which both occur in paths and
        // in environment values. Not claimed to be unforgeable: every field
        // here is built by the harness from its own configuration, and nothing
        // a room can say reaches it.
        let _ = write!(
            s,
            "{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}\u{1}{:?}\u{1}{:?}\u{1}{}",
            self.cli.bin.display(),
            self.cli.ws.display(),
            self.cli.cfg.display(),
            self.cli.tmp.display(),
            self.sockdir.display(),
            self.cli.model,
            self.cli.effort,
            self.cli.path,
        );
        // A held process is per session and a phase is part of a session key,
        // so two phases already take two processes. In here anyway, because
        // `built_from` is what the recycle decision reads and a process
        // answering for a phase it was not started for is the failure this
        // whole comparison exists to prevent (#227).
        let _ = write!(s, "\u{1}{:?}", self.native_tools);
        let _ = write!(s, "\u{1}{}", self.tools_served);
        // One requester per held process (#1149), and in person or not
        // (#1180's review, M1): see `requester` and `unattended`.
        let _ = write!(s, "\u{1}{:?}\u{1}{}", self.requester, self.unattended);
        for (k, v) in &self.cli.environment {
            let _ = write!(s, "\u{1}{k}={v}");
        }
        let _ = write!(s, "\u{1}{system}");
        s
    }

    /// Start a CLI process and keep it, instead of running one to completion.
    ///
    /// The flags are the one-shot path's plus the three that make the process
    /// read messages until its stdin closes rather than exit after one.
    /// `--verbose` is not optional: without it the CLI refuses
    /// `--output-format stream-json` under `--print`, which
    /// `efforts::ask_claude` found first.
    ///
    /// MEASURED 2026-09-22 on `claude 2.1.278`, two messages to one process:
    /// the CLI reported `duration_ms` 1529 and 1234, against 3162-4902ms wall
    /// for the one-shot path on the same box and the same trivial prompt. The
    /// gap is the CLI's own startup -- `fork`/`exec` alone is 11ms, and a
    /// `--resume` of a 214KB transcript is no slower than a fresh session, so
    /// it is neither process creation nor the transcript.
    pub(crate) fn hold(&self, session: &str, resume: bool, system: &str) -> Result<Live> {
        // **The message and the system prompt do not go on the argv** -- #115.
        //
        // `/proc` is granted read-only to every confined agent and there is no
        // PID namespace, so `/proc/<pid>/cmdline` is readable by any agent that
        // can run a command. With one human that is your own agents reading
        // your own prompts; with two it is one person's agent reading another
        // person's messages, verbatim, through the grant the multi-human design
        // names as the partition.
        //
        // The file goes in this instance's own TMPDIR, inside its workspace.
        // That is what keeps it private: no other instance's ruleset names that
        // path. Anywhere shared would move the leak rather than close it.
        //
        // **Removed when the process is, not when the turn is.** It is read at
        // startup, and with a held process startup is no longer the end of the
        // first turn -- deleting it here would delete it out from under a
        // process that has not read it yet.
        //
        // **Not a plain write** (deploy's review of #608): `tmp` is the agent's
        // to write, and it can learn its session id from its own transcripts,
        // so a link planted at this name would have the system prompt written
        // wherever it points, at the next start of this session.
        let tmp_dir = self.cli.tmp_handle()?;
        let sys_file = crate::turn_spawned::write_in(
            &tmp_dir,
            &self.cli.tmp,
            // **A fork's own** (#2256 PR 3): the parent's name is its held
            // process's, removed when that process is.
            &if resume && self.cli.fork {
                format!("system-{session}-fork-{}.txt", short_nonce())
            } else {
                format!("system-{session}.txt")
            },
            system.as_bytes(),
        )
        .with_context(|| format!("write the system prompt for {session}"))?;

        // **One pointer and one MCP config per PROCESS.** The CLI reads
        // `--mcp-config` once, at startup, and spawns the bridge then, so the
        // bridge is pinned to whatever that file named -- which is why it names
        // a pointer rather than a socket. The pointer is minted here, with the
        // process, and only the turn that currently owns the process writes to
        // it: `ask` takes the process out of the map for the length of a turn,
        // so there is exactly one such turn.
        //
        // Not named after the session key, which was the first attempt and was
        // wrong -- see `Live::pointer` for what shares one.
        //
        // Named here and not written: `say` writes it before every message,
        // the first included, and the bridge reads it only for a request,
        // retrying one that is not there yet.
        let nonce = short_nonce();
        // In this turn's own folder (#1149), which this process's sandbox --
        // the turn's -- is granted and no other turn's is.
        let pointer = self.ptr.path().join(format!("held-{nonce}.current"));
        // The same, though a random name leaves nothing to plant a link at in
        // advance: the config directory is the agent's to write too.
        let mcp_cfg = write_in_agent_dir(
            &self.cli.cfg,
            &format!("mcp-{nonce}.json"),
            &serde_json::to_vec_pretty(&vilago_mcp::mcp_config(
                &std::env::current_exe()?,
                &pointer,
            ))?,
        )?;

        let mut cmd = self.command(session, resume, &sys_file, &mcp_cfg);
        // **The sandbox's `mxr` dials this process's pointer** (#895), the
        // one its bridge dials, so a held process's shell reaches each turn.
        cmd.env(crate::cli::TOOLS_POINTER, &pointer);
        let child = {
            let mut cmd = cmd;
            cmd.spawn()
                .with_context(|| format!("spawning {}", self.cli.bin.display()))?
        };
        let mut live = Live::over(child, self.built_from(system), sys_file, pointer, mcp_cfg)?;
        if let (Ok(mut l), Some(pid)) = (live.label.lock(), live.child.as_ref().map(|c| c.id())) {
            *l = format!("held agent {session} (pid {pid})");
        }
        live.sys_dir = Some(tmp_dir);
        live.folder = Some(self.ptr.clone());
        Ok(live)
    }
}

impl Live {
    /// **The proxy grant this process's environment holds**: its turn's name,
    /// read from what it was built from, which holds its `HTTPS_PROXY`.
    fn grant(&self) -> Option<&str> {
        self.built_from
            .split('\u{1}')
            .find_map(|f| f.strip_prefix("HTTPS_PROXY="))
            .and_then(crate::proxy::grant_named)
    }

    /// Wire a spawned process up as a held agent.
    ///
    /// Split from `hold` so that a test can drive the protocol with a stand-in
    /// process and no model: everything below this line is pipes and threads,
    /// and none of it is about the Claude CLI in particular.
    pub(crate) fn over(
        mut child: std::process::Child,
        built_from: String,
        sys_file: PathBuf,
        pointer: PathBuf,
        mcp_cfg: PathBuf,
    ) -> Result<Self> {
        // The group id is the child pid: each spawned CLI leads its own
        // group (`process_group(0)` in `command`).
        let group = child.id() as i32;
        let stdin = child.stdin.take().context("the agent has no stdin")?;
        let stdout = child.stdout.take().context("the agent has no stdout")?;
        let stderr = child.stderr.take().context("the agent has no stderr")?;

        let (tx, lines) = std::sync::mpsc::channel();
        let waiting = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let between = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let label = std::sync::Arc::new(std::sync::Mutex::new(format!("held agent pid {group}")));
        {
            let (waiting, between, label) = (waiting.clone(), between.clone(), label.clone());
            std::thread::spawn(move || {
                use std::io::BufRead;
                for line in std::io::BufReader::new(stdout)
                    .lines()
                    .map_while(Result::ok)
                {
                    // **Output with no turn waiting** (#1302): counted, and
                    // logged by its kind and length, never its text.
                    //
                    // **Counted once it is queued, never before** (deploy's
                    // review of #1304, 1): counted first, a reader could see
                    // the count, drain, and find the channel still empty, and
                    // the line would then answer the next turn. Whether a turn
                    // was waiting is read when the line arrives.
                    let unasked = !waiting.load(std::sync::atomic::Ordering::SeqCst);
                    let (kind, len) = if unasked {
                        let kind: String = serde_json::from_str::<serde_json::Value>(&line)
                            .ok()
                            .and_then(|v| v.get("type")?.as_str().map(str::to_string))
                            .unwrap_or_else(|| "unparsed".into())
                            .chars()
                            .take(24)
                            .collect();
                        (kind, line.len())
                    } else {
                        (String::new(), 0)
                    };
                    if tx.send(line).is_err() {
                        break;
                    }
                    if unasked {
                        between.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        println!(
                            "vilago: {}: printed with no turn waiting: a {kind} line, {len} bytes",
                            label.lock().map(|l| l.clone()).unwrap_or_default()
                        );
                    }
                }
            });
        }
        let errs = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let errs_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            // Drained rather than left: **a full stderr pipe stops the child**.
            // The one-shot path never had to arrange this because
            // `wait_with_output` drains both pipes itself.
            let errs = std::sync::Arc::clone(&errs);
            let done = std::sync::Arc::clone(&errs_done);
            std::thread::spawn(move || {
                use std::io::BufRead;
                for line in std::io::BufReader::new(stderr)
                    .lines()
                    .map_while(Result::ok)
                {
                    if let Ok(mut e) = errs.lock() {
                        e.push_str(&line);
                        e.push('\n');
                    }
                }
                done.store(true, std::sync::atomic::Ordering::SeqCst);
            });
        }

        Ok(Live {
            child: Some(child),
            stdin,
            lines,
            waiting,
            between,
            label,
            errs,
            errs_done,
            built_from,
            sys_file,
            sys_dir: None,
            pointer,
            folder: None,
            mcp_cfg,
            last: std::time::Instant::now(),
            session_seen: None,
            _group: SPAWNED.hold(group),
        })
    }
}

/// What has been said in this room, for a runtime that needs to be told.
pub(crate) fn history_for(who: &Who, tail: &[vilago_core::Event]) -> Vec<vilago_core::Exchange> {
    let skip = vilago_core::retracted(tail);
    // Attachments that landed after their message. See `EventKind::Arrived`.
    let here = vilago_core::event::arrived(tail);
    // **An agent's reply is in the timeline twice.** Once as its own
    // `TurnOutcome` when it speaks, and again as a `Said` when the mail copy
    // reaches another account and `on_message` resolves the sender to a
    // registry instance. Both carry the same text and, since #63 gave `Said` an
    // `Actor::Agent` arm, the same speaker -- so a routed prompt held the
    // agent's own last answer twice, identical, both `assistant`. MEASURED
    // 2026-09-20 on two live rooms: 93 and 183 distinct texts appearing as
    // both kinds.
    //
    // **Only a `Said` against an earlier `TurnOutcome`, never against another
    // `Said`.** An agent legitimately repeats itself -- MEASURED in the same
    // sweep, a call greeting appearing three times across three calls, every
    // one a real thing it said -- and deduping those would delete conversation
    // rather than an echo.
    //
    // Text, because there is nothing else: `TurnOutcome` carries no `MsgRef`,
    // so the two copies share no id. Self-limiting in the case that matters --
    // a reply with an attachment renders its media into the text and will not
    // match the plain reply, so it is kept.
    let mut spoken_by_agent: std::collections::HashSet<(InstanceKey, String)> =
        std::collections::HashSet::new();
    let mut out = Vec::new();
    for ev in tail {
        if skip.contains(&ev.seq) {
            continue;
        }
        match &ev.kind {
            EventKind::Said { parts, msg, .. } => {
                // **An agent can say something too**, and does on a call: ADR
                // 0008 §5 writes each utterance to the timeline as it arrives,
                // and ADR 0007 §2 says a call is a session and not a turn, so
                // those are `Said` rather than a run of `TurnOutcome`s.
                // Without this arm the agent's own words come back as
                // "someone", which is the attribution bug
                // `another_agents_words_are_attributed_to_it_and_not_to_you`
                // one actor along.
                if let Actor::Agent { instance } = &ev.actor {
                    let said = vilago_core::event::what_was_said_knowing(
                        parts,
                        msg.as_ref().and_then(|m| here.get(&m.rfc724)),
                    );
                    // The mail copy of a reply this agent already made. See the
                    // `spoken_by_agent` note above.
                    if spoken_by_agent.contains(&(instance.clone(), said.clone())) {
                        continue;
                    }
                    let ours = instance == &who.key;
                    out.push(vilago_core::Exchange {
                        speaker: if ours {
                            "you".into()
                        } else {
                            // **The name the room shows**, the same as
                            // `turn_text` and the triage builder. An agent told
                            // its colleague is "j2" cannot match that against
                            // the "Du - j2" on every line the colleague speaks.
                            who.humans.shown(&instance.agent)
                        },
                        text: said,
                        ours,
                    });
                    continue;
                }
                let name = match &ev.actor {
                    Actor::Person { address, key } => line_speaker(address, key.as_deref(), who),
                    // A note the harness wrote into the room (#2004).
                    Actor::Harness => "the harness".to_string(),
                    _ => "someone".to_string(),
                };
                let body = vilago_core::event::what_was_said_knowing(
                    parts,
                    msg.as_ref().and_then(|m| here.get(&m.rfc724)),
                );
                out.push(vilago_core::Exchange {
                    speaker: name,
                    text: if body.trim().is_empty() {
                        "[sent something with no text]".into()
                    } else {
                        body
                    },
                    ours: false,
                });
            }
            EventKind::TurnOutcome {
                instance,
                reply: Some(r),
                ok: true,
                ..
            } => {
                // **This copy is the one that survives**, so the mail copy of
                // it below is dropped rather than this one. It comes first and
                // it is the agent's own record of what it said.
                spoken_by_agent.insert((instance.clone(), r.clone()));
                let ours = instance == &who.key;
                out.push(vilago_core::Exchange {
                    speaker: if ours {
                        "you".into()
                    } else {
                        // **As the room shows it, as the `Said` arm above does**
                        // (`Humans::shown`, so a renamed agent too). This
                        // was the bare serial, so the same agent appeared under
                        // two names in one prompt -- "j1" from its own turn and
                        // "Unu - j1" from the mail copy. Harmless while both
                        // copies were present and confusing nobody; the dedup
                        // makes this the only name that reaches the prompt, so
                        // it has to be the one the room shows.
                        who.humans.shown(&instance.agent)
                    },
                    text: r.clone(),
                    ours,
                });
            }
            _ => {}
        }
    }
    out
}

/// **Whether a stored session may be resumed with the tools served now**
/// (#521). Not when a tool it began with changed or is gone: a resumed session
/// keeps the description and schema it recorded (MEASURED 2026-09-29 on claude
/// 2.1.280, with deferred loading on and off). Yes when tools were only added:
/// the CLI announces them on resume and the model loads them (MEASURED the same
/// day). A removal is not measured, and is treated as a change.
///
/// A session stored before per-tool digests (`had` is `None`) resumes while
/// the whole list's digest still matches (#421), and not otherwise.
///
/// `Err` says which tool, for the log.
pub(crate) fn tools_allow_resume(
    had: Option<&std::collections::BTreeMap<String, String>>,
    had_digest: Option<&String>,
    now: &std::collections::BTreeMap<String, String>,
    now_digest: &str,
) -> Result<(), String> {
    let Some(had) = had else {
        return match had_digest {
            Some(d) if d == now_digest => Ok(()),
            _ => Err("the tools it began with have changed".into()),
        };
    };
    for (name, print) in had {
        match now.get(name) {
            None => return Err(format!("its tool {name} is gone")),
            Some(p) if p != print => return Err(format!("its tool {name} has changed")),
            Some(_) => {}
        }
    }
    Ok(())
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Sessions {
    #[serde(default)]
    pub(crate) by_key: std::collections::BTreeMap<String, String>,
    /// **The tools each session began with**, as `Registry::digest` gives
    /// them (#421). A session is resumed only while its phase serves the
    /// same tools: the CLI keeps the schemas it recorded, so a resumed session
    /// would go on offering what an upgrade replaced. A session stored before
    /// this has none, and starts fresh on its next turn.
    #[serde(default)]
    pub(crate) tools_by_key: std::collections::BTreeMap<String, String>,
    /// **The same tools, one digest per tool** (#521), as `Registry::prints`
    /// gives them. What [`tools_allow_resume`] compares. `tools_by_key` is
    /// still written beside it, so a harness from before this resumes these
    /// sessions after a rollback.
    #[serde(default)]
    pub(crate) prints_by_key:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    /// **Which CLI recorded each handle**, as `Cli::label` gives it (#497).
    /// A handle is resumed only by the CLI that recorded it. The key names the
    /// room, the agent and the phase, but not the runtime, so after an agent
    /// was switched from claude-code to codex the next turn handed Claude's
    /// session id to `codex exec resume`. A session stored before this has
    /// none, and starts fresh on its next turn, as #421's did.
    #[serde(default)]
    pub(crate) cli_by_key: std::collections::BTreeMap<String, String>,
}

/// Each agent's runtime-side conversation handle, per room.
pub(crate) fn sessions(home: &Path) -> json::Store<Sessions> {
    json::Store::new(home.join("sessions.json"))
}

/// A UUIDv4. `--session-id` refuses anything else, and claude exits at once --
/// the next write to its stdin is then a broken pipe rather than an error that
/// names the cause.
pub(crate) fn new_uuid() -> String {
    let mut b = [0u8; 16];
    getrandom(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: Vec<String> = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        h[0..4].join(""),
        h[4..6].join(""),
        h[6..8].join(""),
        h[8..10].join(""),
        h[10..16].join("")
    )
}

#[cfg(test)]
mod held_agents {
    use super::{
        end_held_with_grant, held_agents, reap_idle_agents, Live, ReplyTimedOut, HELD_IDLE_SECS,
    };

    /// A reply bound longer than any test waits: the deadline these tests do
    /// not exercise.
    const LONG: std::time::Duration = std::time::Duration::from_secs(3600);

    /// **The most a test waits for a stand-in to get somewhere** (#1994): a
    /// line read, a file written, a process gone. Each wait ends as soon as
    /// it does, so this costs nothing on a quiet box. It's long for a build
    /// box busy with other builds, where waits of 2 s and 5 s ran out.
    const SETTLE: std::time::Duration = std::time::Duration::from_secs(15);
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    /// Whether `pid` has stopped running: gone, or a zombie waiting for
    /// whoever it was re-parented to. Polled, because that reaper runs on
    /// its own time.
    fn gone(pid: u32) -> bool {
        let until = std::time::Instant::now() + SETTLE;
        loop {
            let dead = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                Err(_) => true,
                // The state follows the `(comm)` field, which can hold spaces.
                Ok(st) => st
                    .rsplit_once(')')
                    .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')),
            };
            if dead || std::time::Instant::now() > until {
                return dead;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Wait for a file the stand-in writes once it has started.
    fn written(f: &std::path::Path) -> String {
        let until = std::time::Instant::now() + SETTLE;
        loop {
            if let Ok(s) = std::fs::read_to_string(f) {
                if s.ends_with('\n') {
                    return s;
                }
            }
            assert!(
                std::time::Instant::now() < until,
                "{} was never written",
                f.display()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        vilago_core::test_support::scratch(&format!("vilago-held-{name}"))
    }

    /// **Ending a held process ends what it started** (#331).
    ///
    /// An answer or work turn keeps the CLI's built-in tools, so a Bash
    /// `run_in_background` command is a child of the CLI. Killing the CLI
    /// alone left that child running until the service stopped.
    ///
    /// The command ignores SIGTERM -- an ignored signal stays ignored across
    /// `exec` -- so only the SIGKILL to the group can end it.
    #[test]
    fn ending_a_held_process_ends_what_it_started() {
        let d = scratch("tree");
        let bg = d.join("bg.pid");
        let mut a = stand_in(&format!(
            "(trap '' TERM; exec sleep 300) & echo $! > {}; while read -r _; do :; done",
            bg.display()
        ));
        let pid: u32 = written(&bg).trim().parse().expect("a pid");
        a.end();
        assert!(gone(pid), "the background command {pid} is still running");
    }

    /// **`has_exited` sees an exit and leaves the process unreaped.** Reaping
    /// it would free its pid -- the group id -- before `stop_group` sends the
    /// group SIGKILL, and a new process could have been given that pid. The
    /// running child is the control: a helper that always said "exited"
    /// would skip `END_GRACE` and SIGKILL a process mid-exit.
    #[test]
    fn an_exit_is_seen_without_reaping_it() {
        let mut running = Command::new("sh")
            .arg("-c")
            .arg("sleep 60")
            .spawn()
            .expect("sh");
        assert!(
            !super::has_exited(running.id() as libc::pid_t),
            "a running child is not exited"
        );
        let _ = running.kill();
        let _ = running.wait();

        let mut done = Command::new("sh")
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .expect("sh");
        let pid = done.id();
        let until = std::time::Instant::now() + SETTLE;
        while !super::has_exited(pid as libc::pid_t) {
            assert!(
                std::time::Instant::now() < until,
                "{pid} was never seen to exit"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        assert!(
            stat.rsplit_once(')')
                .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')),
            "{pid} is still a zombie, so its pid is still reserved: {stat:?}"
        );
        let _ = done.wait();
    }

    /// **Asked first, then killed.** SIGTERM reaches the group before SIGKILL,
    /// so the CLI gets to stop its own children and flush what it keeps.
    #[test]
    fn a_held_process_is_asked_to_stop_before_it_is_killed() {
        let d = scratch("term");
        let (up, f) = (d.join("up"), d.join("got"));
        let mut a = stand_in(&format!(
            "trap 'echo term > {f}; exit 0' TERM; echo up > {up}; \
             while :; do sleep 1; done",
            f = f.display(),
            up = up.display()
        ));
        written(&up);
        a.end();
        assert_eq!(
            std::fs::read_to_string(&f).unwrap_or_default(),
            "term\n",
            "the process was sent SIGTERM before SIGKILL"
        );
    }

    /// **A process that leads no group still ends**, rather than `end`
    /// blocking in `wait` for ever: every group signal fails with ESRCH, so
    /// only the SIGKILL to the process itself reaches it.
    #[test]
    fn a_process_that_leads_no_group_still_ends() {
        let child = Command::new("sh")
            .arg("-c")
            .arg("sleep 60")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("sh");
        let pid = child.id();
        let d = scratch("nogroup");
        let mut a = Live::over(
            child,
            "unchanged".into(),
            d.join("sys.txt"),
            d.join("p.current"),
            d.join("mcp.json"),
        )
        .expect("wiring");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            a.end();
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_secs(20)).is_ok(),
            "end never returned"
        );
        assert!(gone(pid), "{pid} is still running");
    }

    /// **The housekeeping tick ends idle agents** (#330), off the event loop.
    ///
    /// A source check, because the call is inside `run`'s loop and nothing in
    /// the suite drives that loop. Scoped to the one `select!` arm, which
    /// runs the tick's jobs (#1696): one job on `tick::JOBS` makes the call,
    /// once, and `tick::housekeeping` runs it. The needles are put together
    /// here so this test's own text cannot match them.
    #[test]
    fn the_housekeeping_tick_ends_idle_agents() {
        let src = crate::source();
        let arm = ["_ = housekeeping", ".tick() => {"].concat();
        let next = ["_ = scheduler", ".tick() => {"].concat();
        let start = src.find(&arm).expect("the housekeeping arm");
        let len = src[start..].find(&next).expect("the arm after it");
        let runs = ["crate::tick::house", "keeping("].concat();
        assert!(
            src[start..start + len].contains(&runs),
            "the housekeeping arm no longer runs the tick's jobs"
        );
        // A function's body, from `source()`, which takes `pub(crate) ` out.
        let body = |head: &str| -> &'static str {
            src.split_once(head)
                .and_then(|(_, rest)| rest.split_once("\n}\n"))
                .map(|(b, _)| b)
                .unwrap_or_else(|| panic!("{head} moved; this test is now blind"))
        };
        let call = ["tokio::task::spawn_blocking(reap_idle", "_agents);"].concat();
        let making: Vec<&str> = crate::tick::JOBS
            .iter()
            .copied()
            .filter(|job| body(&["fn ", job, "("].concat()).contains(&call))
            .collect();
        assert_eq!(
            making.len(),
            1,
            "the housekeeping tick no longer ends idle agents on the blocking pool"
        );
        let job = making[0];
        assert_eq!(body(&["fn ", job, "("].concat()).matches(&call).count(), 1);
        assert!(
            body(&["async fn house", "keeping("].concat()).contains(&[job, "("].concat()),
            "the tick no longer runs {job}"
        );
    }

    /// A process that stands in for the CLI.
    ///
    /// **No model and no Claude**: everything these tests exercise is the pipe
    /// protocol -- send one JSON line, read until a `result` -- and a shell
    /// loop speaks it exactly as well as the real thing, in milliseconds, on a
    /// box with no login.
    /// A socket path for `say` to point at. Never dialled by these tests --
    /// what they check is that the pointer was WRITTEN, which is the half a
    /// mutation could delete silently.
    fn sock() -> vilago_mcp::Endpoint {
        vilago_mcp::Endpoint {
            path: "/run/vilago/this-turn.sock".into(),
            secret: "0123456789abcdef".into(),
        }
    }

    fn stand_in(script: &str) -> Live {
        // Its own group, as `ClaudeCode::command` spawns the real one.
        let child = Command::new("sh")
            .arg("-c")
            .arg(script)
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("sh");
        // A scratch directory per stand-in, because `say` writes the pointer
        // and the tests read it back. Counted rather than named after the
        // test, so adding one does not mean remembering to pick a new name.
        static NTH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let d = vilago_core::test_support::scratch_root().join(format!(
            "vilago-held-{}-{}",
            std::process::id(),
            NTH.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&d).expect("scratch");
        Live::over(
            child,
            "unchanged".into(),
            d.join("system.txt"),
            d.join("p.current"),
            d.join("mcp.json"),
        )
        .expect("wiring the stand-in up")
    }

    /// **A `Live` registers its group in `SPAWNED` for its lifetime** (#434):
    /// present while it is held, gone once it is dropped, so a stop reaches a
    /// process whether it is in the map or on a turn's stack.
    #[test]
    fn a_live_is_in_the_spawned_set_until_it_is_dropped() {
        let a = stand_in("while read -r _; do :; done");
        let g = a.child.as_ref().unwrap().id() as i32;
        assert!(
            super::SPAWNED.keys().contains(&g),
            "a held process is not registered"
        );
        drop(a);
        assert!(
            !super::SPAWNED.keys().contains(&g),
            "a dropped process stayed registered"
        );
    }

    /// **The stop signal reaches a spawned group**, including one whose leader
    /// ignores SIGTERM only through its own children (#434). `stop_group_id`
    /// SIGTERMs the group; a plain `sleep` in it dies.
    #[test]
    fn stop_group_id_signals_a_live_group() {
        let a = stand_in("exec sleep 300");
        let g = a.child.as_ref().unwrap().id() as i32;
        super::stop_group_id(g);
        // The stand-in's own end (Drop) would SIGKILL it regardless, so prove
        // the SIGTERM landed by watching it exit before we drop it.
        let until = std::time::Instant::now() + SETTLE;
        while !super::has_exited(g) {
            assert!(
                std::time::Instant::now() < until,
                "the group ignored SIGTERM"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        drop(a);
    }

    /// A token whose runtime ends itself, as `Place::start` marks Claude
    /// Code's (#1296, step 1).
    fn ending_itself() -> vilago_core::stop::Stop {
        let s = vilago_core::stop::Stop::new();
        s.set_mode(vilago_core::stop::Mode::EndsItself);
        s
    }

    fn a_cancel() -> vilago_core::stop::Cause {
        vilago_core::stop::Cause {
            by: "Yuki".into(),
            how: vilago_core::stop::How::Cancelled,
        }
    }

    /// **Whether `pid` was reaped**, not only exited: `waitid` says ECHILD,
    /// no child of ours by that pid. `has_exited` can't tell the two apart,
    /// because it waits with `WNOWAIT` and so is true of a zombie too.
    fn reaped(pid: i32) -> bool {
        // SAFETY: waitid writes only into `info`, which is zeroed and owned here.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let r = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        r == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD)
    }

    /// Well under `LONG`, so a stop that isn't seen fails the test with a
    /// timeout rather than holding it for an hour, and well over [`SETTLE`],
    /// which a stop that is seen ends within (#1994).
    const BOUNDED: std::time::Duration = std::time::Duration::from_secs(60);

    /// **A stop set before `say` starts is caught at its top** (#1296, step
    /// 1): the turn is `Superseded`, and the process is ended and reaped, with
    /// nothing written to it. No pause point inside `ClaudeCode::ask` is
    /// needed to reach it.
    #[test]
    fn a_stop_before_say_is_caught_at_its_top() {
        let mut a = stand_in(
            r#"while read -r _; do
                 echo '{"type":"result","subtype":"success","is_error":false,"result":"answered"}'
               done"#,
        );
        let g = a.child.as_ref().unwrap().id() as i32;
        assert!(!reaped(g), "the stand-in isn't running: this test is blind");
        let stop = ending_itself();
        stop.stop(a_cancel());
        let e = a
            .say("anything", &[], &sock(), BOUNDED, Some(&stop))
            .unwrap_err();
        assert!(
            e.downcast_ref::<vilago_core::stop::Superseded>().is_some(),
            "{e:#}"
        );
        assert!(a.child.is_none(), "the process was ended");
        assert!(reaped(g), "and reaped");
    }

    /// **A stop while `say` waits ends the process, and reaps it, before
    /// `say` returns** (#1296, step 1): the stand-in never answers, so only
    /// the stop can end the wait, and it ends it within a slice and the
    /// group's grace, not at its bound.
    #[test]
    fn a_stop_mid_wait_ends_the_process_before_say_returns() {
        let mut a = stand_in("while read -r _; do :; done");
        let g = a.child.as_ref().unwrap().id() as i32;
        assert!(!reaped(g), "the stand-in isn't running: this test is blind");
        let stop = ending_itself();
        let s = stop.clone();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            s.stop(a_cancel());
        });
        let began = std::time::Instant::now();
        let e = a
            .say("anything", &[], &sock(), BOUNDED, Some(&stop))
            .unwrap_err();
        assert!(
            e.downcast_ref::<vilago_core::stop::Superseded>().is_some(),
            "{e:#}"
        );
        assert!(
            began.elapsed() < SETTLE,
            "say waited {:?} for a reply after its stop",
            began.elapsed()
        );
        assert!(reaped(g), "the process was reaped before say returned");
        stopper.join().unwrap();
    }

    /// **A stop is seen while lines keep coming** (deploy's review of
    /// #1310, nit 1): the stand-in prints a line every 50 ms and never a
    /// result, so a wait that looked at its token only when a slice ran out
    /// would never see it.
    #[test]
    fn a_stop_is_seen_while_lines_keep_coming() {
        let mut a = stand_in(
            r#"while read -r _; do
                 while :; do
                   echo '{"type":"assistant","message":{"content":[{"type":"text","text":"working"}]}}'
                   sleep 0.05
                 done
               done"#,
        );
        let g = a.child.as_ref().unwrap().id() as i32;
        assert!(!reaped(g), "the stand-in isn't running: this test is blind");
        let stop = ending_itself();
        let s = stop.clone();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            s.stop(a_cancel());
        });
        let began = std::time::Instant::now();
        let e = a
            .say("anything", &[], &sock(), BOUNDED, Some(&stop))
            .unwrap_err();
        assert!(
            e.downcast_ref::<vilago_core::stop::Superseded>().is_some(),
            "{e:#}"
        );
        assert!(
            began.elapsed() < SETTLE,
            "say waited {:?} past its stop while lines came",
            began.elapsed()
        );
        assert!(reaped(g), "the process was reaped before say returned");
        stopper.join().unwrap();
    }

    /// **A stopped turn is never asked again on a fresh `--resume`** (#1296,
    /// step 1), though a crash of an inherited process still is.
    #[test]
    fn a_stopped_turn_is_never_asked_again() {
        let stopped = anyhow::Error::new(vilago_core::stop::Superseded(a_cancel()));
        assert!(!super::asks_again(&stopped, true));
        assert!(super::asks_again(&gone_error(), true));
    }

    #[test]
    fn the_turn_is_the_result_field_and_not_the_lines_before_it() {
        // The real CLI sends `system`, `assistant` and stream lines before the
        // one that ends the turn, and an implementation that returned the first
        // line it could parse would hand the room the init banner.
        let mut a = stand_in(
            r#"while read -r _; do
                 echo '{"type":"system","subtype":"init","tools":[]}'
                 echo '{"type":"assistant","message":{"content":[{"type":"text","text":"partial"}]}}'
                 echo '{"type":"result","subtype":"success","is_error":false,"result":"the answer"}'
               done"#,
        );
        assert_eq!(
            a.say("anything", &[], &sock(), LONG, None).unwrap(),
            "the answer"
        );
    }

    /// **Every message repoints the process first.**
    ///
    /// A held process outlives the turn that spawned it, so between messages
    /// its pointer names the socket of whichever turn used it last -- whose
    /// server ended with that turn. MEASURED by a mutation: while this was a
    /// separate statement in `ask`, deleting it left every test green.
    #[test]
    fn a_message_points_the_process_at_this_turns_socket_first() {
        let mut a = stand_in(
            r#"while read -r _; do
                 echo '{"type":"result","is_error":false,"result":"ok"}'
               done"#,
        );
        std::fs::write(&a.pointer, b"/run/vilago/a-turn-that-ended.sock\nfedcba\n").unwrap();
        assert_eq!(a.say("anything", &[], &sock(), LONG, None).unwrap(), "ok");
        assert_eq!(
            std::fs::read_to_string(&a.pointer).unwrap(),
            sock().pointer_text(),
            "the pointer names THIS turn's socket, not the previous one"
        );
    }

    #[test]
    fn a_second_message_is_answered_by_the_same_process() {
        // The whole point of holding one. The counter is the stand-in's, so a
        // "turn 2" can only come from a process that was still running.
        let mut a = stand_in(
            r#"n=0
               while read -r _; do
                 n=$((n+1))
                 echo "{\"type\":\"result\",\"is_error\":false,\"result\":\"turn $n\"}"
               done"#,
        );
        let pid = a.child.as_ref().unwrap().id();
        assert_eq!(a.say("one", &[], &sock(), LONG, None).unwrap(), "turn 1");
        assert_eq!(a.say("two", &[], &sock(), LONG, None).unwrap(), "turn 2");
        assert_eq!(
            a.child.as_ref().unwrap().id(),
            pid,
            "and it was never respawned"
        );
    }

    /// **A reply printed between turns does not answer the next one**
    /// (#1302). The stand-in does what a Claude Code process did on base
    /// 2026-10-29: after its turn's `result`, work it had started went on and
    /// ended in a second `result`, and the next row's turn read that one as
    /// its own reply.
    #[test]
    fn a_reply_printed_between_turns_does_not_answer_the_next_one() {
        let mut a = stand_in(
            r#"read -r _
               echo '{"type":"result","is_error":false,"result":"first"}'
               sleep 0.2
               echo '{"type":"result","is_error":false,"result":"stale, from after the turn"}'
               read -r _
               echo '{"type":"result","is_error":false,"result":"second"}'
               sleep 30"#,
        );
        assert_eq!(a.say("one", &[], &sock(), LONG, None).unwrap(), "first");
        // Until the stale line has been read (#1994: 2 s ran out on a busy
        // box, and the next turn read it).
        let until = std::time::Instant::now() + SETTLE;
        while a.between_turns() == 0 {
            assert!(
                std::time::Instant::now() < until,
                "the stale line was never read"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(a.say("two", &[], &sock(), LONG, None).unwrap(), "second");
    }

    /// **Output with no turn waiting is counted** (#1302), and output a
    /// turn reads is not.
    #[test]
    fn output_with_no_turn_waiting_is_counted() {
        let mut a = stand_in(
            r#"read -r _
               echo '{"type":"result","is_error":false,"result":"ok"}'
               sleep 0.2
               echo '{"type":"assistant","message":{"content":[]}}'
               echo '{"type":"result","is_error":false,"result":"later"}'
               sleep 30"#,
        );
        assert_eq!(a.say("one", &[], &sock(), LONG, None).unwrap(), "ok");
        let until = std::time::Instant::now() + SETTLE;
        while a.between_turns() < 2 {
            assert!(
                std::time::Instant::now() < until,
                "two lines printed with no turn waiting, counted {}",
                a.between_turns()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(a.between_turns(), 2, "and nothing a turn read");
    }

    #[test]
    fn an_error_result_fails_the_turn_instead_of_being_said() {
        // A held process does not exit between turns, so there is no status to
        // read: `is_error` is the only thing that says the turn failed. Unread,
        // "Not logged in" is delivered to the room as the agent's reply.
        let mut a = stand_in(
            r#"while read -r _; do
                 echo '{"type":"result","is_error":true,"result":"Not logged in"}'
               done"#,
        );
        let e = a
            .say("anything", &[], &sock(), LONG, None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("Not logged in"), "the reason is carried: {e}");
    }

    /// **A 401 comes back as `LoginRefused`; any other failure does not.**
    ///
    /// The envelope is the one MEASURED from Claude Code 2.1.280 with a
    /// made-up setup-token (#272). The 500 is the control: without it, a
    /// `say` that marked every failure as a refused login would pass, and
    /// every broken turn would start a renewal.
    #[test]
    fn only_a_401_is_a_refused_login() {
        let mut refused = stand_in(
            r#"while read -r _; do
                 echo '{"type":"assistant","error":"authentication_failed","message":{"content":[]}}'
                 echo '{"type":"result","subtype":"success","is_error":true,"api_error_status":401,"result":"Failed to authenticate. API Error: 401 OAuth access token is invalid."}'
               done"#,
        );
        let e = refused
            .say("anything", &[], &sock(), LONG, None)
            .unwrap_err();
        assert!(
            e.downcast_ref::<super::LoginRefused>().is_some(),
            "a 401 is a refused login: {e:#}"
        );
        assert!(
            format!("{e:#}").starts_with("agent reported an error: Failed to authenticate"),
            "and reads as a failed turn always has: {e:#}"
        );

        let mut other = stand_in(
            r#"while read -r _; do
                 echo '{"type":"result","is_error":true,"api_error_status":500,"result":"Internal server error"}'
               done"#,
        );
        let e = other.say("anything", &[], &sock(), LONG, None).unwrap_err();
        assert!(
            e.downcast_ref::<super::LoginRefused>().is_none(),
            "a 500 is not a refused login: {e:#}"
        );
    }

    /// **A turn's plan events are carried out whether it answers or fails**
    /// (#2256 D9): each one's status, type and reset, in order, and nothing
    /// else of the event. Today only a failed turn's refusal read it.
    #[test]
    fn a_plan_event_is_carried_out_of_an_answer_and_of_a_failure() {
        use crate::holds::{Level, Rate};
        let mut a = stand_in(
            r#"while read -r _; do
                 echo '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","resetsAt":1791684000,"rateLimitType":"five_hour","overageStatus":"allowed","note":"words"}}'
                 echo '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"seven_day"}}'
                 echo '{"type":"result","is_error":false,"result":"ok"}'
               done"#,
        );
        let mut seen = Vec::new();
        let said = a
            .say_seeing("anything", &[], &sock(), LONG, None, &mut seen)
            .unwrap();
        assert_eq!(said, "ok");
        assert_eq!(
            seen,
            vec![
                Rate {
                    level: Level::Warning,
                    kind: "five_hour".into(),
                    resets_at: Some(1_791_684_000)
                },
                Rate {
                    level: Level::Allowed,
                    kind: "seven_day".into(),
                    resets_at: None
                },
            ]
        );
        let mut failing = stand_in(
            r#"while read -r _; do
                 echo '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","rateLimitType":"five_hour"}}'
                 echo '{"type":"result","is_error":true,"api_error_status":500,"result":"boom"}'
               done"#,
        );
        let mut seen = Vec::new();
        let e = failing
            .say_seeing("anything", &[], &sock(), LONG, None, &mut seen)
            .unwrap_err();
        assert!(e.downcast_ref::<vilago_core::Refused>().is_none(), "{e:#}");
        assert_eq!(seen.len(), 1, "a failed turn's warning counts too");
        assert_eq!(seen[0].level, Level::Warning);
    }

    /// **A usage limit is typed, with its reset** (#957). The event's shape
    /// is MEASURED (claude 2.1.291, 2026-10-10: `status`, `resetsAt` in Unix
    /// seconds, `rateLimitType`); `rejected` is the status at a limit.
    #[test]
    fn a_usage_limit_is_typed_with_its_reset() {
        let mut a = stand_in(
            r#"while read -r _; do
                 echo '{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1791684000,"rateLimitType":"five_hour","overageStatus":"rejected"}}'
                 echo '{"type":"result","is_error":true,"api_error_status":429,"result":"Usage limit reached"}'
               done"#,
        );
        let e = a.say("anything", &[], &sock(), LONG, None).unwrap_err();
        let r = e.downcast_ref::<vilago_core::Refused>().expect("typed");
        assert_eq!(r.service, vilago_core::Service::Claude);
        assert_eq!(r.kind, vilago_core::Kind::UsageLimit);
        assert_eq!(r.until, Some(1_791_684_000));
        assert!(
            format!("{e:#}").starts_with("agent reported an error: Usage limit reached"),
            "{e:#}"
        );
    }

    /// **Near a limit is not at one** (Review Focus): `allowed_warning`, or
    /// overage covering it, is not a usage limit; a 429 alone is a rate limit,
    /// and 529, 402 and 500 are what they are.
    #[test]
    fn only_a_rejected_event_is_a_usage_limit() {
        let result = |status: u64| serde_json::json!({"type":"result","is_error":true,"api_error_status":status,"result":"x"});
        let warning = serde_json::json!({"status":"allowed_warning","resetsAt":1});
        let kind = |r: &serde_json::Value, rate: Option<&serde_json::Value>| {
            super::claude_refusal(r, rate, "x").map(|r| r.kind)
        };
        assert_eq!(kind(&result(500), Some(&warning)), None);
        assert_eq!(
            kind(&result(429), Some(&warning)),
            Some(vilago_core::Kind::RateLimited)
        );
        assert_eq!(
            kind(&result(429), None),
            Some(vilago_core::Kind::RateLimited)
        );
        assert_eq!(
            kind(&result(529), None),
            Some(vilago_core::Kind::Overloaded)
        );
        assert_eq!(kind(&result(402), None), Some(vilago_core::Kind::NoCredits));
        assert_eq!(kind(&result(500), None), None);
    }

    /// **Overage covering it is not a usage limit** (#957, review): with
    /// `overageStatus` `allowed` or `allowed_warning`, paid extra usage takes
    /// the overflow and nothing is cut off, so a `rejected` status then says
    /// nothing about why the turn failed.
    #[test]
    fn overage_covering_it_is_not_a_usage_limit() {
        let result = |status: u64| serde_json::json!({"type":"result","is_error":true,"api_error_status":status,"result":"x"});
        let rate = |overage: &str| serde_json::json!({"status":"rejected","resetsAt":1,"overageStatus":overage});
        let kind = |r: &serde_json::Value, rate: &serde_json::Value| {
            super::claude_refusal(r, Some(rate), "x").map(|r| r.kind)
        };
        for covered in ["allowed", "allowed_warning"] {
            assert_eq!(kind(&result(500), &rate(covered)), None, "{covered}");
            assert_eq!(
                kind(&result(429), &rate(covered)),
                Some(vilago_core::Kind::RateLimited),
                "{covered}"
            );
        }
        assert_eq!(
            kind(&result(429), &rate("rejected")),
            Some(vilago_core::Kind::UsageLimit),
            "no overage left: the limit"
        );
    }

    /// **A refusal is not asked again** (#957): asking a limit twice spends a
    /// second try on the same answer. A process that died still gets its one
    /// fresh start; one that ran out of time, and a new one, do not.
    #[test]
    fn a_refusal_is_not_asked_again() {
        let refused = anyhow::Error::new(vilago_core::Refused {
            service: vilago_core::Service::Claude,
            kind: vilago_core::Kind::UsageLimit,
            until: None,
            raw: "x".into(),
        });
        assert!(!super::asks_again(&refused, true));
        assert!(super::asks_again(&gone_error(), true));
        assert!(!super::asks_again(
            &anyhow::Error::new(ReplyTimedOut(LONG)),
            true
        ));
        assert!(!super::asks_again(&gone_error(), false));
    }

    /// **A turn's error carries its own stderr, not an earlier turn's** (#957).
    /// The drain thread takes the first turn's line before the second turn
    /// starts: waited for, not a fixed 300 ms (#1994).
    #[test]
    fn a_failed_turn_carries_only_its_own_stderr() {
        let mut a = stand_in(
            r#"n=0; while read -r _; do n=$((n+1))
                 if [ $n = 1 ]; then echo "old warning" >&2; echo '{"type":"result","is_error":false,"result":"ok"}'
                 else echo '{"type":"result","is_error":true,"result":"boom"}'; fi
               done"#,
        );
        assert_eq!(a.say("one", &[], &sock(), LONG, None).unwrap(), "ok");
        let until = std::time::Instant::now() + SETTLE;
        while !a.errs.lock().unwrap().contains("old warning") {
            assert!(
                std::time::Instant::now() < until,
                "the first turn's stderr was never drained"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let e = a.say("two", &[], &sock(), LONG, None).unwrap_err();
        assert!(!format!("{e:#}").contains("old warning"), "{e:#}");
    }

    /// **With no status, the documented refusals are refused logins** (#819):
    /// each `-p` message in Claude Code's error reference, and a reply that
    /// carried `authentication_failed`. A status there and not 401 wins over
    /// the words, and other words with no status are not one.
    #[test]
    fn the_documented_refusals_are_refused_logins() {
        let result =
            |said: &str| serde_json::json!({"type": "result", "is_error": true, "result": said});
        for said in [
            "Failed to authenticate: OAuth token revoked. Please log in again or contact your \
             administrator.",
            "Failed to authenticate. API Error: 401 OAuth token has expired ...",
            "Failed to authenticate: OAuth session expired and could not be refreshed",
        ] {
            assert!(super::login_was_refused(&result(said), false), "{said}");
        }
        assert!(
            super::login_was_refused(&result("Failed to authenticate"), true),
            "authentication_failed ahead of it"
        );
        assert!(!super::login_was_refused(&result("Not logged in"), false));
        assert!(!super::login_was_refused(
            &result("Internal server error"),
            false
        ));
        let mut five_hundred = result("OAuth token revoked");
        five_hundred["api_error_status"] = 500.into();
        assert!(!super::login_was_refused(&five_hundred, true), "a 500");
    }

    /// **`authentication_failed` on a line ahead of a result with no status**
    /// makes it a refused login, through `say` (#819).
    #[test]
    fn authentication_failed_ahead_of_the_result_is_a_refused_login() {
        let mut a = stand_in(
            r#"while read -r _; do
                 echo '{"type":"assistant","error":"authentication_failed","message":{"content":[]}}'
                 echo '{"type":"result","is_error":true,"result":"Failed to authenticate"}'
               done"#,
        );
        let e = a.say("anything", &[], &sock(), LONG, None).unwrap_err();
        assert!(
            e.downcast_ref::<super::LoginRefused>().is_some(),
            "refused: {e:#}"
        );
    }

    /// **The deadline bounds the whole reply, not each line** (#585). The
    /// stand-in prints a line that is not the result every tenth of a second
    /// for three seconds and then goes quiet. Given afresh to each line, a one
    /// second bound would end four seconds in; bounding the reply ends it at
    /// one.
    #[test]
    fn a_reply_is_bounded_as_a_whole_and_not_line_by_line() {
        let mut a = stand_in(
            r#"while read -r _; do
                 i=0
                 while [ $i -lt 300 ]; do
                   echo '{"type":"assistant","message":{"content":[]}}'
                   sleep 0.1
                   i=$((i+1))
                 done
               done"#,
        );
        let t = std::time::Instant::now();
        let e = a
            .say(
                "anything",
                &[],
                &sock(),
                std::time::Duration::from_secs(1),
                None,
            )
            .unwrap_err();
        // Unbounded, it waits out 300 lines at 0.1 s, 30 s (#848: a bound a few seconds under the broken case fails a correct build under load).
        assert!(
            t.elapsed() < std::time::Duration::from_secs(15),
            "took {:?} for a one second bound",
            t.elapsed()
        );
        assert!(
            e.downcast_ref::<ReplyTimedOut>().is_some(),
            "it ran out of time: {e:#}"
        );
    }

    /// A process that's gone, as `say` says it.
    fn gone_error() -> anyhow::Error {
        anyhow::Error::new(super::Gone {
            why: "a held agent stopped answering: its output closed".into(),
            silent: false,
        })
    }

    /// **An error result from an inherited process isn't sent again**
    /// (#1523 B4): `asks_again` let everything but a timeout, a refusal and
    /// a stop through, so an `is_error` result -- a 500, a prompt too long --
    /// was sent again on a fresh `--resume`, after the session had recorded
    /// the message and maybe run tools on it. Only a process that's gone is.
    #[test]
    fn an_error_result_from_an_inherited_process_is_not_sent_again() {
        let mut a = stand_in(
            r#"while read -r _; do echo '{"type":"result","is_error":true,"result":"API Error: 500"}'; done"#,
        );
        let e = a.say("anything", &[], &sock(), LONG, None).unwrap_err();
        assert!(format!("{e:#}").contains("API Error: 500"), "{e:#}");
        assert!(!super::asks_again(&e, true), "sent again: {e:#}");
        // A process that's gone still gets its one fresh start; never a new one.
        let mut dead = stand_in("exit 0");
        let e = dead.say("anything", &[], &sock(), LONG, None).unwrap_err();
        assert!(super::asks_again(&e, true), "{e:#}");
        assert!(!super::asks_again(&e, false));
    }

    /// **A dead fresh process says what it printed** (#1523 D4): "its output
    /// closed" was all a turn said, though the cause was on stderr -- "No
    /// conversation found" -- or on a stdout line that wasn't JSON. Both are
    /// in the error now. And one that printed nothing on stdout is silent:
    /// a fresh `--resume` that died so is a session that's gone.
    #[test]
    fn a_dead_fresh_process_says_what_it_printed() {
        let mut a = stand_in(
            "read -r _; echo 'warming up, not json'; \
             echo 'No conversation found with session ID: abc' >&2; exit 1",
        );
        let e = a.say("anything", &[], &sock(), LONG, None).unwrap_err();
        let g = e
            .downcast_ref::<super::Gone>()
            .expect("a process that's gone");
        let said = g.to_string();
        assert!(
            said.contains("on stderr: No conversation found with session ID: abc"),
            "{said}"
        );
        assert!(said.contains("on stdout: warming up, not json"), "{said}");
        assert!(!g.silent, "it printed a line");
        let mut quiet = stand_in("read -r _; echo 'No conversation found' >&2; exit 1");
        let e = quiet.say("anything", &[], &sock(), LONG, None).unwrap_err();
        let g = e
            .downcast_ref::<super::Gone>()
            .expect("a process that's gone");
        assert!(g.silent, "{g}");
        assert!(g.to_string().contains("No conversation found"), "{g}");
        let e = super::gone_session(e, true);
        assert!(e.downcast_ref::<super::SessionGone>().is_some(), "{e:#}");
        assert!(super::gone_session(gone_error(), true)
            .downcast_ref::<super::SessionGone>()
            .is_none());
        let silent = || {
            anyhow::Error::new(super::Gone {
                why: "x".into(),
                silent: true,
            })
        };
        assert!(super::gone_session(silent(), false)
            .downcast_ref::<super::SessionGone>()
            .is_none());
    }

    /// **What the real CLI prints for a session it pruned** (j2, measured
    /// on #1556 against Claude Code 2.1.319): one `result` line, the cause
    /// in `errors`, the same on stderr, exit 1.
    const PRUNED: &str = r#"echo '{"type":"result","subtype":"error_during_execution","is_error":true,"num_turns":0,"session_id":"abc","errors":["No conversation found with session ID: abc"]}'; echo 'No conversation found with session ID: abc' >&2; exit 1"#;

    /// **A pruned session, as the real CLI reports it, is one that's gone**
    /// (#1556's follow-up): it isn't silent -- it prints an
    /// `error_during_execution` result with no turns -- so `SessionGone`
    /// never fired, and the handle was kept to fail every turn of its chat.
    /// Whether it took the message first, or was gone before it was sent.
    #[test]
    fn a_pruned_session_as_the_real_cli_says_it_is_gone() {
        for (how, script) in [
            ("took the message", format!("read -r _; {PRUNED}")),
            ("gone before it", PRUNED.to_string()),
        ] {
            let mut a = stand_in(&script);
            if how == "gone before it" {
                let pid = a.child.as_ref().unwrap().id();
                assert!(gone(pid), "{how}: the stand-in never ended");
            }
            let e = a.say("anything", &[], &sock(), LONG, None).unwrap_err();
            let said = format!("{e:#}");
            assert_eq!(
                said.matches("No conversation found with session ID: abc")
                    .count(),
                1,
                "{how}: {said}"
            );
            assert!(!super::asks_again(&e, true), "{how}: sent again: {said}");
            let e = super::gone_session(e, true);
            assert!(
                e.downcast_ref::<super::SessionGone>().is_some(),
                "{how}: {e:#}"
            );
        }
        // An inherited process's isn't: its session was there.
        let mut a = stand_in(&format!("read -r _; {PRUNED}"));
        let e = a.say("anything", &[], &sock(), LONG, None).unwrap_err();
        assert!(super::gone_session(e, false)
            .downcast_ref::<super::SessionGone>()
            .is_none());
    }

    /// **An error result's `errors` are in its message** (#1556's
    /// follow-up): the CLI puts the cause there, not in `result`. One that
    /// ran turns is the turn's error, not a session that's gone.
    #[test]
    fn an_error_results_errors_are_said() {
        let mut a = stand_in(
            r#"while read -r _; do echo '{"type":"result","subtype":"error_during_execution","is_error":true,"num_turns":3,"errors":["Tool crashed: boom","then this"]}'; done"#,
        );
        let e = a.say("anything", &[], &sock(), LONG, None).unwrap_err();
        let said = format!("{e:#}");
        assert!(said.contains("Tool crashed: boom; then this"), "{said}");
        assert!(super::gone_session(e, true)
            .downcast_ref::<super::SessionGone>()
            .is_none());
    }

    #[test]
    fn a_dead_agent_fails_at_once_rather_than_at_the_deadline() {
        // The reason stdout is read by a thread. A process that has exited
        // closes it, the thread ends, the sender drops, and the receive fails
        // -- instead of waiting out the reply's deadline with the turn and
        // every later turn on that session queued behind it.
        let mut a = stand_in("exit 0");
        let t = std::time::Instant::now();
        let e = a.say("anything", &[], &sock(), LONG, None).unwrap_err();
        // **And it is not a timeout**, which `ask` would not retry (#585): an
        // inherited process that died gets its one fresh start.
        assert!(
            e.downcast_ref::<ReplyTimedOut>().is_none(),
            "a closed output is not a reply that ran out of time: {e:#}"
        );
        assert!(
            t.elapsed().as_secs() < 30,
            "took {:?}, and the deadline it must not have waited for is {}s",
            t.elapsed(),
            LONG.as_secs()
        );
    }

    #[test]
    fn a_message_with_a_newline_in_it_is_still_one_json_line() {
        // `read -r line` reads ONE line, and the protocol is one message per
        // line. A message built by formatting rather than by serde puts the
        // room's own newline on the wire and truncates the turn there.
        let dir = vilago_core::test_support::scratch_root()
            .join(format!("vilago-held-wire-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let seen = dir.join("seen.jsonl");
        let mut a = stand_in(&format!(
            "while read -r line; do printf '%s\\n' \"$line\" >> {}; \
             echo '{{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\"}}'; done",
            seen.display()
        ));
        let tricky = "he said \"hi\"\nand then stopped";
        assert_eq!(a.say(tricky, &[], &sock(), LONG, None).unwrap(), "ok");
        let line = std::fs::read_to_string(&seen).expect("the stand-in wrote what it read");
        assert_eq!(line.lines().count(), 1, "one message is one line: {line:?}");
        let v: serde_json::Value = serde_json::from_str(line.trim()).expect("valid JSON");
        assert_eq!(
            v["message"]["content"][0]["text"].as_str().unwrap(),
            tricky,
            "and the message arrived whole"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A held process takes its pointer and its config with it.**
    ///
    /// Both are minted per process in `hold`, so a process that ended and left
    /// them behind leaves a file per process ever held in `sockdir` and in the
    /// instance's config directory -- and a stale pointer still naming a dead
    /// socket is worse than no pointer, because it reads as an answer.
    #[test]
    fn a_held_process_takes_its_pointer_and_config_with_it() {
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-held-end-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (sys, pointer, cfg) = (d.join("sys.txt"), d.join("p.current"), d.join("mcp.json"));
        for f in [&sys, &pointer, &cfg] {
            std::fs::write(f, b"x").unwrap();
        }
        let child = Command::new("sh")
            .arg("-c")
            .arg("sleep 60")
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("sh");
        let mut a = Live::over(
            child,
            "unchanged".into(),
            sys.clone(),
            pointer.clone(),
            cfg.clone(),
        )
        .expect("wiring");
        a.end();
        for f in [&sys, &pointer, &cfg] {
            assert!(!f.exists(), "{} was removed", f.display());
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **A held process goes when its turn's lease is dropped** (j2's
    /// t3726), through `proxy::Lease`'s drop: its environment's proxy
    /// credentials stop working then, and kept idle it only sent refused
    /// requests. One holding another turn's grant, or none, stays.
    #[test]
    fn a_held_process_goes_with_its_turns_lease() {
        let home = vilago_core::test_support::scratch("held-with-its-grant");
        let _proxy = crate::proxy::Fake::on(&home);
        let lease = |env: &mut Vec<(String, String)>| {
            let key = vilago_core::InstanceKey::new("yuki", "j1");
            let turn = vilago_core::ponto::Turn {
                agent: key.clone(),
                started_by: vilago_core::ponto::StartedBy::TheirPerson,
                envoy: false,
                place: vilago_core::ponto::Place::TheirOneToOne,
                unattended: false,
            };
            let asker = crate::held::Asker {
                conv: vilago_core::ConvId("d:yuki".into()),
                turn: vilago_core::TurnId::generated("test"),
                task: None,
                operator: None,
            };
            crate::proxy::apply(&home, &key, env, &turn, asker).expect("a lease")
        };
        let (mut env, mut env2) = (Vec::new(), Vec::new());
        let (mine, theirs) = (lease(&mut env), lease(&mut env2));
        // What a process is built from holds its environment, as
        // `ClaudeCode::built_from` writes it.
        let built = |env: &[(String, String)]| -> String {
            env.iter().map(|(k, v)| format!("\u{1}{k}={v}")).collect()
        };
        let tag = format!("lease-{}", std::process::id());
        let keys = [
            format!("{tag}-mine"),
            format!("{tag}-theirs"),
            format!("{tag}-none"),
        ];
        let mut a = stand_in("sleep 60");
        a.built_from = built(&env);
        let mut b = stand_in("sleep 60");
        b.built_from = built(&env2);
        let c = stand_in("sleep 60");
        {
            let mut m = held_agents().lock().unwrap();
            for (k, l) in keys.iter().zip([a, b, c]) {
                m.insert(k.clone(), l);
            }
        }
        drop(mine);
        let held = |k: &String| held_agents().lock().unwrap().contains_key(k);
        assert!(!held(&keys[0]), "it went with its lease");
        assert!(held(&keys[1]) && held(&keys[2]), "the others stay");
        drop(theirs);
        assert!(!held(&keys[1]), "and that one with its own");
        assert!(held(&keys[2]), "one with no grant stays");
        held_agents().lock().unwrap().remove(&keys[2]);
        // Nothing but the turn named: a grant's name that's only a prefix
        // of another's ends neither.
        let mut d = stand_in("sleep 60");
        d.built_from = "\u{1}HTTPS_PROXY=http://yuki.j1.abc:s3cret@127.0.0.1:4711".into();
        held_agents().lock().unwrap().insert(keys[0].clone(), d);
        end_held_with_grant("yuki.j1.ab");
        end_held_with_grant("s3cret");
        assert!(held(&keys[0]));
        end_held_with_grant("yuki.j1.abc");
        assert!(!held(&keys[0]));
    }

    #[test]
    fn an_idle_agent_is_reaped_and_a_working_one_is_kept() {
        // Keyed with this process's id because the map is process-wide and the
        // suite runs in parallel: this asserts about its own two entries and
        // says nothing about anyone else's.
        let tag = format!("reap-{}", std::process::id());
        let (idle_key, busy_key) = (format!("{tag}-idle"), format!("{tag}-busy"));
        let mut idle = stand_in("sleep 60");
        idle.last = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(HELD_IDLE_SECS + 1))
            .expect("a time before the idle window");
        let busy = stand_in("sleep 60");
        {
            let mut m = held_agents().lock().unwrap();
            m.insert(idle_key.clone(), idle);
            m.insert(busy_key.clone(), busy);
        }
        reap_idle_agents();
        {
            let m = held_agents().lock().unwrap();
            assert!(!m.contains_key(&idle_key), "the idle one was killed");
            assert!(
                m.contains_key(&busy_key),
                "and the recent one was left alone"
            );
        }
        held_agents().lock().unwrap().remove(&busy_key);
    }
}

#[cfg(test)]
mod resuming_by_tool {
    use super::tools_allow_resume;
    use std::collections::BTreeMap;

    fn prints(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(n, p)| (n.to_string(), p.to_string()))
            .collect()
    }

    /// **Resumed unless a tool it had changed or went away** (#521): the rule
    /// alone. `a_session_ends_only_when_a_tool_it_had_changed_or_went_away`
    /// runs it through real turns.
    #[test]
    fn a_session_resumes_unless_a_tool_it_had_changed_or_went_away() {
        let had = prints(&[("a", "1"), ("b", "2")]);
        let d = "digest".to_string();
        assert_eq!(tools_allow_resume(Some(&had), None, &had, "x"), Ok(()));
        let added = prints(&[("a", "1"), ("b", "2"), ("c", "3")]);
        assert_eq!(tools_allow_resume(Some(&had), None, &added, "x"), Ok(()));
        let changed = prints(&[("a", "1"), ("b", "9")]);
        assert_eq!(
            tools_allow_resume(Some(&had), None, &changed, "x"),
            Err("its tool b has changed".into())
        );
        let gone = prints(&[("a", "1")]);
        assert_eq!(
            tools_allow_resume(Some(&had), None, &gone, "x"),
            Err("its tool b is gone".into())
        );
        // Stored before per-tool digests: the whole list's digest decides.
        assert_eq!(tools_allow_resume(None, Some(&d), &added, "digest"), Ok(()));
        assert!(tools_allow_resume(None, Some(&d), &added, "other").is_err());
        assert!(tools_allow_resume(None, None, &added, "digest").is_err());
    }
}

#[cfg(test)]
mod whose_words_reach_the_prompt {
    use super::*;
    use crate::general_tests::fixtures::mail_copy_of;
    use crate::general_tests::fixtures::outcome_by;
    use crate::general_tests::fixtures::who_fixture;
    use vilago_core::display_for;
    use vilago_core::Actor;
    use vilago_core::ConvId;
    use vilago_core::EventKind;
    use vilago_core::InstanceKey;

    /// **An agent's reply is in the timeline twice and reached the prompt
    /// twice.** Once as its own `TurnOutcome`, once as the `Said` written when
    /// the mail copy lands on another account. MEASURED 2026-09-20 on two live
    /// rooms: 93 and 183 distinct texts appearing as both kinds.
    ///
    /// The copies are not adjacent -- the ring replies in sequence and the mail
    /// arrives after, so the real shape is TO(a) TO(b) TO(c) Said(a) Said(b)
    /// Said(c), measured at gaps of 3 to 84 events. A rule that only looked at
    /// neighbours would have missed almost all of it.
    #[test]
    fn an_agents_reply_reaches_the_prompt_once() {
        let tail = vec![
            outcome_by(1, "j1", "the deploy is green"),
            outcome_by(2, "j2", "nothing on my end"),
            mail_copy_of(3, "j1", "the deploy is green"),
            mail_copy_of(4, "j2", "nothing on my end"),
        ];
        let h = history_for(&who_fixture(), &tail);
        assert_eq!(h.len(), 2, "one per reply, not two: {h:?}");
        assert_eq!(h[0].text, "the deploy is green");
        assert_eq!(h[1].text, "nothing on my end");
        // The surviving copy is named the way the room shows the agent.
        assert_eq!(h[0].speaker, display_for("j1"), "{h:?}");
    }

    /// **An agent that genuinely says the same thing twice keeps both.**
    /// MEASURED in the same sweep: a call greeting appearing three times across
    /// three calls, every one a real thing it said. Deduping `Said` against
    /// `Said` would delete conversation rather than an echo, which is why the
    /// rule is only ever a `Said` against an earlier `TurnOutcome`.
    #[test]
    fn a_repeated_greeting_is_not_an_echo() {
        let tail = vec![
            mail_copy_of(1, "j1", "Hi Yuki, j1 here, what do you need?"),
            mail_copy_of(2, "j1", "Hi Yuki, j1 here, what do you need?"),
            mail_copy_of(3, "j1", "Hi Yuki, j1 here, what do you need?"),
        ];
        let h = history_for(&who_fixture(), &tail);
        assert_eq!(h.len(), 3, "three calls, three greetings: {h:?}");
    }

    /// And a reply from a DIFFERENT agent with the same words is its own, not
    /// an echo of the first. The key is the instance as well as the text.
    #[test]
    fn two_agents_saying_the_same_thing_both_reach_the_prompt() {
        let tail = vec![outcome_by(1, "j1", "on it"), mail_copy_of(2, "j2", "on it")];
        let h = history_for(&who_fixture(), &tail);
        assert_eq!(h.len(), 2, "different agents, both kept: {h:?}");
    }

    /// **Two people can each have an agent called `scout`.** Chosen names are
    /// unique per person, not globally, so a comparison on the name alone makes
    /// one of them read the other's turn back as its own words -- `role:
    /// assistant`, in its own prompt, for something a different person's agent
    /// said. That is strictly worse than the `ours`-never-true bug #72 fixed,
    /// because that one under-claimed and this one over-claims.
    #[test]
    fn one_agent_does_not_read_another_persons_same_named_agent_as_itself() {
        let mut mine = who_fixture();
        mine.key = InstanceKey::new("yuki", "scout");
        mine.name = display_for("scout");
        let theirs = vilago_core::Event {
            seq: 1,
            at: 0,
            conv: ConvId("room".into()),
            actor: Actor::Agent {
                instance: InstanceKey::new("sam", "scout"),
            },
            cause: None,
            kind: EventKind::Said {
                parts: vec![vilago_core::Part::text("I already did that")],
                msg: None,
                via: None,
            },
        };
        let h = history_for(&mine, std::slice::from_ref(&theirs));
        assert_eq!(h.len(), 1);
        assert!(!h[0].ours, "sam's scout is not yuki's scout: {:?}", h[0]);
        assert_eq!(h[0].speaker, "scout", "and it is named, not called \"you\"");
        // ...and the same rule holds on the way into a call.
        assert_eq!(
            crate::calls::seed_from(&mine, std::slice::from_ref(&theirs)),
            vec![vilago_core::Prior::Person(
                "scout: I already did that".into()
            )]
        );
    }

    /// **An agent's own words on a call are its own, not "someone".**
    /// `history_for` resolved a speaker by ADDRESS, and an agent has none, so
    /// every utterance it spoke came back unattributed. Same class as
    /// `another_agents_words_are_attributed_to_it_and_not_to_you`, one actor
    /// along -- and it only surfaced because ADR 0008 §5 puts agent speech in
    /// the timeline for the first time.
    #[test]
    fn an_agents_own_words_on_a_call_are_its_own() {
        let ours = vilago_core::Event {
            seq: 1,
            at: 0,
            conv: ConvId("room".into()),
            actor: Actor::Agent {
                instance: InstanceKey::new("yuki", "j2"),
            },
            cause: None,
            kind: EventKind::Said {
                parts: vec![vilago_core::Part::text("yes, this afternoon")],
                msg: None,
                via: None,
            },
        };
        let h = history_for(&who_fixture(), &[ours]);
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].speaker, "you", "the fixture IS j2: {:?}", h[0]);
        assert!(h[0].ours);
        assert_eq!(h[0].text, "yes, this afternoon");
    }

    /// And another agent's stay theirs.
    #[test]
    fn another_agents_words_on_a_call_stay_theirs() {
        let theirs = vilago_core::Event {
            seq: 1,
            at: 0,
            conv: ConvId("room".into()),
            actor: Actor::Agent {
                instance: InstanceKey::new("yuki", "j1"),
            },
            cause: None,
            kind: EventKind::Said {
                parts: vec![vilago_core::Part::text("I will check it")],
                msg: None,
                via: None,
            },
        };
        let h = history_for(&who_fixture(), std::slice::from_ref(&theirs));
        // **Named the way the room shows them**, which is `display_for` and not
        // the bare serial. An agent told its colleague is "j1" cannot match
        // that against the "Unu - j1" on every line the colleague speaks --
        // the same mismatch that made j1 answer "there's no Unu in this room".
        assert_eq!(h[0].speaker, display_for("j1"));
        assert!(!h[0].ours, "j2 must not read j1's call as its own");
        // ...and it seeds a later call the same way.
        assert_eq!(
            crate::calls::seed_from(&who_fixture(), std::slice::from_ref(&theirs)),
            vec![vilago_core::Prior::Person(format!(
                "{}: I will check it",
                display_for("j1")
            ))]
        );
    }

    #[test]
    fn another_agents_words_are_attributed_to_it_and_not_to_you() {
        // The older half of the same class: rendering every turn outcome as
        // "you:" made the PA read j2's joke as its own and answer "I'm
        // scout".
        let mine = vilago_core::Event {
            seq: 2,
            at: 0,
            conv: ConvId("room".into()),
            actor: Actor::Agent {
                instance: InstanceKey::new("yuki", "j1"),
            },
            cause: None,
            kind: EventKind::TurnOutcome {
                instance: InstanceKey::new("yuki", "j1"),
                reply: Some("a joke".into()),
                ok: true,
                note: None,
                usage: None,
            },
        };
        // The attribution lives in history_for now: turn_text carries only the
        // message being answered, and what was said before goes to the runtime
        // as Exchange values.
        let h = history_for(&who_fixture(), &[mine]);
        assert_eq!(h.len(), 1);
        // **The name the room shows**, which is what `display_for` gives and
        // what every other rendering already used. This asserted the bare
        // serial, which was the `TurnOutcome` arm disagreeing with the `Said`
        // arm two lines above it -- the same agent under two names in one
        // prompt. Harmless while both copies reached the prompt; the dedup
        // makes this the only one, so it has to be the right one.
        assert_eq!(
            h[0].speaker,
            display_for("j1"),
            "attributed to j1, not to the reader"
        );
        assert!(!h[0].ours, "scout must not read j1's words as its own");
    }
}
