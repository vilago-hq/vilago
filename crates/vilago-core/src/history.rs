//! **A routed agent's own conversation, which the harness keeps.**
//!
//! `docs/architecture.md` §1 promises that the harness owns the conversation,
//! because a live conversation cannot move between vendors if the vendor holds
//! the transcript. The spawned path has that property by BORROWING it -- the
//! CLI keeps the conversation and we resume it by id. The routed path had
//! nothing, and was sent a window of the room's timeline instead.
//!
//! MEASURED 2026-09-17 on a room of 2,155 entries: a routed agent's entire
//! memory of the conversation was **two messages**, because the window counted
//! raw timeline entries and a tool call writes one each.
//!
//! This is the file that replaces the window. Append-only JSONL, one message
//! per line, per agent per room per session.
//!
//! ## Four decisions, each of which n-way paid for
//!
//! **The canonical form is AS SENT, never what the room saw.** The transport is
//! lossy -- dc-core truncates at 38 lines and appends `[...]`, MEASURED here on
//! a 2,429-character reply cut to 2,208 -- and a model reading a mangled
//! version of its own prior turn forever is a silent failure. What goes in the
//! file is what the harness sent and what the model answered.
//!
//! **Entries are never rewritten.** A line re-serialises byte-identically, so
//! every provider's cached prefix survives a reload. Rewriting live history
//! invalidates that cache from byte zero, which is the most expensive cache
//! event available. New fields are additive and skipped when empty; nothing
//! reorders.
//!
//! **Tool exchanges are part of the conversation.** A work turn's reasoning is
//! mostly its tool calls -- `TOOL_BUDGET` is 50 -- and a history without them
//! is an agent that cannot remember what it already tried. The wire format
//! pairs an assistant entry carrying `tool_calls` with `tool` entries carrying
//! the matching ids, and that pairing is REQUIRED: a message list beginning
//! with an orphaned tool result is a hard 400.
//!
//! **A torn last line is ordinary; a torn middle line is not.** A process
//! killed mid-append leaves a partial final line, and refusing to load then
//! would lose a whole conversation to a routine event. A bad line anywhere
//! else is corruption and is reported.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

/// One message, in the shape the wire wants it.
///
/// **Field order is load-bearing.** `role` and `content` come first and
/// everything after them is optional and skipped when empty, so a line written
/// before a field existed re-serialises to the same bytes it was written with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub role: String,
    pub content: String,
    /// Set on an ASSISTANT entry that asked for tool runs, in request order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// Set on a TOOL entry: which call this is the result of. The wire format
    /// requires it to pair a result with its request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// **Which harness-written entry this is, when it is one** (#540):
    /// [`SUMMARY_KIND`] for a summary of what came before, so the next
    /// compaction finds the previous summary by this field. Skipped when
    /// `None`, so older lines re-serialise unchanged, and never sent: the
    /// request is built field by field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// **Which model wrote this reply** (#543), as `"<provider>/<model>"`:
    /// set on an assistant entry by the adapter that received it. Skipped when
    /// `None`, so older lines re-serialise unchanged, and never sent. It is
    /// what a rule for a conversation that moved between models has to know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// [`Entry::kind`] of a summary of what came before (#540).
pub const SUMMARY_KIND: &str = "summary";

/// An assistant's request to run a tool, as the wire carries it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ToolFunction,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolFunction {
    pub name: String,
    /// **The model's own spelling, never re-serialised by us.** The wire
    /// carries stringified JSON here; parsing and re-emitting it would be an
    /// edit of what the model said and would break byte-stability on reload.
    pub arguments: String,
}

impl Entry {
    pub fn user(text: impl Into<String>) -> Self {
        Self::of("user", text)
    }
    pub fn assistant(text: impl Into<String>) -> Self {
        Self::of("assistant", text)
    }
    pub fn system(text: impl Into<String>) -> Self {
        Self::of("system", text)
    }

    fn of(role: &str, text: impl Into<String>) -> Self {
        Entry {
            role: role.into(),
            content: text.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            kind: None,
            model: None,
        }
    }

    /// **A summary of what came before**, stored as the conversation's first
    /// entry (#301, #540).
    pub fn summary(text: impl Into<String>) -> Self {
        Entry {
            kind: Some(SUMMARY_KIND.into()),
            ..Self::user(text)
        }
    }

    /// Whether this is a summary: marked as one (#540), or written before the
    /// mark existed, which `put_summary_first` did with this header (#301).
    pub fn is_summary(&self, legacy_header: &str) -> bool {
        self.kind.as_deref() == Some(SUMMARY_KIND)
            || (self.role == "user" && self.content.starts_with(legacy_header))
    }

    /// A tool's answer, paired to the call that asked for it.
    pub fn tool_result(call_id: impl Into<String>, text: impl Into<String>) -> Self {
        Entry {
            role: "tool".into(),
            content: text.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.into()),
            kind: None,
            model: None,
        }
    }

    /// Whether this belongs in a stored conversation.
    ///
    /// `system` does not: it is FIXED framing rebuilt every turn from the
    /// agent's definition and the registry, so storing it would freeze a
    /// persona edit out of every later turn and duplicate the one the request
    /// already carries.
    pub fn storable(&self) -> bool {
        matches!(self.role.as_str(), "user" | "assistant" | "tool")
    }
}

/// What a trim removed, for telling the agent.
///
/// **Counted, because a disclosure without a number is not one.** "Some of
/// this conversation was dropped" gives an agent nothing to reason about;
/// "the oldest 14 turns" tells it how much it is missing.
#[derive(Debug, Clone, PartialEq)]
pub struct Dropped {
    pub entries: usize,
    pub chars: usize,
}

impl Dropped {
    pub fn none() -> Self {
        Dropped {
            entries: 0,
            chars: 0,
        }
    }
    pub fn any(&self) -> bool {
        self.entries > 0
    }
}

