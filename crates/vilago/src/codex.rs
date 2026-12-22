use crate::claude_code::short_nonce;
use crate::claude_code::LoginRefused;
use crate::claude_code::SPAWNED;
use crate::turn_spawned::room_so_far;
use crate::turn_spawned::write_in_agent_dir;
use crate::turn_spawned::Cli;
use crate::turn_spawned::SpawnedCli;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;

/// The Codex CLI as a [`vilago_core::Runtime`].
///
/// **A second spawned runtime, and the point is that it is not the first
/// one.** `docs/feature-map.md` says its job is "to force out what is
/// Claude-Code-specific in the spawned path before the trait has outside
/// adapters written against it". Three things it forced out, each recorded at
/// the line that deals with it: an id we cannot mint, a system prompt with no
/// flag to carry it, and usage that has to be read rather than skipped.
///
/// Everything the harness prepares is shared with [`ClaudeCode`] unchanged --
/// the workspace, the confinement, the config partition, the MCP socket and
/// the stdio bridge over it. Only the flags differ, and they stay here.
///
/// **MEASURED against `codex` 0.155.0, 2026-09-18**, by running it twice
/// before writing this: once fresh and once resumed. Every claim below about
/// what the CLI does came from that, not from its help text.
pub(crate) struct Codex {
    /// What it shares with [`ClaudeCode`]. Its `cfg` is `CODEX_HOME`, which
    /// holds the auth this instance uses and nothing else --
    /// `--ignore-user-config` stops `config.toml` being read from it, which is
    /// how the MCP list stays closed (see `argv`), and the help is explicit
    /// that auth still comes from here. Its `effort` is passed as
    /// `-c model_reasoning_effort=`, verbatim; which rungs a model has is
    /// `codex debug models`' answer, checked before the turn.
    pub(crate) cli: SpawnedCli,
    /// The pointer file naming the socket the stdio bridge should dial and
    /// the turn's secret, and the bridge is this same binary: identical to the
    /// Claude path, expressed as `-c` overrides instead of a JSON file.
    ///
    /// A pointer rather than the socket since #233 -- see `mcp_config`. Codex
    /// spawns a CLI per turn, so the socket alone would have named the right
    /// server; since #375 the bridge also needs the secret the pointer holds.
    pub(crate) sock: PathBuf,
    pub(crate) bridge: PathBuf,
    /// The built-in tools the phase keeps (`Phase::native_tools`), as flags
    /// through `Cli::builtin_tools_args` (#595).
    pub(crate) native_tools: Option<&'static str>,
    /// **When its thread compacts**, in tokens (#2187): [`compact_at`] of the
    /// model's window, passed as `model_auto_compact_token_limit`.
    pub(crate) compact_at: u64,
}

impl Codex {
    /// The process `ask` runs, built but not started: in the workspace, with a
    /// cleared environment, in its own process group, confined -- see
    /// [`SpawnedCli::command`]. Split out so a test reads the real command.
    pub(crate) fn command(
        &self,
        handle: Option<&str>,
        last: &Path,
        pictures: &[PathBuf],
    ) -> std::process::Command {
        let mut cmd = self
            .cli
            .command("CODEX_HOME", self.argv(handle, last, pictures), None);
        // The sandbox's `mxr` dials the pointer the bridge does (#895).
        cmd.env(crate::cli::TOOLS_POINTER, &self.sock);
        // **In UTC** (#957): codex prints a usage limit's reset in its local
        // time ("Try again at 3:15 PM."), and that is read back as UTC.
        cmd.env("TZ", "UTC");
        cmd
    }

    /// **Every flag codex is spawned with, in one list**, so a test reads the
    /// list the spawn uses -- as [`ClaudeCode::argv`] is. `last` is the file
    /// the final message is written to, and `handle` the session to resume.
    /// `pictures` are files the turn's pictures were written to, each passed
    /// as `-i` (#590).
    pub(crate) fn argv(
        &self,
        handle: Option<&str>,
        last: &Path,
        pictures: &[PathBuf],
    ) -> Vec<String> {
        exec_argv(
            handle,
            self.cli.fork,
            last,
            &self.bridge,
            &self.sock,
            self.compact_at,
            self.cli.model.as_deref(),
            self.native_tools,
            self.cli.effort.as_ref(),
            pictures,
        )
    }
}

impl vilago_core::Runtime for Codex {
    /// **Out of band**: tools arrive over the MCP socket into
    /// `Registry::call`, and `Ask::tools` is `NoTools`. So the caller's
    /// surface counts nothing here and `tool_budget` bounds nothing -- which
    /// is what `TOOL_BUDGET`'s own doc means by "Routed runtimes only", and
    /// what makes `Answer::tool_calls: 0` exact rather than wrong.
    fn tool_reach(&self) -> vilago_core::ToolReach {
        vilago_core::ToolReach::OutOfBand
    }

    fn name(&self) -> &str {
        "codex"
    }

    /// The CLI stores the conversation and `exec resume <id>` continues it.
    ///
    /// **But the id is the CLI's to mint, not ours** -- the first thing this
    /// adapter forced out. `ClaudeCode` passes `--session-id <uuid>` and so
    /// decides the handle before the process runs; `codex exec` generates a
    /// thread id and reports it, so the handle can only be READ BACK from a
    /// turn that already happened. The trait already allows this -- `handle`
    /// is returned by `ask` rather than passed to it -- and nothing needed
    /// changing, which is the useful finding.
    fn continuity(&self) -> vilago_core::Continuity {
        vilago_core::Continuity::Runtime
    }

    fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
        // **A fork of the trunk** (#2256 PR 3, D4), on a codex that has
        // `exec fork`. On one without, or when the fork isn't made, the turn
        // starts a new thread seeded from the chat: the fallback.
        let forking = self.cli.fork && ask.handle.is_some() && forks(&self.cli.bin);
        let handle = ask.handle.filter(|_| !self.cli.fork || forking);
        // **One deadline for the turn** (j2's review of #2288, 3): a
        // fallback run gets what the fork left, as Claude's does.
        let until = std::time::Instant::now() + self.cli.deadline();
        match self.run(&ask, handle, until) {
            Err(e) if forking && e.downcast_ref::<ForkUnmade>().is_some() => {
                println!(
                    "vilago: a work thread couldn't be forked, so the turn starts a new one, \
                     seeded from the chat (#2256): {}",
                    vilago_core::text::one_line(&format!("{e:#}"), 200)
                );
                self.run(&ask, None, until)
            }
            r => r,
        }
    }
}

