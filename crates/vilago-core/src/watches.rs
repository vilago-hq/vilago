//! **The observer's watch** (#1987; step 1 of
//! `docs/designs/2026-11-24-the-observer.md`): an agent that reads a group for
//! its person and takes no part in it.
//!
//! **A watch is the edge (person, agent, group).** It holds the person's
//! instruction in their words, its state (on, or paused), a cursor into the
//! group's room record, and the note and corrections later steps write. It is
//! kept as acts in `watches.jsonl`, as schedules are in `schedules.jsonl`, and
//! read by folding them.
//!
//! **One observer for each person and group** (§9). [`Watches::start`] checks
//! that under the store's lock, so two starts can't both pass.
//!
//! **There is no queue of messages here.** The room's record already holds every
//! message once ([`crate::Timeline`]), so the watch needs only a cursor: the last
//! record it has dealt with. What is still to be dealt with is what the room
//! recorded after it ([`crate::Timeline::since`]). A watch starts at the tip, so
//! it reads only from when it started, as Delta Chat does for a new member.
//!
//! **Paused is not participating.** A paused watch, like one that is on, keeps
//! its agent out of the group's ring and its sends refused: pausing it for the
//! weekend must not start the agent answering the group. Only a stop, or the
//! watch ending, gives the agent back its place.

use crate::ids::{AgentId, ConvId, HumanId};
use crate::jsonl::Appender;
use crate::proposals::Entry;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The longest an instruction may be, in characters (§6).
pub const MAX_INSTRUCTION_CHARS: usize = 1_000;
/// The longest a note may be, in characters (§Judging; step 2 writes it).
pub const MAX_NOTE_CHARS: usize = 600;
/// **The corrections a watch keeps** (§6): the newest twenty. The judge is given
/// the newest [`crate::observe::CORRECTIONS_SHOWN`] of them.
pub const MAX_CORRECTIONS_KEPT: usize = 20;
/// A correction is one line in the person's words.
pub const MAX_RULE_CHARS: usize = 240;
/// And the quote of the alert that prompted it, at most as long as an alert's.
pub const MAX_EXAMPLE_CHARS: usize = 280;

/// **A watch, by the sequence number of the act that started it.**
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct WatchId(pub String);

impl std::fmt::Display for WatchId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Whether a watch is reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    On,
    /// Nothing is read or judged while it is. **The agent still takes no part
    /// in the group.**
    Paused,
}

/// **Its summary of what is going on in the group** (step 2 writes it), kept
/// short and shown to the person.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub text: String,
    pub at: u64,
}

/// **A correction** (step 3 writes it): a rule in one line, in the person's
/// words, and the message that prompted it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Correction {
    /// The record number of the act that wrote it: what "undo" names.
    #[serde(default)]
    pub id: u64,
    pub at: u64,
    /// `too_much` or `missed`.
    pub kind: String,
    pub rule: String,
    #[serde(default)]
    pub example: Option<String>,
}

/// **A stretch the watch was paused**, so "why didn't you tell me about X" can
/// say a message arrived in it. `to` is `None` while it still is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pause {
    pub from: u64,
    pub to: Option<u64>,
}

/// Why a watch ended, and when.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ended {
    pub at: u64,
    pub why: String,
}

/// **One watch**, as the acts fold.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Watch {
    pub id: WatchId,
    pub human: HumanId,
    pub agent: AgentId,
    /// The group, by dc-core's `grpid`.
    pub conv: ConvId,
    /// What it was called when the watch started, for lines a person reads.
    pub name: String,
    /// The person's words.
    pub instruction: String,
    pub state: State,
    /// Why it was last paused, when it is.
    #[serde(default)]
    pub paused_why: Option<String>,
    pub since: u64,
    /// **The last record of the group's timeline it has dealt with.**
    pub cursor: u64,
    #[serde(default)]
    pub note: Option<Note>,
    #[serde(default)]
    pub corrections: Vec<Correction>,
    /// **The always-on line** (decision 7): "or if someone asks me something
    /// directly" is added to the instruction, unless the person turned it off.
    #[serde(default = "yes")]
    pub directly: bool,
    /// Every stretch it was paused, oldest first.
    #[serde(default)]
    pub pauses: Vec<Pause>,
    #[serde(default)]
    pub ended: Option<Ended>,
}

fn yes() -> bool {
    true
}

impl Watch {
    /// **The note, while it is still due**: not after 48 hours without a new
    /// one (the judge writes one with every batch, so that is 48 hours without
    /// a message in the group).
    pub fn fresh_note(&self, now: u64) -> Option<&str> {
        self.note
            .as_ref()
            .filter(|n| now.saturating_sub(n.at) < crate::observe::NOTE_QUIET_SECS)
            .map(|n| n.text.as_str())
    }

    /// Not ended: on, or paused. The agent is out of the group either way.
    pub fn is_live(&self) -> bool {
        self.ended.is_none()
    }

    /// Whether `at` falls in a stretch the watch was paused.
    pub fn was_paused_at(&self, at: u64) -> bool {
        self.pauses
            .iter()
            .any(|p| at >= p.from && p.to.is_none_or(|to| at < to))
    }
}