/// Drop a trailing exchange whose tool results were never written.
///
/// **The wire requires every `tool_calls` id to be answered by a `tool` entry
/// carrying it.** An assistant entry asking for three tools and followed by two
/// results is rejected outright -- and the rejection is a 400 that says nothing
/// about this file, on every turn from then on.
///
/// The state arises from exactly one event: a turn is stored in ONE
/// `write_all`, so a process killed during it truncates that turn's buffer
/// somewhere in the middle. Only the tail can break, which is why this looks
/// nowhere else; a bad line further up is corruption and [`History::open`]
/// refuses it.
///
/// Returns how many entries went. The loop runs to a fixed point because
/// dropping one incomplete exchange can uncover another -- two assistant turns
/// in a row, the first of which never got its results.
fn repair_tail(entries: &mut Vec<Entry>) -> usize {
    let mut gone = 0;
    loop {
        // The trailing run of results, and the ids they answer.
        let first_result = entries
            .iter()
            .rposition(|e| e.role != "tool")
            .map(|i| i + 1)
            .unwrap_or(0);
        let answered: Vec<&str> = entries[first_result..]
            .iter()
            .filter_map(|e| e.tool_call_id.as_deref())
            .collect();
        let trailing = entries.len() - first_result;

        // What asked for them, if anything did.
        let asked = first_result
            .checked_sub(1)
            .and_then(|i| entries.get(i))
            .filter(|e| e.role == "assistant" && !e.tool_calls.is_empty());

        let drop = match asked {
            // Every id answered: the exchange is whole and so is everything
            // before it.
            Some(a)
                if a.tool_calls
                    .iter()
                    .all(|c| answered.contains(&c.id.as_str())) =>
            {
                break
            }
            // Asked and not fully answered: the request goes with its partial
            // results, because half an exchange is worse than none.
            Some(_) => trailing + 1,
            // Results with nothing asking for them. `trim_to` prevents this at
            // the head; here it would mean the request line itself was lost.
            None if trailing > 0 => trailing,
            None => break,
        };
        let cut = entries.len() - drop;
        entries.truncate(cut);
        gone += drop;
        if entries.is_empty() {
            break;
        }
    }
    gone
}

/// How much an entry weighs, for choosing where a trim cuts and for a routed
/// turn's estimate of its size (#540): its bytes as the wire carries them.
pub fn weight(e: &Entry) -> usize {
    e.role.len()
        + e.content.len()
        + e.tool_call_id.as_ref().map(|s| s.len()).unwrap_or(0)
        + e.tool_calls
            .iter()
            .map(|c| c.id.len() + c.kind.len() + c.function.name.len() + c.function.arguments.len())
            .sum::<usize>()
}

/// Every entry in the file, for a caller holding its lock. A line that does
/// not parse is an error, never skipped: the caller is about to rewrite the
/// file, and must not do it from a reading that lost part of it. A missing
/// file is an empty conversation.
fn read_entries(path: &Path) -> Result<Vec<Entry>> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(i, l)| {
            serde_json::from_str::<Entry>(l)
                .with_context(|| format!("{}: line {} is not an entry", path.display(), i + 1))
        })
        .collect()
}

/// **Append `entries` to the conversation's archive** (#540), for a caller
/// holding the conversation's lock. `O_NOFOLLOW`: the directory is the
/// harness's, and a link at the name is refused rather than written through.
fn archive(path: &Path, entries: &[Entry]) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if entries.is_empty() {
        return Ok(());
    }
    let to = History::archive_path(path);
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&to)
        .with_context(|| format!("opening {}", to.display()))?;
    f.write_all(serialise(entries)?.as_bytes())
        .with_context(|| format!("archiving into {}", to.display()))
}

/// Entries as the file holds them: one JSON line each.
fn serialise(entries: &[Entry]) -> Result<String> {
    let mut buf = String::new();
    for e in entries {
        buf.push_str(&serde_json::to_string(e)?);
        buf.push('\n');
    }
    Ok(buf)
}

/// One agent's conversation in one room, on disk.
#[derive(Debug)]
pub struct History {
    path: PathBuf,
    entries: Vec<Entry>,
}

impl History {
    /// Where one lives. Instance scope, beside the agent's memory and its
    /// definition, keyed by room and then by session.
    ///
    /// **This is keyed by `Phase::history_name`, NOT by
    /// `Phase::session_suffix`**, and the two stopped agreeing in #239. A work
    /// turn now keeps its own CLI session, because two turns sharing one
    /// forked the transcript and lost a turn; the harness-kept conversation
    /// this function names is still `main` for both answering and working,
    /// because it appends rather than forking and has no such bug. So a routed
    /// agent's work turn still reads the answer turn's history and a spawned
    /// one does not.
    pub fn path_for(instance_dir: &Path, conv: &crate::ids::ConvId, session: &str) -> PathBuf {
        instance_dir
            .join("rooms")
            .join(conv.slug())
            .join(format!("{session}.jsonl"))
    }

