use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::InstanceKey;

/// The most tool calls one turn may make.
///
/// Only a routed runtime is bound by this -- a spawned one runs its own loop
/// behind MCP and never asks. It is here rather than in the adapter because a
/// ceiling an adapter chooses for itself is not a ceiling; see
/// `docs/feature-map.md`, "bounded tool loop with a recorded ceiling".
///
/// How many tool calls one turn may make. **Routed runtimes only.**
///
/// It is enforced by the tool SURFACE -- `vilago_openai`'s loop counts each
/// call against it and stops offering tools when it runs out. A runtime that
/// keeps its own conversation reaches the registry over MCP and never touches
/// that surface, so this does not apply to it and is not a bound it evades:
/// see `Ask::tool_budget`, and the `NoTools` handed to `ClaudeCode`.
///
/// **What it actually controls is cost, not runaways.** A routed turn re-sends
/// the whole conversation every round, so round N costs O(N) tokens and the
/// budget is what bounds that. Termination is `MAX_ROUNDS`'s job and is
/// independent: once tools stop being offered the model cannot ask for one.
///
/// **50** (owner, 2026-09-18). It was 16, which was low enough to bind on
/// ordinary work rather than only on a runaway -- MEASURED 2026-09-15, j1 made
/// exactly 16 `run` calls hunting for a Go toolchain that was not installed
/// and had none left to fail its row. A ceiling reached by a turn that is
/// merely thorough is measuring the wrong thing.
///
/// **Now a chat turn's** (#1646): a row's work turn gets
/// [`WORK_TOOL_BUDGET`].
const TOOL_BUDGET: u32 = 50;

/// **How many tool calls a row's work turn may make** (#1646, Yuki
/// 2026-11-15). MEASURED on base `a79ae04` in j5's two sessions on
/// OpenRouter: 10 of its 31 work turns spent all 50 calls, on builder rows
/// over SSH (read, edit, build, test, git, push, comment), and stopped half
/// done with their rows left Claimed or failed. The round cap and the
/// deadlines were never reached: it was the 50 alone. A work turn that still
/// runs out carries on, on the same row (`work::CONTINUATIONS`).
const WORK_TOOL_BUDGET: u32 = 200;

// **The round cap stays above both budgets**, or the budget is inert
// (`vilago_openai::MAX_ROUNDS`): a bad edit fails the build.
const _: () = assert!(
    (WORK_TOOL_BUDGET as usize) < vilago_openai::MAX_ROUNDS
        && (TOOL_BUDGET as usize) < vilago_openai::MAX_ROUNDS,
    "a budget at or past the round cap can never be spent"
);

/// **The tool calls a turn may make** (#1646): a row's work turn
/// [`WORK_TOOL_BUDGET`], any other [`TOOL_BUDGET`].
pub(crate) fn tool_budget(work_turn: bool) -> u32 {
    if work_turn {
        WORK_TOOL_BUDGET
    } else {
        TOOL_BUDGET
    }
}

/// Ask the runtime, and if it refuses because the conversation no longer fits,
/// drop the oldest half, say so in the message, and ask once more.
///
/// Returns the outcome and **what the trim dropped** -- empty when there was no
/// trim, or when there is no stored conversation to trim. With one, the trim
/// is written to its file here, under the file's lock, before the retry
/// ([`History::drop_oldest_half`](vilago_core::history::History::drop_oldest_half)),
/// and is kept on the failing path too, so a trim that did not rescue this turn
/// is not thrown away. The caller summarises what was dropped (#301).
///
/// **This is the PRIMARY protection rather than a last resort.** There is no
/// window size to check against: `vilago_core::models` knows how to fetch one
/// and nothing has ever called it, and a network fetch inside the turn path
/// would be a new way for a turn to fail. So the provider's own refusal is the
/// signal, and the cost of using it is one failed request per overflow.
///
/// **Half, not a computed target.** n-way trims to a fraction of its margin
/// "because a backstop that trims to the same mis-estimated number cannot
/// converge"; with no margin known at all, halving is the version of that which
/// needs no estimate.
///
/// **Once per TURN, not once ever.** A second refusal inside one turn is not a
/// conversation still too long, it is something else wearing the same status,
/// and retrying past it would spend the room's time discovering that slowly.
/// But the halving is returned either way, so a conversation that is many times
/// too big -- an agent moved to a model with a smaller window -- converges over
/// the next few turns instead of failing for ever.
///
/// **Not asked again after a tool ran** (#1519 B2). The refusal can come in
/// any round of a routed turn's tool loop -- likeliest late, as results grow
/// the context -- and the retry is the same message from the start, with a
/// fresh budget and none of the calls in front of the model, which then made
/// them again: a second row, a second job, a file written twice. So the trim
/// is made, for the next turn to fit, and the turn fails as it stands.
///
/// **Nor once the turn has closed** (#1519 B3): past its deadline or stopped,
/// nobody reads the retry, and the summary of what a trim drops is a request
/// of its own. The next turn trims, if it still needs to.
///
/// **And the next turn is told what ran** (#1695, B2's follow-up): a turn
/// that ends in a length refusal after tools ran stores its message and a
/// closing assistant entry naming the calls and what each came to
/// ([`closing`]), so the next turn doesn't make them again. Only into a
/// conversation the turn continues, and only while the turn is open: a
/// closed one's entries could land after a later turn's.
// Ten, and each one is a distinct thing the seam needs. Grouping them into a
// struct would be a second shape of `Ask` that exists only to be unpacked.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ask_or_trim_once(
    runtime: &dyn vilago_core::Runtime,
    mut conversation: Option<&mut vilago_core::history::History>,
    stored: Vec<vilago_core::history::Entry>,
    system: &str,
    message: &str,
    send: &[vilago_core::Exchange],
    handle: Option<&str>,
    tools: &dyn vilago_core::ToolSurface,
    images: &[vilago_core::Seen],
    work_turn: bool,
) -> (
    Result<vilago_core::Answer>,
    Vec<vilago_core::history::Entry>,
) {
    let mut convo = stored;
    let mut trimmed = false;
    let mut dropped: Vec<vilago_core::history::Entry> = Vec::new();
    // **What ran, kept across the retry** (#1695), for the next turn.
    let recording = Recording::new(tools);
    // **One guard for the turn, across the retry** (deploy's review of
    // #1227, n5): the ask after a trim is the same turn, so a tool it
    // withheld stays withheld.
    let guarded = vilago_core::runtime::Guarded::new(&recording);
    loop {
        let out = runtime.ask(vilago_core::Ask {
            conversation: &convo,
            system,
            message,
            history: send,
            handle,
            tools: &guarded,
            images,
            tool_budget: tool_budget(work_turn),
            work_turn,
        });
        let e = match out {
            Ok(a) => return (Ok(a), dropped),
            Err(e) => e,
        };
        // Asked of the type (#587): the adapter that read the refusal is the
        // one that knows its provider's words for it.
        let too_long = e.downcast_ref::<vilago_core::TooMuchContext>().is_some();
        let closed =
            vilago_core::ToolSurface::remaining(&guarded) == Some(std::time::Duration::ZERO);
        if trimmed || convo.is_empty() || !too_long {
            // Refused for length again, on the retry, after it ran tools.
            if trimmed && too_long && !closed {
                leave_told(conversation, message, &recording.ran());
            }
            return (Err(e), dropped);
        }
        if closed {
            return (Err(e), dropped);
        }
        let again = guarded.ran() == 0;
        trimmed = true;
        match conversation.as_deref_mut() {
            // **Written now, under the file's lock, before the retry** (#301):
            // the oldest half of what the file holds NOW -- another turn may
            // have appended since this one read it -- and what went is handed
            // back to be summarised. Kept whether or not the retry succeeds.
            Some(h) => match h.drop_oldest_half() {
                Ok(gone) => {
                    dropped = gone;
                    convo = h.entries().to_vec();
                }
                Err(err) => {
                    eprintln!("vilago: could not trim the conversation: {err:#}");
                    return (Err(e), dropped);
                }
            },
            // A turn with no stored conversation -- triage, rows, a note --
            // trims what it sends and writes nothing.
            None => {
                let mut h = vilago_core::history::History::in_memory(convo);
                let weight: usize = h
                    .entries()
                    .iter()
                    .map(|x| x.role.len() + x.content.len())
                    .sum();
                h.trim_to(weight / 2);
                convo = h.entries().to_vec();
            }
        }
        if !again {
            leave_told(conversation, message, &recording.ran());
            return (Err(e), dropped);
        }
        // **Not disclosed, and this is a reversal of what was here.** It used
        // to say so -- "the oldest N turn(s) are no longer in front of you" --
        // and the trouble is where that sentence ends up. It is sent as part of
        // the message, the adapter stores what it sent, and so a notice about
        // one afternoon's trim is replayed on every turn afterwards for the
        // life of the conversation: describing a drop that happened weeks ago,
        // joined by a second notice the next time, and a third.
        //
        // Storing it is not a bug to route around. The file's rule is that what
        // is stored is what was SENT, because the transport mangles outbound
        // text and a model reading a mangled version of its own turn for ever
        // is a silent failure.
        //
        // And the agent could not act on it anyway: it either has `search_room`
        // or it does not, and if it does it reaches for it when something is
        // missing. A conversation that simply starts later is something models
        // handle without comment. A paragraph of harness bookkeeping sitting in
        // the middle of the room's words is not. (owner, 2026-09-17)
    }
}