impl Codex {
    /// **One run of codex**: resuming `handle`, forking it when this turn
    /// forks, or a new thread with none, killed at `until`.
    fn run(
        &self,
        ask: &vilago_core::Ask<'_>,
        handle: Option<&str>,
        until: std::time::Instant,
    ) -> Result<vilago_core::Answer> {
        // **A turn stopped before it starts doesn't start** (deploy's review
        // of #1311): no wait for the AGENTS.md hold, no write, no spawn. A
        // stop after this is caught at the first pass of the run's wait.
        if let Some(why) = self.cli.stop.as_ref().and_then(|s| s.acted_on()) {
            return Err(anyhow::Error::new(why));
        }
        // **The system prompt goes in `$CODEX_HOME/AGENTS.md`, written before
        // every run** (#595). Codex has no flag like Claude's
        // `--append-system-prompt-file`, so it was prepended to the first
        // message of a thread, and everything `system_prompt` interpolates --
        // `who.persona`, `who.peers`, `who.name`, `who.human`,
        // `who.human_addr` -- was frozen for the life of the thread: an edit to
        // `definition.toml`, a peer joining, a changed address, none of it
        // reached a resumed thread.
        //
        // MEASURED against 0.155.1 on 2026-09-30 (#595), each with
        // `--ignore-user-config` as here:
        // - `CODEX_HOME/AGENTS.md` IS read on `exec resume`: a thread started
        //   with none, resumed with one naming a secret word, answered with
        //   the word.
        // - `-c developer_instructions=` is NOT applied on a resume: the same
        //   test answered that it had no word.
        //
        // `CODEX_HOME` is this instance's own config directory, so the file is
        // this agent's alone; it is rewritten before every run, so an edit the
        // agent makes to it lasts until its next turn at most. On base the
        // system prompt MEASURED 6,080-6,160 bytes.
        //
        // **Not a plain write**: `CODEX_HOME` is the agent's to write, and the
        // name is fixed, so a link planted at it would have the system prompt
        // written wherever it points (#608's review found that shape three
        // times; `write_in_agent_dir` is the fix).
        //
        // **Held from this write until codex has read it** (#619). One file
        // per agent, and the prompt differs per room (`{this_chat}`): a second
        // run of the same agent writing its own before this one's codex read
        // it would give this run the other room's prompt. Released when codex
        // prints `thread.started`, or when the run ends if it never does --
        // see [`AgentsMd`] -- so the rest of the run holds nothing.
        let agents_md = AgentsMd::hold(&self.cli.cfg);
        write_in_agent_dir(&self.cli.cfg, "AGENTS.md", ask.system.as_bytes())
            .context("write the system prompt to AGENTS.md")?;
        let mut text = String::new();
        if handle.is_none() {
            text.push_str(&room_so_far(ask.history));
        }
        text.push_str(ask.message);

        // Where the final message lands. Read from a FILE rather than scraped
        // off stdout: stdout carries the whole event stream, and picking the
        // answer out of it would be parsing a log. `-o` is the CLI's own
        // answer to that question.
        // **A name per run** (#619). It was one name per agent, on the
        // grounds that its turns were serialised by its work lane -- which
        // was never true across rooms: two rooms' turns of one agent run at
        // once, and the second's `-o` overwrote the first's answer. The file
        // is removed when this returns, however it returns, which is what the
        // fixed name was for: a file left on every failing turn.
        let nonce = short_nonce();
        let last_name = format!("{LAST_MESSAGE}-{nonce}.txt");
        // Through the `.tmp` as the turn holds it (deploy's review of #1220).
        let tmp_dir = self.cli.tmp_handle()?;
        let last = self.cli.tmp.join(&last_name);
        let _last = RemovedOnDrop(tmp_dir.clone(), last_name.clone());

        // **The pictures, as files codex can open** (#590): in its TMPDIR,
        // which the sandbox lets it read, named for this run, and removed
        // when this returns, however it returns.
        let pictures = Pictures::write(&tmp_dir, &self.cli.tmp, &nonce, ask.images)?;

        // The prompt goes on stdin below.
        let cmd = self.command(handle, &last, &pictures.0);

        // **The prompt goes on stdin, which `run` writes and then closes.** It
        // was null once, with the note that an INHERITED stdin hangs the turn
        // -- the probe printed "Reading additional input from stdin..." and
        // waited. Closing a piped one is what ends codex's read.
        //
        // **Killed at the phase's ceiling and the grace after it, and in
        // `SPAWNED` while it runs** (#585). It had neither: a hung codex ran
        // until it ended by itself, and a bare `vilago run` stopping never
        // signalled it.
        //
        // **The start and the end of stdout are kept, not a prefix.** Stdout
        // is codex's whole `--json` event stream, including the output of every
        // command it ran, so a long work turn can pass any fixed size honestly
        // and is not refused for it. The first line is `thread.started`, which
        // is the handle; the last are the answer and `turn.completed`; the
        // `-o` file below is the answer's fallback either way.
        let unread = std::sync::Arc::new(std::sync::Mutex::new(Some(agents_md)));
        let read = std::sync::Arc::clone(&unread);
        // **A stopped turn's run is ended by the wait that owns it** (#1296,
        // step 1b): the token is asked on every pass of that wait, and on a
        // stop the group gets SIGTERM, `END_GRACE`, then SIGKILL and the reap.
        // `Place::start` marked the token "ends itself" for this.
        let stopped = || {
            self.cli
                .stop
                .as_ref()
                .is_some_and(|s| s.acted_on().is_some())
        };
        let stopping = self
            .cli
            .stop
            .as_ref()
            .map(|_| vilago_core::child::Stopping {
                now: &stopped,
                grace: crate::claude_code::END_GRACE,
            });
        let out = vilago_core::child::run_keeping_held(
            cmd,
            Some(text.as_bytes()),
            Some(until.saturating_duration_since(std::time::Instant::now())),
            vilago_core::child::Keep {
                head: EVENTS_KEPT,
                tail: EVENTS_KEPT,
                copy: None,
                marker: Some(vilago_core::child::Marker {
                    text: AGENTS_MD_READ,
                    then: Box::new(move || {
                        read.lock().unwrap_or_else(|e| e.into_inner()).take();
                    }),
                }),
            },
            |pid| SPAWNED.hold(pid as i32),
            stopping,
        );
        // However it ended, the run is over and has read all it will.
        unread.lock().unwrap_or_else(|e| e.into_inner()).take();
        let out = out?;
        if out.stopped {
            if let Some(why) = self.cli.stop.as_ref().and_then(|s| s.superseded()) {
                return Err(anyhow::Error::new(why));
            }
        }
        let out = out.complete()?;
        let stdout = events_kept(&out.stdout, &out.stdout_tail);
        if !out.status.success() {
            let se = String::from_utf8_lossy(&out.stderr);
            // **A fork that never began its thread** (#2256 PR 3): its
            // parent couldn't be forked, which the turn falls back from.
            if self.cli.fork && handle.is_some() && !stdout.contains("\"thread.started\"") {
                return Err(anyhow::Error::new(ForkUnmade(
                    the_failure(&out.status.to_string(), &stdout, &se, vilago_core::now())
                        .to_string(),
                )));
            }
            return Err(the_failure(
                &out.status.to_string(),
                &stdout,
                &se,
                vilago_core::now(),
            ));
        }

        let (thread, usage, said) = read_codex_events(&stdout);
        // **An unreadable answer file is an error, not a pass.**
        //
        // This was `unwrap_or_default()`, and an empty reply is classified by
        // the caller as " (pass)" -- so codex exiting 0 without writing the
        // file, for any reason, told the room the agent had nothing to add.
        // Broken plumbing and a deliberate decline are different facts and
        // read identically. `ClaudeCode` has no equivalent exposure because
        // its answer is stdout, which always exists.
        //
        // The event stream already carries the text -- `item.completed` with
        // an `agent_message` -- so it is the first source and the file is the
        // fallback, not the other way round. If neither has anything the turn
        // fails and says which.
        // **Read without following a link** (#590; deploy's review): codex
        // writes this file, and the agent codex runs can put a link here to a
        // file it cannot read -- a person's mail credential -- which a plain
        // read would post into the chat as the answer.
        let written = crate::turn_spawned::read_in(&tmp_dir, &last_name, EVENTS_KEPT as u64);
        let text = match (said, written) {
            (Some(t), _) if !t.trim().is_empty() => t,
            (_, Some(t)) if !t.trim().is_empty() => t,
            _ => bail!(
                "codex exited 0 but produced no answer: no agent_message in its events \
                 and nothing readable at {}",
                last.display()
            ),
        };

        Ok(vilago_core::Answer {
            // The runtime keeps the conversation; reporting entries would give
            // the agent two copies of everything it said.
            added: Vec::new(),
            text: text.trim().to_string(),
            // Whatever the CLI said its thread is, minted or resumed. `None`
            // only if no `thread.started` was seen, which would mean the event
            // shape changed -- and a handle we did not read is better absent
            // than guessed, since a wrong one starts a new thread silently.
            handle: thread,
            usage,
            // This runtime reaches the registry over MCP and never calls back
            // through `Ask::tools`, so nothing went through that surface.
            tool_calls: 0,
        })
    }
}

/// **A fork that wasn't made** (#2256 PR 3): codex ended without
/// beginning a thread, which the turn falls back from.
#[derive(Debug)]
pub(crate) struct ForkUnmade(pub(crate) String);

impl std::fmt::Display for ForkUnmade {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ForkUnmade {}

/// **Whether the codex at `bin` has `exec fork`** (#2256 PR 3; j2's review
/// of the design, 1): asked once per binary in this process, from the
/// command list `codex exec --help` prints. Not `exec fork --help`, which an
/// old codex answers with `exec`'s help, taking `fork` for a prompt
/// (MEASURED with `exec forkx --help` on 0.174.0). One without is said once,
/// with no room in the line, and its turns take the fallback.
pub(crate) fn forks(bin: &Path) -> bool {
    static ASKED: std::sync::OnceLock<std::sync::Mutex<std::collections::BTreeMap<PathBuf, bool>>> =
        std::sync::OnceLock::new();
    let asked = ASKED.get_or_init(Default::default);
    if let Some(has) = asked.lock().unwrap_or_else(|e| e.into_inner()).get(bin) {
        return *has;
    }
    let mut cmd = std::process::Command::new(bin);
    cmd.args(["exec", "--help"]);
    let has = vilago_core::child::run(cmd, None, Some(std::time::Duration::from_secs(30)), None)
        .ok()
        .and_then(|o| o.complete().ok())
        .is_some_and(|o| {
            o.status.success() && help_lists_fork(&String::from_utf8_lossy(&o.stdout))
        });
    let mut m = asked.lock().unwrap_or_else(|e| e.into_inner());
    if m.insert(bin.to_path_buf(), has).is_none() && !has {
        println!(
            "vilago: the codex at {} has no `exec fork`, so a second work turn of an agent \
             in one chat starts a new thread, seeded from the chat (#2256)",
            bin.display()
        );
    }
    has
}

/// **`fork` among the commands `codex exec --help` lists** (0.174.0's
/// shape: `Commands:`, then a line per command, indented).
pub(crate) fn help_lists_fork(help: &str) -> bool {
    help.lines()
        .skip_while(|l| l.trim_end() != "Commands:")
        .skip(1)
        .take_while(|l| l.starts_with(' ') && !l.trim().is_empty())
        .any(|l| l.split_whitespace().next() == Some("fork"))
}

/// **How much of codex's event stream is kept from each end** (#585): a MiB.
/// The first event is `thread.started` and the last are the answer and
/// `turn.completed`, each a line; a MiB at each end is room for every one of
/// them with the command output in between left out.
pub(crate) const EVENTS_KEPT: usize = 1024 * 1024;

/// **The event lines that were kept whole**, from a run that kept a head and
/// a tail (#585).
///
/// When the stream was longer than both, the head ends and the tail begins
/// part-way through a line, so the head's last partial line and the tail's
/// first are dropped rather than joined into one line that is neither.
pub(crate) fn events_kept(head: &[u8], tail: &[u8]) -> String {
    let head = String::from_utf8_lossy(head);
    if tail.is_empty() {
        return head.into_owned();
    }
    let tail = String::from_utf8_lossy(tail);
    let whole_head = head.rsplit_once('\n').map_or("", |(h, _)| h);
    let whole_tail = tail.split_once('\n').map_or("", |(_, t)| t);
    format!("{whole_head}\n{whole_tail}")
}

/// **Whether codex's events end in a refused login** (#587).
///
/// `turn.failed` carries a message and no status field, so this reads the
/// message: the two refusals MEASURED against 0.155.1 on 2026-09-30, with a
/// made-up credential each (recorded on #587).
///
/// - An API key: `unexpected status 401 Unauthorized: Incorrect API key
///   provided: ...`, after ten retries.
/// - A ChatGPT login: `Your access token could not be refreshed. Please log
///   out and sign in again.`, after a 401 and a failed refresh.
///
/// Anything else -- a 500, an unknown model -- is not a refused login, and is
/// reported as the failure it is.
pub(crate) fn login_was_refused(stdout: &str) -> bool {
    stdout.lines().any(|line| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            return false;
        };
        if v.get("type").and_then(|t| t.as_str()) != Some("turn.failed") {
            return false;
        }
        let said = v
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or_default();
        said.contains("unexpected status 401") || said.contains("could not be refreshed")
    })
}