    /// Read one, or start an empty one. **Repairs the file when it has to,
    /// rather than leaving that to the caller.**
    ///
    /// A missing file is an agent that has not spoken in this room yet, which
    /// is ordinary. A bad line in the MIDDLE is corruption and is an error,
    /// because silently dropping one would leave an assistant's tool request
    /// without its results and the next request would be rejected.
    ///
    /// Two things are repaired, and both come from the same event -- a process
    /// killed during the one `write_all` that stores a turn:
    ///
    /// **A torn last line is dropped**, because refusing to load would lose a
    /// whole conversation to a routine event.
    ///
    /// **A trailing exchange missing its results is dropped too**, by
    /// [`repair_tail`]. Truncating a turn's buffer can leave an assistant entry
    /// asking for tools whose `tool` entries never got written, and that is
    /// rejected outright by every provider -- a 400 nothing here would explain,
    /// on every turn from then on.
    ///
    /// **And the file is written back**, which is why this is not the caller's
    /// job. The torn bytes have no newline after them, so the next append
    /// MERGES with them: that turn is swallowed whole, and the turn after it
    /// makes the merged line a middle line and this function starts returning
    /// the hard error for ever. MEASURED 2026-09-17 by truncating 12 bytes off
    /// a three-entry file: unpaired after one reopen, a turn lost after two,
    /// unloadable after three.
    ///
    /// Returns what it repaired, in words, for the caller to report -- `None`
    /// when the file was whole, which is every ordinary load.
    pub fn open(path: PathBuf) -> Result<(Self, Option<String>)> {
        let empty = |path: PathBuf| -> Result<(History, Option<String>)> {
            Ok((
                History {
                    path,
                    entries: Vec::new(),
                },
                None,
            ))
        };
        // **The lock before anything is looked at, even for a file that may
        // not exist yet.** Checking first left a window: a conversation's
        // first append could create the file between the check and the lock,
        // and this turn would read an empty conversation (`deploy`, reviewing
        // #319). The lock file sits beside the conversation, so its directory
        // is made here; every caller appends to it next anyway.
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
        }
        // **Read under the file's lock** (#301), and held through the repair.
        // An append is one `write_all` under this lock. Read without it, the
        // half line of an append still being written is indistinguishable
        // from a line torn by a kill, and the repair would then replace the
        // file with a copy that lacks the finished append -- found by `deploy`
        // reviewing #319.
        let lock = crate::atomic::Locked::take(&path)?;
        let Ok(text) = std::fs::read_to_string(&path) else {
            return empty(path);
        };
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let mut entries = Vec::with_capacity(lines.len());
        let mut torn = false;
        for (i, line) in lines.iter().enumerate() {
            match serde_json::from_str::<Entry>(line) {
                Ok(e) => entries.push(e),
                Err(_) if i + 1 == lines.len() => torn = true,
                Err(e) => {
                    return Err(anyhow::anyhow!(
                        "{}: line {} is not a conversation entry ({e}). Dropping it would \
                         leave a tool request without its results, so this is refused rather \
                         than repaired.",
                        path.display(),
                        i + 1
                    ))
                }
            }
        }
        let unpaired = repair_tail(&mut entries);
        let h = History { path, entries };
        if !torn && unpaired == 0 {
            return Ok((h, None));
        }
        // The bytes must not survive the read. See the doc above for what the
        // next two appends do if they do. Under the lock the read was made
        // under, so what is written is what was read.
        lock.replace(serialise(&h.entries)?.as_bytes(), None)
            .with_context(|| format!("repairing {}", h.path.display()))?;
        let mut why = String::new();
        if torn {
            why.push_str("its last line was torn by a kill mid-append and was dropped");
        }
        if unpaired > 0 {
            if torn {
                why.push_str(", and ");
            }
            why.push_str(&format!(
                "{unpaired} trailing entr(y/ies) asked for tools whose results were never \
                 written, which every provider rejects, so they went too"
            ));
        }
        why.push_str("; the file has been rewritten to match");
        Ok((h, Some(why)))
    }

    /// A conversation held in memory only, for a caller trimming a copy.
    ///
    /// Its path is empty, so `rewrite` on one of these would write to nowhere.
    /// The caller that trims hands the result back to the real one with
    /// [`set`](Self::set) rather than writing through this.
    pub fn in_memory(entries: Vec<Entry>) -> Self {
        History {
            path: PathBuf::new(),
            entries,
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Add to the conversation, on disk and in memory.
    ///
    /// **Appended, never rewritten.** Entries that are not `storable` are
    /// dropped here rather than at every call site, so no caller can put a
    /// system prompt in a conversation by forgetting.
    pub fn append(&mut self, new: impl IntoIterator<Item = Entry>) -> Result<()> {
        let keep: Vec<Entry> = new.into_iter().filter(Entry::storable).collect();
        if keep.is_empty() {
            return Ok(());
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
        }
        // **The lock before the open** (#301). A trim rewrites this file by
        // rename under the same lock; an appender that opened the file first
        // and then waited would write into the inode the rename just replaced,
        // and the turn would be lost with nothing reporting it. Answer and work
        // turns share this file and run at once.
        let _lock = crate::atomic::Locked::take(&self.path)?;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .with_context(|| format!("opening {}", self.path.display()))?;
        let mut buf = String::new();
        for e in &keep {
            buf.push_str(&serde_json::to_string(e)?);
            buf.push('\n');
        }
        // One write, so a crash tears at most the last line rather than
        // interleaving with another writer's.
        f.write_all(buf.as_bytes())
            .with_context(|| format!("appending to {}", self.path.display()))?;
        self.entries.extend(keep);
        Ok(())
    }

    /// Drop the oldest entries until what remains fits, and say what went.
    ///
    /// **Never splits a tool exchange.** The wire pairs an assistant entry
    /// carrying `tool_calls` with `tool` entries carrying the matching ids, and
    /// a message list that BEGINS with a tool result whose request was dropped
    /// is a hard 400 -- or worse, a result silently attributed to the wrong
    /// request. Every split point here is chosen by weight alone, so any
    /// conversation long enough to cross the wall mid-tool-turn would produce
    /// one. n-way hit this and named the fix `pastOrphanedToolResults`.
    ///
    /// The split moves FORWARD, never backward: forward only ever drops more,
    /// so a budget that was satisfied stays satisfied. Backward could put the
    /// caller over the target it just computed.
    ///
    /// **This is a DROP, not a compaction.** What went is gone from the
    /// conversation -- and, unlike n-way's, not gone from the system: the room
    /// keeps every message and `search_room` reaches it. That is what makes
    /// dropping an acceptable primary strategy here rather than a last resort.
    pub fn trim_to(&mut self, max_chars: usize) -> Dropped {
        let weigh = weight;
        let total: usize = self.entries.iter().map(weigh).sum();
        if total <= max_chars {
            return Dropped::none();
        }
        let mut i = 0usize;
        let mut left = total;
        while i < self.entries.len() && left > max_chars {
            left -= weigh(&self.entries[i]);
            i += 1;
        }
        // Past any tool result whose request is now in the dropped prefix.
        while i < self.entries.len() && self.entries[i].role == "tool" {
            left -= weigh(&self.entries[i]);
            i += 1;
        }
        let gone = self.entries.drain(..i).count();
        Dropped {
            entries: gone,
            chars: total - left,
        }
    }

    /// Write the conversation as it now stands.
    ///
    /// **The one operation that is not an append, and it is only for a trim.**
    /// Dropping a prefix invalidates the provider's cached prefix by
    /// definition -- that is what dropping a prefix IS -- so there is nothing
    /// to preserve here that trimming has not already spent. Everything else
    /// appends, because rewriting a file nobody trimmed would throw away a
    /// cache for no reason.
    pub fn rewrite(&self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Under the same lock as `append`, and by rename (#301).
        let lock = crate::atomic::Locked::take(&self.path)?;
        lock.replace(serialise(&self.entries)?.as_bytes(), None)
            .with_context(|| format!("rewriting {}", self.path.display()))
    }

    /// Where this conversation is kept.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// **Drop the oldest half of what the file holds now**, under its lock,
    /// and return what went (#301).
    ///
    /// Re-read under the lock rather than written from memory: another turn
    /// may have appended since this one opened the file -- answer and work
    /// share it -- and writing an in-memory copy would erase that. Never splits
    /// a tool call from its result ([`History::trim_to`]). `self` becomes what
    /// was kept.
    ///
    /// This is the only write the blocking turn makes, and it is made before
    /// the retry: a `spawn_blocking` task is not cancelled by the answer
    /// phase's timeout, so a write it made late would land after the next
    /// turn's appends.
    pub fn drop_oldest_half(&mut self) -> Result<Vec<Entry>> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let lock = crate::atomic::Locked::take(&self.path)?;
        let now = read_entries(&self.path)?;
        let total: usize = now.iter().map(weight).sum();
        let mut h = History::in_memory(now.clone());
        let gone = h.trim_to(total / 2).entries;
        // Kept, not deleted (#540, Yuki 2026-09-29): what goes is appended to
        // the archive first, so a failed rewrite loses nothing.
        archive(&self.path, &now[..gone])?;
        lock.replace(serialise(h.entries())?.as_bytes(), None)
            .with_context(|| format!("trimming {}", self.path.display()))?;
        self.entries = h.entries;
        Ok(now[..gone].to_vec())
    }

    /// **Put a summary at the head of the conversation, only if it still
    /// starts where a trim left it** (#301). `Ok(false)` when it does not --
    /// another trim came first -- and the file is then untouched. Everything
    /// after the head is kept, including what was appended while the summary
    /// was being written.
    pub fn put_summary_first(
        path: &Path,
        expected_first: Option<&Entry>,
        summary: Entry,
    ) -> Result<bool> {
        let lock = crate::atomic::Locked::take(path)?;
        let now = read_entries(path)?;
        if now.first() != expected_first {
            return Ok(false);
        }
        let mut all = Vec::with_capacity(now.len() + 1);
        all.push(summary);
        all.extend(now);
        lock.replace(serialise(&all)?.as_bytes(), None)
            .with_context(|| format!("summarising into {}", path.display()))?;
        Ok(true)
    }

    /// **Where what a trim or a compaction cut is kept** (#540): beside the
    /// conversation, `<name>.archive.jsonl`, appended and never read by a
    /// turn. It goes when the conversation's directory goes.
    pub fn archive_path(path: &Path) -> PathBuf {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        path.with_file_name(format!("{stem}.archive.jsonl"))
    }

    /// **Where a compaction cuts** (#540): the index of the first entry kept,
    /// keeping the newest entries that weigh no more than `keep` together
    /// (at least one), with the cut moved forward past any tool result so a
    /// call is never separated from its result ([`History::trim_to`]'s rule).
    /// `None` when there is nothing to summarise -- no head, only a previous
    /// summary, or no tail.
    pub fn cut_for(entries: &[Entry], keep: usize, legacy_header: &str) -> Option<usize> {
        let mut cut = entries.len();
        let mut kept = 0usize;
        while cut > 0 {
            let w = weight(&entries[cut - 1]);
            if kept + w > keep && cut < entries.len() {
                break;
            }
            kept += w;
            cut -= 1;
        }
        while cut < entries.len() && entries[cut].role == "tool" {
            cut += 1;
        }
        let only_a_summary = cut == 1 && entries[0].is_summary(legacy_header);
        (cut > 0 && cut < entries.len() && !only_a_summary).then_some(cut)
    }

    /// **Replace the head of the conversation with its summary, only if the
    /// file still starts with that head** (#540). Under the file's lock: the
    /// head is appended to the archive, then the file is rewritten as the
    /// summary followed by everything after the head -- including what was
    /// appended while the summary was being written. `Ok(false)`, and the file
    /// untouched, when it no longer starts with `head`: another trim or
    /// compaction came first.
    pub fn replace_head(path: &Path, head: &[Entry], summary: Entry) -> Result<bool> {
        let lock = crate::atomic::Locked::take(path)?;
        let now = read_entries(path)?;
        if now.len() <= head.len() || now[..head.len()] != *head {
            return Ok(false);
        }
        archive(path, head)?;
        let mut all = Vec::with_capacity(now.len() - head.len() + 1);
        all.push(summary);
        all.extend_from_slice(&now[head.len()..]);
        lock.replace(serialise(&all)?.as_bytes(), None)
            .with_context(|| format!("compacting {}", path.display()))?;
        Ok(true)
    }

    /// Replace the conversation in memory, for a caller that trimmed a copy.
    pub fn set(&mut self, entries: Vec<Entry>) {
        self.entries = entries;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        crate::test_support::scratch("vilagohist").join("h.jsonl")
    }

    fn with_a_tool_turn() -> Vec<Entry> {
        vec![
            Entry::user("run the tests"),
            Entry {
                role: "assistant".into(),
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "call_1".into(),
                    kind: "function".into(),
                    function: ToolFunction {
                        name: "run".into(),
                        arguments: "{\"command\":\"cargo test\"}".into(),
                    },
                }],
                tool_call_id: None,
                kind: None,
                model: None,
            },
            Entry::tool_result("call_1", "[exit status 0]"),
            Entry::assistant("They pass."),
        ]
    }

    /// **The property the cached prefix depends on.** A line re-serialises to
    /// the bytes it was written with, so a reload does not invalidate every
    /// provider's cache from byte zero.
    #[test]
    fn a_line_reserialises_byte_identically() {
        let p = tmp();
        let mut h = History::open(p.clone()).unwrap().0;
        h.append(with_a_tool_turn()).unwrap();

        let on_disk = std::fs::read_to_string(&p).unwrap();
        let (reloaded, repaired) = History::open(p).unwrap();
        assert!(
            repaired.is_none(),
            "a whole file is not repaired: {repaired:?}"
        );
        let again: String = reloaded
            .entries()
            .iter()
            .map(|e| format!("{}\n", serde_json::to_string(e).unwrap()))
            .collect();
        assert_eq!(on_disk, again, "a reload changed the bytes");
    }

    /// A tool-free line carries no empty `tool_calls` or null `tool_call_id`,
    /// so adding those fields did not rewrite what came before them.
    #[test]
    fn a_plain_entry_carries_no_tool_fields_at_all() {
        let line = serde_json::to_string(&Entry::user("hello")).unwrap();
        assert_eq!(line, r#"{"role":"user","content":"hello"}"#);
    }

    /// The model's own spelling of its arguments survives a round trip. Parsing
    /// and re-emitting would be an edit of what the model said.
    #[test]
    fn tool_arguments_are_carried_verbatim() {
        let p = tmp();
        let odd = "{\"a\": 1,   \"b\":\"  spaced \"}";
        let mut h = History::open(p.clone()).unwrap().0;
        h.append(vec![
            Entry {
                role: "assistant".into(),
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "c".into(),
                    kind: "function".into(),
                    function: ToolFunction {
                        name: "t".into(),
                        arguments: odd.into(),
                    },
                }],
                tool_call_id: None,
                kind: None,
                model: None,
            },
            // Its result, because a request without one is a conversation the
            // provider rejects and `repair_tail` now drops. The subject here is
            // the arguments, not the pairing.
            Entry::tool_result("c", "done"),
        ])
        .unwrap();
        let (back, _) = History::open(p).unwrap();
        assert_eq!(back.entries()[0].tool_calls[0].function.arguments, odd);
    }

    /// **A kill mid-append is routine.** Refusing to load would lose a whole
    /// conversation to it.
    #[test]
    fn a_torn_last_line_is_dropped_and_reported() {
        let p = tmp();
        let mut h = History::open(p.clone()).unwrap().0;
        h.append(vec![Entry::user("kept"), Entry::assistant("also kept")])
            .unwrap();
        let mut raw = std::fs::read_to_string(&p).unwrap();
        raw.push_str("{\"role\":\"user\",\"cont");
        std::fs::write(&p, raw).unwrap();

        let (back, repaired) = History::open(p.clone()).unwrap();
        let why = repaired.expect("the caller must be told");
        assert!(why.contains("torn"), "{why}");
        assert_eq!(back.entries().len(), 2, "everything whole survives");
        // **And the torn bytes are gone from the FILE.** Left there, the next
        // append merges with them and that turn is swallowed; the one after it
        // makes the merged line a middle line and the conversation stops
        // loading at all. MEASURED before this was fixed.
        let (again, repaired) = History::open(p.clone()).unwrap();
        assert!(repaired.is_none(), "already repaired: {repaired:?}");
        assert_eq!(again.entries().len(), 2);
    }

    /// **The defect this was found for, end to end.** A turn is stored in one
    /// `write_all`, so a kill during it truncates that turn's buffer somewhere
    /// in the middle.
    ///
    /// MEASURED 2026-09-17, before the repair, by cutting 12 bytes off a file
    /// holding user / assistant-with-tool_calls / tool_result:
    ///
    /// 1. the conversation loaded ending on an unpaired `tool_calls` request,
    ///    which every provider rejects with a 400 the backstop does not
    ///    recognise, so the turn failed;
    /// 2. the next append merged with the torn bytes and that turn was
    ///    swallowed with no error at all;
    /// 3. the append after that made the merged line a MIDDLE line, and
    ///    `open` returned the hard error from then on -- every turn by that
    ///    agent in that room, for ever, with no repair path.
    ///
    /// `vilago` is a systemd service restarted on every deploy. This asserts
    /// all three are gone.
    #[test]
    fn a_kill_mid_append_does_not_retire_the_agent_from_the_room() {
        let p = tmp();
        let mut h = History::open(p.clone()).unwrap().0;
        h.append(with_a_tool_turn()).unwrap();
        assert!(h.entries().len() >= 3, "the fixture must have an exchange");

        // Die inside the last line.
        let text = std::fs::read_to_string(&p).unwrap();
        std::fs::write(&p, &text[..text.len() - 12]).unwrap();

        let (back, repaired) = History::open(p.clone()).unwrap();
        assert!(repaired.is_some(), "the caller must be told");
        // (1) Nothing is left asking for a tool that never answered.
        assert!(
            back.entries()
                .last()
                .map(|e| e.tool_calls.is_empty())
                .unwrap_or(true),
            "left an unpaired request: {:?}",
            back.entries()
        );

        // (2) The next turn is stored, not swallowed.
        let mut h2 = History::open(p.clone()).unwrap().0;
        h2.append(vec![Entry::user("yuki: again")]).unwrap();
        let (after, _) = History::open(p.clone()).unwrap();
        assert!(
            after.entries().iter().any(|e| e.content == "yuki: again"),
            "the appended turn was swallowed: {:?}",
            after.entries()
        );

        // (3) And it still loads, a turn later.
        let mut h3 = History::open(p.clone()).unwrap().0;
        h3.append(vec![Entry::user("yuki: a third time")]).unwrap();
        let (end, _) = History::open(p).expect("the conversation must still load");
        assert!(end
            .entries()
            .iter()
            .any(|e| e.content == "yuki: a third time"));
    }

    /// The pairing rule the repair enforces, at each shape it can meet.
    #[test]
    fn a_trailing_request_goes_only_when_its_results_are_missing() {
        let asked = |ids: &[&str]| Entry {
            role: "assistant".into(),
            content: "on it".into(),
            tool_calls: ids
                .iter()
                .map(|i| ToolCall {
                    id: (*i).into(),
                    kind: "function".into(),
                    function: ToolFunction {
                        name: "run".into(),
                        arguments: "{}".into(),
                    },
                })
                .collect(),
            tool_call_id: None,
            kind: None,
            model: None,
        };

        // Whole: nothing goes.
        let mut e = vec![
            Entry::user("go"),
            asked(&["a", "b"]),
            Entry::tool_result("a", "1"),
            Entry::tool_result("b", "2"),
        ];
        assert_eq!(repair_tail(&mut e), 0);
        assert_eq!(e.len(), 4);

        // One result short: the request goes WITH its partial results, because
        // half an exchange is rejected exactly like none of it.
        let mut e = vec![
            Entry::user("go"),
            asked(&["a", "b"]),
            Entry::tool_result("a", "1"),
        ];
        assert_eq!(repair_tail(&mut e), 2);
        assert_eq!(e, vec![Entry::user("go")]);

        // No results at all -- the measured case.
        let mut e = vec![Entry::user("go"), asked(&["a"])];
        assert_eq!(repair_tail(&mut e), 1);
        assert_eq!(e, vec![Entry::user("go")]);

        // Results with nothing asking for them. `trim_to` prevents this at the
        // head; here it would mean the request line itself was lost.
        let mut e = vec![Entry::user("go"), Entry::tool_result("a", "1")];
        assert_eq!(repair_tail(&mut e), 1);
        assert_eq!(e, vec![Entry::user("go")]);

        // To a FIXED POINT: dropping one incomplete exchange uncovers another.
        let mut e = vec![Entry::user("go"), asked(&["a"]), asked(&["b"])];
        assert_eq!(repair_tail(&mut e), 2);
        assert_eq!(e, vec![Entry::user("go")]);

        // And an ordinary conversation is never touched.
        let mut e = vec![Entry::user("hi"), Entry::assistant("hello")];
        let before = e.clone();
        assert_eq!(repair_tail(&mut e), 0);
        assert_eq!(e, before);

        // Nor an empty one.
        let mut e: Vec<Entry> = Vec::new();
        assert_eq!(repair_tail(&mut e), 0);
    }

    /// **And a torn MIDDLE line is not.** Dropping one would leave an
    /// assistant's tool request without its results, and the next request would
    /// be rejected by the provider — a corruption that presents as a wire
    /// error somewhere else entirely.
    #[test]
    fn a_bad_line_in_the_middle_is_refused_rather_than_repaired() {
        let p = tmp();
        let mut h = History::open(p.clone()).unwrap().0;
        h.append(with_a_tool_turn()).unwrap();
        let lines: Vec<String> = std::fs::read_to_string(&p)
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        let broken = format!("{}\nnot json at all\n{}\n", lines[0], lines[1]);
        std::fs::write(&p, broken).unwrap();

        let e = History::open(p).unwrap_err();
        let m = format!("{e:#}");
        assert!(m.contains("line 2"), "it must say which: {m}");
        assert!(m.contains("without its results"), "and why it matters: {m}");
    }

    /// **The framing is never stored**, so a persona edit reaches the next
    /// turn rather than being frozen out of it. The sending half of this used
    /// to be asserted through `History::to_send`, which nothing outside these
    /// tests ever called -- `vilago_openai::from_conversation` builds the
    /// message list and writes the system message itself. The STORING half is
    /// live and is what `Entry::storable` is for, so it is kept and the dead
    /// half is gone (#20).
    #[test]
    fn a_system_entry_is_never_written_to_disk() {
        let p = tmp();
        let mut h = History::open(p.clone()).unwrap().0;
        h.append(vec![Entry::system("OLD FRAMING"), Entry::user("hi")])
            .unwrap();
        assert_eq!(h.entries().len(), 1, "the system entry was stored");
        assert_eq!(h.entries()[0].role, "user");
        // And nothing on disk mentions it.
        assert!(!std::fs::read_to_string(&p).unwrap().contains("OLD FRAMING"));
    }

    #[test]
    fn a_room_an_agent_has_not_spoken_in_is_empty_rather_than_an_error() {
        let (h, repaired) = History::open(tmp()).unwrap();
        assert!(h.is_empty() && repaired.is_none());
        assert!(h.entries().is_empty(), "and nothing to send");
    }

    /// Two sessions in one room, and two rooms, are four conversations. The
    /// session names come from the phase ruling: triage keeps its own,
    /// answering and working share one.
    #[test]
    fn a_path_separates_the_room_and_the_session() {
        let d = Path::new("/h/yuki/j1");
        let a = History::path_for(d, &crate::ids::ConvId("room1".into()), "triage");
        let b = History::path_for(d, &crate::ids::ConvId("room1".into()), "main");
        let c = History::path_for(d, &crate::ids::ConvId("room2".into()), "main");
        assert_ne!(a, b);
        assert_ne!(b, c);
        assert!(b.ends_with("rooms/room1/main.jsonl"), "{b:?}");
    }
}

