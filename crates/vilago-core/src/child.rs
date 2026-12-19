//! **Running a command to its end and collecting what it wrote**, for every
//! caller in the harness that waits on a child process (#355).
//!
//! There were three runners and a hand-rolled fourth, and each had one of the
//! fixes below and not the others: `output_with_stdin` wrote stdin on its own
//! thread, `run_bounded_cmd` had a deadline and a process group, `run_script`
//! capped its output and never joined a reader that could not finish, and
//! `efforts::ask_claude` did none of it. [`run`] does all of it, so a caller
//! gets every fix by calling it.

use std::io::{Read, Write};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the readers get, once the command has ended, to reach the end of
/// its output. Everything the command wrote is in the pipe by then; a reader
/// still waiting after this is waiting on something the command started that
/// is still holding the pipe open.
pub const DRAIN_GRACE: Duration = Duration::from_secs(5);

/// What a command did.
#[derive(Debug)]
pub struct Ran {
    /// The program, for messages.
    pub program: String,
    /// The deadline it was given, for messages.
    pub deadline: Option<Duration>,
    /// Its exit status. After a kill at the deadline this is the kill's.
    pub status: ExitStatus,
    /// What it wrote, up to the cap -- [`Keep::head`] for stdout.
    pub stdout: Vec<u8>,
    /// The last [`Keep::tail`] bytes of stdout after `stdout`, when it wrote
    /// more than the head (#542). Empty with [`run`].
    pub stdout_tail: Vec<u8>,
    /// What copying stdout to [`Keep::copy`] came to, when there was one.
    pub copied: Option<Copied>,
    pub stderr: Vec<u8>,
    /// How many bytes it wrote, including any past the cap.
    pub stdout_len: usize,
    pub stderr_len: usize,
    /// It was still running at the deadline and was killed.
    pub timed_out: bool,
    /// Both outputs were read to their end. False when something the command
    /// started still held a pipe open [`DRAIN_GRACE`] after it ended; the
    /// output is then what had been read by that point.
    pub drained: bool,
    /// **It was stopped** (#1296, step 1b): its [`Stopping`] said so, and its
    /// group was ended. Its output is what had been read by then, and its
    /// readers weren't waited for.
    pub stopped: bool,
}

/// **A run that can be stopped** (#1296; step 1b of
/// `docs/designs/2026-10-29-supersession.md`): `now` is asked on every pass of
/// the wait that owns the child, from the first, so a stop that lands before
/// the spawn is caught there. When it says stop, the group is SIGTERMed, given
/// `grace` to exit, then SIGKILLed and reaped, all by that wait -- so no other
/// thread signals a child it doesn't own, and the leader stays unreaped, its
/// pid the group's and nobody else's, until `wait` takes it.
pub struct Stopping<'a> {
    pub now: &'a dyn Fn() -> bool,
    pub grace: Duration,
}

impl Ran {
    /// This run, or an error when it did not finish: stopped, killed at its
    /// deadline, or its output still held open by something it started.
    /// Callers that read the output as an answer use this; `run_script`, which
    /// reports the last two to the model as data, does not.
    pub fn complete(self) -> anyhow::Result<Ran> {
        // **A stopped run first** (deploy's review of #1311, N4): its output is
        // what had been read by the stop, so it is no answer, whatever else is
        // true of it.
        if self.stopped {
            anyhow::bail!("{} was stopped before it finished", self.program);
        }
        if self.timed_out {
            anyhow::bail!(
                "no answer within {}s; killed {}",
                self.deadline.unwrap_or_default().as_secs(),
                self.program
            );
        }
        if !self.drained {
            anyhow::bail!(
                "{} ended, but something it started still holds its output open, so the \
                 output may be incomplete",
                self.program
            );
        }
        Ok(self)
    }
}

/// **How much of a command's stdout to keep, and where to copy all of it**
/// (#542). [`run`] keeps the first `cap` bytes. `run_script` keeps the start
/// and the end, because a compiler prints its errors last, and copies all of
/// it to a file an agent can read the rest from.
pub struct Keep {
    /// Bytes kept from the start: [`Ran::stdout`].
    pub head: usize,
    /// Bytes kept from the end, after the head: [`Ran::stdout_tail`].
    pub tail: usize,
    /// Every byte also written to this file, up to this many.
    pub copy: Option<(std::fs::File, u64)>,
    /// Run once, by the reader, the first time stdout contains this text.
    pub marker: Option<Marker>,
}

/// **Something to do the moment a child prints a given text** (#619), while
/// it is still running.
///
/// Codex reads its system prompt from one file per agent, and prints
/// `thread.started` after it has read it. Its caller holds that file from
/// writing it until this runs, so a second run of the same agent can write its
/// own without waiting for the first run to end.
///
/// Found across reads, so a text split between two reads is still found. If
/// stdout ends without it, `then` is dropped without being run.
pub struct Marker {
    pub text: &'static [u8],
    pub then: Box<dyn FnOnce() + Send>,
}

/// What copying a command's stdout to a file came to (#542).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Copied {
    /// Bytes written.
    pub bytes: u64,
    /// It wrote more than the copy's limit, and the rest is not in the file.
    pub capped: bool,
    /// A write failed, and nothing after it was copied.
    pub error: Option<String>,
}