/// **The tool surface a routed turn runs, with each call that reached a
/// tool kept** (#1695, B2): every one but a refusal, as
/// [`Guarded::ran`](vilago_core::runtime::Guarded::ran) counts them, by
/// name, arguments and what it came to, each cut short ([`brief`]).
struct Recording<'a> {
    inner: &'a dyn vilago_core::ToolSurface,
    ran: std::sync::Mutex<Vec<String>>,
}

impl<'a> Recording<'a> {
    fn new(inner: &'a dyn vilago_core::ToolSurface) -> Self {
        Recording {
            inner,
            ran: std::sync::Mutex::default(),
        }
    }

    fn ran(&self) -> Vec<String> {
        self.ran.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl vilago_core::ToolSurface for Recording<'_> {
    fn list(&self) -> &[vilago_core::ToolDef] {
        self.inner.list()
    }
    fn list_within(&self, left: u32) -> &[vilago_core::ToolDef] {
        self.inner.list_within(left)
    }
    fn call(&self, name: &str, args: &serde_json::Value) -> vilago_core::Told {
        let told = self.inner.call(name, args);
        let came = match told.came {
            vilago_core::Came::Refused(_) => None,
            vilago_core::Came::Failed => Some("failed: "),
            _ => Some(""),
        };
        if let Some(came) = came {
            self.ran
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(format!(
                    "{name} {}: {came}{}",
                    brief(&args.to_string()),
                    brief(&told.text)
                ));
        }
        told
    }
    fn withheld(&self, name: &str, why: &str) {
        self.inner.withheld(name, why)
    }
    fn guard(&self) -> Option<&std::sync::Mutex<vilago_core::Repeats>> {
        self.inner.guard()
    }
    fn remaining(&self) -> Option<std::time::Duration> {
        self.inner.remaining()
    }
    fn web_search(&self) -> Option<vilago_core::WebSearch> {
        self.inner.web_search()
    }
    fn searched(&self, n: u32) {
        self.inner.searched(n)
    }
}

/// How much of a call's arguments, or of what it came to, the next turn is
/// told: on one line, at most this many characters.
const BRIEF: usize = 160;

/// The most calls named one by one; the rest are counted.
const NAMED: usize = 20;

/// `text` on one line, cut at [`BRIEF`] characters.
fn brief(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(BRIEF) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}

/// **The closing entry of a turn refused for length after its tools ran**
/// (#1695, B2): the calls that ran, so the next turn sees them and doesn't
/// make them again.
fn closing(ran: &[String]) -> String {
    let mut said = String::from(
        "[This turn stopped before its answer: the conversation had grown too long for the \
         model. These tool calls had already run:",
    );
    for call in ran.iter().take(NAMED) {
        said.push_str("\n- ");
        said.push_str(call);
    }
    if ran.len() > NAMED {
        said.push_str(&format!("\n- and {} more", ran.len() - NAMED));
    }
    said.push(']');
    said
}

/// **Store what a turn refused for length after its tools ran did** (#1695):
/// its message, as the adapter stores it, then [`closing`]. The two keep the
/// conversation turn by turn, and never ending on tool results with no
/// answer, which some providers refuse. Nothing when nothing ran, or the
/// turn continues no conversation.
fn leave_told(
    conversation: Option<&mut vilago_core::history::History>,
    message: &str,
    ran: &[String],
) {
    let Some(h) = conversation else {
        return;
    };
    if ran.is_empty() {
        return;
    }
    let told = [
        vilago_core::history::Entry::user(message),
        vilago_core::history::Entry::assistant(closing(ran)),
    ];
    if let Err(e) = h.append(told) {
        eprintln!("vilago: could not tell the next turn what this one ran: {e:#}");
    }
}

/// **Bytes per token, for the fit check's estimate** (#540), as tenths: 3.6.
/// MEASURED 2026-09-29 through OpenRouter on five models (DeepSeek, Qwen,
/// Kimi, GPT-5.6, GLM) and three texts (prose, Rust, a tool exchange): bytes
/// ÷ 4 undercounted the reported `prompt_tokens` by at most 6%, so this is
/// bytes ÷ 4 plus 10%. The table is on #540.
pub(crate) const TENTHS_OF_A_BYTE_PER_TOKEN: u64 = 36;

/// **What a request would come to, in tokens, estimated** (#540): the system
/// prompt, the stored conversation, the message and the tool definitions, by
/// their bytes. Never the provider's count: keeping that between turns would
/// be recording usage (Yuki, 2026-09-29).
pub(crate) fn estimate(
    system: &str,
    entries: &[vilago_core::history::Entry],
    message: &str,
    tools_bytes: usize,
) -> u64 {
    let bytes = system.len()
        + entries
            .iter()
            .map(vilago_core::history::weight)
            .sum::<usize>()
        + message.len()
        + tools_bytes;
    (bytes as u64 * 10).div_ceil(TENTHS_OF_A_BYTE_PER_TOKEN)
}

/// The bytes the tool definitions a turn may be offered come to.
pub(crate) fn tools_bytes(tools: &dyn vilago_core::ToolSurface) -> usize {
    tools
        .list_within(TOOL_BUDGET)
        .iter()
        .map(|d| d.name.len() + d.description.len() + d.schema.to_string().len())
        .sum()
}

/// **Room kept for the reply** (#540): the model's reply limit, and never more
/// than pi's 16,384 (opencode's is 20,000, capped the same way).
pub(crate) const RESERVE: u64 = 16_384;

/// **What a conversation may come to on this model** (#540): the window less
/// the room kept for the reply -- and that room never more than a quarter of
/// the window. Without that cap a window under 16,384 tokens with no reply
/// limit listed would leave nothing, and every turn would compact.
pub(crate) fn usable(w: vilago_core::Window) -> u64 {
    let reserve = w
        .max_output
        .unwrap_or(RESERVE)
        .min(RESERVE)
        .min(w.context / 4);
    w.context.saturating_sub(reserve)
}

/// **The window a routed turn assumes when nothing gives one** (#2188):
/// 128,000 tokens, and no reply limit, so [`usable`] keeps its own reserve
/// (111,616 may be used). The model list may not have it, the list may not have
/// come, or a custom endpoint may have no `context`; without a window neither
/// compaction ran, and all that was left was `ask_or_trim_once`'s halving, which
/// drops what it cuts instead of summarising it.
///
/// **Why this figure:** it is what most models a routed provider serves have
/// today, so a conversation compacted at 75% of it is, for them, compacted
/// early and never late. A model with a smaller window the list doesn't give
/// is left to the provider's refusal and the trim, as before; the line
/// [`say_the_window_is_assumed`] prints is what tells the operator to set
/// `context` for it.
///
/// A listed or configured window is always the one used: this is only what
/// [`window_of`] falls back to, never a cap.
pub(crate) const FALLBACK_WINDOW: vilago_core::Window = vilago_core::Window {
    context: 128_000,
    max_output: None,
};

/// **The window a turn checks its conversation against** (#2188, #540): the
/// runtime's own when it has one, else [`FALLBACK_WINDOW`] -- but only for a
/// runtime whose conversation the harness keeps. A spawned runtime keeps and
/// compacts its own, and no window is the right answer for it.
pub(crate) fn window_of<R: vilago_core::Runtime + ?Sized>(
    runtime: &R,
) -> Option<vilago_core::Window> {
    runtime.window().or_else(|| {
        (runtime.continuity() == vilago_core::Continuity::Harness).then_some(FALLBACK_WINDOW)
    })
}

/// What has been said about an assumed window, one line for each agent and
/// provider, until the harness restarts.
fn said_already() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static SAID: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    SAID.get_or_init(Default::default)
}

/// **Said once per agent and provider when the assumed window is what a turn
/// uses** (#2188), so an operator can set `context` on that provider. A turn
/// with a window of its own, or a runtime that isn't the harness's to compact,
/// says nothing.
pub(crate) fn say_the_window_is_assumed<R: vilago_core::Runtime + ?Sized>(
    runtime: &R,
    who: &dyn std::fmt::Display,
) {
    if runtime.window().is_some() || window_of(runtime).is_none() {
        return;
    }
    let provider = runtime.name();
    if first_time(&format!("{who} on {provider}")) {
        println!(
            "vilago: {who}'s provider {provider} gives no window for its model, so its \
             conversation is compacted as if the window were {} tokens; set `context` \
             on that provider to say what it is",
            FALLBACK_WINDOW.context
        );
    }
}

