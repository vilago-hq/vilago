//! **A CLI's own conversation: the session a turn resumes** (#682).
//!
//! A spawned runtime keeps its conversation itself and hands back a handle
//! for it; the harness stores the handle per room, agent and phase
//! (`sessions.json`), and resumes it on the next turn only while it is still
//! that session: recorded by the same CLI, with the same tools. Both turn
//! paths go through this -- the spawned one always, and the routed one when a
//! test runs a runtime that keeps its own conversation (`take_turn_on`'s
//! `as_cli`) -- so the rules are tested without a sandbox or a binary.

use std::collections::BTreeMap;
use std::path::Path;

use crate::claude_code::sessions;
use crate::claude_code::tools_allow_resume;
use crate::turn_spawned::claude_wrote_a_transcript;
use crate::turn_spawned::Cli;
use crate::work::branches::{Chosen, Seat};
use crate::work::SessionInUse;

/// One turn's session: the handle it resumes, if any, and what it keeps.
pub(crate) struct Session {
    skey: String,
    cli: Cli,
    /// The session it resumes, or on a fork the trunk's it forks from.
    handle: Option<String>,
    /// **Where it sits** (#2256 PR 3): a fork's `handle` is its parent's,
    /// and what comes back is its own, kept under its branch.
    seat: Seat,
    tools_seen: String,
    tool_prints: BTreeMap<String, String>,
    /// **Kept by no one** (#1023): a ring note's turn neither resumes the
    /// agent's session nor records its own.
    fresh: bool,
    // Held for the whole turn: dropped earlier it would mark nothing.
    _mark: SessionInUse,
}

impl Session {
    /// **The stored session for `skey`, if this turn may resume it.**
    ///
    /// **Resumed only while its tools are the ones it began with** (#421).
    /// The CLI records a tool's schema in the session when it first loads it,
    /// and keeps that record on `--resume`, so after an upgrade changes a tool
    /// a resumed session goes on offering the old one. MEASURED on base,
    /// 2026-09-27: j2 answered "there's no OpenAI option" from the schema its
    /// session recorded before #417. A fresh session is sent the room's
    /// history, as any first turn is. `tools_seen` and `tool_prints` are what
    /// this turn serves: `Registry::digest` and `Registry::prints`.
    ///
    /// **And only by the CLI that recorded it** (#497): after a switch from
    /// claude-code to codex, or back, the stored id is the other CLI's.
    ///
    /// **A fork resumes nothing of its own** (#2256 PR 3, D4): its handle is
    /// the trunk's, by the same rules, for its CLI to fork from. With none,
    /// it starts as any new session does.
    pub(crate) fn resume(
        home: &Path,
        cfg: &Path,
        chosen: Chosen,
        cli: Cli,
        tools_seen: String,
        tool_prints: BTreeMap<String, String>,
    ) -> Self {
        let Chosen {
            skey,
            trunk,
            seat,
            mark,
        } = chosen;
        let from = match seat {
            Seat::Fork => &trunk,
            Seat::Trunk | Seat::Branch => &skey,
        };
        let handle = resumable(home, cfg, from, cli, &tools_seen, &tool_prints);
        Self {
            skey,
            cli,
            handle,
            seat,
            tools_seen,
            tool_prints,
            fresh: false,
            _mark: mark,
        }
    }

    /// **A session kept by no one** (#1023): a ring note's turn runs in a
    /// throwaway config, so a session it began couldn't be resumed later,
    /// and it resumes none -- it is sent the room's history, as any first
    /// turn is, and nothing is recorded.
    pub(crate) fn fresh(
        chosen: Chosen,
        cli: Cli,
        tools_seen: String,
        tool_prints: BTreeMap<String, String>,
    ) -> Self {
        Self {
            _mark: chosen.mark,
            skey: chosen.skey,
            cli,
            handle: None,
            seat: chosen.seat,
            tools_seen,
            tool_prints,
            fresh: true,
        }
    }

    /// **Where it sits**: the trunk, its row's branch, or a fork.
    pub(crate) fn seat(&self) -> Seat {
        self.seat
    }

    /// **Kept by no one** (#1023): a ring note's, a visitor's, or one its
    /// person didn't ask for.
    pub(crate) fn is_fresh(&self) -> bool {
        self.fresh
    }

    /// **It forks from the handle it hands the runtime**, which is the
    /// trunk's: the CLI is told to fork, not resume.
    pub(crate) fn forks(&self) -> bool {
        self.seat == Seat::Fork && !self.fresh
    }
}