/// **Run `cmd` to its end and collect what it wrote.**
///
/// - `stdin`: sent on the child's stdin, which is then closed. `None` gives it
///   a null stdin.
/// - `deadline`: at this, the command and its whole process group are killed
///   and [`Ran::timed_out`] is set. `None` waits as long as it runs.
/// - `cap`: the most of each output kept. Bytes past it are read and counted,
///   not kept. `None` keeps everything.
///
/// Stdin, stdout and stderr are set here whatever the caller set, and the
/// child is put in its own process group, **which is ended when it exits**
/// (#1522): see [`end_leftovers`]. An `Err` means the command could not be
/// started or waited for; a command that ran and failed is an `Ok` with its
/// status.
pub fn run(
    cmd: Command,
    stdin: Option<&[u8]>,
    deadline: Option<Duration>,
    cap: Option<usize>,
) -> std::io::Result<Ran> {
    run_with_grace(cmd, stdin, deadline, cap, DRAIN_GRACE)
}

fn run_with_grace(
    cmd: Command,
    stdin: Option<&[u8]>,
    deadline: Option<Duration>,
    cap: Option<usize>,
    grace: Duration,
) -> std::io::Result<Ran> {
    let head = cap.unwrap_or(usize::MAX);
    run_keeping_with_grace(
        cmd,
        stdin,
        deadline,
        Keep {
            head,
            tail: 0,
            copy: None,
            marker: None,
        },
        grace,
        |_| (),
        None,
    )
}

/// [`run`], keeping the start and the end of stdout and copying all of it to
/// a file, as `keep` says (#542). Stderr keeps its first `head + tail` bytes.
pub fn run_keeping(
    cmd: Command,
    stdin: Option<&[u8]>,
    deadline: Option<Duration>,
    keep: Keep,
) -> std::io::Result<Ran> {
    run_keeping_with_grace(cmd, stdin, deadline, keep, DRAIN_GRACE, |_| (), None)
}

/// [`run_keeping`], calling `hold` with the child's pid as soon as it is
/// spawned and keeping what it returns until the child has been reaped (#585).
///
/// The child leads its own process group, so the pid is also the group id.
/// A caller that records its running children -- the harness's `SPAWNED`,
/// which a stop signals -- passes a function that records it and returns the
/// guard that removes it, so the record covers exactly the child's life.
///
/// **With `stop`, the run can be stopped** while it runs: see [`Stopping`].
pub fn run_keeping_held<G>(
    cmd: Command,
    stdin: Option<&[u8]>,
    deadline: Option<Duration>,
    keep: Keep,
    hold: impl FnOnce(u32) -> G,
    stop: Option<Stopping<'_>>,
) -> std::io::Result<Ran> {
    run_keeping_with_grace(cmd, stdin, deadline, keep, DRAIN_GRACE, hold, stop)
}