/// Whether `line` hasn't been said yet; it is now.
fn first_time(line: &str) -> bool {
    said_already().lock().unwrap().insert(line.to_string())
}

/// **Compacted after a turn once it passes this share of `usable`** (#540),
/// in percent. The rest is room for the next turn's own tool calls, which
/// nothing checks inside the adapter's loop.
pub(crate) const COMPACT_AFTER_PERCENT: u64 = 75;

/// **How much of the newest conversation a compaction keeps word for word**
/// (#540), in tokens: pi keeps 20,000, and a model whose window is small keeps
/// a quarter of what it may use.
pub(crate) fn keep_tokens(w: vilago_core::Window) -> u64 {
    (usable(w) / 4).min(20_000)
}

/// How long a compaction's summary may take: its own bound, because after a
/// turn it must not ride the turn's, and before one it is the turn's wait.
pub(crate) const COMPACT_BOUND: std::time::Duration = std::time::Duration::from_secs(120);

/// **At most this many summary calls in one compaction** (#540): a head too
/// big for one call is summarised in pieces, oldest first, each piece given
/// the summary so far. Past this many, the oldest pieces are left to the
/// archive.
pub(crate) const COMPACT_MAX_CALLS: usize = 6;

/// Conversations being compacted now, so answer and work -- which share one --
/// do not both start one.
fn compacting() -> &'static std::sync::Mutex<std::collections::HashSet<PathBuf>> {
    static NOW: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
        std::sync::OnceLock::new();
    NOW.get_or_init(Default::default)
}

/// **Compact the conversation at `path` for window `w`** (#540): keep the
/// newest [`keep_tokens`] word for word, summarise everything before them on
/// `rt`, and replace that head with the summary in one write, archiving it
/// ([`History::replace_head`]). Blocking; model calls, so off the reactor.
///
/// `Ok(true)` when the file was compacted. `Ok(false)` when there was nothing
/// to cut, another compaction of the same file is running, or another trim
/// came first -- the file is then as it was.
///
/// [`History::replace_head`]: vilago_core::history::History::replace_head
pub(crate) fn compact(
    rt: &dyn vilago_core::Runtime,
    path: &Path,
    w: vilago_core::Window,
) -> Result<bool> {
    if !compacting().lock().unwrap().insert(path.to_path_buf()) {
        return Ok(false);
    }
    struct Release(PathBuf);
    impl Drop for Release {
        fn drop(&mut self) {
            compacting().lock().unwrap().remove(&self.0);
        }
    }
    let _release = Release(path.to_path_buf());

    let (h, _) = vilago_core::history::History::open(path.to_path_buf())?;
    let entries = h.entries().to_vec();
    let keep = (keep_tokens(w) * TENTHS_OF_A_BYTE_PER_TOKEN / 10) as usize;
    let Some(cut) = vilago_core::history::History::cut_for(&entries, keep, SUMMARY_HEADER) else {
        return Ok(false);
    };
    let head = &entries[..cut];
    let text = summarise_in_pieces(rt, head, usable(w))?;
    let summary = vilago_core::history::Entry::summary(format!("{SUMMARY_HEADER}\n{text}"));
    vilago_core::history::History::replace_head(path, head, summary)
}

/// **Summarise `head` in pieces that each fit** (#540): a head from a model
/// with a bigger window can be many times this one's. Each piece is sent with
/// the summary so far as its previous summary, oldest first, at most
/// [`COMPACT_MAX_CALLS`] calls; past that, the oldest pieces are left out and
/// stay only in the archive.
fn summarise_in_pieces(
    rt: &dyn vilago_core::Runtime,
    head: &[vilago_core::history::Entry],
    usable: u64,
) -> Result<String> {
    // Half of what the model may use, in bytes, for each piece's entries.
    let piece = (usable / 2 * TENTHS_OF_A_BYTE_PER_TOKEN / 10).max(1) as usize;
    let (previous, rest) = match head.split_first() {
        Some((first, rest)) if first.is_summary(SUMMARY_HEADER) => (Some(first.clone()), rest),
        _ => (None, head),
    };
    let mut pieces: Vec<&[vilago_core::history::Entry]> = Vec::new();
    let mut start = 0;
    let mut size = 0usize;
    for (i, e) in rest.iter().enumerate() {
        // As `summary_text` sends it: an entry's first 2,000 characters.
        let w = vilago_core::history::weight(e).min(2_100);
        if size + w > piece && i > start {
            pieces.push(&rest[start..i]);
            start = i;
            size = 0;
        }
        size += w;
    }
    if start < rest.len() {
        pieces.push(&rest[start..]);
    }
    if pieces.len() > COMPACT_MAX_CALLS {
        let over = pieces.len() - COMPACT_MAX_CALLS;
        eprintln!("vilago: a compaction left its {over} oldest piece(s) to the archive only");
        pieces.drain(..over);
    }
    let mut so_far = previous;
    for p in pieces {
        let mut asked: Vec<vilago_core::history::Entry> = so_far.iter().cloned().collect();
        asked.extend_from_slice(p);
        let text = summary_text(rt, &asked)?;
        so_far = Some(vilago_core::history::Entry::summary(format!(
            "{SUMMARY_HEADER}\n{text}"
        )));
    }
    Ok(so_far
        .map(|e| {
            e.content
                .trim_start_matches(SUMMARY_HEADER)
                .trim()
                .to_string()
        })
        .unwrap_or_default())
}

/// **Compact after a turn, off the reply path** (#540), under
/// [`COMPACT_BOUND`]. What happened is logged; a failure leaves the file as
/// it was, and the halving is still there if it matters.
pub(crate) async fn compact_after<R: vilago_core::Runtime + Send + 'static>(
    rt: R,
    path: PathBuf,
    w: vilago_core::Window,
    key: InstanceKey,
) {
    let got = tokio::time::timeout(
        COMPACT_BOUND,
        tokio::task::spawn_blocking(move || compact(&rt, &path, w)),
    )
    .await;
    match got {
        Ok(Ok(Ok(true))) => println!("vilago: {key}'s conversation was compacted"),
        Ok(Ok(Ok(false))) => {}
        Ok(Ok(Err(e))) => eprintln!("vilago: {key}'s conversation could not be compacted: {e:#}"),
        Ok(Err(e)) => eprintln!("vilago: {key}'s compaction task failed: {e:#}"),
        // Not cancelled: a blocking task runs on. It still writes only if the
        // file starts where it read it, so a late finish is safe.
        Err(_) => println!(
            "vilago: {key}'s compaction took over {}s and may still finish",
            COMPACT_BOUND.as_secs()
        ),
    }
}

/// How long the summary of a trim may take (#301) -- its own bound, because it
/// runs after the turn and must not ride the answer phase's.
pub(crate) const SUMMARY_BOUND: std::time::Duration = std::time::Duration::from_secs(60);

/// The first line of a summary entry, so the agent can tell what it is.
pub(crate) const SUMMARY_HEADER: &str =
    "[what came before this, summarised by you when it no longer fitted]";

/// What a summary is asked to hold -- the owner's two comments on #15,
/// n-way's `summarizeSystem` (#703), and since #540 the headings pi and
/// opencode use (`docs/designs/2026-09-29-context-and-models.md` §B).
pub(crate) const SUMMARY_PROMPT: &str =
    "The oldest part of your conversation in this room no longer \
    fits, and is below. Write what you need to keep from it, for yourself, in under 800 \
    words, under these headings:\n\n\
    ## Goal\nWhat this room is working on.\n\
    ## Commitments and requests\nEvery commitment, decision and request anybody made, \
    quoted word for word, with who made it.\n\
    ## Done\n## In progress\n## Tried and ruled out\nWhat was tried and did not work, \
    and why.\n\
    ## Where things are recorded\nWrite where a thing is, not what it said: \"your open \
    rows are on the board -- room_tasks\", \"what was said is in the room -- search_room\", \
    never \"t41 is open and yours\", which is wrong as soon as it moves.\n\
    ## Files touched\n\n\
    Write out only what nothing else holds. If a <previous-summary> is given, it is what \
    you wrote the last time: keep everything in it that is still true, move what is now \
    finished from In progress to Done, and add what is below. Write the summary and nothing \
    else.";