/// **What a correction came to**, for the agent to say back.
#[derive(Clone, Debug, PartialEq)]
pub struct Corrected {
    /// What "undo" names.
    pub id: u64,
    /// How many the watch holds now.
    pub held: usize,
    /// The oldest rule, when keeping the newest twenty let it go.
    pub dropped: Option<String>,
}

/// **What the store records.**
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Act {
    Started {
        id: WatchId,
        human: HumanId,
        agent: AgentId,
        conv: ConvId,
        name: String,
        instruction: String,
        /// The timeline's tip when it started.
        cursor: u64,
        at: u64,
    },
    Paused {
        id: WatchId,
        why: String,
        at: u64,
    },
    Resumed {
        id: WatchId,
        at: u64,
    },
    Stopped {
        id: WatchId,
        why: String,
        at: u64,
    },
    /// **Its summary of the group, as the judge wrote it** (step 2).
    Noted {
        id: WatchId,
        text: String,
        at: u64,
    },
    /// **The note is gone**: dropped for age, or on a change or a correction.
    NoteDropped {
        id: WatchId,
        at: u64,
    },
    /// **A new standing instruction, and/or the always-on line turned on or
    /// off** (step 3). The note is dropped with it: it was written under the
    /// old words.
    Changed {
        id: WatchId,
        #[serde(default)]
        instruction: Option<String>,
        #[serde(default)]
        directly: Option<bool>,
        at: u64,
    },
    /// **A correction**: `too_much` or `missed`, a rule in one line in the
    /// person's words, and the alert's quote that prompted it. Written to the
    /// watch, never to the agent's memory.
    Corrected {
        id: WatchId,
        /// `too_much` or `missed`.
        of: String,
        rule: String,
        #[serde(default)]
        example: Option<String>,
        at: u64,
    },
    /// **A correction undone**, by the record number of the act that wrote it.
    Undone {
        id: WatchId,
        correction: u64,
        at: u64,
    },
    /// It has dealt with the group's timeline up to record `to`. Never goes
    /// back. (Not `seq`: the line's own sequence number has that name.)
    Cursor {
        id: WatchId,
        to: u64,
        at: u64,
    },
}

type Line = Entry<Act>;

/// **The install's watches.**
pub struct Watches {
    entries: Appender<Line>,
}