fn run_keeping_with_grace<G>(
    mut cmd: Command,
    stdin: Option<&[u8]>,
    deadline: Option<Duration>,
    keep: Keep,
    grace: Duration,
    hold: impl FnOnce(u32) -> G,
    stop: Option<Stopping<'_>>,
) -> std::io::Result<Ran> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    // **Its own process group, so the deadline kills what it started.**
    // Killing the command alone leaves its children running, holding the
    // pipes and outliving the deadline that exists to stop them.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn()?;
    // Dropped when this function returns, which is after `wait` below has
    // reaped the child on every path that gets that far.
    let _held = hold(child.id());

    // **Stdin is written on its own thread**, while the outputs are read. A
    // payload past the pipe buffer (~64KB) otherwise deadlocks: the child
    // fills its stdout pipe and blocks writing it, stops reading stdin, and a
    // parent still inside `write_all` blocks on a full stdin pipe. MEASURED
    // 2026-09-20 against `cat` with 1 MB: writing first never returned and was
    // killed at 15s; writing on a thread round-tripped all 1,000,000 bytes.
    //
    // A failed write is not reported: a child that exits without reading
    // closes the pipe, and the `EPIPE` says nothing its status does not. The
    // thread is not joined either, for the reason the readers are not.
    if let (Some(input), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let input = input.to_vec();
        std::thread::spawn(move || {
            let _ = pipe.write_all(&input);
            // `pipe` drops here, and the close is the EOF the child reads.
        });
    }

    let err_cap = keep.head.saturating_add(keep.tail);
    let out = child.stdout.take().map(|p| read_on_a_thread(p, keep));
    let err = child.stderr.take().map(|p| {
        read_on_a_thread(
            p,
            Keep {
                head: err_cap,
                tail: 0,
                copy: None,
                marker: None,
            },
        )
    });

    let (mut timed_out, mut stopped) = (false, false);
    let pid = child.id() as i32;
    let status = match (deadline, &stop) {
        (None, None) => {
            wait_unreaped(pid)?;
            end_leftovers(pid);
            child.wait()?
        }
        _ => {
            let until = deadline.map(|d| Instant::now() + d);
            loop {
                // **The stop first, on every pass** (#1296, step 1b), the
                // first included.
                if let Some(s) = &stop {
                    if (s.now)() {
                        stopped = true;
                        break end_group(&mut child, s.grace)?;
                    }
                }
                // **Seen exited, not reaped**, so what it left in its group
                // is ended while the group's id is still its own.
                if has_exited(pid) {
                    end_leftovers(pid);
                    break child.wait()?;
                }
                if until.is_some_and(|u| Instant::now() >= u) {
                    timed_out = true;
                    kill(&mut child);
                    break child.wait()?;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    };

    // **The readers get a bounded wait, and are never joined.** A reader ends
    // at EOF, and EOF needs every process holding the pipe's write end to
    // exit. One that left the process group -- `setsid`, a double fork --
    // keeps it open for ever, and joining its reader would never return. A
    // leaked thread costs far less than a caller that never gets an answer.
    // **None after a stop** (#1296, step 1b): its output is thrown away, and
    // its caller's own wait is bounded more tightly than `grace`.
    let until = if stopped {
        Instant::now()
    } else {
        Instant::now() + grace
    };
    let (stdout, stdout_tail, stdout_len, out_done, copied) = collect(out, until);
    let (stderr, _, stderr_len, err_done, _) = collect(err, until);
    Ok(Ran {
        program,
        deadline,
        status,
        stdout,
        stdout_tail,
        copied,
        stderr,
        stdout_len,
        stderr_len,
        timed_out,
        drained: out_done && err_done,
        stopped,
    })
}

/// **End a child and its group**: SIGTERM to the group, up to `grace` for the
/// leader to exit, then SIGKILL to the group and the leader, and the reap. The
/// leader is ours and unreaped until the `wait`, so its pid -- the group's id
/// -- can't have been given to anybody else meanwhile.
///
/// **The one sequence** (deploy's review of #1311, N5): a stopped run's
/// (#1296, step 1b), and the harness's `claude_code::stop_group`, which is
/// this with `END_GRACE`.
pub fn end_group(child: &mut std::process::Child, grace: Duration) -> std::io::Result<ExitStatus> {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGTERM);
    }
    let until = Instant::now() + grace;
    while Instant::now() < until && !has_exited(child.id() as i32) {
        std::thread::sleep(Duration::from_millis(25));
    }
    kill(child);
    child.wait()
}

/// **What a command left running in its group ends with it** (#1522 B23;
/// #1302): a server it backgrounded, a `sleep &`. A command's result is all
/// there is of it, and nothing it started may run on unseen after it.
///
/// Called once its leader has exited and **before it is reaped**: a zombie
/// still leads its group, so the group's id is its own and nobody else's
/// until the `wait` that follows. SIGKILL, as the deadline's is: the
/// command is over. Something that left the group -- `setsid`, a daemon's
/// double fork -- is beyond it, as it is beyond the deadline: agent-browser's
/// daemon is one (MEASURED 2026-11-13, 0.42.0: its own session and group),
/// which its turn ends.
fn end_leftovers(pid: i32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
    }
}