/// **Summarise what a trim dropped, and put it at the head of the
/// conversation** (#301) -- after the turn, holding no lock while the model
/// writes, under its own bound. Written only if the file still starts where the
/// trim left it; if another trim came first, the summary is discarded and
/// that is logged. Any failure, or taking longer than `bound`, leaves the trim
/// exactly as it was.
pub(crate) async fn summarise_what_was_dropped<R: vilago_core::Runtime + Send + 'static>(
    rt: R,
    dropped: Vec<vilago_core::history::Entry>,
    path: PathBuf,
    first: Option<vilago_core::history::Entry>,
    key: InstanceKey,
    bound: std::time::Duration,
) {
    let n = dropped.len();
    let got = tokio::time::timeout(
        bound,
        tokio::task::spawn_blocking(move || summarise(&rt, &dropped)),
    )
    .await;
    let text = match got {
        Ok(Ok(Ok(t))) => t,
        Ok(Ok(Err(e))) => {
            eprintln!("vilago: {key}'s trim of {n} entries was not summarised: {e:#}");
            return;
        }
        Ok(Err(e)) => {
            eprintln!("vilago: {key}'s summary task failed: {e:#}");
            return;
        }
        Err(_) => {
            println!(
                "vilago: {key}'s summary of {n} dropped entries took over {}ms; the trim stands",
                bound.as_millis()
            );
            return;
        }
    };
    let entry = vilago_core::history::Entry::summary(format!("{SUMMARY_HEADER}\n{text}"));
    match tokio::task::spawn_blocking(move || {
        vilago_core::history::History::put_summary_first(&path, first.as_ref(), entry)
    })
    .await
    {
        Ok(Ok(true)) => println!("vilago: {key}'s dropped {n} entries are now a summary"),
        Ok(Ok(false)) => println!(
            "vilago: {key}'s conversation moved on before its summary was ready; discarded"
        ),
        Ok(Err(e)) => eprintln!("vilago: {key}'s summary could not be written: {e:#}"),
        Err(e) => eprintln!("vilago: {key}'s summary write failed: {e:#}"),
    }
}

/// **What a trim dropped, in the agent's own words** (#301). One call on the
/// agent's own model, no tools, no stored conversation. If that is itself
/// refused on context length, the two halves are summarised separately and
/// joined -- three calls at most -- and past that the trim simply stands.
pub(crate) fn summarise(
    rt: &dyn vilago_core::Runtime,
    dropped: &[vilago_core::history::Entry],
) -> Result<String> {
    match summary_text(rt, dropped) {
        Ok(s) => Ok(s),
        Err(e)
            if dropped.len() >= 2 && e.downcast_ref::<vilago_core::TooMuchContext>().is_some() =>
        {
            let (a, b) = dropped.split_at(dropped.len() / 2);
            let first = summary_text(rt, a)?;
            let second = summary_text(rt, b)?;
            Ok(format!("{first}\n\n{second}"))
        }
        Err(e) => Err(e),
    }
}

pub(crate) fn summary_text(
    rt: &dyn vilago_core::Runtime,
    entries: &[vilago_core::history::Entry],
) -> Result<String> {
    // **The previous summary is sent whole** (#540), apart from the rest: it
    // used to go in as one more entry cut to 2,000 characters, and an
    // 800-word summary is about 5,000, so each trim lost half the last one.
    let (previous, entries) = match entries.split_first() {
        Some((first, rest)) if first.is_summary(SUMMARY_HEADER) => (
            Some(first.content.trim_start_matches(SUMMARY_HEADER).trim()),
            rest,
        ),
        _ => (None, entries),
    };
    let mut body = String::new();
    if let Some(p) = previous {
        body.push_str(&format!("<previous-summary>\n{p}\n</previous-summary>\n\n"));
    }
    for e in entries {
        let who = match e.role.as_str() {
            "assistant" => "YOU",
            "tool" => "TOOL RESULT",
            _ => "ROOM",
        };
        if !e.content.trim().is_empty() {
            let text: String = e.content.chars().take(2_000).collect();
            body.push_str(&format!("{who}: {text}\n"));
        }
        for c in &e.tool_calls {
            let args: String = c.function.arguments.chars().take(300).collect();
            body.push_str(&format!("YOU called {}({args})\n", c.function.name));
        }
    }
    let a = rt.ask(vilago_core::Ask {
        conversation: &[],
        system: SUMMARY_PROMPT,
        message: &body,
        history: &[],
        handle: None,
        tools: &vilago_core::NoTools,
        images: &[],
        tool_budget: 0,
        work_turn: false,
    })?;
    let t = a.text.trim();
    if t.is_empty() {
        anyhow::bail!("the summary came back empty");
    }
    Ok(t.to_string())
}

/// **The backstop: what happens when the provider says it no longer fits.**
///
/// The invariant these hold to is in [`ask_or_trim_once`]'s own doc, and this
/// module exists because that doc is otherwise a sentence nobody can break.
/// Every serious defect found in the first full review of this code was a
/// comment describing something the code did not do.
///
/// Since #301 the trim is written to the conversation's file inside the call,
/// before the retry, so these run against a file on disk and check the file:
/// what the retry was sent, what the file held when it was sent, and what the
/// caller is handed to summarise.
#[cfg(test)]
mod the_backstop {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use vilago_core::history::{Entry, History};

    /// A runtime with a script: each ask takes the next outcome, and every ask
    /// is recorded with the conversation it was given -- and, when it watches
    /// a file, how many entries that file held at the moment of the ask.
    struct Scripted {
        outcomes: Mutex<Vec<std::result::Result<String, String>>>,
        n: AtomicUsize,
        seen: Mutex<Vec<(usize, String)>>,
        watch: Option<PathBuf>,
        on_disk: Mutex<Vec<usize>>,
        wait: std::time::Duration,
    }

    impl Scripted {
        fn new(outcomes: Vec<std::result::Result<&str, &str>>) -> Self {
            Self {
                outcomes: Mutex::new(
                    outcomes
                        .into_iter()
                        .map(|o| o.map(str::to_string).map_err(str::to_string))
                        .collect(),
                ),
                n: AtomicUsize::new(0),
                seen: Mutex::new(Vec::new()),
                watch: None,
                on_disk: Mutex::new(Vec::new()),
                wait: std::time::Duration::ZERO,
            }
        }
        fn watching(mut self, p: &Path) -> Self {
            self.watch = Some(p.to_path_buf());
            self
        }
        fn slow(mut self, by: std::time::Duration) -> Self {
            self.wait = by;
            self
        }
        fn asks(&self) -> Vec<(usize, String)> {
            self.seen.lock().unwrap().clone()
        }
        fn on_disk_at_each_ask(&self) -> Vec<usize> {
            self.on_disk.lock().unwrap().clone()
        }
    }

    impl vilago_core::Runtime for Scripted {
        fn name(&self) -> &str {
            "scripted"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            if let Some(p) = &self.watch {
                self.on_disk.lock().unwrap().push(file(p).len());
            }
            std::thread::sleep(self.wait);
            self.seen
                .lock()
                .unwrap()
                .push((ask.conversation.len(), ask.message.to_string()));
            let i = self.n.fetch_add(1, Ordering::Relaxed);
            let out = self.outcomes.lock().unwrap()[i].clone();
            match out {
                Ok(text) => Ok(vilago_core::Answer {
                    added: vec![Entry::user(ask.message), Entry::assistant(&text)],
                    text,
                    handle: None,
                    usage: None,
                    tool_calls: 0,
                }),
                // As the adapter reports it since #587: a typed refusal, not
                // words for the harness to recognise.
                Err(e) if e == TOO_LONG => Err(anyhow::Error::new(vilago_core::TooMuchContext(e))),
                Err(e) => Err(anyhow::anyhow!(e)),
            }
        }
    }

    const TOO_LONG: &str = "openrouter returned 400 Bad Request: {\"error\":{\"message\":\"This model's maximum context length is 8192 tokens\"}}";

    /// Twelve turns of an agent's conversation, long enough that halving drops
    /// several and leaves several.
    fn a_long_conversation() -> Vec<Entry> {
        (0..6)
            .flat_map(|i| {
                [
                    Entry::user(format!("yuki: question {i}")),
                    Entry::assistant(format!("agent: answer {i}")),
                ]
            })
            .collect()
    }

    /// A stored conversation holding `entries`, in a file of its own, as the
    /// answer and work phases have one.
    fn stored(entries: &[Entry]) -> History {
        let dir = vilago_core::test_support::scratch("vilago-backstop");
        let _ = std::fs::remove_dir_all(&dir);
        let (mut h, _) = History::open(dir.join("main.jsonl")).unwrap();
        h.append(entries.to_vec()).unwrap();
        h
    }

    /// What the file holds, read fresh.
    fn file(p: &Path) -> Vec<Entry> {
        History::open(p.to_path_buf()).unwrap().0.entries().to_vec()
    }