/// **A failed codex run, as its error** (#957). Its reason is codex's own
/// sentence from `turn.failed`, so the room reads that and not the head of
/// the event stream, which is `thread.started`. A refused login is
/// [`LoginRefused`] (#587), as Claude Code's is, so the room is told whose
/// login to fix; a limit, credits, capacity or a rate limit is
/// [`vilago_core::Refused`]; anything else is said as it is.
fn the_failure(status: &str, stdout: &str, stderr: &str, now: u64) -> anyhow::Error {
    let reason = failure_said(stdout);
    let first = reason.clone().unwrap_or_else(|| stdout.trim().to_string());
    let detail: String = format!("{} {}", first, stderr.trim())
        .trim()
        .chars()
        .take(400)
        .collect();
    let said = format!(
        "agent exited {status}: {}",
        if detail.is_empty() {
            "(no output on either stream)"
        } else {
            &detail
        }
    );
    if login_was_refused(stdout) {
        return anyhow::Error::new(LoginRefused(said));
    }
    if let Some((kind, until)) = reason.as_deref().and_then(|r| codex_refusal(r, now)) {
        return anyhow::Error::new(vilago_core::Refused {
            service: vilago_core::Service::Codex,
            kind,
            until,
            raw: said,
        });
    }
    anyhow::anyhow!(said)
}

/// **What codex said when its turn failed**: the last `turn.failed`'s
/// message, or else the last `error` event's (READ FROM SOURCE,
/// `codex-rs/exec/src/exec_events.rs`: both carry only `message`).
fn failure_said(stdout: &str) -> Option<String> {
    let mut failed = None;
    let mut error = None;
    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        match v.get("type").and_then(|t| t.as_str()) {
            Some("turn.failed") => {
                failed = v
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(|m| m.as_str())
                    .map(str::to_string)
            }
            Some("error") => {
                error = v
                    .get("message")
                    .and_then(|m| m.as_str())
                    .map(str::to_string)
            }
            _ => {}
        }
    }
    failed.or(error)
}

/// **Codex's own sentences, by kind** (READ FROM SOURCE,
/// `codex-rs/protocol/src/error.rs`, 2026-10-10). Codex has no structured
/// field for these, so its words are read. "hit your usage limit" matches
/// either apostrophe in "You’ve".
fn codex_refusal(said: &str, now: u64) -> Option<(vilago_core::Kind, Option<u64>)> {
    use vilago_core::Kind;
    let low = said.to_lowercase();
    if low.contains("hit your usage limit") {
        return Some((Kind::UsageLimit, try_again_at(said, now)));
    }
    if low.contains("quota exceeded") || low.contains("out of credits") {
        return Some((Kind::NoCredits, None));
    }
    if low.contains("at capacity") || low.contains("high demand") {
        return Some((Kind::Overloaded, None));
    }
    if low.contains("rate limit exceeded") {
        return Some((Kind::RateLimited, None));
    }
    None
}

/// **The reset in "Try again at ..."**, read as UTC (codex runs with
/// `TZ=UTC`): `3:15 PM` is today, `Oct 12th, 2026 3:15 PM` another day
/// (codex's `%b %-d{suffix}, %Y %-I:%M %p`). `None` for "Try again later."
fn try_again_at(said: &str, now: u64) -> Option<u64> {
    let low = said.to_lowercase();
    let at = low.find("try again at ")? + "try again at ".len();
    let rest = said.get(at..)?.trim().trim_end_matches('.').trim();
    if let Ok(t) = chrono::NaiveTime::parse_from_str(rest, "%I:%M %p") {
        let today = chrono::DateTime::from_timestamp(now as i64, 0)?.date_naive();
        return u64::try_from(today.and_time(t).and_utc().timestamp()).ok();
    }
    let plain = ["st,", "nd,", "rd,", "th,"]
        .iter()
        .fold(rest.to_string(), |s, suffix| s.replace(suffix, ","));
    let t = chrono::NaiveDateTime::parse_from_str(&plain, "%b %d, %Y %I:%M %p").ok()?;
    u64::try_from(t.and_utc().timestamp()).ok()
}

/// Where codex writes its final message (`-o`), in its TMPDIR, before the
/// run's nonce: `codex-last-message-<nonce>.txt`.
const LAST_MESSAGE: &str = "codex-last-message";

/// What codex prints once it has read `$CODEX_HOME/AGENTS.md`.
///
/// MEASURED against 0.155.1 on 2026-09-30 (#619), ten runs, five fresh and
/// five resumed, with no login and a closed port for the model: each opened
/// `AGENTS.md` exactly once, 15-202 ms before printing `thread.started`, and
/// not again in the 15 s each ran -- through `turn.started` and the failed
/// model call. Time to that point varied from 0.07 s to 9.6 s. NOT measured:
/// whether a run that reaches a model and runs long (compaction) reads it
/// again.
const AGENTS_MD_READ: &[u8] = b"thread.started";

/// **An agent's `AGENTS.md`, held from writing it until its codex has read
/// it** (#619).
///
/// The file is one per agent -- codex reads that name from `CODEX_HOME`,
/// which is one per agent because it holds the login -- and the system prompt
/// differs per room. Another run of the same agent waits here only until
/// this run's codex has read the file ([`AGENTS_MD_READ`]), not for the run.
/// Keyed by the config directory. Released on drop.
pub(crate) struct AgentsMd(PathBuf);

static AGENTS_MD_HELD: std::sync::Mutex<std::collections::BTreeSet<PathBuf>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());
static AGENTS_MD_FREED: std::sync::Condvar = std::sync::Condvar::new();

impl AgentsMd {
    pub(crate) fn hold(cfg: &Path) -> AgentsMd {
        let mut held = AGENTS_MD_HELD.lock().unwrap_or_else(|e| e.into_inner());
        while held.contains(cfg) {
            held = AGENTS_MD_FREED
                .wait(held)
                .unwrap_or_else(|e| e.into_inner());
        }
        held.insert(cfg.to_path_buf());
        AgentsMd(cfg.to_path_buf())
    }
}

impl Drop for AgentsMd {
    fn drop(&mut self) {
        AGENTS_MD_HELD
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
        AGENTS_MD_FREED.notify_all();
    }
}

/// A file in a directory the agent can write, removed through that
/// directory's handle when this drops.
struct RemovedOnDrop(std::sync::Arc<vilago_core::atomic::Dir>, String);

impl Drop for RemovedOnDrop {
    fn drop(&mut self) {
        let _ = self.0.remove(&self.1);
    }
}

/// **The turn's pictures, written where codex can read them** (#590), and
/// removed when this is dropped. Named for the run, `in-<nonce>-<n>.<ext>`
/// (#619): with one set of names per agent, two rooms' runs at once replaced
/// or removed each other's pictures before codex read them.
/// Written, and removed, through `dir`, the folder as the turn holds it
/// (deploy's review of #1220); `path` is where codex is told they are.
pub(crate) struct Pictures(
    pub(crate) Vec<PathBuf>,
    std::sync::Arc<vilago_core::atomic::Dir>,
);