/// **Wait for `pid`, a child of this process, to exit, without reaping it**:
/// its pid stays reserved for the `wait` that will, so [`end_leftovers`] can
/// signal its group meanwhile.
fn wait_unreaped(pid: i32) -> std::io::Result<()> {
    loop {
        // SAFETY: waitid writes only into `info`, which is zeroed and owned
        // here.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let r = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if r == 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// **Whether `pid`, a child of this process, has exited** -- without reaping
/// it, so its pid stays reserved for the `wait` that will (moved here from
/// the harness's `claude_code` for step 1b of the supersession design).
/// True, too, for a pid that is no child of ours (ECHILD): there is nothing
/// to wait for.
pub fn has_exited(pid: i32) -> bool {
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
    // -1 is ECHILD: not a child of ours, so there is nothing to wait for. 0
    // with no pid filled in is WNOHANG's "still running".
    r != 0 || unsafe { info.si_pid() } != 0
}

/// Kill the child and its process group.
///
/// **The group AND the child.** `kill(-pid)` reaches the group whose id is
/// `pid`, which is what reaches the command's descendants. The direct kill is
/// what guarantees this child dies, so the `wait` after it returns even if
/// the group kill found no group.
fn kill(child: &mut std::process::Child) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
}

/// What one reader has read so far.
#[derive(Default)]
struct Captured {
    kept: Vec<u8>,
    /// Up to twice `tail_keep` between trims; trimmed to it when taken.
    tail: Vec<u8>,
    tail_keep: usize,
    len: usize,
    copied: Option<Copied>,
    /// The caller has taken `kept`; anything read after this is counted and
    /// dropped, so a reader left on a pipe that never closes holds nothing.
    taken: bool,
}

type Reading = (Arc<Mutex<Captured>>, Receiver<()>);

/// Read `pipe` to its end on a thread, keeping `keep.head` bytes from the
/// start and `keep.tail` from the end, and copying all of it to `keep.copy`
/// up to its limit. It reads on past what it keeps: a pipe nobody reads
/// fills, and a writer blocked on a full pipe never reaches the exit that is
/// being waited for.
fn read_on_a_thread(mut pipe: impl Read + Send + 'static, keep: Keep) -> Reading {
    let Keep {
        head,
        tail,
        copy,
        marker,
    } = keep;
    let shared = Arc::new(Mutex::new(Captured {
        copied: copy.as_ref().map(|_| Copied::default()),
        tail_keep: tail,
        ..Captured::default()
    }));
    let (done, finished) = channel();
    let into = Arc::clone(&shared);
    std::thread::spawn(move || {
        let mut copy = copy;
        let mut marker = marker;
        // The end of the previous read, so a marker split between two reads
        // is found: at most one byte short of the marker.
        let mut carry: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Some(m) = marker.take() {
                        carry.extend_from_slice(&chunk[..n]);
                        if carry.windows(m.text.len()).any(|w| w == m.text) {
                            (m.then)();
                        } else {
                            let keep = m.text.len().saturating_sub(1).min(carry.len());
                            carry.drain(..carry.len() - keep);
                            marker = Some(m);
                        }
                    }
                    let mut r = into.lock().unwrap_or_else(|e| e.into_inner());
                    r.len += n;
                    if r.taken {
                        continue;
                    }
                    let room = head.saturating_sub(r.kept.len());
                    let into_head = n.min(room);
                    r.kept.extend_from_slice(&chunk[..into_head]);
                    if tail > 0 && n > into_head {
                        r.tail.extend_from_slice(&chunk[into_head..n]);
                        if r.tail.len() > 2 * tail {
                            let over = r.tail.len() - tail;
                            r.tail.drain(..over);
                        }
                    }
                    let mut failed = false;
                    if let Some((f, limit)) = copy.as_mut() {
                        let c = r.copied.get_or_insert_with(Copied::default);
                        let room = limit.saturating_sub(c.bytes) as usize;
                        let now = n.min(room);
                        if now < n {
                            c.capped = true;
                        }
                        if now > 0 {
                            match f.write_all(&chunk[..now]) {
                                Ok(()) => c.bytes += now as u64,
                                Err(e) => {
                                    c.error = Some(e.to_string());
                                    failed = true;
                                }
                            }
                        }
                    }
                    // Nothing more is copied after a failed write.
                    if failed {
                        copy = None;
                    }
                }
            }
        }
        let _ = done.send(());
    });
    (shared, finished)
}

/// What a reader has, once it has finished or `until` has passed: the head
/// kept, the tail kept, the bytes seen, whether it reached the end, and what
/// its copy came to.
type Collected = (Vec<u8>, Vec<u8>, usize, bool, Option<Copied>);