    fn inode(p: &Path) -> u64 {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(p).unwrap().ino()
    }

    /// The call the answer and work phases make: the stored conversation, and
    /// what it holds sent with the ask.
    fn ask(r: &Scripted, h: &mut History) -> (Result<vilago_core::Answer>, Vec<Entry>) {
        let sent = h.entries().to_vec();
        ask_or_trim_once(
            r,
            Some(h),
            sent,
            "you are an agent",
            "yuki: and now this one",
            &[],
            None,
            &vilago_core::NoTools,
            &[],
            false,
        )
    }

    /// A surface whose calls are counted, and which closes, as a turn's
    /// does past its deadline, when told.
    struct Counting {
        calls: AtomicUsize,
        closed: bool,
    }

    impl vilago_core::ToolSurface for Counting {
        fn list(&self) -> &[vilago_core::ToolDef] {
            &[]
        }
        fn call(&self, _name: &str, _args: &serde_json::Value) -> vilago_core::Told {
            self.calls.fetch_add(1, Ordering::Relaxed);
            vilago_core::Told::done("done")
        }
        fn withheld(&self, _name: &str, _why: &str) {}
        fn guard(&self) -> Option<&Mutex<vilago_core::Repeats>> {
            None
        }
        fn remaining(&self) -> Option<std::time::Duration> {
            self.closed.then_some(std::time::Duration::ZERO)
        }
    }

    /// A surface that offers two searches a request, and counts what it's
    /// told ran (#1119).
    struct Searches(AtomicUsize);

    impl vilago_core::ToolSurface for Searches {
        fn list(&self) -> &[vilago_core::ToolDef] {
            &[]
        }
        fn call(&self, _name: &str, _args: &serde_json::Value) -> vilago_core::Told {
            vilago_core::Told::done("done")
        }
        fn withheld(&self, _name: &str, _why: &str) {}
        fn guard(&self) -> Option<&Mutex<vilago_core::Repeats>> {
            None
        }
        fn web_search(&self) -> Option<vilago_core::WebSearch> {
            Some(vilago_core::WebSearch { max_uses: 2 })
        }
        fn searched(&self, n: u32) {
            self.0.fetch_add(n as usize, Ordering::Relaxed);
        }
    }

    /// A routed runtime that reads the web search it's offered and says
    /// three searches ran.
    struct SearchesThrice(Mutex<Option<vilago_core::WebSearch>>);