/// **The wall: what fits, what goes, and what the agent is told.**
#[cfg(test)]
mod the_wall {
    use super::*;

    fn tool_turn() -> Vec<Entry> {
        vec![
            Entry::user("do the thing"),
            Entry {
                role: "assistant".into(),
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "c1".into(),
                    kind: "function".into(),
                    function: ToolFunction {
                        name: "run".into(),
                        arguments: "{}".into(),
                    },
                }],
                tool_call_id: None,
                kind: None,
                model: None,
            },
            Entry::tool_result("c1", "output"),
            Entry::assistant("done"),
        ]
    }

    fn loaded(entries: Vec<Entry>) -> History {
        let mut h = History::open(crate::test_support::scratch("vilagowall").join("h.jsonl"))
            .unwrap()
            .0;
        h.append(entries).unwrap();
        h
    }

    #[test]
    fn a_conversation_that_fits_is_left_alone() {
        let mut h = loaded(vec![Entry::user("short")]);
        assert_eq!(h.trim_to(10_000), Dropped::none());
        assert_eq!(h.entries().len(), 1);
    }

    /// **The trap every split point by weight alone falls into.** A message
    /// list that BEGINS with a tool result whose request was dropped is a hard
    /// 400, or a result attributed to the wrong request. It matters more here
    /// than where it was first found: `TOOL_BUDGET` is 50, so a work turn
    /// routinely carries sixteen exchanges and a split landing inside one is
    /// not an edge case.
    #[test]
    fn a_trim_never_leaves_a_tool_result_without_its_request() {
        let mut h = loaded(tool_turn());
        // A budget that lands the naive split squarely on the tool result.
        for budget in 1..200 {
            let mut copy = loaded(tool_turn());
            copy.trim_to(budget);
            if let Some(first) = copy.entries().first() {
                assert_ne!(
                    first.role, "tool",
                    "budget {budget} left an orphaned tool result"
                );
            }
        }
        h.trim_to(1);
        assert!(h.entries().first().map(|e| e.role.as_str()) != Some("tool"));
    }

    /// Dropping more than asked for is safe; dropping less is not. The forward
    /// move past an orphan can only remove, so a satisfied budget stays
    /// satisfied.
    #[test]
    fn the_result_is_within_the_budget_it_was_given() {
        let mut h = loaded(tool_turn());
        h.trim_to(30);
        let left: usize = h
            .entries()
            .iter()
            .map(|e| e.role.len() + e.content.len())
            .sum();
        assert!(left <= 30 + 40, "left {left} against a budget of 30");
    }

    /// A disclosure without a number gives an agent nothing to reason about.
    #[test]
    fn a_trim_says_how_much_it_took() {
        let mut h = loaded(tool_turn());
        let d = h.trim_to(20);
        assert!(d.any());
        assert!(d.entries >= 1, "{d:?}");
        assert!(d.chars > 0, "{d:?}");
    }
}