impl Pictures {
    pub(crate) fn write(
        dir: &std::sync::Arc<vilago_core::atomic::Dir>,
        path: &Path,
        nonce: &str,
        seen: &[vilago_core::Seen],
    ) -> Result<Pictures> {
        use base64::Engine;
        let mut written = Pictures(Vec::new(), dir.clone());
        for (n, s) in seen.iter().enumerate() {
            let ext = match s.media_type.as_str() {
                "image/png" => "png",
                "image/jpeg" => "jpg",
                "image/gif" => "gif",
                "image/webp" => "webp",
                _ => "img",
            };
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&s.base64)
                .with_context(|| format!("picture {} is not base64", s.name))?;
            // Not a plain write: the agent can write this directory, so a
            // link planted at the name would send the picture wherever it
            // points (deploy's review of #608).
            written.0.push(crate::turn_spawned::write_in(
                dir,
                path,
                &format!("in-{nonce}-{n}.{ext}"),
                &bytes,
            )?);
        }
        Ok(written)
    }
}

impl Drop for Pictures {
    fn drop(&mut self) {
        for n in self
            .0
            .iter()
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()))
        {
            let _ = self.1.remove(n);
        }
    }
}

/// A TOML string literal, for the `-c key=value` overrides.
///
/// The value half is parsed as TOML, so a Windows-shaped path or one with a
/// quote in it must be escaped rather than concatenated. Paths here are ours
/// and contain neither today; this is what stops that being load-bearing.
pub(crate) fn toml_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// **Every flag `codex exec` -- or `codex exec resume <handle>` -- is spawned
/// with**, in [`Codex::argv`]'s order: `last` the file the final message goes
/// to, `bridge` and `sock` the vilago server's and `compact_at` when the thread
/// compacts ([`config_pairs`]), and `pictures` each passed as `-i` (#590). The nightly tool update runs a new
/// codex with them and `--help` (#1233's review, H2).
#[allow(clippy::too_many_arguments)]
pub(crate) fn exec_argv(
    handle: Option<&str>,
    fork: bool,
    last: &Path,
    bridge: &Path,
    sock: &Path,
    compact_at: u64,
    model: Option<&str>,
    native_tools: Option<&str>,
    effort: Option<&vilago_core::Effort>,
    pictures: &[PathBuf],
) -> Vec<String> {
    let mut a: Vec<String> = vec!["exec".into()];
    match handle {
        // **A fork of the trunk** (#2256 PR 3, D4): a new thread with the
        // parent's history, the parent's file unchanged (MEASURED on
        // codex-cli 0.174.0, D1). Its prompt is `-`, read from stdin, as its
        // help says; `exec fork` takes the flags below as `exec resume`
        // does (MEASURED from 0.174.0's help).
        Some(h) if fork => {
            a.push("fork".into());
            a.push(h.into());
            a.push("-".into());
        }
        // Resume takes the id positionally, before the prompt.
        Some(h) => {
            a.push("resume".into());
            a.push(h.into());
        }
        None => {}
    }
    a.extend([
        "--json".into(),
        "-o".into(),
        last.to_string_lossy().into_owned(),
        // A workspace is not a git repository and codex refuses to start
        // outside one without this.
        "--skip-git-repo-check".into(),
        // **The closed list**, and the exact counterpart of Claude's
        // `--strict-mcp-config`: without it codex would read the
        // operator's own `config.toml` and inherit whatever servers and
        // settings are in it. Auth still comes from `CODEX_HOME`, which
        // the help says and the probe confirmed.
        "--ignore-user-config".into(),
        // The same trade as `--permission-mode bypassPermissions`: its own
        // help says it is "intended solely for running in environments
        // that are externally sandboxed", which is this one. The boundary
        // is landlock's, applied in `SpawnedCli::command`, and is not the
        // CLI's to relax.
        "--dangerously-bypass-approvals-and-sandbox".into(),
    ]);
    a.extend(config_pairs(bridge, sock, compact_at));
    // **The git identity and GitHub credential DO reach the commands
    // codex runs, and no override is needed.** Raised in review as a
    // likely parity defect -- `shell_environment_policy` is documented to
    // exclude `*TOKEN*` and `*SECRET*`, and `--ignore-user-config` stops
    // a config file widening it, which would mean a codex agent could not
    // push where a claude-code agent could.
    //
    // MEASURED against 0.155.0, three runs, 2026-09-19. With
    // `GH_TOKEN=probe-sentinel-9f3` and `GIT_AUTHOR_NAME=ProbeBot` in
    // this process's environment, `printenv` inside a codex shell command
    // printed both: with an explicit `inherit="all"` policy, with no
    // policy at all, and with no policy AND `--ignore-user-config` --
    // which is the combination this code actually ships.
    //
    // So the override that was briefly here guarded nothing, and is gone
    // rather than left in with a reason that is not true. Recorded
    // because the next reader will have the same worry and the docs will
    // still say what they say.
    if let Some(m) = model {
        a.push("--model".into());
        a.push(m.to_string());
    }
    // Spelled in `Cli::effort_args`, with the other per-CLI differences,
    // rather than here. #6 recorded effort as discarded on this runtime,
    // and it was -- because nothing was passing it.
    a.extend(Cli::Codex.builtin_tools_args(native_tools));
    a.extend(Cli::Codex.effort_args(effort));
    // **The pictures the message showed** (#590), one `-i` each, which
    // `exec` and `exec resume` both take. MEASURED against 0.155.1 on
    // 2026-09-30 (#590): a fresh run read one and answered with its word,
    // and so did a resumed one.
    for p in pictures {
        a.push("-i".into());
        a.push(p.to_string_lossy().into_owned());
    }
    // **The prompt goes on stdin, not the argv** -- #115, the same fix as
    // `ClaudeCode::ask` and for the same reason: `/proc/<pid>/cmdline` is
    // readable by any confined agent that can run a command, and this
    // adapter's `text` is the whole of it -- system prompt, history and
    // message, since codex has no `--append-system-prompt`.
    //
    // MEASURED 2026-09-20 from `codex exec --help`: with no positional
    // PROMPT, *"instructions are read from stdin"*.
    //
    // This also retires the `--` guard that used to be here. It existed
    // because a bare positional starting with `-` parsed as an option, and
    // a prompt of exactly `-` meant "read stdin" while stdin was null --
    // burning a turn and returning an empty answer the room read as a
    // pass. With no positional at all, neither case can arise.
    a
}