fn collect(reading: Option<Reading>, until: Instant) -> Collected {
    let Some((shared, finished)) = reading else {
        return (Vec::new(), Vec::new(), 0, true, None);
    };
    let left = until.saturating_duration_since(Instant::now());
    let done = finished.recv_timeout(left).is_ok();
    let mut r = shared.lock().unwrap_or_else(|e| e.into_inner());
    r.taken = true;
    let head = std::mem::take(&mut r.kept);
    let mut tail = std::mem::take(&mut r.tail);
    if tail.len() > r.tail_keep {
        tail.drain(..tail.len() - r.tail_keep);
    }
    (head, tail, r.len, done, r.copied.take())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A marker is told while the child still runs, even when the text is
    /// split between two reads** (#619): `thread.sta`, a pause, `rted`.
    #[test]
    fn a_marker_is_told_while_the_child_runs_across_two_reads() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "printf 'thread.sta'; sleep 0.3; printf 'rted\\n'; sleep 3",
        ]);
        let ran = std::thread::spawn(move || {
            run_keeping(
                cmd,
                None,
                Some(Duration::from_secs(20)),
                Keep {
                    head: 1000,
                    tail: 0,
                    copy: None,
                    marker: Some(Marker {
                        text: b"thread.started",
                        then: Box::new(move || {
                            let _ = tx.send(Instant::now());
                        }),
                    }),
                },
            )
        });
        let told = rx.recv_timeout(Duration::from_secs(10)).expect("told");
        let out = ran.join().unwrap().unwrap();
        let ended = Instant::now();
        assert_eq!(out.stdout, b"thread.started\n");
        assert!(
            ended.duration_since(told) >= Duration::from_secs(2),
            "told only when it ended"
        );
    }

    /// A marker never printed is not told: its `then` is dropped unrun.
    #[test]
    fn a_marker_never_printed_is_not_told() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "printf 'thread.'; printf 'stopped'"]);
        run_keeping(
            cmd,
            None,
            Some(Duration::from_secs(20)),
            Keep {
                head: 1000,
                tail: 0,
                copy: None,
                marker: Some(Marker {
                    text: b"thread.started",
                    then: Box::new(move || {
                        let _ = tx.send(());
                    }),
                }),
            },
        )
        .unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        );
    }

    fn sh(script: &str) -> Command {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", script]);
        c
    }

    /// **A payload past the pipe buffer goes through.** `cat` echoes as it
    /// reads, which is the shape that deadlocks when stdin is written before
    /// the output is read: this is the 2026-09-20 experiment, kept. A
    /// megabyte is ~16x the usual 64KB pipe buffer.
    /// Whether `pid` has ended: gone, or a zombie nobody has reaped yet.
    fn ended(pid: i32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(_) => true,
            Ok(s) => s
                .rsplit_once(") ")
                .is_some_and(|(_, rest)| rest.starts_with('Z')),
        }
    }

    /// **What a command left in its group ends when it exits** (#1522 B23):
    /// a `sleep &` it started outlived it, as a backgrounded server did, for
    /// as long as it liked. With a deadline or without one -- the two waits.
    #[test]
    fn what_a_command_left_in_its_group_ends_when_it_exits() {
        for deadline in [None, Some(Duration::from_secs(20))] {
            let ran = run(
                sh("sleep 300 >/dev/null 2>&1 & echo $!"),
                None,
                deadline,
                None,
            )
            .unwrap();
            assert!(ran.status.success() && ran.drained, "{deadline:?}");
            let pid: i32 = String::from_utf8_lossy(&ran.stdout).trim().parse().unwrap();
            let gone_by = Instant::now() + Duration::from_secs(5);
            while !ended(pid) && Instant::now() < gone_by {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(ended(pid), "{deadline:?}: {pid} outlived its command");
        }
    }

    #[test]
    fn a_payload_larger_than_the_pipe_buffer_still_goes_through() {
        let payload = vec![b'x'; 1_000_000];
        let ran = run(Command::new("cat"), Some(&payload), None, None).unwrap();
        assert!(ran.status.success());
        assert_eq!(ran.stdout.len(), payload.len(), "every byte came back");
        assert!(ran.drained);
    }

    /// What is written is what the child reads, and then an EOF: `cat` ends.
    #[test]
    fn what_is_written_is_what_the_child_reads() {
        let ran = run(Command::new("cat"), Some(b"the turn's message"), None, None).unwrap();
        assert_eq!(String::from_utf8_lossy(&ran.stdout), "the turn's message");
    }

    /// With no stdin the child reads an immediate EOF rather than waiting on
    /// the caller's terminal.
    #[test]
    fn no_stdin_is_an_empty_one() {
        let ran = run(
            Command::new("cat"),
            None,
            Some(Duration::from_secs(10)),
            None,
        )
        .unwrap();
        assert!(!ran.timed_out, "cat waited on an inherited stdin");
        assert!(ran.status.success());
    }

    /// A child that never reads its stdin exits, the writer gets `EPIPE`, and
    /// that is not an error.
    #[test]
    fn a_child_that_ignores_stdin_is_not_an_error() {
        let ran = run(Command::new("true"), Some(&[b'y'; 1_000_000]), None, None).unwrap();
        assert!(ran.status.success());
    }

    /// **Both pipes are read while the command runs.** A command that fills
    /// its stderr pipe blocks until someone reads it, and would then be
    /// killed at the deadline while working.
    #[test]
    fn a_command_that_fills_either_pipe_does_not_block() {
        let ran = run(
            sh("head -c 200000 /dev/zero; head -c 200000 /dev/zero >&2"),
            None,
            Some(Duration::from_secs(20)),
            None,
        )
        .unwrap();
        assert!(!ran.timed_out);
        assert_eq!((ran.stdout.len(), ran.stderr.len()), (200_000, 200_000));
    }

    /// **The cap keeps the first bytes and counts the rest.**
    #[test]
    fn output_past_the_cap_is_counted_and_not_kept() {
        let ran = run(sh("head -c 100000 /dev/zero"), None, None, Some(1000)).unwrap();
        assert_eq!(ran.stdout.len(), 1000);
        assert_eq!(ran.stdout_len, 100_000);
        assert!(ran.status.success(), "reading past the cap let it finish");
    }

    /// **The deadline kills the command and everything it started.** The
    /// backgrounded `sleep` writes its pid, and must be gone afterwards: a
    /// survivor is checked in `/proc`, not inferred.
    #[test]
    fn the_deadline_kills_the_whole_process_group() {
        let pidfile = crate::test_support::scratch_root().join("child-group-pid");
        let _ = std::fs::remove_file(&pidfile);
        let began = Instant::now();
        let ran = run(
            sh(&format!(
                "sleep 30 & echo $! > {}; sleep 30",
                pidfile.display()
            )),
            None,
            Some(Duration::from_secs(1)),
            None,
        )
        .unwrap();
        assert!(ran.timed_out);
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "{:?}",
            began.elapsed()
        );
        let pid = std::fs::read_to_string(&pidfile).unwrap();
        let _ = std::fs::remove_file(&pidfile);
        // Reaped by init once killed; give that a moment.
        let gone = (0..40).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            match std::fs::read_to_string(format!("/proc/{}/stat", pid.trim())) {
                Err(_) => true,
                Ok(stat) => stat.split_whitespace().nth(2) == Some("Z"),
            }
        });
        assert!(
            gone,
            "the backgrounded sleep {} outlived the deadline",
            pid.trim()
        );
        let e = ran.complete().unwrap_err();
        assert!(format!("{e:#}").contains("no answer within 1s"), "{e:#}");
    }

    /// **Something that left the process group and holds the pipe does not
    /// hold the caller.** `setsid` puts the `sleep` in a session of its own, so
    /// the command ends at once while its output stays open. The result comes
    /// back after the grace, with what was written before, and says the
    /// output was not drained. **The command waits until it has left**
    /// (#1522): one still in the group when its command ends is ended with
    /// it.
    #[test]
    fn an_escaped_process_holding_the_pipe_does_not_hang_the_caller() {
        let began = Instant::now();
        let ran = run_with_grace(
            sh(
                "d=$(mktemp -d); setsid sh -c \"echo \\$\\$ > $d/left; exec sleep 20\" & \
                while [ ! -s $d/left ]; do sleep 0.01; done; echo before",
            ),
            None,
            None,
            None,
            Duration::from_millis(300),
        )
        .unwrap();
        // Held, it waits out the escaped `sleep 20`; 10 s is far from both that
        // and the 300 ms grace (#848: a bound a few seconds under the broken case fails a correct build under load).
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "held for {:?}",
            began.elapsed()
        );
        assert!(ran.status.success());
        assert!(
            !ran.drained,
            "the escaped sleep holds stdout; drained cannot be true"
        );
        assert_eq!(String::from_utf8_lossy(&ran.stdout), "before\n");
        let e = ran.complete().unwrap_err();
        assert!(format!("{e:#}").contains("holds its output open"), "{e:#}");

        // **Either pipe held is not drained.** Here stdout reaches its end and
        // only stderr is held.
        let ran = run_with_grace(
            sh("d=$(mktemp -d); setsid sh -c \"echo \\$\\$ > $d/left; exec sleep 3\" >/dev/null & \
                while [ ! -s $d/left ]; do sleep 0.01; done; echo before"),
            None,
            None,
            None,
            Duration::from_millis(300),
        )
        .unwrap();
        assert_eq!(String::from_utf8_lossy(&ran.stdout), "before\n");
        assert!(!ran.drained, "stderr is still held; drained cannot be true");
    }

    /// A command that could not be started is an `Err`, not a failed status.
    #[test]
    fn a_command_that_does_not_exist_is_an_error() {
        assert!(run(Command::new("/nonexistent/binary"), None, None, None).is_err());
    }

    /// **The start and the end are kept, and all of it copied** (#542):
    /// `seq` to 100,000 writes 588,895 bytes; the first 100 and the last 100
    /// come back, and the copy holds every byte.
    #[test]
    fn the_start_and_the_end_are_kept_and_all_of_it_copied() {
        let dir = crate::test_support::scratch("vilago-child-keep");
        let path = dir.join("copy");
        let file = std::fs::File::create(&path).unwrap();
        let ran = run_keeping(
            sh("seq 1 100000"),
            None,
            None,
            Keep {
                head: 100,
                tail: 100,
                copy: Some((file, u64::MAX)),
                marker: None,
            },
        )
        .unwrap();
        assert_eq!(ran.stdout_len, 588_895);
        assert!(ran.stdout.starts_with(b"1\n2\n3\n"));
        assert_eq!(ran.stdout.len(), 100);
        assert_eq!(ran.stdout_tail.len(), 100);
        assert!(ran.stdout_tail.ends_with(b"99999\n100000\n"));
        let copied = ran.copied.unwrap();
        assert_eq!(
            (copied.bytes, copied.capped, copied.error),
            (588_895, false, None)
        );
        assert_eq!(std::fs::read(&path).unwrap().len(), 588_895);
    }

    /// Past the copy's limit the rest is not copied, and that is said; a
    /// short output is all head, with no tail.
    #[test]
    fn a_copy_stops_at_its_limit_and_a_short_output_has_no_tail() {
        let dir = crate::test_support::scratch("vilago-child-cap");
        let path = dir.join("copy");
        let file = std::fs::File::create(&path).unwrap();
        let ran = run_keeping(
            sh("seq 1 100000"),
            None,
            None,
            Keep {
                head: 10,
                tail: 10,
                copy: Some((file, 1_000)),
                marker: None,
            },
        )
        .unwrap();
        let copied = ran.copied.unwrap();
        assert!(copied.capped);
        assert_eq!(copied.bytes, 1_000);
        assert_eq!(std::fs::read(&path).unwrap().len(), 1_000);

        let short = run_keeping(
            sh("echo hello"),
            None,
            None,
            Keep {
                head: 100,
                tail: 100,
                copy: None,
                marker: None,
            },
        )
        .unwrap();
        assert_eq!(short.stdout, b"hello\n");
        assert!(short.stdout_tail.is_empty());
        assert!(short.copied.is_none());
    }

    /// **`hold` gets the child's pid, and its guard outlives the child**
    /// (#585). The guard records, when it is dropped, whether that pid is
    /// still a process: a guard dropped at the spawn -- `let _ = hold(..)`
    /// -- would find it running.
    #[test]
    fn a_held_run_is_held_from_the_spawn_until_the_child_is_reaped() {
        struct Guard(Arc<Mutex<Vec<String>>>, u32);
        impl Drop for Guard {
            fn drop(&mut self) {
                let running = std::path::Path::new(&format!("/proc/{}", self.1)).exists();
                self.0
                    .lock()
                    .unwrap()
                    .push(format!("dropped, running {running}"));
            }
        }
        let log = Arc::new(Mutex::new(Vec::new()));
        let in_hold = Arc::clone(&log);
        let ran = run_keeping_held(
            sh("sleep 0.2; echo $$"),
            None,
            Some(Duration::from_secs(10)),
            Keep {
                head: 1024,
                tail: 0,
                copy: None,
                marker: None,
            },
            move |pid| {
                in_hold.lock().unwrap().push(format!("held {pid}"));
                Guard(in_hold, pid)
            },
            None,
        )
        .unwrap();
        let pid = String::from_utf8_lossy(&ran.stdout).trim().to_string();
        assert_eq!(
            *log.lock().unwrap(),
            vec![format!("held {pid}"), "dropped, running false".to_string()]
        );
    }
}