/// **One lock for every write, and a trim that re-reads the file** (#301).
#[cfg(test)]
mod under_the_lock {
    use super::*;

    fn tmp() -> PathBuf {
        crate::test_support::scratch("vilagohist").join("main.jsonl")
    }

    fn texts(v: &[Entry]) -> Vec<String> {
        v.iter().map(|e| e.content.clone()).collect()
    }

    fn on_disk(p: &Path) -> Vec<String> {
        texts(&read_entries(p).unwrap())
    }

    /// **Wait until another thread is at the lock this test holds** (#683):
    /// `Locked::take` opens the lock's sidecar file and then blocks, so a
    /// second descriptor on the sidecar in `/proc/self/fd` means the other
    /// thread has got that far. A fixed sleep here passed whether or not it
    /// had, which on a slow machine is the case the test exists for.
    fn wait_until_waiting_on_the_lock(p: &Path) {
        let sidecar = crate::atomic::lock_path_for(p).canonicalize().unwrap();
        let open = || {
            std::fs::read_dir("/proc/self/fd")
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| std::fs::read_link(e.path()).is_ok_and(|l| l == sidecar))
                .count()
        };
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while open() < 2 {
            assert!(
                std::time::Instant::now() < until,
                "nothing came to wait on the lock"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn filled(p: &Path, n: usize) -> History {
        let (mut h, _) = History::open(p.to_path_buf()).unwrap();
        for i in 0..n {
            h.append([Entry::user(format!("m{i} {}", "x".repeat(40)))])
                .unwrap();
        }
        h
    }

    #[test]
    fn a_trim_writes_what_it_keeps_and_returns_what_went() {
        let p = tmp();
        let mut h = filled(&p, 6);
        let gone = h.drop_oldest_half().unwrap();
        assert_eq!(gone.len(), 3, "{:?}", texts(&gone));
        assert!(gone[0].content.starts_with("m0 "));
        let kept = on_disk(&p);
        assert_eq!(kept.len(), 3);
        assert!(kept[0].starts_with("m3 "), "{kept:?}");
        assert_eq!(texts(h.entries()), kept, "memory matches the file");
    }

    /// **The file, not this turn's copy.** Another turn appended after this one
    /// opened the file; the trim must not erase it.
    #[test]
    fn a_trim_keeps_what_another_turn_appended_since() {
        let p = tmp();
        let mut mine = filled(&p, 6);
        let (mut theirs, _) = History::open(p.clone()).unwrap();
        theirs.append([Entry::user("from the work turn")]).unwrap();
        mine.drop_oldest_half().unwrap();
        assert!(
            on_disk(&p).iter().any(|t| t == "from the work turn"),
            "{:?}",
            on_disk(&p)
        );
    }

    #[test]
    fn a_trim_never_starts_the_file_with_a_tool_result() {
        let p = tmp();
        let (mut h, _) = History::open(p.clone()).unwrap();
        h.append([Entry::user("a".repeat(100))]).unwrap();
        let mut asking = Entry::assistant("");
        asking.tool_calls = vec![ToolCall {
            id: "c1".into(),
            kind: "function".into(),
            function: ToolFunction {
                name: "run".into(),
                arguments: "{}".into(),
            },
        }];
        h.append([asking, Entry::tool_result("c1", "b".repeat(100))])
            .unwrap();
        h.append([Entry::user("c".repeat(10))]).unwrap();
        h.drop_oldest_half().unwrap();
        let first = read_entries(&p).unwrap().remove(0);
        assert_ne!(first.role, "tool", "a result without its request is a 400");
    }

    /// An append waits for the lock rather than writing through a file a
    /// rewrite is about to replace.
    ///
    /// **Opened before the lock is taken** (#683). The thread used to open
    /// the file itself, and `History::open` takes the same lock, so it waited
    /// there and never reached the append's: an append that skipped the lock
    /// passed.
    #[test]
    fn an_append_waits_for_the_lock() {
        let p = tmp();
        let (mut h, _) = History::open(p.clone()).unwrap();
        let held = crate::atomic::Locked::take(&p).unwrap();
        let t = std::thread::spawn(move || {
            h.append([Entry::user("waited")]).unwrap();
        });
        wait_until_waiting_on_the_lock(&p);
        assert!(on_disk(&p).is_empty(), "it wrote while the lock was held");
        drop(held);
        t.join().unwrap();
        assert_eq!(on_disk(&p), vec!["waited"]);
    }

    /// **An append still being written is not a torn line** (`deploy`, on
    /// #319). Another turn holds the lock and has written half its line when
    /// this turn opens the file. Read without the lock, the half line looked
    /// torn, the repair waited for the lock, and then replaced the file with a
    /// copy that lacked the finished append.
    #[test]
    fn opening_during_an_append_does_not_repair_it_away() {
        use std::io::Write as _;
        let p = tmp();
        drop(filled(&p, 2));
        let line = serde_json::to_string(&Entry::user("mid-append")).unwrap();
        let (head, rest) = line.split_at(line.len() / 2);

        let held = crate::atomic::Locked::take(&p).unwrap();
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(head.as_bytes()).unwrap();
        f.flush().unwrap();

        let q = p.clone();
        let opener = std::thread::spawn(move || History::open(q).unwrap());
        wait_until_waiting_on_the_lock(&p);
        f.write_all(format!("{rest}\n").as_bytes()).unwrap();
        f.flush().unwrap();
        drop(held);

        let (h, repaired) = opener.join().unwrap();
        assert_eq!(repaired, None, "nothing was torn");
        assert_eq!(on_disk(&p).last().map(String::as_str), Some("mid-append"));
        assert_eq!(texts(h.entries()), on_disk(&p));
    }

    /// **A conversation's first append is not missed** (`deploy`, on #319).
    /// Another turn holds the lock and is creating the file when this turn
    /// opens it; checking for the file before taking the lock read that as
    /// an empty conversation.
    #[test]
    fn opening_during_the_first_append_waits_for_it() {
        use std::io::Write as _;
        let p = tmp();
        let held = crate::atomic::Locked::take(&p).unwrap();

        let q = p.clone();
        let opener = std::thread::spawn(move || History::open(q).unwrap());
        wait_until_waiting_on_the_lock(&p);
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .unwrap();
        let line = serde_json::to_string(&Entry::user("the first")).unwrap();
        f.write_all(format!("{line}\n").as_bytes()).unwrap();
        drop(held);

        let (h, _) = opener.join().unwrap();
        assert_eq!(texts(h.entries()), vec!["the first"]);
    }

    #[test]
    fn a_summary_goes_first_only_if_the_file_still_starts_where_the_trim_left_it() {
        let p = tmp();
        let mut h = filled(&p, 6);
        h.drop_oldest_half().unwrap();
        let first = h.entries().first().cloned();
        // Appended while the summary was being written: kept.
        h.append([Entry::user("meanwhile")]).unwrap();
        let wrote =
            History::put_summary_first(&p, first.as_ref(), Entry::user("[summary]")).unwrap();
        assert!(wrote);
        let now = on_disk(&p);
        assert_eq!(now[0], "[summary]");
        assert_eq!(now.last().map(String::as_str), Some("meanwhile"));

        // Another trim came first: the head moved, and nothing is written.
        let stale = Entry::user("not the head any more");
        let before = on_disk(&p);
        let wrote =
            History::put_summary_first(&p, Some(&stale), Entry::user("[late summary]")).unwrap();
        assert!(!wrote);
        assert_eq!(on_disk(&p), before);
    }

    /// **A trim keeps what it drops** (#540, Yuki 2026-09-29): the dropped
    /// entries are appended to the archive, in order, before the file is
    /// rewritten.
    #[test]
    fn a_trim_archives_what_it_drops() {
        let p = tmp();
        let mut h = filled(&p, 6);
        let gone = h.drop_oldest_half().unwrap();
        let archived = read_entries(&History::archive_path(&p)).unwrap();
        assert_eq!(archived, gone);
        assert!(History::archive_path(&p).ends_with("main.archive.jsonl"));
    }

    /// **A compaction's cut keeps the newest entries within its weight, and
    /// never separates a call from its result** (#540).
    #[test]
    fn a_compactions_cut_keeps_the_newest_and_never_lands_on_a_tool_result() {
        let e = |t: &str| Entry::user(t.repeat(10));
        let entries = vec![e("a"), e("b"), e("c"), e("d")];
        let one = weight(&entries[0]);
        assert_eq!(History::cut_for(&entries, one * 2, "[h]"), Some(2));
        assert_eq!(
            History::cut_for(&entries, 1, "[h]"),
            Some(3),
            "at least one is kept, however little the room"
        );
        assert_eq!(
            History::cut_for(&entries, one * 10, "[h]"),
            None,
            "all of it fits"
        );

        let call = Entry {
            role: "assistant".into(),
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                kind: "function".into(),
                function: ToolFunction {
                    name: "run".into(),
                    arguments: "{}".into(),
                },
            }],
            tool_call_id: None,
            kind: None,
            model: None,
        };
        let with_a_call = vec![
            e("a"),
            call,
            Entry::tool_result("c1", "x".repeat(10)),
            e("d"),
        ];
        let keep = weight(&with_a_call[2]) + weight(&with_a_call[3]);
        assert_eq!(
            History::cut_for(&with_a_call, keep, "[h]"),
            Some(3),
            "the cut moved past the result rather than keep it without its call"
        );

        let summarised = vec![Entry::summary("[h] before"), e("b")];
        assert_eq!(
            History::cut_for(&summarised, 1, "[h]"),
            None,
            "only the previous summary would go"
        );
        let legacy = vec![Entry::user("[h] before"), e("b")];
        assert_eq!(
            History::cut_for(&legacy, 1, "[h]"),
            None,
            "a summary written before the mark is one too"
        );
    }