/// **The `-c` overrides every codex turn is started with** (#1215), from
/// the bridge it starts, the pointer the bridge dials and when its thread
/// compacts ([`compact_at`]): [`Codex::argv`] passes them, and the nightly
/// tool update checks a new codex takes them (`toolupdate::check`), so a key
/// or a value it no longer reads fails there rather than in every turn.
pub(crate) fn config_pairs(bridge: &Path, sock: &Path, compact_at: u64) -> Vec<String> {
    vec![
        // **The login in its file** (#990 review): where a person's kept
        // login is copied in, and a refresh copied back from. A keyring, where
        // codex finds one, would hold a refresh nothing copies back.
        "-c".into(),
        "cli_auth_credentials_store=file".into(),
        // **No `AGENTS.md` from the workspace** (#1023): its instructions are
        // the harness's, in `$CODEX_HOME/AGENTS.md`. Any turn that writes the
        // workspace could otherwise leave instructions for every later one (a
        // ring note's now writes only `ring/`) -- the Claude path's empty
        // `--setting-sources` already drops `CLAUDE.md`. Codex's
        // `read_project_docs` reads nothing at 0 (its source; not measured
        // here).
        "-c".into(),
        "project_doc_max_bytes=0".into(),
        "-c".into(),
        format!(
            "mcp_servers.vilago.command={}",
            toml_string(&bridge.to_string_lossy())
        ),
        "-c".into(),
        format!(
            "mcp_servers.vilago.args=[{}]",
            // From `vilago_mcp`, not written out again: the Claude path reads
            // the same function through `mcp_config`, so a change to how the
            // bridge is invoked reaches both or neither.
            vilago_mcp::bridge_argv(sock)
                .iter()
                .map(|a| toml_string(a))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        // **Codex waits out the longest tool call** (deploy's review of
        // #1212, 6): its own limit has been a minute in older versions, and is
        // 300 s in 0.164, so it cut a long `run` short. MEASURED on 0.164.0,
        // 2026-10-24: `420.0` read as 420.0. A value it can't read fails every
        // turn ("invalid type"), so it's written as a float, as codex's schema
        // has it.
        "-c".into(),
        format!(
            "mcp_servers.vilago.tool_timeout_sec={}.0",
            crate::turn_spawned::TOOL_CALL_WAIT.as_secs()
        ),
        // **Auto-compact, said by the harness** (#2187): see [`compact_at`]
        // for what was measured. An integer: codex's schema has an `i64`, and
        // "1.5" or a string fails every turn at load.
        "-c".into(),
        format!("model_auto_compact_token_limit={compact_at}"),
    ]
}

/// **The window taken for a model the harness has no window for** (#2187),
/// in tokens: 272,000, the smallest any model in codex's own listing has
/// (0.177.1, 2026-12-12) and the window codex gives a model it doesn't know.
/// Too small is the safe side: codex compacts a little early. Too big would
/// be harmless too -- codex keeps its own limit under 90% of the window --
/// but would leave the compacting to codex's default again.
pub(crate) const FALLBACK_WINDOW: u64 = 272_000;

/// **When a codex thread compacts, in tokens** (#2187): the point the harness
/// compacts a routed agent's conversation at, 75% of what the model may use
/// (`turn_routed::COMPACT_AFTER_PERCENT` of `turn_routed::usable`), from the
/// model's window as the harness knows it ([`window`]), or
/// [`FALLBACK_WINDOW`]'s when it doesn't. Passed as
/// `model_auto_compact_token_limit` on every launch ([`config_pairs`]), so
/// a long thread compacts on purpose rather than by whatever a codex release
/// defaults to.
///
/// MEASURED 2026-12-12 against codex 0.177.1, with a local stand-in for the
/// model's API (no model, no key, no cost) answering each request with the
/// usage it was told to, under this module's flags (`--ignore-user-config`):
/// - **codex compacts at the start of a resumed turn** once the last turn's
///   usage is over its limit: it asks the model for a "CONTEXT CHECKPOINT
///   COMPACTION" summary, writes a `compacted` item into the rollout, and
///   sends the turn on the summary.
/// - **With nothing set, it already compacts, at 90% of the model's
///   window** as its own listing gives it (`context_window`): gpt-6.1-terra
///   (500,000) at 451,000 tokens and not at 449,000; a model it doesn't know
///   as a 272,000 window, at 245,000 and not at 244,000.
/// - **With the pair, at the pair's value:** 362,712 for gpt-6.1-terra --
///   at 363,000 and not at 362,000. A value over 90% of the window is held
///   to 90% (775,000 compacted at 460,000).
/// - **A `config.toml` in `CODEX_HOME` is not read**: one saying 1,000
///   compacted nothing under `--ignore-user-config`, and compacted at once
///   without it. So an agent can't move the limit.
/// - An unknown key (`model_auto_compact_token_limt`) or a value of the
///   wrong type fails at load, rc 1, which is what the nightly check sees.
///
/// **The window is codex's own, not models.dev's.** models.dev lists every
/// gpt-6 model at 1,050,000 tokens, the API's; codex runs gpt-6.1-terra in
/// 500,000. Three quarters of models.dev's would be past codex's own 90%,
/// and codex would hold it there.
pub(crate) fn compact_at(window: Option<vilago_core::Window>) -> u64 {
    let w = window.unwrap_or(vilago_core::Window {
        context: FALLBACK_WINDOW,
        max_output: None,
    });
    crate::turn_routed::usable(w) * crate::turn_routed::COMPACT_AFTER_PERCENT / 100
}

/// [`compact_at`] for a launch, which says once per model when the harness
/// has no window for it and [`FALLBACK_WINDOW`]'s is used.
pub(crate) fn compact_at_for(window: Option<vilago_core::Window>, model: Option<&str>) -> u64 {
    let at = compact_at(window);
    if window.is_none() {
        static SAID: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
            std::sync::OnceLock::new();
        let m = model.unwrap_or("codex's default model").to_string();
        let first = SAID
            .get_or_init(Default::default)
            .lock()
            .map(|mut s| s.insert(m.clone()))
            .unwrap_or(true);
        if first {
            eprintln!(
                "vilago: codex: no window is known for {m}, so its threads compact at \
                 {at} tokens, as a {FALLBACK_WINDOW}-token window's would (#2187)"
            );
        }
    }
    at
}

/// **A codex model's window as the harness knows it** (#2187): from the
/// provider's model list, which is codex's own `debug models` listing
/// (`efforts::list_codex`), recorded in `models.json`. `None` when the list
/// is missing, doesn't have the model, or says no window -- and when no model
/// is named, since codex then picks its own.
pub(crate) fn window(
    home: &Path,
    owner: Option<&vilago_core::HumanId>,
    provider: &str,
    model: Option<&str>,
) -> Option<vilago_core::Window> {
    let f = crate::catalogues::facts(home, owner, provider, model?)?;
    Some(vilago_core::Window {
        context: f.context?,
        max_output: f.max_output,
    })
}

/// The thread id and the usage, from codex's JSONL event stream.
///
/// **MEASURED 2026-09-18 against 0.155.0**, by running the CLI rather than
/// reading about it:
///
/// ```text
/// {"type":"thread.started","thread_id":"01a0b86c-…"}
/// {"type":"turn.completed","usage":{"input_tokens":23289,"cached_input_tokens":19968,
///  "cache_write_input_tokens":0,"output_tokens":72,"reasoning_output_tokens":57}}
/// ```
///
/// **`input_tokens` is INCLUSIVE of `cached_input_tokens`** -- the OpenRouter
/// shape, not the disjoint one Claude Code uses. Inferred from the numbers
/// rather than from a document: 23,289 total against 19,968 cached is a
/// plausible resumed prompt, where summing them would be 43k for a two-line
/// exchange. `Usage::fresh` is therefore the difference, which is the same
/// normalisation `vilago-openai` does and for the same reason -- getting it
/// backwards is wrong by the entire cache read, in the direction that looks
/// plausible.
///
/// Unknown fields are ignored and a missing event yields `None` rather than a
/// zero: a usage of zero is a claim, and "the shape changed" is not that
/// claim.
#[allow(clippy::type_complexity)]
pub(crate) fn read_codex_events(
    stdout: &str,
) -> (Option<String>, Option<vilago_core::Usage>, Option<String>) {
    let (mut thread, mut usage, mut said) = (None, None, None);
    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        match v.get("type").and_then(|t| t.as_str()) {
            Some("thread.started") => {
                thread = v
                    .get("thread_id")
                    .and_then(|t| t.as_str())
                    .map(str::to_string)
            }
            Some("turn.completed") => {
                if let Some(u) = v.get("usage") {
                    let n = |k: &str| u.get(k).and_then(serde_json::Value::as_u64).unwrap_or(0);
                    let (input, cached, written) = (
                        n("input_tokens"),
                        n("cached_input_tokens"),
                        n("cache_write_input_tokens"),
                    );
                    let output = n("output_tokens") + n("reasoning_output_tokens");
                    // **A usage of zero is a claim, and this is the half the
                    // absent-event check does not cover.** A `turn.completed`
                    // whose `usage` object is renamed or nested by a later
                    // version reads as every counter zero -- a turn that
                    // really ran, recorded as free. `vilago-openai` guards the
                    // present-but-unreadable case the same way.
                    if input == 0 && output == 0 {
                        continue;
                    }
                    usage = Some(vilago_core::Usage {
                        // **Both subtracted, which is what `vilago-openai`
                        // does and what this comment used to claim falsely.**
                        // `input_tokens` is the whole prompt, so cache WRITES
                        // are in it as well as cache reads. Subtracting only
                        // the reads leaves the writes in `fresh` and adds them
                        // again as `cache_written`: with 10000/6000/3000,
                        // `Usage::input()` reports 13,000 against a stated
                        // 10,000 and the budget is charged for the whole
                        // write.
                        //
                        // `saturating_sub` twice for the reason the openai
                        // adapter gives: a server reporting more cached than
                        // prompt is wrong, and underflowing turns a small
                        // error into a budget that never spends again.
                        fresh: input.saturating_sub(cached).saturating_sub(written),
                        cache_read: cached,
                        cache_written: written,
                        // Reasoning tokens are billed as output and are output.
                        output,
                    });
                }
            }
            // The answer itself, so a turn does not depend on the `-o` file
            // having been written.
            Some("item.completed") => {
                let item = v.get("item");
                if item.and_then(|i| i.get("type")).and_then(|t| t.as_str())
                    == Some("agent_message")
                {
                    if let Some(t) = item.and_then(|i| i.get("text")).and_then(|t| t.as_str()) {
                        said = Some(t.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    (thread, usage, said)
}

/// How long a CLI process may sit unused before it is killed.
///
/// One held process is one Node runtime resident for as long as it is held.
/// Holding one per (agent, room, phase) for ever costs memory on a box with a
/// fixed budget, and most sessions go quiet and never come back. Checked by
/// `reap_idle_agents`, on the housekeeping tick and at the top of every Claude
/// Code turn.
pub(crate) const HELD_IDLE_SECS: u64 = 900;

#[cfg(test)]
mod what_the_second_spawned_runtime_forced_out {
    use super::*;

    /// **The two CLIs spell the flag differently**, and both spellings are
    /// MEASURED against the installed binaries on 2026-09-19.
    ///
    /// The LEVEL is passed through untouched in both. Which rungs a model has
    /// is the registry's answer, checked once before the turn, not something
    /// either of these should be rewriting.
    #[test]
    fn each_cli_is_told_effort_in_its_own_spelling() {
        let e: vilago_core::Effort = serde_json::from_value(serde_json::json!("xhigh")).unwrap();
        assert_eq!(Cli::Claude.effort_args(Some(&e)), vec!["--effort", "xhigh"]);
        assert_eq!(
            Cli::Codex.effort_args(Some(&e)),
            vec!["-c", "model_reasoning_effort=xhigh"]
        );
    }

    /// **A rung neither CLI's own help lists still goes through.** `none` is
    /// real on gpt-5.6 -- MEASURED, codex accepted it -- and appears in no
    /// `claude --help`. An adapter that filtered to a list it knew would drop
    /// a level the provider supports.
    #[test]
    fn a_level_the_cli_help_does_not_list_is_still_passed_through() {
        let e: vilago_core::Effort = serde_json::from_value(serde_json::json!("none")).unwrap();
        assert_eq!(
            Cli::Codex.effort_args(Some(&e)),
            vec!["-c", "model_reasoning_effort=none"]
        );
    }

    /// **Not asked for is not a level.** No flag, so the CLI stays on its own
    /// default. Passing one anyway would overrule every agent that never
    /// asked, and on claude it would not even be visible: MEASURED, an unknown
    /// `--effort` value warns and runs at the default.
    #[test]
    fn no_effort_adds_no_flag_on_either_cli() {
        assert!(Cli::Claude.effort_args(None).is_empty());
        assert!(Cli::Codex.effort_args(None).is_empty());
    }

    /// **MEASURED against `codex` 0.155.0, 2026-09-18.** These are the two
    /// event lines the CLI actually printed, kept verbatim so a version that
    /// changes the shape fails here rather than in a room.
    const REAL: &str = r#"{"type":"thread.started","thread_id":"01a0b86c-04b4-7733-8f74-959c4c1ed1f6"}
{"type":"turn.started"}
{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"PROBE"}}
{"type":"turn.completed","usage":{"input_tokens":23289,"cached_input_tokens":19968,"cache_write_input_tokens":0,"output_tokens":72,"reasoning_output_tokens":57}}"#;

    /// The handle is READ, not minted -- the difference from Claude Code, and
    /// the reason `Answer::handle` being a return value rather than an
    /// argument turned out to be right.
    #[test]
    fn the_thread_id_comes_back_from_the_run() {
        let (thread, _, _) = read_codex_events(REAL);
        assert_eq!(
            thread.as_deref(),
            Some("01a0b86c-04b4-7733-8f74-959c4c1ed1f6")
        );
    }

    /// **`input_tokens` is inclusive of the cached ones**, the OpenRouter
    /// shape rather than Claude Code's disjoint one. Getting this backwards is
    /// wrong by the entire cache read, in the direction that looks plausible:
    /// it would report 43,257 tokens read for a two-line exchange.
    #[test]
    fn cached_input_is_subtracted_rather_than_added() {
        let (_, usage, _) = read_codex_events(REAL);
        let u = usage.expect("a turn.completed carries usage");
        assert_eq!(u.fresh, 23289 - 19968);
        assert_eq!(u.cache_read, 19968);
        assert_eq!(u.output, 72 + 57, "reasoning is billed as output");
        assert_eq!(u.input(), 23289, "and the whole prompt still adds up");
    }

    /// **A cache WRITE is in `input_tokens` too, so it is subtracted too.**
    ///
    /// Subtracting only the reads leaves the writes in `fresh` and adds them
    /// again as `cache_written`, and `Usage::input()` then reports more than
    /// the server stated -- the budget charged for the whole write. The
    /// probe's own turn had no writes, so this is the case its numbers could
    /// not have caught.
    #[test]
    fn a_cache_write_is_not_counted_twice() {
        let line = r#"{"type":"turn.completed","usage":{"input_tokens":10000,"cached_input_tokens":6000,"cache_write_input_tokens":3000,"output_tokens":100,"reasoning_output_tokens":0}}"#;
        let (_, usage, _) = read_codex_events(line);
        let u = usage.unwrap();
        assert_eq!(u.fresh, 1000, "10000 - 6000 read - 3000 written");
        assert_eq!(
            u.input(),
            10000,
            "and the parts add back to what was reported"
        );
    }

    /// The answer comes from the event stream, so a missing `-o` file is not
    /// an agent with nothing to say.
    #[test]
    fn the_answer_is_in_the_events() {
        let (_, _, said) = read_codex_events(REAL);
        assert_eq!(said.as_deref(), Some("PROBE"));
    }

    /// **A renamed usage field is not a free turn.** Every counter defaulting
    /// to zero would record a turn that really ran as costing nothing.
    #[test]
    fn a_usage_object_that_reads_as_all_zero_is_no_usage() {
        let line = r#"{"type":"turn.completed","usage":{"renamed_in_a_later_version":99}}"#;
        let (_, usage, _) = read_codex_events(line);
        assert!(usage.is_none());
    }

    /// A stream with no `turn.completed` reports no usage rather than zero.
    /// Zero is a claim about a turn that ran; absence is what we actually
    /// know if the shape changed.
    #[test]
    fn a_missing_event_is_not_a_usage_of_zero() {
        let (thread, usage, _) = read_codex_events(r#"{"type":"thread.started","thread_id":"t1"}"#);
        assert_eq!(thread.as_deref(), Some("t1"));
        assert!(usage.is_none());
    }

    /// Noise on stdout does not stop the events being found. The CLI prints a
    /// human header before the JSONL when it feels like it, and a parser that
    /// died on the first unparseable line would lose the handle -- which
    /// silently starts a new thread next turn.
    #[test]
    fn lines_that_are_not_json_are_skipped() {
        let mixed = format!("OpenAI Codex v0.155.0\n--------\n{REAL}\ntokens used 2,679");
        let (thread, usage, _) = read_codex_events(&mixed);
        assert!(thread.is_some() && usage.is_some());
    }

    /// The `-c` overrides are TOML, so a path is a quoted string and not a
    /// bare word. Ours contain nothing needing an escape today, which is
    /// exactly why the escaping is written down rather than assumed.
    /// **A line cut where the kept head ends or the kept tail begins is
    /// dropped, not joined** (#585): joined, the two halves would be one line
    /// that is neither.
    #[test]
    fn the_lines_cut_at_either_end_of_what_was_kept_are_dropped() {
        let head = b"{\"type\":\"thread.started\",\"thread_id\":\"t1\"}\n{\"type\":\"item.st";
        let tail = b"arted\"}\n{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"hi\"}}\n";
        let kept = events_kept(head, tail);
        assert_eq!(
            kept.lines().collect::<Vec<_>>(),
            vec![
                r#"{"type":"thread.started","thread_id":"t1"}"#,
                r#"{"type":"item.completed","item":{"type":"agent_message","text":"hi"}}"#,
            ]
        );
        let (thread, _, said) = read_codex_events(&kept);
        assert_eq!(thread.as_deref(), Some("t1"));
        assert_eq!(said.as_deref(), Some("hi"));
        // With nothing past the head, the head is the whole stream.
        assert_eq!(events_kept(b"a\nb", b""), "a\nb");
    }

    /// 2026-10-10 15:00:00 UTC.
    const AT_THREE: u64 = 1_791_644_400;

    /// **The room reads codex's sentence, not the head of its stream** (#957).
    /// The stream starts with `thread.started`; the reason is in `turn.failed`.
    #[test]
    fn a_failure_is_said_in_codexs_own_sentence() {
        let stdout = r#"{"type":"thread.started","thread_id":"t"}
{"type":"turn.started"}
{"type":"turn.failed","error":{"message":"You’ve hit your usage limit. Try again at 3:15 PM."}}"#;
        let e = the_failure("exit status: 1", stdout, "", AT_THREE);
        let said = format!("{e:#}");
        assert!(
            said.starts_with("agent exited exit status: 1: You’ve hit your usage limit."),
            "{said}"
        );
        let r = e.downcast_ref::<vilago_core::Refused>().expect("typed");
        assert_eq!(r.service, vilago_core::Service::Codex);
        assert_eq!(r.kind, vilago_core::Kind::UsageLimit);
        assert_eq!(r.until, Some(AT_THREE + 15 * 60), "3:15 PM, UTC, today");
    }

    /// **Each of codex's sentences** (READ FROM SOURCE, `codex-rs/protocol/
    /// src/error.rs`, 2026-10-10), either apostrophe, and the control.
    #[test]
    fn codexs_sentences_are_their_kinds() {
        use vilago_core::Kind;
        let k = |s: &str| codex_refusal(s, AT_THREE).map(|(k, _)| k);
        assert_eq!(
            k("You’ve hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit https://chatgpt.com/settings/usage to purchase more credits or try again at 3:15 PM."),
            Some(Kind::UsageLimit)
        );
        assert_eq!(
            k("You've hit your usage limit. Try again later."),
            Some(Kind::UsageLimit)
        );
        assert_eq!(
            k("Quota exceeded. Check your plan and billing details."),
            Some(Kind::NoCredits)
        );
        assert_eq!(
            k("Your workspace is out of credits. Add credits to continue."),
            Some(Kind::NoCredits)
        );
        assert_eq!(
            k("Selected model is at capacity. Please try a different model."),
            Some(Kind::Overloaded)
        );
        assert_eq!(
            k("We’re currently experiencing high demand, which may cause temporary errors."),
            Some(Kind::Overloaded)
        );
        assert_eq!(k("rate limit exceeded: slow down"), Some(Kind::RateLimited));
        assert_eq!(k("unexpected status 500 Internal Server Error"), None);
    }

    /// **The time codex prints, read back in UTC** (`TZ=UTC` at spawn): today
    /// as `3:15 PM`, another day as `Oct 12th, 2026 3:15 PM`, and none at all.
    #[test]
    fn try_again_at_is_read_in_utc() {
        assert_eq!(
            try_again_at("Try again at 3:15 PM.", AT_THREE),
            Some(AT_THREE + 15 * 60)
        );
        assert_eq!(
            try_again_at("or try again at Oct 12th, 2026 3:15 PM.", AT_THREE),
            Some(AT_THREE + 2 * 86_400 + 15 * 60)
        );
        assert_eq!(
            try_again_at("Try again at Oct 5th, 2026 3:05 AM.", AT_THREE),
            Some(AT_THREE - 5 * 86_400 - 12 * 3600 + 5 * 60)
        );
        assert_eq!(try_again_at("Try again later.", AT_THREE), None);
    }

    /// **A refused login is still `LoginRefused`**, and a failure that is
    /// neither reads with codex's sentence and is untyped.
    #[test]
    fn a_refused_login_and_an_other_failure_are_as_before() {
        let login = r#"{"type":"thread.started","thread_id":"t"}
{"type":"turn.failed","error":{"message":"Your access token could not be refreshed. Please log out and sign in again."}}"#;
        let e = the_failure("exit status: 1", login, "", AT_THREE);
        assert!(e.downcast_ref::<LoginRefused>().is_some(), "{e:#}");
        let other = r#"{"type":"thread.started","thread_id":"t"}
{"type":"turn.failed","error":{"message":"unexpected status 500 Internal Server Error"}}"#;
        let e = the_failure("exit status: 1", other, "", AT_THREE);
        assert!(e.downcast_ref::<vilago_core::Refused>().is_none(), "{e:#}");
        assert!(format!("{e:#}").contains("unexpected status 500"), "{e:#}");
    }

    /// **Every refresh codex 0.155.1 can't make is a refused login** (#1246;
    /// deploy's review): its five messages (`login/src/auth/manager.rs`, the
    /// 0.155.1 source) all say "could not be refreshed". So a kept refresh
    /// token already used -- a refresh a turn left that wasn't kept, say --
    /// asks its person to sign in again.
    #[test]
    fn every_refresh_codex_cant_make_is_a_refused_login() {
        for said in [
            "Your access token could not be refreshed because your refresh token has expired. Please log out and sign in again.",
            "Your access token could not be refreshed because your refresh token was already used. Please log out and sign in again.",
            "Your access token could not be refreshed because your refresh token was revoked. Please log out and sign in again.",
            "Your access token could not be refreshed. Please log out and sign in again.",
            "Your access token could not be refreshed because you have since logged out or signed in to another account. Please sign in again.",
        ] {
            let events = format!(
                "{{\"type\":\"thread.started\",\"thread_id\":\"t\"}}\n{}",
                serde_json::json!({"type": "turn.failed", "error": {"message": said}})
            );
            assert!(login_was_refused(&events), "{said}");
        }
    }

    /// **The two refusals codex was measured printing, and a control**
    /// (#587). The lines are the ones recorded on #587, the key masked as
    /// codex masks it.
    #[test]
    fn a_refused_login_is_told_from_other_failures_by_its_last_event() {
        let key = r#"{"type":"thread.started","thread_id":"t"}
{"type":"error","message":"Reconnecting... 5/5 (unexpected status 401 Unauthorized: Incorrect API key provided)"}
{"type":"turn.failed","error":{"message":"unexpected status 401 Unauthorized: Incorrect API key provided: sk-proj-****0000. You can find your API key at https://platform.openai.com/account/api-keys., url: https://api.openai.com/v1/responses, auth error: 401, auth error code: invalid_api_key"}}"#;
        let chatgpt = r#"{"type":"thread.started","thread_id":"t"}
{"type":"turn.failed","error":{"message":"Your access token could not be refreshed. Please log out and sign in again."}}"#;
        let other = r#"{"type":"thread.started","thread_id":"t"}
{"type":"error","message":"unexpected status 401 Unauthorized, retrying"}
{"type":"turn.failed","error":{"message":"unexpected status 500 Internal Server Error"}}"#;
        assert!(login_was_refused(key), "a refused API key");
        assert!(
            login_was_refused(chatgpt),
            "a ChatGPT login that could not refresh"
        );
        assert!(
            !login_was_refused(other),
            "a 500 is not a refused login, even after a 401 on the way"
        );
    }

    /// **Each picture is written where codex reads it, and goes with the
    /// turn** (#590): one file per picture, named by its place and type, the
    /// bytes decoded, and removed when the turn's `Pictures` is dropped.
    #[test]
    fn a_turns_pictures_are_written_for_codex_and_removed_after() {
        use base64::Engine;
        let d = vilago_core::test_support::scratch("codex-pictures");
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let seen = [
            vilago_core::Seen {
                media_type: "image/png".into(),
                base64: b64(b"png bytes"),
                name: "a.png".into(),
            },
            vilago_core::Seen {
                media_type: "image/jpeg".into(),
                base64: b64(b"jpeg bytes"),
                name: "b.jpg".into(),
            },
        ];
        let held = std::sync::Arc::new(vilago_core::atomic::Dir::open_nofollow(&d).unwrap());
        let p = Pictures::write(&held, &d, "n1", &seen).unwrap();
        assert_eq!(p.0, vec![d.join("in-n1-0.png"), d.join("in-n1-1.jpg")]);
        assert_eq!(std::fs::read(&p.0[0]).unwrap(), b"png bytes");
        assert_eq!(std::fs::read(&p.0[1]).unwrap(), b"jpeg bytes");
        let written = p.0.clone();
        drop(p);
        assert!(
            written.iter().all(|f| !f.exists()),
            "left behind: {written:?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_config_override_is_a_toml_string() {
        assert_eq!(
            toml_string("/home/j/.vilago/sock/a.sock"),
            "\"/home/j/.vilago/sock/a.sock\""
        );
        assert_eq!(toml_string(r#"a"b"#), r#""a\"b""#);
    }

    /// The only four things that differ between the two spawned CLIs, held
    /// so a fifth is a deliberate addition.
    #[test]
    fn the_two_spawned_clis_differ_in_four_named_ways() {
        assert_eq!(Cli::Claude.bin_name(), "claude");
        assert_eq!(Cli::Codex.bin_name(), "codex");
        // The other three are on `Cli` as well, which is the point: a fifth
        // difference is a method here rather than another inline match.
        assert!(Cli::Claude.records_its_owner());
        assert!(!Cli::Codex.records_its_owner());
        assert!(Cli::Claude.reads_skills());
        assert!(!Cli::Codex.reads_skills());
    }
}

/// **A codex process names its tool pointer for the sandbox's `mxr`** (#895),
/// the one its bridge dials, and an injected value cannot replace it.
#[cfg(test)]
mod the_sandboxs_mxr_pointer {
    use super::*;

    /// **Codex runs in UTC** (#957), so the reset time it prints reads back
    /// as one instant whatever the host's zone, and an injected zone loses.
    #[test]
    fn codex_runs_in_utc() {
        let d = Path::new("/nonexistent/codex-tz");
        let Ok(sandbox) = vilago_sandbox::Sandbox::new().build() else {
            return;
        };
        let codex = Codex {
            cli: SpawnedCli {
                bin: d.join("codex"),
                ws: d.join("ws"),
                cfg: d.join("cfg"),
                tmp: d.join("tmp"),
                tmp_dir: None,
                home_dir: None,
                throwaway: None,
                model: None,
                effort: None,
                path: "/usr/bin".into(),
                environment: vec![("TZ".into(), "America/Los_Angeles".into())],
                sandbox,
                ceiling: std::time::Duration::from_secs(60),
                stop: None,
                rate: None,
                fork: false,
            },
            sock: d.join("turn.current"),
            bridge: d.join("vilago"),
            native_tools: None,
            compact_at: crate::codex::compact_at(None),
        };
        let cmd = codex.command(None, &d.join("last"), &[]);
        let tz: Vec<String> = cmd
            .get_envs()
            .filter(|(k, _)| *k == "TZ")
            .filter_map(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
            .collect();
        assert_eq!(tz.last().map(String::as_str), Some("UTC"), "{tz:?}");
    }

    #[test]
    fn codex_carries_its_pointer_and_an_injected_one_loses() {
        let d = Path::new("/nonexistent/codex-mxr");
        let Ok(sandbox) = vilago_sandbox::Sandbox::new().build() else {
            return;
        };
        let codex = Codex {
            cli: SpawnedCli {
                bin: d.join("codex"),
                ws: d.join("ws"),
                cfg: d.join("cfg"),
                tmp: d.join("tmp"),
                tmp_dir: None,
                home_dir: None,
                throwaway: None,
                model: None,
                effort: None,
                path: "/usr/bin".into(),
                environment: vec![(crate::cli::TOOLS_POINTER.into(), "/elsewhere".into())],
                sandbox,
                ceiling: std::time::Duration::from_secs(60),
                stop: None,
                rate: None,
                fork: false,
            },
            sock: d.join("turn.current"),
            bridge: d.join("vilago"),
            native_tools: None,
            compact_at: crate::codex::compact_at(None),
        };
        let cmd = codex.command(None, &d.join("last"), &[]);
        let set: Vec<String> = cmd
            .get_envs()
            .filter(|(k, _)| *k == crate::cli::TOOLS_POINTER)
            .filter_map(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
            .collect();
        assert_eq!(set, ["/nonexistent/codex-mxr/turn.current"]);
    }
}

/// **Codex waits out the longest tool call** (deploy's review of #1212, 6): a
/// website login through a code page can take minutes, and codex's own limit
/// on an MCP call has been a minute in versions before 0.164.
#[cfg(test)]
mod a_tool_call_is_waited_out {
    use super::*;

    #[test]
    fn codex_waits_out_the_longest_site_login() {
        let d = Path::new("/nonexistent/codex-wait");
        let Ok(sandbox) = vilago_sandbox::Sandbox::new().build() else {
            return;
        };
        let codex = Codex {
            cli: SpawnedCli {
                bin: d.join("codex"),
                ws: d.join("ws"),
                cfg: d.join("cfg"),
                tmp: d.join("tmp"),
                tmp_dir: None,
                home_dir: None,
                throwaway: None,
                model: None,
                effort: None,
                path: "/usr/bin".into(),
                environment: Vec::new(),
                sandbox,
                ceiling: std::time::Duration::from_secs(60),
                stop: None,
                rate: None,
                fork: false,
            },
            sock: d.join("turn.current"),
            bridge: d.join("vilago"),
            native_tools: None,
            compact_at: crate::codex::compact_at(None),
        };
        let argv = codex.argv(None, &d.join("last"), &[]);
        let secs: f64 = argv
            .iter()
            .find_map(|a| a.strip_prefix("mcp_servers.vilago.tool_timeout_sec="))
            .expect("codex is told how long a tool call may take")
            .parse()
            .unwrap();
        assert!(
            secs >= crate::site_login::LONGEST_ASK.as_secs_f64(),
            "{secs} s"
        );
    }
}

/// **A stopped Codex turn** (#1296, step 1b; deploy's review of #1311).
#[cfg(test)]
mod a_stopped_turn {
    use super::*;

    /// **A turn stopped before it starts doesn't start** (deploy's review of
    /// #1311): `ask` returns the stop, and neither writes `AGENTS.md` nor
    /// spawns codex -- whose binary here doesn't exist, and whose `.tmp`
    /// doesn't either, so a run that went on would fail some other way.
    #[test]
    fn a_turn_stopped_before_it_starts_writes_nothing_and_spawns_nothing() {
        let d = vilago_core::test_support::scratch("codex-stopped");
        let cfg = d.join("cfg");
        std::fs::create_dir_all(&cfg).unwrap();
        let Ok(sandbox) = vilago_sandbox::Sandbox::new().build() else {
            return;
        };
        let stop = vilago_core::stop::Stop::new();
        stop.set_mode(vilago_core::stop::Mode::EndsItself);
        stop.stop(vilago_core::stop::Cause {
            by: "Yuki".into(),
            how: vilago_core::stop::How::Cancelled,
        });
        let codex = Codex {
            cli: SpawnedCli {
                bin: d.join("codex"),
                ws: d.join("ws"),
                cfg: cfg.clone(),
                tmp: d.join("tmp"),
                tmp_dir: None,
                home_dir: None,
                throwaway: None,
                model: None,
                effort: None,
                path: "/usr/bin".into(),
                environment: Vec::new(),
                sandbox,
                ceiling: std::time::Duration::from_secs(60),
                stop: Some(stop),
                fork: false,
                rate: None,
            },
            sock: d.join("turn.current"),
            bridge: d.join("vilago"),
            native_tools: None,
            compact_at: crate::codex::compact_at(None),
        };
        let e = vilago_core::Runtime::ask(
            &codex,
            vilago_core::Ask {
                conversation: &[],
                system: "the rules",
                message: "hello",
                history: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images: &[],
                tool_budget: 0,
                work_turn: false,
            },
        )
        .unwrap_err();
        assert!(
            e.downcast_ref::<vilago_core::stop::Superseded>().is_some(),
            "not the stop: {e:#}"
        );
        assert!(
            !cfg.join("AGENTS.md").exists(),
            "the system prompt was written"
        );
    }
}

/// **A codex thread compacts where the harness says, on every launch**
/// (#2187): the real command carries `model_auto_compact_token_limit`, fresh
/// and resumed, at 75% of what the model may use, from its window or the
/// fallback's.
#[cfg(test)]
mod a_thread_compacts_on_purpose {
    use super::*;

    /// A Codex for `model`, built as `Place::start` builds one: its
    /// `compact_at` from the window the turn found for it.
    fn codex(d: &Path, model: &str, window: Option<vilago_core::Window>) -> Option<Codex> {
        let sandbox = vilago_sandbox::Sandbox::new().build().ok()?;
        Some(Codex {
            compact_at: compact_at_for(window, Some(model)),
            cli: SpawnedCli {
                bin: d.join("codex"),
                ws: d.join("ws"),
                cfg: d.join("cfg"),
                tmp: d.join("tmp"),
                tmp_dir: None,
                home_dir: None,
                throwaway: None,
                model: Some(model.to_string()),
                effort: None,
                path: "/usr/bin".into(),
                environment: Vec::new(),
                sandbox,
                ceiling: std::time::Duration::from_secs(60),
                stop: None,
                rate: None,
                fork: false,
            },
            sock: d.join("turn.current"),
            bridge: d.join("vilago"),
            native_tools: None,
        })
    }

    /// Every `-c model_auto_compact_token_limit=` value in the command, in
    /// order.
    fn limits(cmd: &std::process::Command) -> Vec<String> {
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        args.windows(2)
            .filter(|w| w[0] == "-c")
            .filter_map(|w| w[1].strip_prefix("model_auto_compact_token_limit="))
            .map(str::to_string)
            .collect()
    }

    fn window(context: u64, max_output: Option<u64>) -> Option<vilago_core::Window> {
        Some(vilago_core::Window {
            context,
            max_output,
        })
    }

    #[test]
    fn a_fresh_and_a_resumed_launch_both_say_when_to_compact() {
        let d = Path::new("/nonexistent/codex-compact");
        let Some(c) = codex(d, "gpt-6.1-terra", window(500_000, None)) else {
            return;
        };
        for handle in [None, Some("019b2f00-0000-7000-8000-000000000001")] {
            let cmd = c.command(handle, &d.join("last"), &[]);
            let args: Vec<_> = cmd.get_args().collect();
            assert_eq!(
                args.iter().any(|a| *a == "resume"),
                handle.is_some(),
                "{args:?}"
            );
            assert_eq!(limits(&cmd), ["362712"], "{handle:?}: {args:?}");
        }
    }

    /// 75% of the window less the room kept for the reply (16,384 at most,
    /// a quarter of a small window), as a routed agent's conversation.
    #[test]
    fn the_limit_follows_the_models_window() {
        let d = Path::new("/nonexistent/codex-compact-window");
        for (w, want) in [
            (window(500_000, None), "362712"),
            (window(272_000, Some(128_000)), "191712"),
            (window(1_000_000, Some(8_000)), "744000"),
            (window(40_000, None), "22500"),
        ] {
            let Some(c) = codex(d, "a-model", w) else {
                return;
            };
            assert_eq!(
                limits(&c.command(None, &d.join("last"), &[])),
                [want],
                "{w:?}"
            );
        }
    }

    #[test]
    fn a_model_with_no_known_window_compacts_as_a_272000_window_would() {
        let d = Path::new("/nonexistent/codex-compact-unknown");
        let Some(c) = codex(d, "a-model-nobody-listed", None) else {
            return;
        };
        assert_eq!(limits(&c.command(None, &d.join("last"), &[])), ["191712"]);
        assert_eq!(
            limits(&c.command(Some("t"), &d.join("last"), &[])),
            ["191712"]
        );
    }

    /// **The window comes from codex's own listing**, as the provider's list
    /// records it (`efforts::list_codex`), by owner and name.
    #[test]
    fn the_window_is_codexs_own_from_the_providers_list() {
        let home = vilago_core::test_support::scratch("codex-compact-listed");
        let listing = br#"{"models":[
            {"slug":"gpt-6.1-terra","context_window":500000,"max_context_window":872000},
            {"slug":"no-window"}]}"#;
        let listed = crate::efforts::list_codex(listing).unwrap();
        crate::catalogues::record(&home, &crate::catalogues::key(None, "codex"), listed, 1)
            .unwrap();
        assert_eq!(
            super::window(&home, None, "codex", Some("gpt-6.1-terra")),
            window(500_000, None)
        );
        assert_eq!(super::window(&home, None, "codex", Some("no-window")), None);
        assert_eq!(super::window(&home, None, "codex", Some("unlisted")), None);
        assert_eq!(super::window(&home, None, "codex", None), None);
        // A person's own codex has its own list.
        let sam = vilago_core::HumanId("sam".into());
        let theirs = crate::efforts::list_codex(
            br#"{"models":[{"slug":"gpt-6.1-terra","context_window":272000}]}"#,
        )
        .unwrap();
        crate::catalogues::record(
            &home,
            &crate::catalogues::key(Some(&sam), "codex"),
            theirs,
            1,
        )
        .unwrap();
        assert_eq!(
            super::window(&home, Some(&sam), "codex", Some("gpt-6.1-terra")),
            window(272_000, None)
        );
        assert_eq!(compact_at(window(500_000, None)), 362_712);
    }
}