/// **A run that can be stopped** (#1296; step 1b of
/// `docs/designs/2026-10-29-supersession.md`): the wait that owns the child
/// ends its group when told to, from its first pass, and doesn't wait for its
/// readers after.
#[cfg(test)]
mod a_run_that_can_be_stopped {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    use std::sync::{Arc, Mutex};

    fn sh(script: &str) -> Command {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", script]);
        c
    }

    fn keep() -> Keep {
        Keep {
            head: 1024,
            tail: 0,
            copy: None,
            marker: None,
        }
    }

    /// **Whether `pid` was reaped**, not only exited: `waitid` says ECHILD.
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

    /// A flag a thread raises `after`.
    fn raised_after(after: Duration) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        let flag = Arc::new(AtomicBool::new(false));
        let f = Arc::clone(&flag);
        let t = std::thread::spawn(move || {
            std::thread::sleep(after);
            f.store(true, Ordering::SeqCst);
        });
        (flag, t)
    }

    #[test]
    fn a_stop_ends_the_run_and_reaps_it() {
        let (stop, t) = raised_after(Duration::from_millis(300));
        let now = || stop.load(Ordering::SeqCst);
        let pid = Arc::new(AtomicI32::new(0));
        let p = Arc::clone(&pid);
        let began = Instant::now();
        let ran = run_keeping_held(
            sh("exec sleep 30"),
            None,
            Some(Duration::from_secs(60)),
            keep(),
            move |id| p.store(id as i32, Ordering::SeqCst),
            Some(Stopping {
                now: &now,
                grace: Duration::from_millis(500),
            }),
        )
        .unwrap();
        assert!(ran.stopped, "not stopped");
        assert!(!ran.timed_out);
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "it ran {:?} past its stop",
            began.elapsed()
        );
        assert!(
            reaped(pid.load(Ordering::SeqCst)),
            "the child was left unreaped"
        );
        t.join().unwrap();
    }

    /// **A stop raised the moment the child prints `text`**, and when it was.
    fn stopped_on(text: &'static [u8]) -> (Arc<AtomicBool>, Arc<Mutex<Option<Instant>>>, Keep) {
        let stop = Arc::new(AtomicBool::new(false));
        let at = Arc::new(Mutex::new(None));
        let (s, a) = (Arc::clone(&stop), Arc::clone(&at));
        let keep = Keep {
            marker: Some(Marker {
                text,
                then: Box::new(move || {
                    *a.lock().unwrap() = Some(Instant::now());
                    s.store(true, Ordering::SeqCst);
                }),
            }),
            ..keep()
        };
        (stop, at, keep)
    }

    /// **A child that ignores SIGTERM is killed past the grace**, and still
    /// reaped. The stop is raised when the child prints that its `trap` is
    /// set (deploy's review of #1311, N2), so it can't land before the shell
    /// has run it, and the grace is timed from the stop.
    #[test]
    fn a_child_that_ignores_the_stop_is_killed_after_its_grace() {
        let (stop, at, keep) = stopped_on(b"armed");
        let now = || stop.load(Ordering::SeqCst);
        let pid = Arc::new(AtomicI32::new(0));
        let p = Arc::clone(&pid);
        let ran = run_keeping_held(
            sh("trap '' TERM; echo armed; while :; do sleep 0.05; done"),
            None,
            Some(Duration::from_secs(60)),
            keep,
            move |id| p.store(id as i32, Ordering::SeqCst),
            Some(Stopping {
                now: &now,
                grace: Duration::from_millis(400),
            }),
        )
        .unwrap();
        assert!(ran.stopped);
        let since = at
            .lock()
            .unwrap()
            .expect("the child never said its trap was set: this test is blind")
            .elapsed();
        assert!(
            since >= Duration::from_millis(400),
            "not given its grace: {since:?}"
        );
        assert!(since < Duration::from_secs(10), "{since:?}");
        assert!(reaped(pid.load(Ordering::SeqCst)));
    }

    /// **The SIGTERM reaches the whole group**, not only its leader (deploy's
    /// review of #1311, N1). A member the leader started traps TERM and
    /// writes a file when it gets it. The leader ignores TERM and waits for
    /// the member, so the run's end waits for the member's, and only the
    /// member's trap writes the file: past the grace, SIGKILL writes nothing.
    #[test]
    fn the_stop_reaches_every_process_in_the_group() {
        let dir = crate::test_support::scratch("vilago-child-group");
        let (got, set) = (dir.join("got-term"), dir.join("member-armed"));
        let (stop, at, keep) = stopped_on(b"armed");
        let now = || stop.load(Ordering::SeqCst);
        let script = format!(
            "(trap 'echo got > {got}; exit 0' TERM; : > {set}; \
               while :; do sleep 0.05; done) & \
             while [ ! -e {set} ]; do sleep 0.01; done; \
             trap '' TERM; echo armed; wait",
            got = got.display(),
            set = set.display(),
        );
        let ran = run_keeping_held(
            sh(&script),
            None,
            Some(Duration::from_secs(60)),
            keep,
            |_| (),
            Some(Stopping {
                now: &now,
                grace: Duration::from_millis(1500),
            }),
        )
        .unwrap();
        assert!(ran.stopped);
        assert!(
            at.lock().unwrap().is_some(),
            "never armed: this test is blind"
        );
        assert_eq!(
            std::fs::read_to_string(&got).ok().as_deref(),
            Some("got\n"),
            "the member never got the SIGTERM"
        );
    }

    /// **A stop set before the spawn is caught at the loop's first pass**:
    /// `now` is asked once, and its first answer ends the run -- counted, not
    /// timed (deploy's review of #1311, N3).
    #[test]
    fn a_stop_before_the_spawn_is_caught_at_the_first_pass() {
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let now = || {
            asked.fetch_add(1, Ordering::SeqCst);
            true
        };
        let ran = run_keeping_held(
            sh("exec sleep 30"),
            None,
            Some(Duration::from_secs(60)),
            keep(),
            |_| (),
            Some(Stopping {
                now: &now,
                grace: Duration::from_millis(500),
            }),
        )
        .unwrap();
        assert!(ran.stopped);
        assert_eq!(
            asked.load(Ordering::SeqCst),
            1,
            "its first answer wasn't acted on"
        );
    }

    /// **A stopped run is no answer** (deploy's review of #1311, N4):
    /// `complete` says it was stopped before anything else it could say,
    /// drained or not.
    #[test]
    fn a_stopped_run_does_not_complete() {
        use std::os::unix::process::ExitStatusExt as _;
        for drained in [true, false] {
            let ran = Ran {
                program: "codex".into(),
                deadline: Some(Duration::from_secs(60)),
                status: ExitStatus::from_raw(0),
                stdout: b"half an answer".to_vec(),
                stdout_tail: Vec::new(),
                copied: None,
                stderr: Vec::new(),
                stdout_len: 14,
                stderr_len: 0,
                timed_out: false,
                drained,
                stopped: true,
            };
            let e = ran.complete().unwrap_err();
            assert!(format!("{e:#}").contains("was stopped"), "{e:#}");
        }
    }

    /// **After a stop its readers aren't waited for**: a grandchild that left
    /// the group holds stdout open, which would hold an ordinary run's readers
    /// for `DRAIN_GRACE`. The stop is raised when the grandchild says it has
    /// left (#1605), as the other tests here raise theirs on a marker: on a
    /// timer it could land before `setsid`, under load, and the group's
    /// SIGTERM took the would-be grandchild with it -- nothing held stdout,
    /// and the run had drained.
    #[test]
    fn after_a_stop_its_readers_arent_waited_for() {
        let (stop, at, keep) = stopped_on(b"left");
        let now = || stop.load(Ordering::SeqCst);
        let began = Instant::now();
        let ran = run_keeping_held(
            sh("setsid sh -c 'echo left; exec sleep 8' & exec sleep 30"),
            None,
            Some(Duration::from_secs(60)),
            keep,
            |_| (),
            Some(Stopping {
                now: &now,
                grace: Duration::from_millis(200),
            }),
        )
        .unwrap();
        assert!(
            at.lock().unwrap().is_some(),
            "the grandchild never said it had left: this test is blind"
        );
        assert!(ran.stopped);
        assert!(!ran.drained, "the grandchild still holds stdout");
        assert!(
            began.elapsed() < DRAIN_GRACE,
            "its readers were waited for: {:?}",
            began.elapsed()
        );
    }

    /// **A stop that never comes changes nothing**: the run ends as it
    /// would, and its deadline still kills it.
    #[test]
    fn a_stop_that_never_comes_changes_nothing() {
        let now = || false;
        let stopping = || {
            Some(Stopping {
                now: &now,
                grace: Duration::from_millis(200),
            })
        };
        let ran = run_keeping_held(sh("echo hi"), None, None, keep(), |_| (), stopping()).unwrap();
        assert!(!ran.stopped && !ran.timed_out);
        assert_eq!(String::from_utf8_lossy(&ran.stdout).trim(), "hi");
        let ran = run_keeping_held(
            sh("exec sleep 30"),
            None,
            Some(Duration::from_millis(300)),
            keep(),
            |_| (),
            stopping(),
        )
        .unwrap();
        assert!(ran.timed_out && !ran.stopped);
    }
}