    impl vilago_core::Runtime for SearchesThrice {
        fn name(&self) -> &str {
            "searches"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            *self.0.lock().unwrap() = ask.tools.web_search();
            ask.tools.searched(3);
            Ok(vilago_core::Answer {
                text: "found".into(),
                added: Vec::new(),
                handle: None,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    /// **A routed turn's web search passes through what it's asked with**
    /// (#1119): the offer reaches the adapter, and the searches it says ran
    /// reach the turn's surface, which counts them.
    #[test]
    fn a_routed_turns_web_search_passes_through_to_the_adapter_and_back() {
        let r = SearchesThrice(Mutex::new(None));
        let surface = Searches(AtomicUsize::new(0));
        let (out, _) = ask_or_trim_once(
            &r,
            None,
            Vec::new(),
            "you are an agent",
            "yuki: what's new?",
            &[],
            None,
            &surface,
            &[],
            true,
        );
        assert_eq!(out.unwrap().text, "found");
        assert_eq!(
            *r.0.lock().unwrap(),
            Some(vilago_core::WebSearch { max_uses: 2 })
        );
        assert_eq!(surface.0.load(Ordering::Relaxed), 3);
    }

    /// A routed turn's loop: a tool run in its first round, then refused
    /// for length -- on every ask.
    struct ToolThenTooLong(AtomicUsize);

    impl vilago_core::Runtime for ToolThenTooLong {
        fn name(&self) -> &str {
            "tool-then-too-long"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            self.0.fetch_add(1, Ordering::Relaxed);
            let _ = ask
                .tools
                .call("assign_task", &serde_json::json!({"title": "x"}));
            Err(anyhow::Error::new(vilago_core::TooMuchContext(
                TOO_LONG.into(),
            )))
        }
    }

    /// **A length refusal after a tool ran doesn't run it again** (#1519
    /// B2): the refusal came in a later round of the tool loop, and the
    /// retry asked the same message from the start, with a fresh budget and
    /// none of its calls in front of the model, which made them again. Now
    /// it isn't asked again: the call ran once, the turn fails as it
    /// stands, and the trim is still made for the next turn.
    #[test]
    fn a_length_refusal_after_a_tool_ran_does_not_run_it_again() {
        let before = a_long_conversation();
        let mut h = stored(&before);
        let sent = h.entries().to_vec();
        let r = ToolThenTooLong(AtomicUsize::new(0));
        let surface = Counting {
            calls: AtomicUsize::new(0),
            closed: false,
        };
        let (out, dropped) = ask_or_trim_once(
            &r,
            Some(&mut h),
            sent,
            "you are an agent",
            "yuki: and now this one",
            &[],
            None,
            &surface,
            &[],
            false,
        );
        let e = out.unwrap_err();
        assert!(
            e.downcast_ref::<vilago_core::TooMuchContext>().is_some(),
            "{e:#}"
        );
        assert_eq!(r.0.load(Ordering::Relaxed), 1, "asked again");
        assert_eq!(surface.calls.load(Ordering::Relaxed), 1, "run again");
        assert!(!dropped.is_empty(), "the trim is still made");
        assert!(file(h.path()).len() < before.len());
    }

    /// A runtime that sees what it's sent: the next turn's request.
    struct Sees(Mutex<Vec<Entry>>);

    impl vilago_core::Runtime for Sees {
        fn name(&self) -> &str {
            "sees"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            *self.0.lock().unwrap() = ask.conversation.to_vec();
            Ok(vilago_core::Answer {
                added: vec![Entry::user(ask.message), Entry::assistant("on it")],
                text: "on it".into(),
                handle: None,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    /// The next turn in `h`'s conversation, asked as the answer phase asks
    /// it, from the file as it is now: what its request carries.
    fn the_next_turn_is_sent(h: &History) -> Vec<Entry> {
        let mut next = History::open(h.path().to_path_buf()).unwrap().0;
        let sent = next.entries().to_vec();
        let r = Sees(Mutex::new(Vec::new()));
        let (out, _) = ask_or_trim_once(
            &r,
            Some(&mut next),
            sent,
            "you are an agent",
            "yuki: did that work?",
            &[],
            None,
            &vilago_core::NoTools,
            &[],
            false,
        );
        out.unwrap();
        r.0.into_inner().unwrap()
    }

    /// **A length refusal after a tool ran leaves the next turn told**
    /// (#1695, B2's follow-up): the turn fails as it stands, and its message
    /// and a closing assistant entry naming the call and what it came to are
    /// stored, so the next turn's request carries them -- ending on that
    /// answer, never on a tool's result.
    #[test]
    fn a_length_refusal_after_a_tool_ran_leaves_the_next_turn_told() {
        let mut h = stored(&a_long_conversation());
        let sent = h.entries().to_vec();
        let surface = Counting {
            calls: AtomicUsize::new(0),
            closed: false,
        };
        let (out, _) = ask_or_trim_once(
            &ToolThenTooLong(AtomicUsize::new(0)),
            Some(&mut h),
            sent,
            "you are an agent",
            "yuki: and now this one",
            &[],
            None,
            &surface,
            &[],
            false,
        );
        assert!(out.is_err());
        let next = the_next_turn_is_sent(&h);
        let [.., asked, told] = next.as_slice() else {
            panic!("{next:?}");
        };
        assert_eq!(asked, &Entry::user("yuki: and now this one"), "{next:?}");
        assert_eq!(told.role, "assistant", "{next:?}");
        assert!(
            told.content.contains(r#"assign_task {"title":"x"}: done"#),
            "the call and what it came to: {told:?}"
        );
    }

    /// A routed turn refused for length with nothing run, then, on its
    /// retry, running a tool and refused again.
    struct TooLongThenToolThenTooLong(AtomicUsize);

    impl vilago_core::Runtime for TooLongThenToolThenTooLong {
        fn name(&self) -> &str {
            "too-long-then-tool-then-too-long"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            if self.0.fetch_add(1, Ordering::Relaxed) > 0 {
                let _ = ask
                    .tools
                    .call("schedule_job", &serde_json::json!({"cron": "0 9 * * *"}));
            }
            Err(anyhow::Error::new(vilago_core::TooMuchContext(
                TOO_LONG.into(),
            )))
        }
    }

    /// **And after its retry** (#1695): refused, trimmed and asked again, a
    /// turn whose retry runs a tool and is refused again leaves the next
    /// turn told of that call too.
    #[test]
    fn a_length_refusal_on_the_retry_after_a_tool_ran_leaves_the_next_turn_told() {
        let mut h = stored(&a_long_conversation());
        let sent = h.entries().to_vec();
        let surface = Counting {
            calls: AtomicUsize::new(0),
            closed: false,
        };
        let r = TooLongThenToolThenTooLong(AtomicUsize::new(0));
        let (out, _) = ask_or_trim_once(
            &r,
            Some(&mut h),
            sent,
            "you are an agent",
            "yuki: and now this one",
            &[],
            None,
            &surface,
            &[],
            false,
        );
        assert!(out.is_err());
        assert_eq!(
            r.0.load(Ordering::Relaxed),
            2,
            "asked once more after the trim"
        );
        let next = the_next_turn_is_sent(&h);
        let [.., asked, told] = next.as_slice() else {
            panic!("{next:?}");
        };
        assert_eq!(asked, &Entry::user("yuki: and now this one"), "{next:?}");
        assert!(
            told.content
                .contains(r#"schedule_job {"cron":"0 9 * * *"}: done"#),
            "{told:?}"
        );
    }

    /// **Nor asked again, nor trimmed, once the turn has closed** (#1519
    /// B3): past its deadline or stopped, nobody reads the retry, and what a
    /// trim drops is summarised by a request of its own.
    #[test]
    fn a_closed_turn_is_neither_asked_again_nor_trimmed() {
        let before = a_long_conversation();
        let mut h = stored(&before);
        let sent = h.entries().to_vec();
        let r = Scripted::new(vec![Err(TOO_LONG), Ok("unread")]);
        let surface = Counting {
            calls: AtomicUsize::new(0),
            closed: true,
        };
        let (out, dropped) = ask_or_trim_once(
            &r,
            Some(&mut h),
            sent,
            "you are an agent",
            "yuki: and now this one",
            &[],
            None,
            &surface,
            &[],
            false,
        );
        assert!(out.is_err());
        assert_eq!(r.asks().len(), 1);
        assert!(dropped.is_empty());
        assert_eq!(file(h.path()), before);
    }

    /// **The whole point.** A refusal that means "too long" is not the turn
    /// failing: the oldest entries go -- from the file, before the retry --
    /// and the same message is asked again.
    #[test]
    fn a_refusal_for_length_trims_the_file_and_succeeds_on_the_retry() {
        let before = a_long_conversation();
        let mut h = stored(&before);
        let r = Scripted::new(vec![Err(TOO_LONG), Ok("right, here you go")]).watching(h.path());
        let (answer, dropped) = ask(&r, &mut h);
        assert_eq!(answer.unwrap().text, "right, here you go");

        let asks = r.asks();
        assert_eq!(asks.len(), 2, "asked once, then once more: {asks:?}");
        assert_eq!(asks[0].0, before.len(), "the first ask carries all of it");
        assert!(
            asks[1].0 < asks[0].0 && asks[1].0 > 0,
            "the second carries less, and not nothing: {asks:?}"
        );

        // **Written before the retry, not after it.** The blocking call this
        // runs in is not cancelled by the answer phase's timeout, so a write
        // made after the retry could land after the next turn's appends.
        assert_eq!(
            r.on_disk_at_each_ask(),
            vec![before.len(), asks[1].0],
            "the file already held the trimmed conversation when the retry was sent"
        );
        let kept = file(h.path());
        assert_eq!(
            kept,
            before[before.len() - kept.len()..],
            "the OLDEST go; the newest stay, in order"
        );
        assert_eq!(h.entries(), &kept[..], "memory matches the file");

        // **What went is handed back, to be summarised** (#301): exactly the
        // entries that are no longer in the file, oldest first.
        assert_eq!(dropped, before[..before.len() - kept.len()]);

        // **The message is asked again UNCHANGED.** It used to carry a notice
        // saying how many turns had gone -- and since the adapter stores what
        // it sent, that notice was then replayed on every turn afterwards for
        // the life of the conversation. Dropped deliberately (owner,
        // 2026-09-17).
        assert_eq!(asks[0].1, asks[1].1);
        assert_eq!(asks[1].1, "yuki: and now this one");
    }

    /// **The file, not this turn's copy.** A work turn appended to the same
    /// file after this turn read it; the trim must keep that, and the retry
    /// must be sent it.
    #[test]
    fn a_trim_keeps_what_another_turn_appended_after_this_one_read_the_file() {
        let before = a_long_conversation();
        let mut h = stored(&before);
        let sent = h.entries().to_vec();
        let (mut work, _) = History::open(h.path().to_path_buf()).unwrap();
        work.append([Entry::user("from the work turn")]).unwrap();

        let r = Scripted::new(vec![Err(TOO_LONG), Ok("ok")]);
        let (out, _) = ask_or_trim_once(
            &r,
            Some(&mut h),
            sent,
            "you are an agent",
            "yuki: and now this one",
            &[],
            None,
            &vilago_core::NoTools,
            &[],
            false,
        );
        out.unwrap();
        assert!(
            file(h.path())
                .iter()
                .any(|e| e.content == "from the work turn"),
            "{:?}",
            file(h.path())
        );
        assert_eq!(
            r.asks()[1].0,
            file(h.path()).len(),
            "the retry is sent what the file now holds"
        );
    }

    /// **Wrong in the safe direction.** Any other failure is the turn failing,
    /// and trimming on one would throw away a conversation because a key was
    /// bad.
    #[test]
    fn any_other_refusal_fails_the_turn_without_touching_the_conversation() {
        let before = a_long_conversation();
        let mut h = stored(&before);
        let r = Scripted::new(vec![Err("openrouter returned 401: invalid api key")]);
        let (out, dropped) = ask(&r, &mut h);
        let e = out.unwrap_err();
        assert!(format!("{e:#}").contains("401"), "the real error survives");
        assert!(dropped.is_empty(), "nothing was dropped");
        assert_eq!(file(h.path()), before, "and the file is untouched");
        assert_eq!(r.asks().len(), 1, "no retry");
    }

    /// **Once.** A second refusal wearing the same status is something else,
    /// and a loop here would halve a conversation to nothing while the room
    /// waited to find out.
    #[test]
    fn a_second_refusal_ends_the_turn_rather_than_trimming_again() {
        let before = a_long_conversation();
        let mut h = stored(&before);
        let r = Scripted::new(vec![Err(TOO_LONG), Err(TOO_LONG)]);
        let (out, dropped) = ask(&r, &mut h);
        assert!(format!("{:#}", out.unwrap_err()).contains("maximum context length"));
        assert_eq!(r.asks().len(), 2, "two asks, not three: {:?}", r.asks());

        // **And the halving survives the failure.** Discarding it would make a
        // conversation many times too big -- an agent moved to a model with a
        // smaller window -- fail identically for ever: load, refuse, halve,
        // refuse, throw the halving away, repeat. Kept, each turn makes
        // progress even though this one is lost.
        let kept = file(h.path());
        assert!(
            kept.len() < before.len() && !kept.is_empty(),
            "the trim stays on disk on the failing path: {} of {}",
            kept.len(),
            before.len()
        );
        assert_eq!(
            dropped.len() + kept.len(),
            before.len(),
            "and what went is still handed back to be summarised"
        );
    }

    /// An EMPTY conversation cannot be the thing that is too long, so there is
    /// nothing to drop and the refusal is the answer. Without this the loop
    /// would ask twice with the same empty list and report the same error one
    /// request later.
    #[test]
    fn an_empty_conversation_has_nothing_to_drop() {
        let mut h = stored(&[]);
        let r = Scripted::new(vec![Err("returned 400: input is too long")]);
        let (out, dropped) = ask(&r, &mut h);
        assert!(format!("{:#}", out.unwrap_err()).contains("too long"));
        assert_eq!(r.asks().len(), 1);
        assert!(dropped.is_empty(), "there was nothing to drop");
    }

    /// The ordinary turn: no refusal, no trim, and the file is not rewritten
    /// -- appended to by the caller, never replaced.
    #[test]
    fn a_turn_that_fits_is_not_trimmed_and_the_file_is_not_rewritten() {
        let before = a_long_conversation();
        let mut h = stored(&before);
        let was = inode(h.path());
        let r = Scripted::new(vec![Ok("sure")]);
        let (out, dropped) = ask(&r, &mut h);
        assert!(out.is_ok());
        assert!(dropped.is_empty());
        assert_eq!(file(h.path()), before, "untouched");
        assert_eq!(inode(h.path()), was, "not replaced by a rename");
        assert_eq!(r.asks().len(), 1);
    }

    /// **A turn with no stored conversation** -- triage, a rows turn, a note
    /// -- trims what it sends and writes nothing, and there is nothing to
    /// summarise because nothing was stored.
    #[test]
    fn with_no_stored_conversation_it_trims_what_it_sends_and_hands_back_nothing() {
        let before = a_long_conversation();
        let r = Scripted::new(vec![Err(TOO_LONG), Ok("ok")]);
        let (out, dropped) = ask_or_trim_once(
            &r,
            None,
            before.clone(),
            "you are an agent",
            "yuki: and now this one",
            &[],
            None,
            &vilago_core::NoTools,
            &[],
            false,
        );
        out.unwrap();
        let asks = r.asks();
        assert!(asks[1].0 < asks[0].0 && asks[1].0 > 0, "{asks:?}");
        assert!(dropped.is_empty());
    }

    // ---- the summary (#301) ------------------------------------------------

    /// One call, on nothing but what was dropped, and its text is the summary.
    #[test]
    fn a_summary_is_one_call_on_what_was_dropped() {
        let r = Scripted::new(vec![Ok("  you promised yuki the report by friday  ")]);
        let dropped = a_long_conversation();
        let s = summarise(&r, &dropped).unwrap();
        assert_eq!(s, "you promised yuki the report by friday");
        let asks = r.asks();
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0].0, 0, "no stored conversation is sent with it");
        for i in 0..6 {
            assert!(
                asks[0].1.contains(&format!("question {i}")),
                "{}",
                asks[0].1
            );
            assert!(asks[0].1.contains(&format!("answer {i}")), "{}", asks[0].1);
        }
    }

    /// **Refused on length itself: each half, then joined** -- three calls at
    /// most, each half sent only its own entries.
    #[test]
    fn a_summary_refused_for_length_is_made_from_the_two_halves() {
        let r = Scripted::new(vec![
            Err(TOO_LONG),
            Ok("the first half"),
            Ok("the second half"),
        ]);
        let dropped = a_long_conversation();
        let s = summarise(&r, &dropped).unwrap();
        assert_eq!(s, "the first half\n\nthe second half");
        let asks = r.asks();
        assert_eq!(asks.len(), 3);
        assert!(asks[1].1.contains("question 0") && !asks[1].1.contains("question 5"));
        assert!(asks[2].1.contains("question 5") && !asks[2].1.contains("question 0"));
    }

    /// **Past that, it gives up.** A half that is still too long is not split
    /// again, and any other failure -- or an empty reply -- is no summary.
    #[test]
    fn a_summary_that_fails_is_no_summary() {
        let dropped = a_long_conversation();
        let r = Scripted::new(vec![Err(TOO_LONG), Err(TOO_LONG)]);
        assert!(summarise(&r, &dropped).is_err());
        assert_eq!(r.asks().len(), 2, "the second half is never asked");

        let r = Scripted::new(vec![Err("returned 401: invalid api key")]);
        assert!(summarise(&r, &dropped).is_err());
        assert_eq!(r.asks().len(), 1, "only a length refusal is split");

        let r = Scripted::new(vec![Ok("   ")]);
        assert!(summarise(&r, &dropped).is_err(), "an empty reply");
    }

    fn a_key() -> InstanceKey {
        InstanceKey::new("yuki", "j1")
    }

    /// **After the turn: the summary goes at the head of the file**, marked
    /// as one, and what was appended while it was being written stays.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_summary_is_written_at_the_head_of_the_file() {
        let before = a_long_conversation();
        let mut h = stored(&before);
        let dropped = h.drop_oldest_half().unwrap();
        let first = h.entries().first().cloned();
        h.append([Entry::user("meanwhile")]).unwrap();

        let r = Scripted::new(vec![Ok("what went, in brief")]);
        summarise_what_was_dropped(
            r,
            dropped,
            h.path().to_path_buf(),
            first,
            a_key(),
            std::time::Duration::from_secs(10),
        )
        .await;

        let now = file(h.path());
        assert_eq!(now[0].role, "user");
        assert_eq!(
            now[0].content,
            format!("{SUMMARY_HEADER}\nwhat went, in brief")
        );
        assert_eq!(now.last().unwrap().content, "meanwhile");
    }

    /// **Another trim came first**: the head moved, and the summary -- of
    /// entries the file no longer starts after -- is discarded.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_summary_is_discarded_if_the_head_moved() {
        let mut h = stored(&a_long_conversation());
        let dropped = h.drop_oldest_half().unwrap();
        let stale = h.entries().first().cloned();
        h.drop_oldest_half().unwrap();
        let before = file(h.path());

        let r = Scripted::new(vec![Ok("what went, in brief")]);
        summarise_what_was_dropped(
            r,
            dropped,
            h.path().to_path_buf(),
            stale,
            a_key(),
            std::time::Duration::from_secs(10),
        )
        .await;
        assert_eq!(file(h.path()), before);
    }

    /// **Its own bound.** A summary that takes longer is abandoned and never
    /// written, even when the model answers afterwards.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_summary_past_its_bound_is_never_written() {
        let mut h = stored(&a_long_conversation());
        let dropped = h.drop_oldest_half().unwrap();
        let first = h.entries().first().cloned();
        let before = file(h.path());

        let r = std::sync::Arc::new(
            Scripted::new(vec![Ok("too late")]).slow(std::time::Duration::from_millis(400)),
        );
        summarise_what_was_dropped(
            r.clone(),
            dropped,
            h.path().to_path_buf(),
            first,
            a_key(),
            std::time::Duration::from_millis(50),
        )
        .await;
        // **Until the abandoned ask has returned** (#683): the summary's
        // blocking task holds a clone of `r` until the model answers, so one
        // holder means the late answer is in and anything it would write is
        // written. A fixed 700 ms passed whether or not it was.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::sync::Arc::strong_count(&r) > 1 {
            assert!(
                std::time::Instant::now() < until,
                "the abandoned ask never returned"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(r.asks().len(), 1, "the model was asked, and answered late");
        assert_eq!(file(h.path()), before);
    }

    // The call site -- the trim written before the retry, the summary after
    // the turn -- is run through `take_turn_on` in
    // `turn::a_turn_on_a_given_runtime`.

    /// **The previous summary is sent whole, apart from what came after it**
    /// (#540). It went in as one more entry cut to 2,000 characters, so each
    /// trim kept half of the last summary.
    #[test]
    fn the_previous_summary_is_sent_whole() {
        let long = format!("{SUMMARY_HEADER}\n{}", "kept ".repeat(1_000));
        let r = Scripted::new(vec![Ok("new summary")]);
        let got = summary_text(
            &r,
            &[Entry::summary(long.clone()), Entry::user("yuki: then this")],
        )
        .unwrap();
        assert_eq!(got, "new summary");
        let sent = &r.asks()[0].1;
        let body = long.trim_start_matches(SUMMARY_HEADER).trim();
        assert!(
            sent.starts_with(&format!("<previous-summary>\n{body}\n</previous-summary>")),
            "whole, and first: {} characters sent",
            sent.len()
        );
        assert!(sent.ends_with("ROOM: yuki: then this\n"), "{sent}");
    }

    /// **The arithmetic** (#540): bytes over 3.6, the reply's room capped at
    /// 16,384, and a quarter of what may be used kept, never over 20,000.
    #[test]
    fn the_window_arithmetic() {
        assert_eq!(estimate("", &[], &"x".repeat(36), 0), 10);
        assert_eq!(estimate("", &[], &"x".repeat(37), 0), 11, "rounded up");
        assert_eq!(estimate("", &[], "", 36), 10, "the tool definitions count");
        assert_eq!(
            estimate(&"s".repeat(36), &[], "", 0),
            10,
            "and the system prompt"
        );
        let big = vilago_core::Window {
            context: 200_000,
            max_output: Some(64_000),
        };
        assert_eq!(usable(big), 200_000 - RESERVE);
        assert_eq!(keep_tokens(big), 20_000);
        let small = vilago_core::Window {
            context: 32_000,
            max_output: Some(4_000),
        };
        assert_eq!(usable(small), 28_000);
        assert_eq!(keep_tokens(small), 7_000);
        let unsaid = vilago_core::Window {
            context: 8_000,
            max_output: None,
        };
        assert_eq!(
            usable(unsaid),
            6_000,
            "the reply's room is at most a quarter of a small window"
        );
    }

    /// **A compaction keeps the newest word for word and puts the summary of
    /// the rest first, archiving the rest** (#540).
    #[test]
    fn a_compaction_summarises_the_head_keeps_the_tail_and_archives_the_head() {
        let before: Vec<Entry> = (0..40)
            .map(|i| Entry::user(format!("m{i} {}", "x".repeat(3_600))))
            .collect();
        let h = stored(&before);
        let path = h.path().to_path_buf();
        // 52,500 less a 10,500 reply: 42,000 usable, so 10,500 kept -- 37,800
        // bytes, ten entries of about 3,609; the thirty before them fit one
        // summary call.
        let w = vilago_core::Window {
            context: 52_500,
            max_output: Some(10_500),
        };
        let r = Scripted::new(vec![Ok("the gist")]);
        assert!(compact(&r, &path, w).unwrap());
        let now = file(&path);
        assert!(now[0].is_summary(SUMMARY_HEADER));
        assert!(now[0].content.ends_with("the gist"), "{}", now[0].content);
        assert_eq!(&now[1..], &before[30..], "the newest ten, in order");
        let archived = History::open(History::archive_path(&path)).unwrap().0;
        assert_eq!(archived.entries(), &before[..30]);
        assert_eq!(r.asks().len(), 1);
    }

    /// **A head too big for one call is summarised in pieces, each given the
    /// summary so far** (#540).
    #[test]
    fn a_head_too_big_for_one_call_is_summarised_in_pieces_carrying_the_summary() {
        let before: Vec<Entry> = (0..12)
            .map(|i| Entry::user(format!("m{i} {}", "x".repeat(1_900))))
            .collect();
        let h = stored(&before);
        // 5,000 less a 1,000 reply: 4,000 usable, 1,000 kept, and pieces of
        // about 7,200 bytes.
        let w = vilago_core::Window {
            context: 5_000,
            max_output: Some(1_000),
        };
        let r = Scripted::new(vec![Ok("first"), Ok("second"), Ok("third"), Ok("fourth")]);
        assert!(compact(&r, h.path(), w).unwrap());
        let asks = r.asks();
        assert!(asks.len() >= 2, "{} calls", asks.len());
        assert!(!asks[0].1.contains("<previous-summary>"));
        assert!(
            asks[1]
                .1
                .starts_with("<previous-summary>\nfirst\n</previous-summary>"),
            "{}",
            &asks[1].1[..80]
        );
        let last = r.asks().len();
        let words = ["first", "second", "third", "fourth"][last - 1];
        assert!(file(h.path())[0].content.ends_with(words));
    }

    /// **One compaction of a file at a time**: answer and work share one, and
    /// a second finding it claimed leaves the file alone.
    #[test]
    fn a_second_compaction_of_the_same_file_does_nothing() {
        let before: Vec<Entry> = (0..10)
            .map(|i| Entry::user(format!("m{i} {}", "x".repeat(3_600))))
            .collect();
        let h = stored(&before);
        compacting().lock().unwrap().insert(h.path().to_path_buf());
        let w = vilago_core::Window {
            context: 2_000 + RESERVE,
            max_output: None,
        };
        let r = Scripted::new(vec![]);
        let got = compact(&r, h.path(), w);
        compacting().lock().unwrap().remove(h.path());
        assert!(!got.unwrap());
        assert!(r.asks().is_empty());
        assert_eq!(file(h.path()), before);
    }
}

/// **A work turn gets 200 tool calls, and any other 50** (#1646).
#[cfg(test)]
mod the_budgets {
    use super::*;
    use std::sync::Mutex;

    /// Records the budget and the kind of turn each ask is given.
    struct Budgets(Mutex<Vec<(u32, bool)>>);

    impl vilago_core::Runtime for Budgets {
        fn name(&self) -> &str {
            "budgets"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            self.0
                .lock()
                .unwrap()
                .push((ask.tool_budget, ask.work_turn));
            Ok(vilago_core::Answer {
                text: "ok".into(),
                added: Vec::new(),
                handle: None,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    #[test]
    fn a_work_turn_is_asked_with_200_calls_and_a_chat_turn_with_50() {
        let rt = Budgets(Mutex::new(Vec::new()));
        for work_turn in [true, false] {
            let (out, _) = ask_or_trim_once(
                &rt,
                None,
                Vec::new(),
                "you are an agent",
                "yuki: hello",
                &[],
                None,
                &vilago_core::NoTools,
                &[],
                work_turn,
            );
            out.unwrap();
        }
        assert_eq!(*rt.0.lock().unwrap(), [(200, true), (50, false)]);
    }
}

/// **Three closing notes too long, then a short one: the row is Closed**
/// (#1755). MEASURED on base, 14-19 Nov: 12 of a routed agent's 96 work turns
/// had `task_act` withheld after three closing notes over the limit, each a
/// little shorter, and ended with their rows Claimed.
#[cfg(test)]
mod a_long_closing_note {
    use crate::hermetic::{Install, Says};
    use crate::turn_types::Phase;
    use crate::work::{work_turn, Work};
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use vilago_tools::Requester;

    /// **A routed stand-in that closes its row**: each of `notes` in turn,
    /// through the turn's guard as the routed adapter calls a tool
    /// (`vilago-openai`): a withheld tool isn't run, and what the guard says
    /// is what the model reads.
    struct Closer {
        id: String,
        notes: Vec<String>,
        told: Mutex<Vec<String>>,
    }

    impl vilago_core::Runtime for Closer {
        fn name(&self) -> &str {
            "closer"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> anyhow::Result<vilago_core::Answer> {
            let own = Mutex::new(vilago_core::Repeats::default());
            let mut guard = ask.tools.guard().unwrap_or(&own).lock().unwrap();
            for note in &self.notes {
                let args = json!({"id": self.id, "act": "close", "note": note});
                let out = match guard.withheld("task_act") {
                    Some(why) => why,
                    None => {
                        let said = guard.after(
                            "task_act",
                            &args.to_string(),
                            ask.tools.call("task_act", &args),
                        );
                        for w in guard.newly_withheld() {
                            ask.tools.withheld(&w.tool, &w.describe());
                        }
                        said
                    }
                };
                self.told.lock().unwrap().push(out);
            }
            Ok(vilago_core::Answer {
                text: "done".into(),
                added: vec![
                    vilago_core::history::Entry::user(ask.message),
                    vilago_core::history::Entry::assistant("done"),
                ],
                handle: None,
                usage: None,
                tool_calls: self.notes.len() as u32,
            })
        }
    }

    /// A closing note of `n` characters: a summary, then the rest.
    fn note(n: usize) -> String {
        let head = "Done: the flaky test is fixed.\n\n";
        format!("{head}{}", "d".repeat(n - head.chars().count()))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn three_closing_notes_too_long_then_a_short_one_close_the_row() {
        let mut i = Install::new("long-closing-note", &[("yuki", &["j1"])]).await;
        let (inst, _) = i.agent("j1");
        let key = inst.key();
        let conv = crate::rooms::seat_of(&i.st.registry, &key).expect("a seat");
        let id = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv,
                by: Some(vilago_core::Party::Human {
                    human: inst.human.clone(),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("src/flaky.rs").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: key.clone(),
                },
                ..Default::default()
            })
            .unwrap()
            .id;
        let closer = Arc::new(Closer {
            id: id.0.clone(),
            notes: vec![note(780), note(610), note(566), note(120)],
            told: Mutex::default(),
        });
        let c = closer.clone();
        i.answer_with(
            move |_, phase| -> Arc<dyn vilago_core::Runtime + Send + Sync> {
                match phase {
                    Phase::Work { .. } => c.clone(),
                    _ => Arc::new(Says::new("")),
                }
            },
        );
        crate::work::as_if_its_wake_started_it(&i.home);
        work_turn(
            &Work {
                handed_on: false,
                home: i.home.clone(),
                accounts: i.accounts.clone(),
                st: Arc::new(i.st.clone()),
                key: key.clone(),
                requester: Some(Requester::Owner),
                unattended: false,
            },
            &id,
        )
        .await
        .expect("the work turn");
        crate::work::until_no_work_is_owed(&i.home).await;
        let told = closer.told.lock().unwrap().clone();
        let row = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.id == id)
            .unwrap();
        assert_eq!(row.state, vilago_core::State::Closed, "{told:#?}");
        assert_eq!(told.len(), 4);
        for (said, (n, cut)) in told.iter().zip([(780, 280), (610, 110), (566, 66)]) {
            assert!(
                said.starts_with(&format!(
                    "Your note is {n} characters and the limit is 500: cut {cut}, or put the rest"
                )),
                "{said}"
            );
            assert!(!said.contains("offered again"), "{said}");
        }
        assert!(told[3].contains("is now Closed"), "{}", told[3]);
    }
}

#[cfg(test)]
mod an_assumed_window {
    use super::*;

    /// **Said once for each agent and provider** (#2188), not on every turn:
    /// the line is for the operator who sets `context`, and a second one for
    /// the same pair says nothing new.
    #[test]
    fn is_said_once_for_each_agent_and_provider() {
        assert!(first_time("j1 on assumed-window-test-a"));
        assert!(!first_time("j1 on assumed-window-test-a"));
        assert!(first_time("j2 on assumed-window-test-a"));
        assert!(first_time("j1 on assumed-window-test-b"));
    }
}