    /// **The head is replaced by its summary only if the file still starts
    /// with it** (#540): archived first, and what was appended meanwhile
    /// kept.
    #[test]
    fn a_head_is_replaced_by_its_summary_only_if_the_file_still_starts_with_it() {
        let p = tmp();
        let mut h = filled(&p, 5);
        let head = h.entries()[..3].to_vec();
        h.append([Entry::user("meanwhile")]).unwrap();
        assert!(History::replace_head(&p, &head, Entry::summary("[summary]")).unwrap());
        let now = read_entries(&p).unwrap();
        assert_eq!(now[0].kind.as_deref(), Some(SUMMARY_KIND));
        assert_eq!(texts(&now[1..]).len(), 3, "two kept and the one appended");
        assert_eq!(now.last().unwrap().content, "meanwhile");
        assert_eq!(read_entries(&History::archive_path(&p)).unwrap(), head);

        let before = std::fs::read(&p).unwrap();
        assert!(
            !History::replace_head(&p, &head, Entry::summary("[late]")).unwrap(),
            "the head is no longer there"
        );
        assert_eq!(std::fs::read(&p).unwrap(), before, "untouched");
    }

    /// **A summary's mark survives a reload, and a line written before the
    /// field existed re-serialises to its own bytes** (#540).
    #[test]
    fn a_summarys_mark_round_trips_and_an_old_line_keeps_its_bytes() {
        let line = serde_json::to_string(&Entry::summary("s")).unwrap();
        assert!(line.ends_with(r#""kind":"summary"}"#), "{line}");
        let back: Entry = serde_json::from_str(&line).unwrap();
        assert!(back.is_summary("[never]"));
        let old = r#"{"role":"user","content":"hello"}"#;
        let e: Entry = serde_json::from_str(old).unwrap();
        assert_eq!(serde_json::to_string(&e).unwrap(), old);
        assert!(!e.is_summary("[h]"));
    }

    /// **A reply's model survives a reload after every older field** (#543),
    /// so a line written before it existed keeps its bytes.
    #[test]
    fn a_replys_model_round_trips_after_the_older_fields() {
        let e = Entry {
            model: Some("openrouter/deepseek/deepseek-v4.1-flash".into()),
            ..Entry::assistant("hi")
        };
        let line = serde_json::to_string(&e).unwrap();
        assert_eq!(
            line,
            r#"{"role":"assistant","content":"hi","model":"openrouter/deepseek/deepseek-v4.1-flash"}"#
        );
        assert_eq!(serde_json::from_str::<Entry>(&line).unwrap(), e);
    }
}