impl Watches {
    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: Appender::new(root.join("watches.jsonl")),
        })
    }

    pub fn path(&self) -> &Path {
        self.entries.path()
    }

    /// **Every watch, folded**, oldest first, ended ones too.
    pub fn all(&self) -> Result<Vec<Watch>> {
        Ok(fold(&self.entries.read_all()?))
    }

    /// The watches not ended.
    pub fn live(&self) -> Result<Vec<Watch>> {
        Ok(self.all()?.into_iter().filter(Watch::is_live).collect())
    }

    /// **`agent`'s live watch of `person`'s on `conv`**, if it has one: the
    /// question both the ring and ingestion ask.
    pub fn watching(&self, human: &HumanId, agent: &AgentId, conv: &str) -> Result<Option<Watch>> {
        Ok(self
            .live()?
            .into_iter()
            .find(|w| &w.human == human && &w.agent == agent && w.conv.0 == conv))
    }

    /// The live watch of `person`'s on `conv`, by whichever agent.
    pub fn of_person_in(&self, human: &HumanId, conv: &str) -> Result<Option<Watch>> {
        Ok(self
            .live()?
            .into_iter()
            .find(|w| &w.human == human && w.conv.0 == conv))
    }

    /// One watch by id.
    pub fn get(&self, id: &WatchId) -> Result<Option<Watch>> {
        Ok(self.all()?.into_iter().find(|w| &w.id == id))
    }

    /// **Start a watch.** Refused, with words for the person, when they
    /// already have an observer on this group, by any of their agents. The
    /// check and the write are one critical section.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &self,
        human: &HumanId,
        agent: &AgentId,
        conv: &ConvId,
        name: &str,
        instruction: &str,
        cursor: u64,
        now: u64,
    ) -> Result<Watch> {
        let instruction = instruction.trim();
        if instruction.is_empty() {
            anyhow::bail!("say what to tell you: a watch needs an instruction");
        }
        if instruction.chars().count() > MAX_INSTRUCTION_CHARS {
            anyhow::bail!(
                "the instruction is at most {MAX_INSTRUCTION_CHARS} characters; say it shorter"
            );
        }
        let line = self.entries.update(|all, seq| {
            if let Some(w) = fold(all)
                .into_iter()
                .find(|w| w.is_live() && &w.human == human && w.conv == *conv)
            {
                anyhow::bail!(
                    "{} already watches {} for you. Stop that watch first, or move it",
                    w.agent.0,
                    w.name
                );
            }
            Ok(Entry {
                seq,
                kind: Act::Started {
                    id: WatchId(format!("w{seq}")),
                    human: human.clone(),
                    agent: agent.clone(),
                    conv: conv.clone(),
                    name: name.to_string(),
                    instruction: instruction.to_string(),
                    cursor,
                    at: now,
                },
            })
        })?;
        let Act::Started { id, .. } = line.kind else {
            unreachable!("the act just written is a start")
        };
        self.get(&id)?
            .ok_or_else(|| anyhow::anyhow!("the watch just started can't be read"))
    }

    /// Pause a live watch, with the reason shown to the person. No-op when it
    /// is paused already for the same reason, so a check that fails every tick
    /// writes one act.
    pub fn pause(&self, id: &WatchId, why: &str, now: u64) -> Result<bool> {
        self.act_on_live(id, |w| {
            if w.state == State::Paused && w.paused_why.as_deref() == Some(why) {
                None
            } else {
                Some(Act::Paused {
                    id: id.clone(),
                    why: why.to_string(),
                    at: now,
                })
            }
        })
    }

    /// Resume a paused watch. No-op when it is on.
    pub fn resume(&self, id: &WatchId, now: u64) -> Result<bool> {
        self.act_on_live(id, |w| {
            (w.state == State::Paused).then(|| Act::Resumed {
                id: id.clone(),
                at: now,
            })
        })
    }

    /// **End a watch**, with why. The agent takes its place in the group again.
    pub fn stop(&self, id: &WatchId, why: &str, now: u64) -> Result<bool> {
        self.act_on_live(id, |_| {
            Some(Act::Stopped {
                id: id.clone(),
                why: why.to_string(),
                at: now,
            })
        })
    }

    /// **Keep the judge's summary of the group**, cut at [`MAX_NOTE_CHARS`].
    /// Empty drops it.
    pub fn note(&self, id: &WatchId, text: &str, now: u64) -> Result<bool> {
        let text = crate::text::one_line(text, MAX_NOTE_CHARS);
        if text.is_empty() {
            return self.drop_note(id, now);
        }
        self.act_on_live(id, |_| {
            Some(Act::Noted {
                id: id.clone(),
                text,
                at: now,
            })
        })
    }

    /// **Drop the note**: the instruction changed, or a correction was made, or
    /// it is old ([`Watch::fresh_note`]). No-op when there is none.
    pub fn drop_note(&self, id: &WatchId, now: u64) -> Result<bool> {
        self.act_on_live(id, |w| {
            w.note.is_some().then(|| Act::NoteDropped {
                id: id.clone(),
                at: now,
            })
        })
    }

    /// **A new standing instruction** (at most [`MAX_INSTRUCTION_CHARS`]),
    /// and/or the always-on line on or off. False when the watch isn't live or
    /// nothing would change. The note goes with it.
    pub fn change(
        &self,
        id: &WatchId,
        instruction: Option<&str>,
        directly: Option<bool>,
        now: u64,
    ) -> Result<bool> {
        let instruction = instruction.map(str::trim).filter(|i| !i.is_empty());
        if let Some(i) = instruction {
            if i.chars().count() > MAX_INSTRUCTION_CHARS {
                anyhow::bail!(
                    "the instruction is at most {MAX_INSTRUCTION_CHARS} characters; say it shorter"
                );
            }
        }
        if instruction.is_none() && directly.is_none() {
            anyhow::bail!("say the new instruction, or whether to tell you when someone asks you something directly");
        }
        self.act_on_live(id, |w| {
            let new_words = instruction.filter(|i| *i != w.instruction);
            let new_directly = directly.filter(|d| *d != w.directly);
            (new_words.is_some() || new_directly.is_some()).then(|| Act::Changed {
                id: id.clone(),
                instruction: new_words.map(str::to_string),
                directly: new_directly,
                at: now,
            })
        })
    }

    /// **Add a correction**: `kind` is `too_much` or `missed`, `rule` one line
    /// in the person's words, `example` the alert's quote. The watch keeps the
    /// newest [`MAX_CORRECTIONS_KEPT`]; past that the oldest goes, and is said.
    /// `None` when the watch isn't live or it holds that rule already. The note
    /// goes with it.
    pub fn correct(
        &self,
        id: &WatchId,
        kind: &str,
        rule: &str,
        example: Option<&str>,
        now: u64,
    ) -> Result<Option<Corrected>> {
        if kind != "too_much" && kind != "missed" {
            anyhow::bail!("a correction is `too_much` or `missed`");
        }
        let flat = crate::text::one_line(rule, usize::MAX);
        if flat.is_empty() {
            anyhow::bail!("say the rule, in one line, in the person's words");
        }
        if flat.chars().count() > MAX_RULE_CHARS {
            anyhow::bail!(
                "a correction is one line, at most {MAX_RULE_CHARS} characters; say it shorter"
            );
        }
        let example = example
            .map(|e| crate::text::one_line(e, MAX_EXAMPLE_CHARS))
            .filter(|e| !e.is_empty());
        let mut out = None;
        let res = self.entries.update(|all, seq| {
            let Some(w) = fold(all).into_iter().find(|w| &w.id == id && w.is_live()) else {
                anyhow::bail!(NOTHING_TO_DO)
            };
            if w.corrections
                .iter()
                .any(|c| c.kind == kind && c.rule.eq_ignore_ascii_case(&flat))
            {
                anyhow::bail!(NOTHING_TO_DO)
            }
            out = Some(Corrected {
                id: seq,
                held: (w.corrections.len() + 1).min(MAX_CORRECTIONS_KEPT),
                dropped: (w.corrections.len() >= MAX_CORRECTIONS_KEPT)
                    .then(|| w.corrections[0].rule.clone()),
            });
            Ok(Entry {
                seq,
                kind: Act::Corrected {
                    id: id.clone(),
                    of: kind.to_string(),
                    rule: flat.clone(),
                    example: example.clone(),
                    at: now,
                },
            })
        });
        match res {
            Ok(_) => Ok(out),
            Err(e) if e.to_string() == NOTHING_TO_DO => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// **Undo a correction**: the newest, or the newest whose rule contains
    /// `which`. The one removed, or `None` when there is none to remove. The
    /// note goes with it.
    pub fn undo(&self, id: &WatchId, which: Option<&str>, now: u64) -> Result<Option<Correction>> {
        let which = which
            .map(|w| w.trim().to_lowercase())
            .filter(|w| !w.is_empty());
        let mut removed = None;
        let res = self.entries.update(|all, seq| {
            let Some(w) = fold(all).into_iter().find(|w| &w.id == id && w.is_live()) else {
                anyhow::bail!(NOTHING_TO_DO)
            };
            let Some(c) = w.corrections.iter().rev().find(|c| {
                which
                    .as_ref()
                    .is_none_or(|x| c.rule.to_lowercase().contains(x))
            }) else {
                anyhow::bail!(NOTHING_TO_DO)
            };
            removed = Some(c.clone());
            Ok(Entry {
                seq,
                kind: Act::Undone {
                    id: id.clone(),
                    correction: c.id,
                    at: now,
                },
            })
        });
        match res {
            Ok(_) => Ok(removed),
            Err(e) if e.to_string() == NOTHING_TO_DO => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// **Undo one correction by its number** (the Board's delete, #1987 step 6),
    /// as [`Watches::undo`] does for the newest: the one removed, or `None`
    /// when the watch isn't live or holds no such correction. The note goes
    /// with it.
    pub fn undo_correction(
        &self,
        id: &WatchId,
        correction: u64,
        now: u64,
    ) -> Result<Option<Correction>> {
        let mut removed = None;
        let res = self.entries.update(|all, seq| {
            let Some(w) = fold(all).into_iter().find(|w| &w.id == id && w.is_live()) else {
                anyhow::bail!(NOTHING_TO_DO)
            };
            let Some(c) = w.corrections.iter().find(|c| c.id == correction) else {
                anyhow::bail!(NOTHING_TO_DO)
            };
            removed = Some(c.clone());
            Ok(Entry {
                seq,
                kind: Act::Undone {
                    id: id.clone(),
                    correction: c.id,
                    at: now,
                },
            })
        });
        match res {
            Ok(_) => Ok(removed),
            Err(e) if e.to_string() == NOTHING_TO_DO => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// **Move the cursor on** to `seq`. It never goes back, so a late or
    /// repeated call is harmless.
    pub fn advance(&self, id: &WatchId, seq: u64, now: u64) -> Result<bool> {
        self.act_on_live(id, |w| {
            (seq > w.cursor).then(|| Act::Cursor {
                id: id.clone(),
                to: seq,
                at: now,
            })
        })
    }

    /// The act `decide` chooses for a live watch, written under the lock; false
    /// when the watch isn't live or `decide` has nothing to do.
    fn act_on_live(
        &self,
        id: &WatchId,
        decide: impl FnOnce(&Watch) -> Option<Act>,
    ) -> Result<bool> {
        let mut wrote = false;
        let res = self.entries.update(|all, seq| {
            let live = fold(all)
                .into_iter()
                .find(|w| &w.id == id && w.is_live())
                .and_then(|w| decide(&w));
            match live {
                Some(kind) => {
                    wrote = true;
                    Ok(Entry { seq, kind })
                }
                None => anyhow::bail!(NOTHING_TO_DO),
            }
        });
        match res {
            Ok(_) => Ok(wrote),
            Err(e) if e.to_string() == NOTHING_TO_DO => Ok(false),
            Err(e) => Err(e),
        }
    }
}

const NOTHING_TO_DO: &str = "nothing to write";

/// **The acts folded into watches.** An act for a watch never started, or after
/// it ended, is ignored.
fn fold(lines: &[Line]) -> Vec<Watch> {
    let mut out: Vec<Watch> = Vec::new();
    for line in lines {
        match &line.kind {
            Act::Started {
                id,
                human,
                agent,
                conv,
                name,
                instruction,
                cursor,
                at,
            } => out.push(Watch {
                id: id.clone(),
                human: human.clone(),
                agent: agent.clone(),
                conv: conv.clone(),
                name: name.clone(),
                instruction: instruction.clone(),
                state: State::On,
                paused_why: None,
                since: *at,
                cursor: *cursor,
                note: None,
                corrections: Vec::new(),
                directly: true,
                pauses: Vec::new(),
                ended: None,
            }),
            Act::Paused { id, why, at } => {
                if let Some(w) = live_mut(&mut out, id) {
                    if w.pauses.last().is_none_or(|p| p.to.is_some()) {
                        w.pauses.push(Pause {
                            from: *at,
                            to: None,
                        });
                    }
                    w.state = State::Paused;
                    w.paused_why = Some(why.clone());
                }
            }
            Act::Resumed { id, at } => {
                if let Some(w) = live_mut(&mut out, id) {
                    if let Some(p) = w.pauses.last_mut().filter(|p| p.to.is_none()) {
                        p.to = Some(*at);
                    }
                    w.state = State::On;
                    w.paused_why = None;
                }
            }
            Act::Changed {
                id,
                instruction,
                directly,
                ..
            } => {
                if let Some(w) = live_mut(&mut out, id) {
                    if let Some(i) = instruction {
                        w.instruction = i.clone();
                    }
                    if let Some(d) = directly {
                        w.directly = *d;
                    }
                    w.note = None;
                }
            }
            Act::Corrected {
                id,
                of,
                rule,
                example,
                at,
            } => {
                if let Some(w) = live_mut(&mut out, id) {
                    w.corrections.push(Correction {
                        id: line.seq,
                        at: *at,
                        kind: of.clone(),
                        rule: rule.clone(),
                        example: example.clone(),
                    });
                    if w.corrections.len() > MAX_CORRECTIONS_KEPT {
                        w.corrections.remove(0);
                    }
                    w.note = None;
                }
            }
            Act::Undone { id, correction, .. } => {
                if let Some(w) = live_mut(&mut out, id) {
                    w.corrections.retain(|c| c.id != *correction);
                    w.note = None;
                }
            }
            Act::Stopped { id, why, at } => {
                if let Some(w) = live_mut(&mut out, id) {
                    w.ended = Some(Ended {
                        at: *at,
                        why: why.clone(),
                    });
                }
            }
            Act::Noted { id, text, at } => {
                if let Some(w) = live_mut(&mut out, id) {
                    w.note = Some(Note {
                        text: text.clone(),
                        at: *at,
                    });
                }
            }
            Act::NoteDropped { id, .. } => {
                if let Some(w) = live_mut(&mut out, id) {
                    w.note = None;
                }
            }
            Act::Cursor { id, to, .. } => {
                if let Some(w) = live_mut(&mut out, id) {
                    w.cursor = w.cursor.max(*to);
                }
            }
        }
    }
    out
}

fn live_mut<'a>(all: &'a mut [Watch], id: &WatchId) -> Option<&'a mut Watch> {
    all.iter_mut().find(|w| &w.id == id && w.is_live())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (std::path::PathBuf, Watches) {
        let root = crate::test_support::scratch("watches");
        let w = Watches::open(&root).unwrap();
        (root, w)
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }
    fn conv(g: &str) -> ConvId {
        ConvId(g.into())
    }

    #[test]
    fn a_started_watch_is_on_and_reads_from_the_tip() {
        let (_r, w) = store();
        let a = w
            .start(
                &yuki(),
                &AgentId("j1".into()),
                &conv("g1"),
                "Family",
                "tell me the date",
                7,
                100,
            )
            .unwrap();
        assert_eq!(a.state, State::On);
        assert_eq!(a.cursor, 7);
        assert_eq!(a.since, 100);
        assert!(a.is_live());
        assert_eq!(
            w.watching(&yuki(), &AgentId("j1".into()), "g1").unwrap(),
            Some(a)
        );
        assert_eq!(
            w.watching(&yuki(), &AgentId("j2".into()), "g1").unwrap(),
            None
        );
        assert_eq!(
            w.watching(&yuki(), &AgentId("j1".into()), "g2").unwrap(),
            None
        );
    }

    #[test]
    fn a_person_has_one_observer_on_a_group_by_any_agent() {
        let (_r, w) = store();
        let first = w
            .start(
                &yuki(),
                &AgentId("j1".into()),
                &conv("g1"),
                "Family",
                "x",
                0,
                1,
            )
            .unwrap();
        let again = w
            .start(
                &yuki(),
                &AgentId("j2".into()),
                &conv("g1"),
                "Family",
                "y",
                0,
                2,
            )
            .unwrap_err()
            .to_string();
        assert!(
            again.contains("j1 already watches Family for you"),
            "{again}"
        );
        // Another person's agent, and another group, are free.
        w.start(
            &HumanId("sam".into()),
            &AgentId("s1".into()),
            &conv("g1"),
            "Family",
            "z",
            0,
            3,
        )
        .unwrap();
        w.start(
            &yuki(),
            &AgentId("j2".into()),
            &conv("g2"),
            "Club",
            "y",
            0,
            4,
        )
        .unwrap();
        // And once the first is stopped, so is the group.
        assert!(w.stop(&first.id, "you stopped it", 5).unwrap());
        w.start(
            &yuki(),
            &AgentId("j2".into()),
            &conv("g1"),
            "Family",
            "y",
            0,
            6,
        )
        .unwrap();
    }

    #[test]
    fn two_starts_at_once_make_one_watch() {
        let (root, _w) = store();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|n| {
                let (root, b) = (root.clone(), barrier.clone());
                std::thread::spawn(move || {
                    let w = Watches::open(&root).unwrap();
                    b.wait();
                    w.start(
                        &yuki(),
                        &AgentId(format!("j{n}")),
                        &conv("g1"),
                        "F",
                        "x",
                        0,
                        1,
                    )
                    .is_ok()
                })
            })
            .collect();
        let ok = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|b| *b)
            .count();
        assert_eq!(ok, 1, "exactly one start passes the check");
        assert_eq!(Watches::open(&root).unwrap().live().unwrap().len(), 1);
    }

    #[test]
    fn an_instruction_is_needed_and_bounded() {
        let (_r, w) = store();
        let none = w
            .start(
                &yuki(),
                &AgentId("j1".into()),
                &conv("g1"),
                "F",
                "   ",
                0,
                1,
            )
            .unwrap_err()
            .to_string();
        assert!(none.contains("needs an instruction"), "{none}");
        let long = "x".repeat(MAX_INSTRUCTION_CHARS + 1);
        let too = w
            .start(
                &yuki(),
                &AgentId("j1".into()),
                &conv("g1"),
                "F",
                &long,
                0,
                1,
            )
            .unwrap_err()
            .to_string();
        assert!(too.contains("at most 1000"), "{too}");
        assert!(w.all().unwrap().is_empty(), "nothing was written");
    }

    #[test]
    fn pausing_keeps_it_live_and_one_act_for_one_reason() {
        let (_r, w) = store();
        let a = w
            .start(&yuki(), &AgentId("j1".into()), &conv("g1"), "F", "x", 0, 1)
            .unwrap();
        assert!(w.pause(&a.id, "you can't be read in it", 2).unwrap());
        assert!(
            !w.pause(&a.id, "you can't be read in it", 3).unwrap(),
            "same reason, no act"
        );
        let p = w.get(&a.id).unwrap().unwrap();
        assert_eq!(p.state, State::Paused);
        assert_eq!(p.paused_why.as_deref(), Some("you can't be read in it"));
        assert!(p.is_live(), "a paused watch still keeps its agent out");
        assert!(w.resume(&a.id, 4).unwrap());
        assert!(!w.resume(&a.id, 5).unwrap(), "on already");
        let on = w.get(&a.id).unwrap().unwrap();
        assert_eq!((on.state, on.paused_why), (State::On, None));
    }

    #[test]
    fn a_stopped_watch_is_ended_and_nothing_moves_it_again() {
        let (_r, w) = store();
        let a = w
            .start(&yuki(), &AgentId("j1".into()), &conv("g1"), "F", "x", 0, 1)
            .unwrap();
        assert!(w.stop(&a.id, "you left the group", 2).unwrap());
        let e = w.get(&a.id).unwrap().unwrap();
        assert!(!e.is_live());
        assert_eq!(e.ended.unwrap().why, "you left the group");
        assert!(!w.stop(&a.id, "again", 3).unwrap());
        assert!(!w.pause(&a.id, "x", 3).unwrap());
        assert!(!w.advance(&a.id, 99, 3).unwrap());
        assert!(w.live().unwrap().is_empty());
        assert_eq!(w.all().unwrap().len(), 1, "ended watches are kept");
    }

    #[test]
    fn a_note_is_kept_bounded_dropped_when_old_and_dropped_on_demand() {
        let (_r, w) = store();
        let a = w
            .start(&yuki(), &AgentId("j1".into()), &conv("g1"), "F", "x", 0, 1)
            .unwrap();
        assert!(!w.drop_note(&a.id, 2).unwrap(), "none to drop");
        let long = "n".repeat(MAX_NOTE_CHARS + 200);
        assert!(w.note(&a.id, &long, 1_000).unwrap());
        let n = w.get(&a.id).unwrap().unwrap();
        assert!(n.note.as_ref().unwrap().text.chars().count() <= MAX_NOTE_CHARS);
        assert!(n.fresh_note(1_000 + 3_600).is_some());
        assert!(
            n.fresh_note(1_000 + crate::observe::NOTE_QUIET_SECS)
                .is_none(),
            "48 hours of quiet drops it"
        );
        assert!(w.drop_note(&a.id, 2_000).unwrap());
        assert!(w.get(&a.id).unwrap().unwrap().note.is_none());
        // Empty drops, and a stopped watch keeps no note.
        w.note(&a.id, "again", 3_000).unwrap();
        assert!(w.note(&a.id, "  ", 3_001).unwrap());
        assert!(w.get(&a.id).unwrap().unwrap().note.is_none());
        w.note(&a.id, "x", 3_002).unwrap();
        w.stop(&a.id, "done", 3_003).unwrap();
        assert!(!w.note(&a.id, "late", 3_004).unwrap());
    }

    #[test]
    fn the_cursor_only_moves_on_and_a_new_handle_reads_it() {
        let (root, w) = store();
        let a = w
            .start(&yuki(), &AgentId("j1".into()), &conv("g1"), "F", "x", 5, 1)
            .unwrap();
        assert!(w.advance(&a.id, 9, 2).unwrap());
        assert!(!w.advance(&a.id, 7, 3).unwrap(), "never back");
        assert!(!w.advance(&a.id, 9, 3).unwrap(), "nor to where it is");
        // A restart: a new store over the same file.
        let again = Watches::open(&root).unwrap();
        assert_eq!(again.get(&a.id).unwrap().unwrap().cursor, 9);
    }

    #[test]
    fn a_line_written_by_a_newer_build_does_not_stop_the_store_reading() {
        let (root, w) = store();
        let a = w
            .start(&yuki(), &AgentId("j1".into()), &conv("g1"), "F", "x", 0, 1)
            .unwrap();
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(root.join("watches.jsonl"))
            .unwrap();
        writeln!(f, r#"{{"seq":99,"kind":"a_kind_from_later","id":"w1"}}"#).unwrap();
        drop(f);
        assert_eq!(w.get(&a.id).unwrap().unwrap().state, State::On);
    }
}

/// **Step 3 (#1987): the instruction changed, corrections made and undone, and
/// the stretches a watch was paused.**
#[cfg(test)]
mod corrections {
    use super::*;

    fn started() -> (std::path::PathBuf, Watches, Watch) {
        let root = crate::test_support::scratch("watches-step3");
        let w = Watches::open(&root).unwrap();
        let a = w
            .start(
                &HumanId("yuki".into()),
                &AgentId("j1".into()),
                &ConvId("g1".into()),
                "Family",
                "tell me the date",
                0,
                100,
            )
            .unwrap();
        (root, w, a)
    }

    fn got(w: &Watches, a: &Watch) -> Watch {
        w.get(&a.id).unwrap().unwrap()
    }

    /// **A change is kept as an act**, replaces the words, drops the note
    /// (written under the old ones) and says nothing when nothing changed.
    #[test]
    fn a_change_replaces_the_words_and_drops_the_note() {
        let (root, w, a) = started();
        assert!(a.directly, "the always-on line is on from the start");
        w.note(&a.id, "they argue about parking", 110).unwrap();
        assert!(got(&w, &a).note.is_some());
        assert!(w
            .change(&a.id, Some("tell me the fees"), None, 120)
            .unwrap());
        let now = got(&w, &a);
        assert_eq!(now.instruction, "tell me the fees");
        assert!(now.note.is_none(), "the note went with the old words");
        // The same again is nothing to write.
        assert!(!w
            .change(&a.id, Some("tell me the fees"), None, 130)
            .unwrap());
        // The always-on line, off and on, and nothing else changes.
        assert!(w.change(&a.id, None, Some(false), 140).unwrap());
        let off = got(&w, &a);
        assert!(!off.directly);
        assert_eq!(off.instruction, "tell me the fees");
        assert!(!w.change(&a.id, None, Some(false), 150).unwrap());
        assert!(w.change(&a.id, None, Some(true), 160).unwrap());
        assert!(got(&w, &a).directly);
        // Every change is in the file.
        let file = std::fs::read_to_string(root.join("watches.jsonl")).unwrap();
        assert_eq!(file.matches("\"kind\":\"changed\"").count(), 3, "{file}");
        // Too long, or nothing at all, is refused and writes nothing.
        let long = "x".repeat(MAX_INSTRUCTION_CHARS + 1);
        assert!(w.change(&a.id, Some(&long), None, 170).is_err());
        assert!(w.change(&a.id, None, None, 170).is_err());
        assert!(w.change(&a.id, Some("   "), None, 170).is_err());
        assert_eq!(got(&w, &a).instruction, "tell me the fees");
    }

    /// **A correction is one line with its kind, rule and example**, kept as an
    /// act, drops the note, and is held once.
    #[test]
    fn a_correction_keeps_its_kind_rule_and_example() {
        let (root, w, a) = started();
        w.note(&a.id, "a note", 110).unwrap();
        let c = w
            .correct(
                &a.id,
                "too_much",
                "don't tell me about parking",
                Some("anyone moved their car?"),
                120,
            )
            .unwrap()
            .unwrap();
        assert_eq!(c.held, 1);
        assert_eq!(c.dropped, None);
        let m = w
            .correct(&a.id, "missed", "do tell me about the fees", None, 130)
            .unwrap()
            .unwrap();
        assert_eq!(m.held, 2);
        let now = got(&w, &a);
        assert!(now.note.is_none(), "a correction drops the note");
        assert_eq!(now.corrections.len(), 2);
        let first = &now.corrections[0];
        assert_eq!(first.kind, "too_much");
        assert_eq!(first.rule, "don't tell me about parking");
        assert_eq!(first.example.as_deref(), Some("anyone moved their car?"));
        assert_eq!(first.id, c.id, "what undo names");
        assert_eq!(now.corrections[1].example, None);
        // The same rule again is held once.
        assert_eq!(
            w.correct(&a.id, "too_much", "Don't tell me about PARKING", None, 140)
                .unwrap(),
            None
        );
        assert_eq!(got(&w, &a).corrections.len(), 2);
        let file = std::fs::read_to_string(root.join("watches.jsonl")).unwrap();
        assert_eq!(file.matches("\"kind\":\"corrected\"").count(), 2, "{file}");
        // A rule is one line, in a kind there is, and not empty or long.
        assert!(w.correct(&a.id, "whatever", "x", None, 150).is_err());
        assert!(w.correct(&a.id, "missed", "  ", None, 150).is_err());
        let long = "x".repeat(MAX_RULE_CHARS + 1);
        assert!(w.correct(&a.id, "missed", &long, None, 150).is_err());
        // Two lines are made one.
        w.correct(&a.id, "missed", "the fees\nand the dues", None, 160)
            .unwrap();
        assert_eq!(got(&w, &a).corrections[2].rule, "the fees and the dues");
    }

    /// **The newest twenty are kept**: the twenty-first lets the oldest go, and
    /// says which; the count never passes twenty.
    #[test]
    fn the_newest_twenty_are_kept_and_the_oldest_is_named() {
        let (_r, w, a) = started();
        for n in 1..=MAX_CORRECTIONS_KEPT {
            let c = w
                .correct(
                    &a.id,
                    "too_much",
                    &format!("rule {n}"),
                    None,
                    100 + n as u64,
                )
                .unwrap()
                .unwrap();
            assert_eq!((c.held, c.dropped), (n, None), "rule {n}");
        }
        let over = w
            .correct(&a.id, "missed", "rule 21", None, 200)
            .unwrap()
            .unwrap();
        assert_eq!(over.held, MAX_CORRECTIONS_KEPT);
        assert_eq!(over.dropped.as_deref(), Some("rule 1"));
        let now = got(&w, &a);
        assert_eq!(now.corrections.len(), MAX_CORRECTIONS_KEPT);
        assert_eq!(now.corrections.first().unwrap().rule, "rule 2");
        assert_eq!(now.corrections.last().unwrap().rule, "rule 21");
    }

    /// **Undo removes one**: the newest, or the newest that has the words; the
    /// note goes with it; none left is nothing.
    #[test]
    fn undo_removes_the_newest_or_the_one_named() {
        let (_r, w, a) = started();
        for r in ["parking", "the gym fees", "pickups"] {
            w.correct(&a.id, "too_much", r, None, 120).unwrap();
        }
        w.note(&a.id, "a note", 130).unwrap();
        assert!(got(&w, &a).note.is_some());
        let gone = w.undo(&a.id, Some("GYM"), 140).unwrap().unwrap();
        assert_eq!(gone.rule, "the gym fees");
        let now = got(&w, &a);
        assert_eq!(
            now.corrections
                .iter()
                .map(|c| c.rule.as_str())
                .collect::<Vec<_>>(),
            ["parking", "pickups"]
        );
        assert!(now.note.is_none(), "the rules changed, so the note goes");
        assert_eq!(w.undo(&a.id, None, 150).unwrap().unwrap().rule, "pickups");
        assert_eq!(w.undo(&a.id, Some("nothing like it"), 160).unwrap(), None);
        assert_eq!(w.undo(&a.id, None, 170).unwrap().unwrap().rule, "parking");
        assert_eq!(w.undo(&a.id, None, 180).unwrap(), None);
        assert!(got(&w, &a).corrections.is_empty());
    }

    /// **Corrections belong to a watch**: an ended one takes none, and another
    /// person's watch is not touched.
    #[test]
    fn a_stopped_watch_takes_no_correction() {
        let (_r, w, a) = started();
        w.stop(&a.id, "you stopped it", 120).unwrap();
        assert_eq!(w.correct(&a.id, "missed", "x", None, 130).unwrap(), None);
        assert!(!w.change(&a.id, Some("y"), None, 130).unwrap());
        assert_eq!(w.undo(&a.id, None, 130).unwrap(), None);
    }

    /// **A correction is undone by its number** (the Board's delete, #1987
    /// step 6): the one named, not the newest; a number that isn't there, or
    /// was undone already, does nothing; and an ended watch takes none.
    #[test]
    fn a_correction_is_undone_by_its_number() {
        let (_r, w, a) = started();
        let first = w
            .correct(&a.id, "too_much", "gym", None, 110)
            .unwrap()
            .unwrap();
        let second = w
            .correct(&a.id, "missed", "pickups", None, 120)
            .unwrap()
            .unwrap();
        w.note(&a.id, "they talk about the gym", 125).unwrap();
        let gone = w.undo_correction(&a.id, first.id, 130).unwrap().unwrap();
        assert_eq!(gone.rule, "gym");
        let now = got(&w, &a);
        assert_eq!(
            now.corrections.iter().map(|c| c.id).collect::<Vec<_>>(),
            [second.id],
            "the newest stays"
        );
        assert!(now.note.is_none(), "the note goes with it");
        assert_eq!(w.undo_correction(&a.id, first.id, 140).unwrap(), None);
        assert_eq!(w.undo_correction(&a.id, 9_999, 140).unwrap(), None);
        w.stop(&a.id, "you stopped it", 150).unwrap();
        assert_eq!(w.undo_correction(&a.id, second.id, 160).unwrap(), None);
    }

    /// **The stretches it was paused are kept**, so "why didn't you tell me"
    /// can say a message arrived in one.
    #[test]
    fn the_stretches_it_was_paused_are_kept() {
        let (_r, w, a) = started();
        assert!(!got(&w, &a).was_paused_at(150));
        w.pause(&a.id, "you paused it", 200).unwrap();
        w.pause(&a.id, "the judge failed", 210).unwrap();
        w.resume(&a.id, 300).unwrap();
        w.pause(&a.id, "you paused it", 400).unwrap();
        let now = got(&w, &a);
        assert_eq!(
            now.pauses,
            [
                Pause {
                    from: 200,
                    to: Some(300)
                },
                Pause {
                    from: 400,
                    to: None
                }
            ]
        );
        assert!(!now.was_paused_at(199));
        assert!(now.was_paused_at(200) && now.was_paused_at(299));
        assert!(!now.was_paused_at(300));
        assert!(now.was_paused_at(9_999), "still paused");
    }
}
