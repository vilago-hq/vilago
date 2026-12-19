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
use crate::work::SessionInUse;

/// One turn's session: the handle it resumes, if any, and what it keeps.
pub(crate) struct Session {
    skey: String,
    cli: Cli,
    handle: Option<String>,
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
    pub(crate) fn resume(
        home: &Path,
        cfg: &Path,
        skey: String,
        cli: Cli,
        tools_seen: String,
        tool_prints: BTreeMap<String, String>,
    ) -> Self {
        let mark = SessionInUse::mark(home, &skey);
        let handle = {
            let stored = sessions(home).load();
            // A handle stored before `cli_by_key` existed has no label. It
            // counts as Claude's when Claude wrote a transcript for it in this
            // agent's config dir, so those sessions are kept rather than
            // restarted (Yuki, via deploy's review of #506). Otherwise it is
            // nobody's, and starts fresh.
            let recorded_by = stored
                .cli_by_key
                .get(&skey)
                .map(String::as_str)
                .or_else(|| {
                    stored
                        .by_key
                        .get(&skey)
                        .filter(|h| claude_wrote_a_transcript(cfg, h))
                        .map(|_| Cli::Claude.label())
                });
            match stored.by_key.get(&skey) {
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
                    stored.prints_by_key.get(&skey),
                    stored.tools_by_key.get(&skey),
                    &tool_prints,
                    &tools_seen,
                ) {
                    Ok(()) => Some(h.clone()),
                    Err(why) => {
                        println!("vilago: {skey}: {why}, so a fresh session starts");
                        None
                    }
                },
                None => None,
            }
        };
        Self {
            skey,
            cli,
            handle,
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
        home: &Path,
        skey: String,
        cli: Cli,
        tools_seen: String,
        tool_prints: BTreeMap<String, String>,
    ) -> Self {
        Self {
            _mark: SessionInUse::mark(home, &skey),
            skey,
            cli,
            handle: None,
            tools_seen,
            tool_prints,
            fresh: true,
        }
    }

    /// The handle this turn hands the runtime, or `None` for a fresh session.
    pub(crate) fn handle(&self) -> Option<&str> {
        self.handle.as_deref()
    }

    /// What this turn continues, as `prepare` and `record` name it:
    /// `<cli>:<handle>` for a resumed session (#295), `None` for a fresh one,
    /// which is sent the room's recent history instead.
    pub(crate) fn continues(&self) -> Option<String> {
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
    pub(crate) fn forget(&self, home: &Path) {
        let Some(h) = self.handle.as_ref().filter(|_| !self.fresh) else {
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