/// **The stored session for `skey`, if this turn may resume it** (#421,
/// #497): see [`Session::resume`].
fn resumable(
    home: &Path,
    cfg: &Path,
    skey: &str,
    cli: Cli,
    tools_seen: &str,
    tool_prints: &BTreeMap<String, String>,
) -> Option<String> {
    let stored = sessions(home).load();
    // A handle stored before `cli_by_key` existed has no label. It
    // counts as Claude's when Claude wrote a transcript for it in this
    // agent's config dir, so those sessions are kept rather than
    // restarted (Yuki, via deploy's review of #506). Otherwise it is
    // nobody's, and starts fresh.
    let recorded_by = stored.cli_by_key.get(skey).map(String::as_str).or_else(|| {
        stored
            .by_key
            .get(skey)
            .filter(|h| claude_wrote_a_transcript(cfg, h))
            .map(|_| Cli::Claude.label())
    });
    match stored.by_key.get(skey) {
        Some(_) if recorded_by != Some(cli.label()) => {
            println!(
                "vilago: {skey}: its session was recorded by {}, not {}, so a fresh \
                 session starts",
                recorded_by.unwrap_or("a harness that did not say which CLI"),
                cli.label()
            );
            None
        }
        Some(h) => match tools_allow_resume(
            stored.prints_by_key.get(skey),
            stored.tools_by_key.get(skey),
            tool_prints,
            tools_seen,
        ) {
            Ok(()) => Some(h.clone()),
            Err(why) => {
                println!("vilago: {skey}: {why}, so a fresh session starts");
                None
            }
        },
        None => None,
    }
}

impl Session {
    /// The handle this turn hands the runtime, or `None` for a fresh session.
    pub(crate) fn handle(&self) -> Option<&str> {
        self.handle.as_deref()
    }

    /// What this turn continues, as `prepare` and `record` name it:
    /// `<cli>:<handle>` for a resumed session (#295), `None` for a fresh one,
    /// which is sent the room's recent history instead.
    ///
    /// **A fork continues nothing of its own** (#2256 PR 3): it's composed
    /// as a fresh one, sent the room's history, which its CLI drops when the
    /// fork is made and starts from when it can't be.
    pub(crate) fn continues(&self) -> Option<String> {
        if self.seat == Seat::Fork {
            return None;
        }
        self.handle
            .as_ref()
            .map(|h| format!("{}:{h}", self.cli.label()))
    }

    /// What the turn was sent went into: the session that came back with the
    /// answer, or the one resumed.
    pub(crate) fn went_into(&self, answered: Option<&str>) -> Option<String> {
        if self.fresh {
            return None;
        }
        answered
            .map(|h| format!("{}:{h}", self.cli.label()))
            .or_else(|| self.continues())
    }

    /// **Forget the handle this turn resumed** (#1523 D4): its `--resume`
    /// died before saying anything, as one whose transcript Claude Code
    /// pruned does, and kept, it would fail every turn of this chat. Only
    /// while it's still the one stored: another turn may have kept another.
    ///
    /// **Never a fork's**, whose handle is the trunk's: its CLI starts a new
    /// session when the fork can't be made.
    pub(crate) fn forget(&self, home: &Path) {
        let Some(h) = self
            .handle
            .as_ref()
            .filter(|_| !self.fresh && self.seat != Seat::Fork)
        else {
            return;
        };
        let skey = &self.skey;
        match sessions(home).update(|s| {
            if s.by_key.get(skey) == Some(h) {
                s.by_key.remove(skey);
                s.cli_by_key.remove(skey);
                s.tools_by_key.remove(skey);
                s.prints_by_key.remove(skey);
            }
        }) {
            Ok(()) => println!(
                "vilago: {skey}: its session {h} couldn't be resumed, so the next turn starts a \
                 fresh one"
            ),
            Err(e) => eprintln!("vilago: {skey}: its session couldn't be forgotten: {e:#}"),
        }
    }

    /// **Store the handle that came back**, with the CLI and the tools it was
    /// recorded with, for the next turn's `resume`. Nothing is read from the
    /// handle: for this runtime it is a session id, and nothing here may
    /// depend on that. A turn that returned none stores nothing.
    pub(crate) fn keep(self, home: &Path, answered: Option<String>) {
        let Some(h) = answered.filter(|_| !self.fresh) else {
            return;
        };
        let Self {
            skey,
            cli,
            tools_seen,
            tool_prints,
            ..
        } = self;
        if let Err(e) = sessions(home).update(|s| {
            s.by_key.insert(skey.clone(), h);
            s.cli_by_key.insert(skey.clone(), cli.label().to_string());
            s.tools_by_key.insert(skey.clone(), tools_seen);
            s.prints_by_key.insert(skey, tool_prints);
        }) {
            eprintln!("vilago: could not store the session handle: {e:#}");
        }
    }
}
