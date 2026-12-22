//! The seam between the harness and whatever runs a model.
//!
//! There are three implementations: the Claude Code CLI and the Codex CLI,
//! spawned by the harness, and `vilago-openai`'s `ChatCompletions`, called over
//! HTTP. This line used to say there was one, the Claude Code CLI (#586). The
//! difference that matters between them is not the flag names, it is **who
//! stores the conversation**:
//!
//! - The Claude Code CLI stores it. We hand it a session id, it loads the
//!   history itself, and we send only the message that just arrived.
//! - A plain HTTP API stores nothing. Every call carries the whole message
//!   list, and the harness is the only thing that has it.
//!
//! A seam built around session ids alone would fit the first and not the
//! second. So an [`Ask`] carries BOTH: an opaque handle for a runtime that
//! keeps the conversation, and the history for one that does not. Each
//! implementation uses the half it needs and ignores the other.
//!
//! Synchronous on purpose: running a turn is one blocking call to a process or
//! an HTTP endpoint, and making the trait async would force every
//! implementation and every fake through boxed futures for no gain.

use anyhow::Result;

/// One thing said earlier in this room.
#[derive(Clone, Debug, PartialEq)]
pub struct Exchange {
    /// What to call the speaker: a person's name, an agent's name, or an
    /// address when nobody has introduced them.
    pub speaker: String,
    pub text: String,
    /// True when this agent said it.
    pub ours: bool,
}

/// A tool as a runtime needs to see it: enough to offer it to a model.
///
/// Deliberately not [`vilago_tools::Tool`] — that carries a handler and an
/// authority, and neither is any of an adapter's business. This crate also sits
/// *below* `vilago-tools`, so it could not name that type even if it wanted to.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    /// JSON Schema for the arguments, rendered into whatever the runtime speaks.
    pub schema: serde_json::Value,
}

/// **What a tool call came to** (#1217), beside what the model is told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Came {
    Done,
    /// Refused, with its code: where the refusal was made, so two refusals
    /// for the same reason share it whatever names or counts their words carry.
    Refused(String),
    Failed,
}

/// What a tool call told the model, and what it came to (#1217).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Told {
    pub text: String,
    pub came: Came,
}

impl Told {
    pub fn done(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            came: Came::Done,
        }
    }
    pub fn refused(code: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            came: Came::Refused(code.into()),
        }
    }
    pub fn failed(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            came: Came::Failed,
        }
    }
}

/// **How many of a turn's tool calls are held back for recording an outcome.**
///
/// Two, not one. Closing a row needs its id, and an agent that has lost track
/// of which row it is on spends a `room_tasks` finding out -- so a reserve of
/// one leaves a turn able to look OR to record, and the failure it prevents
/// comes back one call later.
///
/// Here rather than in `vilago-tools` because it is part of the contract
/// [`ToolSurface::list_within`] describes, and an adapter has to know the
/// number to say it out loud. `vilago-openai` sits below the tool crate and
/// could not name it there.
pub const RESERVED_FOR_RECORDING: u32 = 2;

/// **What a turn is told at the edge of its reserve** (#1646), with `left`
/// calls left: a row's work turn, that its row's next turn picks up from what
/// it notes there; any other turn, to record what happened.
pub fn reserve_note(left: u32, work_turn: bool) -> String {
    if work_turn {
        format!(
            "[{left} tool call(s) left in this turn. Note what you've done and what's next on \
             the row: its next turn picks up from there.]"
        )
    } else {
        format!("[{left} tool call(s) left in this turn. Use them to record what happened.]")
    }
}

/// **How long before a work turn's ceiling it's told to note its progress**
/// (#1821): ten minutes, or a quarter of a shorter ceiling.
pub const NOTE_PROGRESS_BEFORE: std::time::Duration = std::time::Duration::from_secs(600);

/// [`NOTE_PROGRESS_BEFORE`], for a turn whose ceiling is `ceiling`.
pub fn note_progress_before(ceiling: std::time::Duration) -> std::time::Duration {
    NOTE_PROGRESS_BEFORE.min(ceiling / 4)
}

/// **What a work turn is told near its ceiling** (#1821), on a tool's
/// result, as [`reserve_note`] is near its budget: a stopped turn's work is
/// on its row only if it said it there.
pub fn time_left_note(left: std::time::Duration) -> String {
    let minutes = left.as_secs().div_ceil(60).max(1);
    format!(
        "[About {minutes} minute(s) left in this turn. Note on the row now what you've done and \
         what's next -- branch, head, what you checked -- in case it's stopped: its next turn \
         picks up from there.]"
    )
}

/// **Said once, near a work turn's end** (#1821): from `from` until its
/// `deadline`, the first tool result asked for gets [`time_left_note`]. Kept
/// by the surface a routed turn's calls go through ([`Until`]) and by the
/// session a spawned CLI's go through (`vilago-mcp`).
pub struct NearTheEnd {
    from: std::time::Instant,
    deadline: std::time::Instant,
    told: std::sync::atomic::AtomicBool,
}

impl NearTheEnd {
    pub fn new(from: std::time::Instant, deadline: std::time::Instant) -> Self {
        Self {
            from,
            deadline,
            told: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// The note, the first time it's asked from `from` on, before the
    /// deadline; `None` before, after, and every time after that.
    pub fn note(&self) -> Option<String> {
        let now = std::time::Instant::now();
        if now < self.from || now >= self.deadline {
            return None;
        }
        if self.told.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        Some(time_left_note(self.deadline - now))
    }

    /// `text`, with the note when it's due.
    pub fn after(&self, text: String) -> String {
        match self.note() {
            Some(n) => format!("{text}\n\n{n}"),
            None => text,
        }
    }
}

/// **The name that grants the provider's own web search** (#1119), in an
/// agent's `tools = [...]`: one with a list must name it, one with none has
/// it. Not a tool of the registry's -- the provider runs the search -- so no
/// call of it ever reaches the harness.
pub const WEB_SEARCH: &str = "web_search";

/// **How many searches one request may make** (#1119; deploy, 19 Dec):
/// OpenRouter's `max_uses`, which it enforces for its own engines and
/// forwards only to Anthropic's native search.
pub const WEB_SEARCHES_PER_REQUEST: u32 = 3;

/// **How many searches one turn may make** (#1119; deploy, 19 Dec), counted
/// from what each answer says ran ([`ToolSurface::searched`]); once made, the
/// search isn't offered again in that turn.
pub const WEB_SEARCHES_PER_TURN: u32 = 10;

/// **A search of the web a provider runs itself, offered to one request**
/// (#1119): OpenRouter's `openrouter:web_search` server tool. The model
/// decides whether to search; the provider searches and hands it the results
/// within the same request, so the harness sees no call -- only, after, how
/// many ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WebSearch {
    /// How many searches this request may make.
    pub max_uses: u32,
}

/// How a runtime reaches the harness's tools.
///
/// **A spawned runtime ignores this** — it gets tools over MCP and runs its own
/// loop, and the harness never sees the individual calls. **A routed runtime
/// has no process**, so the harness runs the loop and the adapter calls back
/// here once per invocation.
///
/// The authority check lives *below* this, in the registry's own entry point,
/// so an adapter cannot reach a handler another way.
pub trait ToolSurface: Send + Sync {
    fn list(&self) -> &[ToolDef];

    /// The tools to offer when only `left` calls of the budget remain.
    ///
    /// **The last calls of a turn are reserved for recording what happened.**
    /// The budget is otherwise spent first-come-first-served, and the one call
    /// a work turn must make -- moving its row -- is structurally the last
    /// thing it does. MEASURED 2026-09-15: j1 spent all 16 calls of a
    /// `TOOL_BUDGET` of 16 -- its value then -- hunting for a Go toolchain that
    /// was not installed,
    /// then had none left to fail the row, and `#t37` stayed Open. The turn
    /// most likely to exhaust the budget is the one that is failing, and
    /// failing is when recording the outcome matters most: a row that fails
    /// silently is indistinguishable from a row nobody started.
    ///
    /// Narrowing rather than warning, for the same reason the phases narrow:
    /// what a turn is told it can do is the only lever that does not depend on
    /// the model choosing well. It is also strictly gentler than the ceiling it
    /// replaces, which narrows to nothing.
    ///
    /// The default ignores `left`, so a surface with no notion of recording --
    /// [`NoTools`], a test fake -- behaves exactly as before.
    fn list_within(&self, _left: u32) -> &[ToolDef] {
        self.list()
    }

    /// Run one call and return what the model should be told, and what the
    /// call came to.
    ///
    /// Returns a [`Told`] and not a `Result` on purpose: **a refusal is a
    /// value, not an error.** The registry has already recorded it with its
    /// reason, and an adapter that turned a refusal into a failed turn would
    /// lose the distinction — which is n-way's #1069.
    ///
    /// **Required, with what it came to** (#1217): the turn's guard
    /// ([`Repeats`]) counts refusals, and a surface that said every call was
    /// done -- a default would -- would leave it counting nothing.
    fn call(&self, name: &str, args: &serde_json::Value) -> Told;

    /// **A tool this turn withheld, for the record** (deploy's review of
    /// #1217, m5): the harness's log and the timeline say which and why, so
    /// an operator sees why an agent stopped using it. Required: a wrapper
    /// that dropped it would leave it unsaid.
    fn withheld(&self, name: &str, why: &str);

    /// **The turn's guard, when the turn keeps one across its asks**
    /// (deploy's review of #1217, n5): a routed turn's retry after a
    /// too-long refusal is the same turn, so what it withheld stays withheld.
    /// `None` and the adapter keeps one per ask. Required, for the reason
    /// above.
    fn guard(&self) -> Option<&std::sync::Mutex<Repeats>>;

    /// **How long until this surface closes**, for a surface bound to a
    /// turn's deadline ([`Until`]); `None` for one that never closes.
    fn remaining(&self) -> Option<std::time::Duration> {
        None
    }

    /// **Whether this request may offer the provider's own web search**
    /// (#1119), and how many searches it may make. Asked every round, as
    /// [`list_within`](Self::list_within) is: what's left of the turn's
    /// searches decides it. `None`, the default: not offered. A wrapper
    /// passes it through.
    fn web_search(&self) -> Option<WebSearch> {
        None
    }

    /// **`n` more searches the provider ran for this turn** (#1119), from
    /// what an answer said. Nothing, by default. A wrapper passes it through.
    fn searched(&self, _n: u32) {}
}

/// **A tool surface that closes at a deadline** (#677): the turn's ceiling.
///
/// A routed turn runs inside `spawn_blocking`, which cannot be aborted, so
/// when the harness stops waiting for it the adapter's tool loop goes on --
/// calling tools as the same requester after the room has been told the turn
/// failed. Past the deadline this offers no tools, so the model's next answer
/// is text and the loop ends, and a call that arrives anyway is answered with
/// a refusal and not run.
///
/// **It closes on the turn's stop too** (#1296, step 1): a routed turn that
/// was stopped is dropped at once, and its loop goes on in the same way.
pub struct Until<'a> {
    inner: &'a dyn ToolSurface,
    deadline: std::time::Instant,
    stop: Option<crate::stop::Stop>,
    /// [`NearTheEnd`], for a work turn (#1821).
    near: Option<NearTheEnd>,
}

impl<'a> Until<'a> {
    pub fn new(inner: &'a dyn ToolSurface, deadline: std::time::Instant) -> Self {
        Self {
            inner,
            deadline,
            stop: None,
            near: None,
        }
    }

    /// **And tells the turn, once, from `from`, to note its progress**
    /// (#1821): a work turn's, near its deadline.
    pub fn telling_from(mut self, from: Option<std::time::Instant>) -> Self {
        self.near = from.map(|f| NearTheEnd::new(f, self.deadline));
        self
    }

    /// Closed as well once `stop` is stopped.
    pub fn stopping_on(mut self, stop: Option<crate::stop::Stop>) -> Self {
        self.stop = stop;
        self
    }

    fn stopped(&self) -> bool {
        self.stop
            .as_ref()
            .is_some_and(crate::stop::Stop::is_stopped)
    }

    fn closed(&self) -> bool {
        self.stopped() || std::time::Instant::now() >= self.deadline
    }
}

impl ToolSurface for Until<'_> {
    fn list(&self) -> &[ToolDef] {
        if self.closed() {
            &[]
        } else {
            self.inner.list()
        }
    }
    fn list_within(&self, left: u32) -> &[ToolDef] {
        if self.closed() {
            &[]
        } else {
            self.inner.list_within(left)
        }
    }
    fn call(&self, name: &str, args: &serde_json::Value) -> Told {
        if self.stopped() {
            return Told::refused(
                "turn-closed",
                format!(
                    "{name} was not run: this turn has been stopped. Do not call any more \
                     tools."
                ),
            );
        }
        if self.closed() {
            return Told::refused(
                "turn-closed",
                format!(
                    "{name} was not run: this turn's time ran out and it has been stopped. Do \
                     not call any more tools."
                ),
            );
        }
        let mut told = self.inner.call(name, args);
        if let Some(near) = &self.near {
            told.text = near.after(told.text);
        }
        told
    }
    fn withheld(&self, name: &str, why: &str) {
        self.inner.withheld(name, why)
    }
    fn guard(&self) -> Option<&std::sync::Mutex<Repeats>> {
        self.inner.guard()
    }
    fn remaining(&self) -> Option<std::time::Duration> {
        if self.stopped() {
            return Some(std::time::Duration::ZERO);
        }
        Some(
            self.deadline
                .saturating_duration_since(std::time::Instant::now()),
        )
    }
    /// None once closed, as no tool is offered then.
    fn web_search(&self) -> Option<WebSearch> {
        if self.closed() {
            None
        } else {
            self.inner.web_search()
        }
    }
    fn searched(&self, n: u32) {
        self.inner.searched(n)
    }
}

/// A tool surface with nothing on it, for tests and for a turn that offers none.
pub struct NoTools;

impl ToolSurface for NoTools {
    fn list(&self) -> &[ToolDef] {
        &[]
    }
    fn call(&self, name: &str, _args: &serde_json::Value) -> Told {
        Told::failed(format!("no such tool: {name}"))
    }
    fn withheld(&self, _name: &str, _why: &str) {}
    fn guard(&self) -> Option<&std::sync::Mutex<Repeats>> {
        None
    }
}

/// **A surface that keeps one guard for the whole turn** (deploy's review of
/// #1217, n5): a routed turn asks again after a too-long refusal, and what it
/// had withheld before stays withheld. **And counts what ran** (#1519 B2):
/// an ask after a tool ran isn't made again.
pub struct Guarded<'a> {
    inner: &'a dyn ToolSurface,
    repeats: std::sync::Mutex<Repeats>,
    ran: std::sync::atomic::AtomicU32,
}

impl<'a> Guarded<'a> {
    pub fn new(inner: &'a dyn ToolSurface) -> Self {
        Self {
            inner,
            repeats: std::sync::Mutex::new(Repeats::default()),
            ran: std::sync::atomic::AtomicU32::new(0),
        }
    }

    /// **How many calls reached a tool** through this surface: every one
    /// but a refusal, which ran nothing. A call that failed may have done
    /// part of its work, so it counts.
    pub fn ran(&self) -> u32 {
        self.ran.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl ToolSurface for Guarded<'_> {
    fn list(&self) -> &[ToolDef] {
        self.inner.list()
    }
    fn list_within(&self, left: u32) -> &[ToolDef] {
        self.inner.list_within(left)
    }
    fn call(&self, name: &str, args: &serde_json::Value) -> Told {
        let told = self.inner.call(name, args);
        if !matches!(told.came, Came::Refused(_)) {
            self.ran.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        told
    }
    fn withheld(&self, name: &str, why: &str) {
        self.inner.withheld(name, why)
    }
    fn guard(&self) -> Option<&std::sync::Mutex<Repeats>> {
        Some(&self.repeats)
    }
    fn remaining(&self) -> Option<std::time::Duration> {
        self.inner.remaining()
    }
    fn web_search(&self) -> Option<WebSearch> {
        self.inner.web_search()
    }
    fn searched(&self, n: u32) {
        self.inner.searched(n)
    }
}

/// One request to run a turn.
pub struct Ask<'a> {
    /// Framing that does not change between turns: who the agent is, who it
    /// belongs to, what its tools are for.
    pub system: &'a str,
    /// The message being answered, already labelled with its speaker.
    pub message: &'a str,
    /// Everything said before it, oldest first.
    ///
    /// A runtime that keeps the conversation itself needs this only when
    /// starting a new one. A runtime that keeps nothing needs it every time.
    pub history: &'a [Exchange],
    /// **The conversation the harness keeps for this agent**, when it keeps
    /// one.
    ///
    /// Empty on the FIRST turn in a room, and on every turn for a runtime that
    /// keeps its own conversation. Those are different situations with the same
    /// shape, and `history` is what covers the first: a conversation that has
    /// not started is seeded from what the room has recently said, and after
    /// that this carries it. So the two are not two ways to do one thing --
    /// one is the seed and one is the record.
    ///
    /// **Carries the tool exchanges, which `history` cannot.** A work turn's
    /// reasoning is mostly its tool calls, and an agent that cannot see what it
    /// already tried tries it again.
    pub conversation: &'a [crate::history::Entry],
    /// What the runtime gave us last time, if it gave us anything.
    ///
    /// Opaque here on purpose: for the Claude Code CLI it is a session id, and
    /// the harness must never depend on that being what it is.
    pub handle: Option<&'a str>,
    /// The tools this turn may use.
    ///
    /// Always supplied. A spawned runtime ignores it and lets its process reach
    /// the same registry over MCP; a routed runtime offers these to the model
    /// and calls back for each invocation.
    pub tools: &'a dyn ToolSurface,
    /// **Images that arrived with this message**, for a model that can look.
    ///
    /// Empty for almost every turn. Carried beside `message` rather than inside
    /// it because the wire wants a content ARRAY when there is an image and a
    /// plain string otherwise, and an adapter for a model that cannot see must
    /// be able to ignore these without having to parse the message apart again.
    ///
    /// **Only the arriving message's**, never the stored conversation's. An
    /// agent that saw a screenshot remembers it afterwards as
    /// `[an image: shot.png]`, which is what a person's memory of a chat is
    /// too -- and replaying a megabyte of base64 on every turn for the life of
    /// a conversation would cost more than the whole rest of the prompt.
    pub images: &'a [Seen],
    /// The most tool calls this turn may make through [`Ask::tools`] before
    /// the adapter must stop and answer with what it has.
    ///
    /// **It binds the surface, so it binds the runtimes that USE the
    /// surface.** An adapter that runs the tool loop itself -- every
    /// `Continuity::Harness` runtime -- must honour it, and one that ignores
    /// it does not conform. A runtime that keeps its own conversation reaches
    /// the registry by its own route (Claude Code over MCP) and is handed
    /// [`NoTools`]; this number is not a bound it is evading, it is a bound
    /// that does not describe it. The grant still applies to both, because
    /// that is enforced in the registry rather than here.
    ///
    /// What it bounds is COST, not runaways: a harness-run loop re-sends the
    /// whole conversation every round, so round N costs O(N) tokens.
    /// Termination is the adapter's own round cap, which is a different
    /// number and a different job.
    pub tool_budget: u32,
    /// **A row's work turn** (#1646), as against a chat answer: the harness
    /// gives it a larger budget, and at the reserve it is told that its row's
    /// next turn picks up from what it notes ([`reserve_note`]).
    pub work_turn: bool,
}

/// An image a turn may look at, ready for the wire.
///
/// Decoded and re-encoded by the harness rather than passed as a path: the
/// adapter may be talking to a server on another machine, and a routed agent
/// has no filesystem at all.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    /// `image/png`, `image/jpeg`. What the `data:` URI declares.
    pub media_type: String,
    /// The bytes, base64, without the `data:` prefix.
    pub base64: String,
    /// What it is called, so a refusal or a log can name it.
    pub name: String,
}

/// What a turn produced.
///
/// Debug because an adapter author writing tests reaches for unwrap_err, and a
/// Result<Answer, _> cannot be unwrapped without it.
#[derive(Debug)]
pub struct Answer {
    pub text: String,
    /// **What this turn added to the conversation**, for the harness to append.
    ///
    /// The turn as SENT and as answered -- the message the model was given, the
    /// tool calls it asked for, their results, and what it finally said. Not
    /// what the room saw: the transport is lossy (dc-core truncates at 38 lines
    /// and appends `[...]`, MEASURED on a 2,429-character reply cut to 2,208),
    /// and a model reading a mangled version of its own prior turn for ever is
    /// a silent failure.
    ///
    /// **The adapter reports; the harness writes.** An adapter that appended to
    /// the file itself would be a vendor holding the transcript, which is the
    /// thing `docs/architecture.md` §1 exists to prevent. Empty from a runtime
    /// that keeps its own conversation -- it has already stored it.
    pub added: Vec<crate::history::Entry>,
    /// A handle to store and hand back next time, for a runtime that keeps the
    /// conversation. `None` from a runtime that does not.
    pub handle: Option<String>,
    /// What it cost, if the runtime said.
    ///
    /// [`crate::Usage`] is already disjoint by construction, and `billable()`
    /// there deliberately excludes cache reads — MEASURED in n-way, one turn
    /// read 2,376,988 input tokens of which six were fresh. Each adapter
    /// normalises into those fields at its own edge, once.
    ///
    /// `None` means **this adapter does not report usage**, which is not the
    /// same claim as zero. Reporting zeros for "unknown" is an inference
    /// dressed as an observation, and it would be summed into a budget as
    /// though it were measured.
    pub usage: Option<crate::Usage>,
    /// Tool calls made **through [`Ask::tools`]**.
    ///
    /// A spawned runtime reports 0, and that is exact rather than unknown: its
    /// process reaches the registry over MCP and never calls back here. So this
    /// is not a count of everything the agent did — for that, ask the MCP
    /// server, which is the transport those went through.
    pub tool_calls: u32,
}

/// Who keeps the conversation between turns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Continuity {
    /// The runtime does. Send the new message; send history only to start.
    Runtime,
    /// The harness does. Send the whole history every time.
    Harness,
}

/// **How a runtime's tools reach it**, which decides what can be asked of it.
///
/// Not a preference: it is the difference between a bound the caller enforces
/// and one it cannot. `TOOL_BUDGET` says so in as many words -- *"Routed
/// runtimes only... A runtime that keeps its own conversation reaches the
/// registry over MCP and never touches that surface, so this does not apply to
/// it and is not a bound it evades."*
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolReach {
    /// Through [`Ask::tools`]. The caller runs the loop, counts each call and
    /// stops offering tools at the budget.
    Surface,
    /// By the runtime's own route -- a spawned CLI dialling the MCP socket.
    /// [`Ask::tools`] is [`NoTools`] and [`Ask::tool_budget`] does not apply,
    /// so a count or a ceiling expressed against that surface is not a
    /// property this runtime has.
    OutOfBand,
}

/// **The model service refused this runtime's credential** (#587): HTTP 401
/// from the API, or the CLI's report of one.
///
/// A type rather than a phrase, so the turn's failure path asks
/// `downcast_ref::<LoginRefused>()` instead of searching the reason for one
/// vendor's wording. It survives `.context(...)` on the way up. It displays as
/// the text the failed turn always had, so the room and the log read as
/// before.
///
/// Every runtime produces it: the routed adapter for a 401, Claude Code from
/// its result's `api_error_status`, and Codex from its `turn.failed` event.
/// It was Claude Code's alone, so a routed key or a codex login that stopped
/// working reached the room as a generic failure.
#[derive(Debug)]
pub struct LoginRefused(pub String);

impl std::fmt::Display for LoginRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LoginRefused {}

/// **The request was larger than the model's window** (#587).
///
/// The routed adapter makes it from the provider's refusal, where the wording
/// lives; the shared trim-and-retry asks for the type. It was a phrase match
/// the harness imported from the OpenAI adapter and applied itself. Displays
/// as the refusal did.
#[derive(Debug)]
pub struct TooMuchContext(pub String);

impl std::fmt::Display for TooMuchContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TooMuchContext {}

/// **The last two calls a turn made, to notice the same call made a third
/// time** (#545; shared since #589). Held per turn by whatever runs the tool
/// calls -- the routed adapter's loop, and the MCP server a spawned CLI calls
/// -- so both tell the model the same thing in the same words.
///
/// **And the tools the turn has withheld** (#1217). MEASURED on home,
/// 2026-10-24: in one turn, a routed j1 sent a refused `take_on` 48 times in
/// about four minutes, then `assign_task` 37 times; its room's conversation
/// held 122 refused `take_on`s in all, and the #545 note was said 85 times to
/// no effect. So a tool refused again and again is no longer run this turn:
/// refused [`REFUSED_IN_A_ROW`] times running for one reason (its code),
/// failed [`FAILED_IN_A_ROW`] times running, or one whose last call was
/// refused when the turn reaches [`REFUSALS_IN_A_TURN`]. Only what was refused
/// or failed counts: an identical call that is done -- a poll -- is called
/// again on purpose.
///
/// **Calls made at once can overshoot** (deploy's review, n4): a spawned CLI
/// may send several before the first is answered, and each that was already
/// running is counted when it ends, so a tool can be refused a call or two
/// past its threshold before it is withheld.
#[derive(Debug, Default)]
pub struct Repeats {
    last_two: Vec<(String, String, String)>,
    /// Per tool, its refusals or failures in a row: their code (`None` for a
    /// failure, which has none), how many, and the first one's words.
    in_a_row: std::collections::HashMap<String, (Option<String>, u32, String)>,
    /// This turn's refusals and failures, of any tool.
    refusals: u32,
    /// Each tool whose last call was refused or failed: its code (`None` for
    /// a failure) and that call's words. One whose next call is done leaves
    /// it (deploy's review, M1).
    refused: std::collections::BTreeMap<String, (Option<String>, String)>,
    /// The tools withheld for the rest of the turn, and why, in words.
    withheld: std::collections::BTreeMap<String, String>,
    /// What was withheld since it was last asked, for the record (m5).
    newly: Vec<Withheld>,
}

/// **Refused this many times running for one reason**, a tool is withheld
/// for the rest of the turn (#1217).
pub const REFUSED_IN_A_ROW: u32 = 3;

/// **What a refusal's code starts with when the next call can fix it**
/// (#1755): the call was refused for something in its own arguments that
/// rewording changes -- today, a note over its limit -- not for who asked,
/// which row, or an act its row can't take.
pub const FIXABLE: &str = "fixable:";

/// Whether a refusal's `code` is one the next call can fix ([`FIXABLE`]).
pub fn is_fixable(code: &str) -> bool {
    code.starts_with(FIXABLE)
}

/// **The tools a fixable refusal doesn't count towards the same-reason
/// streak for** (#1755): `task_act`, which is how a work turn ends its row,
/// as [`CAPPED_LATER`] gives it more room for the same reason. MEASURED on
/// base, 14-19 Nov: 12 of a routed agent's 96 work turns had `task_act`
/// withheld after three notes over the limit, each a little shorter, and
/// ended with their rows Claimed. Its retries are still bounded by the
/// turn's tool budget and by [`REFUSALS_IN_A_TURN`]'s cap, which counts
/// them, at `task_act`'s share.
pub const SPARED_FROM_THE_STREAK: &[&str] = &["task_act"];

/// **Failed this many times running, for any reason**: a failure has no code,
/// so it is counted coarsely and given more (deploy's review of #1217).
pub const FAILED_IN_A_ROW: u32 = 5;

/// **This many refusals or failures in a turn, of any tools**, and every tool
/// whose last call was refused is withheld: one at a time, a model can hop
/// from one refused tool to the next (deploy's review of #1217).
pub const REFUSALS_IN_A_TURN: u32 = 10;

/// **Withheld by the cap only later** (deploy's review, M1, and its
/// re-check): `task_act` is how a work turn ends its row, and the last calls
/// of a routed turn are narrowed to recording tools, so it gets more room. Not
/// none: a model guessing acts on one row is stopped by this, and a
/// `task_act` that works leaves the cap's list at once.
pub const CAPPED_LATER: &[(&str, u32)] = &[("task_act", 20)];

/// The cap a tool is withheld at.
fn cap_of(tool: &str) -> u32 {
    CAPPED_LATER
        .iter()
        .find(|(t, _)| *t == tool)
        .map_or(REFUSALS_IN_A_TURN, |(_, n)| *n)
}

/// What a withheld tool's record starts with, so a reader of the record can
/// tell it from a call (#1227's re-check, n4).
pub const WITHHELD_RECORD: &str = "withheld for the rest of the turn:";

/// **What a withheld tool's line ends with** (#1217; #1816): who learns
/// what failed, and how. An answer turn's reply tells its person. A work
/// turn's reply isn't sent, so what it couldn't do goes in its row's note --
/// and with `task_act` itself withheld it can't, so the turn ends there and
/// its row carries on in the next, which is told why (`work::carries_on`).
fn tell_your_person(tools: &[&str]) -> &'static str {
    if tools.contains(&"task_act") {
        "If this is a work turn, end it here: its row carries on in its next turn, which is \
         told this one couldn't record its work. If not, tell your person what you couldn't \
         do, and why."
    } else {
        "Tell your person what you couldn't do, and why: in a work turn, in the row's note \
         when you close or fail it."
    }
}

/// **A tool the turn withheld**, for the harness's log and the timeline
/// (deploy's review, m5): which, its code (`failed` for failures), how many
/// times -- running, or in the turn when the cap withheld it -- and the words
/// it was withheld for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Withheld {
    pub tool: String,
    pub code: String,
    pub count: u32,
    pub why: String,
    /// Withheld by the cap, so `count` is the turn's refusals and failures.
    pub by_cap: bool,
}

impl Withheld {
    /// One line for the record.
    pub fn describe(&self) -> String {
        let counted = if self.by_cap {
            format!("{} refusals or failures this turn", self.count)
        } else {
            format!("{} running", self.count)
        };
        format!(
            "{WITHHELD_RECORD} {} {} (code {}, {counted})",
            self.tool, self.why, self.code
        )
    }
}

/// The first line of what a call was told, as the reason it is withheld for.
fn one_line(out: &str) -> String {
    let l = out.lines().next().unwrap_or("").trim();
    match l.char_indices().nth(200) {
        Some((at, _)) => format!("{}…", &l[..at]),
        None => l.to_string(),
    }
}

impl Repeats {
    /// What a call of `name` is told instead of being run, once the turn has
    /// withheld it (#1217).
    pub fn withheld(&self, name: &str) -> Option<String> {
        self.withheld.get(name).map(|why| {
            format!(
                "[{name} was not run: it {why}, so it isn't offered again this turn. {}]",
                tell_your_person(&[name])
            )
        })
    }

    /// What was withheld since this was last asked, each once (m5).
    pub fn newly_withheld(&mut self) -> Vec<Withheld> {
        std::mem::take(&mut self.newly)
    }

    /// What `told` says, the result of calling `name` with `raw_args`, with a
    /// note added when the two calls before it were the same call with the
    /// same result. Only calls that ran belong here: a call refused before it
    /// ran -- its arguments not JSON, or cut off -- is not a repeat of
    /// anything.
    ///
    /// **And counted, when it was refused or failed** (#1217): the call that
    /// withholds its tool is told so, with why.
    pub fn after(&mut self, name: &str, raw_args: &str, told: Told) -> String {
        let Told { text: out, came } = told;
        let this = (name.to_string(), raw_args.to_string(), out.clone());
        let again = self.last_two.len() == 2 && self.last_two.iter().all(|r| *r == this);
        self.last_two.push(this);
        if self.last_two.len() > 2 {
            self.last_two.remove(0);
        }
        let mut said = if again {
            format!("{out}\n\n{THIRD_IDENTICAL_CALL}")
        } else {
            out.clone()
        };
        let code = match came {
            // Done ends its run, and it is no longer a tool that refused
            // (deploy's review, M1).
            Came::Done => {
                self.in_a_row.remove(name);
                self.refused.remove(name);
                return said;
            }
            Came::Refused(code) => Some(code),
            Came::Failed => None,
        };
        let words = one_line(&out);
        self.refusals += 1;
        self.refused
            .insert(name.to_string(), (code.clone(), words.clone()));
        // **A refusal the next call can fix doesn't count towards the
        // streak, for the tools it spares** (#1755): neither counted nor
        // ending one, so a refusal that can't be fixed still meets the ones
        // before it. The cap below still counts it.
        let spared =
            code.as_deref().is_some_and(is_fixable) && SPARED_FROM_THE_STREAK.contains(&name);
        let (n, failed, first) = if spared {
            (0, false, String::new())
        } else {
            let run = self
                .in_a_row
                .entry(name.to_string())
                .or_insert_with(|| (code.clone(), 0, words.clone()));
            if run.0 != code {
                *run = (code.clone(), 0, words.clone());
            }
            run.1 += 1;
            (run.1, run.0.is_none(), run.2.clone())
        };
        let limit = if failed {
            FAILED_IN_A_ROW
        } else {
            REFUSED_IN_A_ROW
        };
        if !spared && n >= limit && !self.withheld.contains_key(name) {
            let why = if failed {
                format!("failed {n} times running ({first})")
            } else {
                format!("was refused {n} times running for the same reason ({first})")
            };
            said = format!(
                "{said}\n\n[{name} {why}, so it isn't offered again this turn. {}]",
                tell_your_person(&[name])
            );
            self.newly.push(Withheld {
                tool: name.to_string(),
                code: code.unwrap_or_else(|| "failed".into()),
                count: n,
                why: why.clone(),
                by_cap: false,
            });
            self.withheld.insert(name.to_string(), why);
        }
        if self.refusals >= REFUSALS_IN_A_TURN {
            let total = self.refusals;
            let newly: Vec<(String, Option<String>, String)> = self
                .refused
                .iter()
                .filter(|(tool, _)| !self.withheld.contains_key(*tool) && total >= cap_of(tool))
                .map(|(tool, (code, words))| {
                    let what = if code.is_none() {
                        "failed"
                    } else {
                        "was refused"
                    };
                    let why = format!(
                        "{what} ({words}) in a turn that has had {total} refused or failed calls"
                    );
                    (tool.clone(), code.clone(), why)
                })
                .collect();
            for (tool, code, why) in &newly {
                self.withheld.insert(tool.clone(), why.clone());
                self.newly.push(Withheld {
                    tool: tool.clone(),
                    code: code.clone().unwrap_or_else(|| "failed".into()),
                    count: total,
                    why: why.clone(),
                    by_cap: true,
                });
            }
            let names: Vec<&str> = newly.iter().map(|(tool, _, _)| tool.as_str()).collect();
            let (them, are) = match names.as_slice() {
                [] => (String::new(), ""),
                [one] => (one.to_string(), "isn't"),
                many => (many.join(", "), "aren't"),
            };
            if !names.is_empty() {
                said = format!(
                    "{said}\n\n[this turn has had {total} refused or failed calls, so {them} \
                     {are} offered again this turn. {}]",
                    tell_your_person(&names)
                );
            }
        }
        said
    }
}

/// What a third identical call with the same result is told (#545).
pub const THIRD_IDENTICAL_CALL: &str =
    "[this is the third identical call with the same result; it will not change by asking again]";

pub trait Runtime: Send + Sync {
    /// For logs and for the timeline: which runtime answered.
    fn name(&self) -> &str;
    fn continuity(&self) -> Continuity;
    fn ask(&self, ask: Ask<'_>) -> Result<Answer>;

    /// **Required, with no default.** A default of `Surface` was the first
    /// cut, and review named what it costs: a THIRD spawned runtime that
    /// forgets to override it compiles clean and gets a report whose three
    /// surface checks read Pass or UNRUN for reasons that are all false. The
    /// doc for `Codex` already says it is "a second spawned runtime, not the
    /// first", so a third is expected rather than hypothetical.
    ///
    /// Making it required turns that into a compile error. It cannot force the
    /// right answer -- an adapter can still declare the wrong one -- but it
    /// forces an answer, which is the part that was being skipped.
    fn tool_reach(&self) -> ToolReach;

    /// **The model's window, when it is known** (#540): what a routed turn
    /// checks its conversation against before it is sent, and when it is
    /// compacted. `None` -- every spawned runtime, which keeps and compacts
    /// its own conversation, and a routed model nothing is known about. For a
    /// routed one the turn then assumes a window of its own
    /// (`turn_routed::FALLBACK_WINDOW`, #2188); a spawned one is left to its
    /// own compaction.
    fn window(&self) -> Option<Window> {
        None
    }
}

/// **A model's window, in tokens** (#540), from the provider's model list
/// (#539).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// The whole window: prompt plus reply.
    pub context: u64,
    /// The most it writes in one reply, when the list says.
    pub max_output: Option<u64>,
}

/// **A shared runtime is a runtime** (#348): a routed turn and the summary of
/// what its trim dropped use one, and a test hands a turn one it keeps a handle
/// on to read back what was asked.
impl<T: Runtime + ?Sized> Runtime for std::sync::Arc<T> {
    fn name(&self) -> &str {
        (**self).name()
    }
    fn continuity(&self) -> Continuity {
        (**self).continuity()
    }
    fn ask(&self, ask: Ask<'_>) -> Result<Answer> {
        (**self).ask(ask)
    }
    fn tool_reach(&self) -> ToolReach {
        (**self).tool_reach()
    }
    /// Forwarded, never left to the default: a shared routed runtime
    /// answering `None` would switch the fit check off with nothing saying
    /// so (#540).
    fn window(&self) -> Option<Window> {
        (**self).window()
    }
}

/// A runtime that runs no model, for tests.
///
/// It records what it was asked so a test can assert on the two things that
/// actually differ between implementations: whether history was sent, and
/// whether a handle came back.
pub struct Fake {
    pub reply: String,
    pub continuity: Continuity,
    pub asked: std::sync::Mutex<Vec<FakeAsk>>,
    /// Tool calls to make before replying, in order.
    ///
    /// This is what makes a harness-run tool loop testable without paying a
    /// model: a routed adapter's distinguishing behaviour is that it calls back
    /// once per invocation and stops at the budget, and both are assertions a
    /// test can make against this.
    pub calls: Vec<(String, serde_json::Value)>,
    /// What to report as usage, or `None` to behave like an adapter that does
    /// not report any.
    pub usage: Option<crate::Usage>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FakeAsk {
    pub system: String,
    pub message: String,
    pub history: Vec<Exchange>,
    pub handle: Option<String>,
    /// The tools that were on offer, by name.
    pub tools_offered: Vec<String>,
    /// What it was shown, so a test can assert an image reached the adapter.
    pub images: Vec<Seen>,
    pub tool_budget: u32,
    /// Whether it was a row's work turn (#1646).
    pub work_turn: bool,
    /// What each call returned, in the order they were made.
    pub tool_results: Vec<String>,
}

impl Fake {
    pub fn new(reply: &str, continuity: Continuity) -> Self {
        Self {
            reply: reply.to_string(),
            continuity,
            asked: std::sync::Mutex::new(Vec::new()),
            calls: Vec::new(),
            usage: None,
        }
    }

    /// Make these tool calls before replying.
    pub fn calling(mut self, calls: Vec<(&str, serde_json::Value)>) -> Self {
        self.calls = calls.into_iter().map(|(n, a)| (n.to_string(), a)).collect();
        self
    }

    pub fn reporting(mut self, usage: crate::Usage) -> Self {
        self.usage = Some(usage);
        self
    }

    pub fn asks(&self) -> Vec<FakeAsk> {
        self.asked.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl Runtime for Fake {
    fn name(&self) -> &str {
        "fake"
    }
    fn continuity(&self) -> Continuity {
        self.continuity
    }
    /// The harness-run loop's stand-in, so its tools arrive through `Ask`.
    fn tool_reach(&self) -> ToolReach {
        ToolReach::Surface
    }
    fn ask(&self, ask: Ask<'_>) -> Result<Answer> {
        // Stop at the budget rather than running the whole script: an adapter
        // that ignores the ceiling does not conform, and this is the fake that
        // proves a test can tell.
        let mut results = Vec::new();
        for (name, args) in self.calls.iter().take(ask.tool_budget as usize) {
            results.push(ask.tools.call(name, args).text);
        }
        self.asked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(FakeAsk {
                system: ask.system.to_string(),
                message: ask.message.to_string(),
                history: ask.history.to_vec(),
                handle: ask.handle.map(str::to_string),
                tools_offered: ask.tools.list().iter().map(|t| t.name.clone()).collect(),
                images: ask.images.to_vec(),
                tool_budget: ask.tool_budget,
                work_turn: ask.work_turn,
                tool_results: results.clone(),
            });
        Ok(Answer {
            added: Vec::new(),
            text: self.reply.clone(),
            handle: match self.continuity {
                // A runtime that keeps the conversation hands back something to
                // resume it with; one that does not has nothing to hand back.
                Continuity::Runtime => Some(
                    ask.handle
                        .map(str::to_string)
                        .unwrap_or_else(|| "h1".into()),
                ),
                Continuity::Harness => None,
            },
            usage: self.usage,
            tool_calls: results.len() as u32,
        })
    }
}

/// What to send as history, given who keeps the conversation.
///
/// The one rule the harness needs and the one place it is decided: a runtime
/// that keeps the conversation is told the history only when there is no handle
/// to resume, because re-sending it to a live session would duplicate
/// everything it already has.
pub fn history_to_send<'a>(
    continuity: Continuity,
    handle: Option<&str>,
    history: &'a [Exchange],
) -> &'a [Exchange] {
    match continuity {
        Continuity::Harness => history,
        Continuity::Runtime if handle.is_none() => history,
        Continuity::Runtime => &[],
    }
}

/// **A surface past its deadline offers nothing and runs nothing** (#677).
#[cfg(test)]
mod until_a_deadline {
    use super::*;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// One tool, and every call made through it.
    struct One {
        defs: Vec<ToolDef>,
        ran: Mutex<Vec<String>>,
    }

    impl One {
        fn new() -> Self {
            One {
                defs: vec![ToolDef {
                    name: "remember".into(),
                    description: "d".into(),
                    schema: serde_json::json!({}),
                }],
                ran: Mutex::new(Vec::new()),
            }
        }
    }

    impl ToolSurface for One {
        fn list(&self) -> &[ToolDef] {
            &self.defs
        }
        fn call(&self, name: &str, _args: &serde_json::Value) -> Told {
            self.ran.lock().unwrap().push(name.to_string());
            Told::done("done")
        }
        fn withheld(&self, _name: &str, _why: &str) {}
        fn guard(&self) -> Option<&Mutex<Repeats>> {
            None
        }
    }

    /// **Through the surface a routed turn's calls go through**: its first
    /// result in the window carries the note.
    #[test]
    fn until_tells_a_turn_in_its_window() {
        let now = Instant::now();
        let fake = One::new();
        let u = Until::new(&fake, now + Duration::from_secs(300))
            .telling_from(Some(now - Duration::from_secs(1)));
        let first = u.call("remember", &serde_json::json!({}));
        assert!(
            first.text.contains("minute(s) left in this turn"),
            "{}",
            first.text
        );
        let second = u.call("remember", &serde_json::json!({}));
        assert!(
            !second.text.contains("left in this turn"),
            "{}",
            second.text
        );
        let quiet = Until::new(&fake, now + Duration::from_secs(300));
        assert!(!quiet
            .call("remember", &serde_json::json!({}))
            .text
            .contains("left in this turn"));
    }

    #[test]
    fn before_its_deadline_it_is_the_surface_it_wraps() {
        let inner = One::new();
        let u = Until::new(&inner, Instant::now() + Duration::from_secs(60));
        assert_eq!(u.list().len(), 1);
        assert_eq!(u.list_within(5).len(), 1);
        assert_eq!(u.call("remember", &serde_json::json!({})).text, "done");
        assert_eq!(*inner.ran.lock().unwrap(), vec!["remember".to_string()]);
        assert!(u.remaining().unwrap() > Duration::from_secs(50));
    }

    #[test]
    fn past_its_deadline_it_offers_nothing_and_runs_nothing() {
        let inner = One::new();
        let u = Until::new(&inner, Instant::now() - Duration::from_millis(1));
        assert!(u.list().is_empty(), "no tools offered");
        assert!(u.list_within(5).is_empty(), "no tools offered");
        let told = u.call("remember", &serde_json::json!({})).text;
        assert!(told.contains("was not run"), "{told}");
        assert!(inner.ran.lock().unwrap().is_empty(), "the tool did not run");
        assert_eq!(u.remaining(), Some(Duration::ZERO));
    }

    /// **A stopped turn's surface closes before its deadline** (#1296, step 1):
    /// open until the stop, then nothing offered and nothing run.
    #[test]
    fn a_stop_closes_it_before_its_deadline() {
        let inner = One::new();
        let stop = crate::stop::Stop::new();
        let u = Until::new(&inner, Instant::now() + Duration::from_secs(60))
            .stopping_on(Some(stop.clone()));
        assert_eq!(u.list().len(), 1, "open before the stop");
        stop.stop(crate::stop::Cause {
            by: "Yuki".into(),
            how: crate::stop::How::Cancelled,
        });
        assert!(u.list().is_empty(), "no tools offered");
        assert!(u.list_within(5).is_empty(), "no tools offered");
        let told = u.call("remember", &serde_json::json!({})).text;
        assert!(told.contains("has been stopped"), "{told}");
        assert!(inner.ran.lock().unwrap().is_empty(), "the tool did not run");
        assert_eq!(u.remaining(), Some(Duration::ZERO));
    }

    /// A surface offering three searches a request, and the searches it was
    /// told ran.
    struct Searching(std::sync::atomic::AtomicU32);

    impl ToolSurface for Searching {
        fn list(&self) -> &[ToolDef] {
            &[]
        }
        fn call(&self, _name: &str, _args: &serde_json::Value) -> Told {
            Told::done("done")
        }
        fn withheld(&self, _name: &str, _why: &str) {}
        fn guard(&self) -> Option<&Mutex<Repeats>> {
            None
        }
        fn web_search(&self) -> Option<WebSearch> {
            Some(WebSearch { max_uses: 3 })
        }
        fn searched(&self, n: u32) {
            self.0.fetch_add(n, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// **The web search passes through the turn's wrappers** (#1119): what
    /// the surface offers, and the searches an answer said ran, each way. A
    /// closed turn offers none, as it offers no tool.
    #[test]
    fn the_web_search_passes_through_the_turns_wrappers() {
        let inner = Searching(std::sync::atomic::AtomicU32::new(0));
        let u = Until::new(&inner, Instant::now() + Duration::from_secs(60));
        let g = Guarded::new(&u);
        assert_eq!(g.web_search(), Some(WebSearch { max_uses: 3 }));
        g.searched(2);
        assert_eq!(inner.0.load(std::sync::atomic::Ordering::SeqCst), 2);
        let closed = Until::new(&inner, Instant::now() - Duration::from_millis(1));
        assert_eq!(closed.web_search(), None, "offered past the deadline");
        assert_eq!(NoTools.web_search(), None);
    }
}

/// **A tool refused again and again is withheld for the rest of the turn**
/// (#1217). MEASURED on home, 2026-10-24: a routed model sent one refused
/// `take_on` 122 times in a room, and the #545 note was said 85 times to no
/// effect.
#[cfg(test)]
mod a_refused_tool {
    use super::*;

    fn refused(code: &str, text: &str) -> Told {
        Told::refused(code, text)
    }

    /// Three in a row for one reason, whatever their words: withheld, and the
    /// third is told so, in the first refusal's words, cut to one line.
    #[test]
    fn three_refusals_running_for_one_reason_withhold_it() {
        let mut r = Repeats::default();
        let code = "tasks.rs:1257";
        let a = r.after(
            "take_on",
            "{1}",
            refused(
                code,
                "options are for a decision, and this verb is do\nand more",
            ),
        );
        let b = r.after(
            "take_on",
            "{2}",
            refused(
                code,
                "options are for a decision, and this verb is find_out",
            ),
        );
        assert!(r.withheld("take_on").is_none(), "not after two");
        assert!(
            !a.contains("offered again") && !b.contains("offered again"),
            "{b}"
        );
        let c = r.after(
            "take_on",
            "{3}",
            refused(code, "options are for a decision, and this verb is answer"),
        );
        assert!(c.starts_with("options are for a decision, and this verb is answer"));
        assert!(
            c.contains("take_on was refused 3 times running for the same reason"),
            "{c}"
        );
        assert!(
            c.contains("this verb is do"),
            "the first refusal's words: {c}"
        );
        assert!(!c.contains("and more"), "cut to one line: {c}");
        assert!(c.contains("isn't offered again this turn"), "{c}");
        assert!(c.contains("Tell your person what you couldn't do"), "{c}");
        let w = r.withheld("take_on").expect("withheld");
        assert!(w.contains("take_on was not run"), "{w}");
        assert!(w.contains("this verb is do"), "{w}");
        assert!(w.contains("Tell your person what you couldn't do"), "{w}");
        assert!(r.withheld("assign_task").is_none(), "only the tool refused");
    }

    /// **A note too long never withholds `task_act`** (#1755): a refusal the
    /// next call can fix doesn't count towards its same-reason streak, five
    /// running included, and the close after them is done. Still bounded:
    /// the turn's cap counts them, and withholds it at `task_act`'s share.
    #[test]
    fn a_fixable_refusal_never_withholds_task_act_but_the_cap_still_counts_it() {
        let mut r = Repeats::default();
        let long = |n: usize| {
            refused(
                "fixable:tasks.rs:1147:17",
                &format!(
                    "Your note is {n} characters and the limit is 500: cut {}",
                    n - 500
                ),
            )
        };
        for (i, n) in [780, 610, 566, 540, 520].into_iter().enumerate() {
            let said = r.after("task_act", &format!("{{{i}}}"), long(n));
            assert!(!said.contains("offered again"), "{said}");
        }
        assert!(r.withheld("task_act").is_none(), "five fixable refusals");
        r.after("task_act", "{5}", Told::done("#t1 is now Closed"));
        assert!(r.withheld("task_act").is_none());
        let mut capped = Repeats::default();
        let share = cap_of("task_act");
        for i in 0..share - 1 {
            capped.after("task_act", &format!("{{{i}}}"), long(600));
        }
        assert!(capped.withheld("task_act").is_none(), "under its share");
        let said = capped.after("task_act", "{last}", long(600));
        assert!(
            capped.withheld("task_act").is_some(),
            "at its share: {said}"
        );
        assert!(
            said.contains(&format!("{share} refused or failed calls")),
            "{said}"
        );
    }

    /// **A refusal the next call can't fix still withholds `task_act`**
    /// (#1755): three running for one reason, as before; and fixable ones in
    /// between neither count nor end that streak.
    #[test]
    fn an_unfixable_refusal_still_withholds_task_act_after_three() {
        let mut r = Repeats::default();
        let theirs = || refused("tasks.rs:990:21", "#t9 isn't yours to close");
        let long = || refused("fixable:tasks.rs:1147:17", "Your note is 600 characters");
        r.after("task_act", "{1}", theirs());
        r.after("task_act", "{2}", long());
        r.after("task_act", "{3}", theirs());
        assert!(r.withheld("task_act").is_none(), "two unfixable");
        r.after("task_act", "{4}", long());
        let c = r.after("task_act", "{5}", theirs());
        assert!(r.withheld("task_act").is_some(), "the third unfixable: {c}");
        assert!(
            c.contains("task_act was refused 3 times running for the same reason"),
            "{c}"
        );
        assert!(c.contains("isn't yours to close"), "{c}");
    }

    /// **Only the tools it spares** (#1755): a fixable refusal of another
    /// tool counts as before.
    #[test]
    fn a_fixable_refusal_spares_only_task_act() {
        let mut r = Repeats::default();
        for i in 0..3 {
            r.after(
                "take_on",
                &format!("{{{i}}}"),
                refused("fixable:tasks.rs:2300:5", "Your note is 600 characters"),
            );
        }
        assert!(r.withheld("take_on").is_some());
        assert_eq!(SPARED_FROM_THE_STREAK, ["task_act"]);
        assert!(is_fixable("fixable:tasks.rs:1:1") && !is_fixable("tasks.rs:1:1"));
    }

    /// **`task_act` withheld says what happens to a work turn's row**
    /// (#1816): its reply isn't sent, so "tell your person" went nowhere.
    /// The turn ends, and its row carries on, told why. Another tool's line
    /// says where a work turn tells it: the row's note.
    #[test]
    fn task_act_withheld_says_the_work_turns_row_carries_on() {
        let mut r = Repeats::default();
        let code = "tasks.rs:900";
        for n in 0..3 {
            r.after(
                "task_act",
                &format!("{{{n}}}"),
                refused(code, "the note is too long"),
            );
        }
        let w = r.withheld("task_act").expect("withheld");
        assert!(
            w.contains(
                "If this is a work turn, end it here: its row carries on in its next turn, \
                 which is told this one couldn't record its work."
            ),
            "{w}"
        );
        assert!(w.contains("If not, tell your person"), "{w}");
        for n in 0..3 {
            r.after(
                "run",
                &format!("{{{n}}}"),
                refused("run.rs:1", "no such command"),
            );
        }
        let o = r.withheld("run").expect("withheld");
        assert!(
            o.contains("in a work turn, in the row's note when you close or fail it"),
            "{o}"
        );
        assert!(!o.contains("carries on"), "{o}");
    }

    /// Done in between, or another reason, and it isn't in a row.
    #[test]
    fn a_refusal_then_done_then_a_refusal_is_not_in_a_row() {
        let mut r = Repeats::default();
        r.after("take_on", "{1}", refused("x:1", "no"));
        r.after("take_on", "{2}", refused("x:1", "no"));
        r.after("take_on", "{3}", Told::done("raised #t1"));
        r.after("take_on", "{4}", refused("x:1", "no"));
        r.after("take_on", "{5}", refused("x:1", "no"));
        assert!(r.withheld("take_on").is_none(), "two since it was done");
        let mut r = Repeats::default();
        for (i, code) in ["x:1", "x:1", "x:2", "x:1", "x:1"].iter().enumerate() {
            r.after("take_on", &format!("{{{i}}}"), refused(code, "no"));
        }
        assert!(r.withheld("take_on").is_none(), "another reason breaks it");
    }

    /// Another tool between them doesn't break a run: j1 ran other tools
    /// between its refused `take_on`s.
    #[test]
    fn another_tool_between_refusals_does_not_break_the_run() {
        let mut r = Repeats::default();
        r.after("take_on", "{1}", refused("x:1", "no"));
        r.after("read_skill", "{}", Told::done("a skill"));
        r.after("take_on", "{2}", refused("x:1", "no"));
        r.after("search_mail", "{}", refused("y:9", "not here"));
        r.after("take_on", "{3}", refused("x:1", "no"));
        assert!(r.withheld("take_on").is_some());
        assert!(r.withheld("read_skill").is_none());
        assert!(r.withheld("search_mail").is_none());
    }

    /// A failure is counted coarsely, any failure of the tool, so it takes
    /// five (deploy's review).
    #[test]
    fn five_failures_running_withhold_it() {
        let mut r = Repeats::default();
        for i in 0..4 {
            let f = Told::failed(format!("mxr is starting ({i})"));
            r.after("search_mail", &format!("{{{i}}}"), f);
        }
        assert!(r.withheld("search_mail").is_none(), "not after four");
        let s = r.after("search_mail", "{5}", Told::failed("mxr is starting (5)"));
        assert!(s.contains("search_mail failed 5 times running"), "{s}");
        assert!(
            s.contains("mxr is starting (0)"),
            "the first one's words: {s}"
        );
        assert!(r.withheld("search_mail").is_some());
    }

    /// **An identical call that is done is never withheld** (#545): a
    /// command that polls is called again on purpose.
    #[test]
    fn an_identical_poll_that_is_done_is_never_withheld() {
        let mut r = Repeats::default();
        for _ in 0..20 {
            r.after("run", r#"{"command":"make status"}"#, Told::done("pending"));
        }
        assert!(r.withheld("run").is_none());
    }

    /// **A tool that works again isn't caught by the cap** (deploy's review,
    /// M1): only one whose last call was refused or failed is.
    #[test]
    fn a_tool_that_works_again_is_not_capped() {
        let mut r = Repeats::default();
        r.after("remember", "{}", refused("m:1", "no"));
        r.after("remember", "{}", Told::done("kept"));
        for i in 0..9 {
            let code = format!("t:{i}");
            r.after("take_on", &format!("{{{i}}}"), refused(&code, "no"));
        }
        assert!(r.withheld("take_on").is_some(), "the cap");
        assert!(r.withheld("remember").is_none(), "done since it refused");
    }

    /// **`task_act` is withheld by the cap only later** (deploy's review, M1,
    /// and its re-check): it ends a work turn's row, so not at the turn's
    /// tenth refusal, but at its twentieth; and three times running for one
    /// reason, as any tool.
    #[test]
    fn task_act_is_capped_later() {
        let mut r = Repeats::default();
        r.after("task_act", "{}", refused("a:1", "no"));
        for i in 0..9 {
            let code = format!("t:{i}");
            r.after("take_on", &format!("{{{i}}}"), refused(&code, "no"));
        }
        assert!(r.withheld("take_on").is_some(), "the cap");
        assert!(r.withheld("task_act").is_none(), "not at ten");
        let capped = r.newly_withheld();
        assert!(
            capped[0]
                .describe()
                .contains("10 refusals or failures this turn"),
            "{}",
            capped[0].describe()
        );
        for i in 0..10 {
            let code = format!("s:{i}");
            r.after("schedule_job", &format!("{{{i}}}"), refused(&code, "no"));
        }
        assert!(r.withheld("task_act").is_some(), "at twenty");
        let mut again = Repeats::default();
        for _ in 0..3 {
            again.after("task_act", "{}", refused("a:2", "no"));
        }
        assert!(again.withheld("task_act").is_some(), "three running");
    }

    /// **What was withheld is told once, for the record** (deploy's review,
    /// m5): the tool, its code, how many running, and why.
    #[test]
    fn what_was_withheld_is_told_once_for_the_record() {
        let mut r = Repeats::default();
        for _ in 0..3 {
            r.after(
                "take_on",
                "{}",
                refused("tasks.rs:9:1", "options are for a decision"),
            );
        }
        let w = r.newly_withheld();
        assert_eq!(w.len(), 1, "{w:?}");
        assert_eq!(
            (w[0].tool.as_str(), w[0].code.as_str(), w[0].count),
            ("take_on", "tasks.rs:9:1", 3)
        );
        assert!(
            w[0].describe().contains("options are for a decision"),
            "{}",
            w[0].describe()
        );
        assert!(r.newly_withheld().is_empty(), "once");
    }

    /// **Ten refusals in a turn withhold every tool that refused** (deploy's
    /// review): one tool at a time, a model can hop from a refused tool to
    /// the next -- j1 went from `take_on` (48) to `assign_task` (37).
    #[test]
    fn ten_refusals_in_a_turn_withhold_every_tool_that_refused() {
        let mut r = Repeats::default();
        for i in 0..9 {
            let (tool, code) = if i % 2 == 0 {
                ("take_on", format!("t:{i}"))
            } else {
                ("assign_task", format!("a:{i}"))
            };
            r.after(tool, &format!("{{{i}}}"), refused(&code, "no"));
        }
        r.after("remember", "{}", Told::done("kept"));
        assert!(r.withheld("take_on").is_none(), "nine");
        assert!(r.withheld("assign_task").is_none(), "nine");
        let s = r.after("take_on", "{9}", refused("t:9", "no"));
        assert!(s.contains("10 refused or failed calls"), "{s}");
        assert!(r.withheld("take_on").is_some());
        assert!(r.withheld("assign_task").is_some());
        assert!(
            r.withheld("remember").is_none(),
            "a tool that never refused"
        );
        // One that refuses after the cap is withheld at once.
        r.after("schedule_job", "{}", refused("s:1", "no cron"));
        assert!(r.withheld("schedule_job").is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static NO_TOOLS: NoTools = NoTools;

    /// A tool surface that records what it was asked and can refuse, so a test
    /// can assert a refusal comes back as a value rather than an error.
    struct Spy {
        defs: Vec<ToolDef>,
        seen: std::sync::Mutex<Vec<String>>,
    }

    impl Spy {
        fn new() -> Self {
            Self {
                defs: vec![
                    ToolDef {
                        name: "remember".into(),
                        description: "store something".into(),
                        schema: serde_json::json!({"type": "object"}),
                    },
                    ToolDef {
                        name: "assign_task".into(),
                        description: "give work to someone".into(),
                        schema: serde_json::json!({"type": "object"}),
                    },
                ],
                seen: std::sync::Mutex::new(Vec::new()),
            }
        }
        fn seen(&self) -> Vec<String> {
            self.seen.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }
    }

    impl ToolSurface for Spy {
        fn list(&self) -> &[ToolDef] {
            &self.defs
        }
        fn call(&self, name: &str, _args: &serde_json::Value) -> Told {
            self.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(name.to_string());
            match name {
                "remember" => Told::done("stored"),
                "assign_task" => Told::refused(
                    "owner-only",
                    "assign_task may only be used at the request of yuki",
                ),
                other => Told::failed(format!("no such tool: {other}")),
            }
        }
        fn withheld(&self, _name: &str, _why: &str) {}
        fn guard(&self) -> Option<&std::sync::Mutex<Repeats>> {
            None
        }
    }

    fn hist() -> Vec<Exchange> {
        vec![
            Exchange {
                speaker: "Yuki".into(),
                text: "hello".into(),
                ours: false,
            },
            Exchange {
                speaker: "you".into(),
                text: "hi".into(),
                ours: true,
            },
        ]
    }

    #[test]
    fn a_runtime_that_keeps_the_conversation_is_sent_history_only_to_start() {
        let h = hist();
        // No handle yet: there is no conversation to resume, so it needs one.
        assert_eq!(history_to_send(Continuity::Runtime, None, &h).len(), 2);
        // With a handle, re-sending would duplicate what the session holds.
        assert!(history_to_send(Continuity::Runtime, Some("s1"), &h).is_empty());
    }

    #[test]
    fn a_runtime_that_keeps_nothing_is_sent_history_every_time() {
        let h = hist();
        assert_eq!(history_to_send(Continuity::Harness, None, &h).len(), 2);
        // A handle changes nothing: it stores nothing to resume.
        assert_eq!(history_to_send(Continuity::Harness, Some("x"), &h).len(), 2);
    }

    #[test]
    fn the_harness_stores_whatever_handle_comes_back_without_reading_it() {
        // The handle is opaque. For the Claude Code CLI it is a session id, and
        // nothing above this seam may depend on that.
        let f = Fake::new("ok", Continuity::Runtime);
        let a = f
            .ask(Ask {
                conversation: &[],
                system: "you are pa",
                message: "[message from Yuki]\nhi",
                history: &[],
                handle: None,
                tools: &NO_TOOLS,
                images: &[],
                tool_budget: 8,
                work_turn: false,
            })
            .unwrap();
        assert_eq!(a.handle.as_deref(), Some("h1"));

        let b = f
            .ask(Ask {
                conversation: &[],
                system: "you are pa",
                message: "again",
                history: &[],
                handle: a.handle.as_deref(),
                tools: &NO_TOOLS,
                images: &[],
                tool_budget: 8,
                work_turn: false,
            })
            .unwrap();
        assert_eq!(b.handle.as_deref(), Some("h1"), "the same conversation");
    }

    #[test]
    fn a_stateless_runtime_returns_no_handle_to_store() {
        let f = Fake::new("ok", Continuity::Harness);
        let a = f
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "m",
                history: &hist(),
                handle: None,
                tools: &NO_TOOLS,
                images: &[],
                tool_budget: 8,
                work_turn: false,
            })
            .unwrap();
        assert!(a.handle.is_none(), "nothing to resume, so nothing to store");
        assert_eq!(f.asks()[0].history.len(), 2, "it was sent the whole thing");
    }

    #[test]
    fn the_framing_is_separate_from_the_message_being_answered() {
        // They differ per turn in different ways: the framing is constant and
        // the message is not, and a runtime with a system-prompt parameter must
        // be able to put them in the right places.
        let f = Fake::new("ok", Continuity::Runtime);
        f.ask(Ask {
            conversation: &[],
            system: "you are j1, Yuki's agent for deploys",
            message: "[message from Yuki]\nwhat is on my plate",
            history: &[],
            handle: None,
            tools: &NO_TOOLS,
            images: &[],
            tool_budget: 8,
            work_turn: false,
        })
        .unwrap();
        let a = &f.asks()[0];
        assert!(a.system.contains("for deploys"));
        assert!(
            !a.message.contains("for deploys"),
            "framing is not repeated"
        );
    }

    #[test]
    fn a_routed_runtime_is_offered_the_tools_and_calls_back_for_each() {
        // The distinguishing behaviour of the harness-run loop: the adapter
        // does not execute anything itself, it calls back once per invocation.
        let spy = Spy::new();
        let f = Fake::new("done", Continuity::Harness)
            .calling(vec![("remember", serde_json::json!({"text": "x"}))]);
        let a = f
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "m",
                history: &[],
                handle: None,
                tools: &spy,
                images: &[],
                tool_budget: 8,
                work_turn: false,
            })
            .unwrap();
        assert_eq!(
            spy.seen(),
            vec!["remember"],
            "the harness ran it, not the adapter"
        );
        assert_eq!(a.tool_calls, 1);
        assert_eq!(
            f.asks()[0].tools_offered,
            vec!["remember", "assign_task"],
            "both were on offer"
        );
    }

    #[test]
    fn the_tool_budget_is_a_ceiling_and_not_a_suggestion() {
        // An unbounded loop is a runaway bill, and a model that keeps calling
        // the same tool is the ordinary way to get one.
        let spy = Spy::new();
        let f = Fake::new("done", Continuity::Harness).calling(vec![
            ("remember", serde_json::json!({})),
            ("remember", serde_json::json!({})),
            ("remember", serde_json::json!({})),
        ]);
        let a = f
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "m",
                history: &[],
                handle: None,
                tools: &spy,
                images: &[],
                tool_budget: 2,
                work_turn: false,
            })
            .unwrap();
        assert_eq!(spy.seen().len(), 2, "stopped at the ceiling");
        assert_eq!(a.tool_calls, 2, "and reported what it actually did");
    }

    #[test]
    fn a_refusal_reaches_the_model_as_a_value_not_an_error() {
        // n-way #1069: a refusal that goes somewhere the model cannot see is
        // indistinguishable from the call vanishing.
        let spy = Spy::new();
        let f = Fake::new("ok", Continuity::Harness)
            .calling(vec![("assign_task", serde_json::json!({}))]);
        let a = f
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "m",
                history: &[],
                handle: None,
                tools: &spy,
                images: &[],
                tool_budget: 8,
                work_turn: false,
            })
            .unwrap();
        assert_eq!(a.tool_calls, 1, "the turn did not fail");
        assert!(
            f.asks()[0].tool_results[0].contains("may only be used at the request of"),
            "the reason is what the model was told"
        );
    }

    #[test]
    fn usage_not_reported_is_not_the_same_as_usage_of_zero() {
        // Zeros for "unknown" would be summed into a budget as though measured.
        let f = Fake::new("ok", Continuity::Runtime);
        let a = f
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "m",
                history: &[],
                handle: None,
                tools: &NO_TOOLS,
                images: &[],
                tool_budget: 8,
                work_turn: false,
            })
            .unwrap();
        assert!(a.usage.is_none(), "this adapter does not report usage");

        let g = Fake::new("ok", Continuity::Harness).reporting(crate::Usage {
            fresh: 6,
            cache_read: 2_400_000,
            cache_written: 0,
            output: 100,
        });
        let b = g
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "m",
                history: &[],
                handle: None,
                tools: &NO_TOOLS,
                images: &[],
                tool_budget: 8,
                work_turn: false,
            })
            .unwrap();
        assert_eq!(b.usage.unwrap().fresh, 6);
    }

    #[test]
    fn an_adapter_reports_usage_in_the_disjoint_fields_the_budget_expects() {
        // The seam carries crate::Usage rather than a second usage type: the
        // fields are disjoint by construction and billable() already excludes
        // cache reads, MEASURED in n-way where one turn read 2,376,988 input
        // tokens of which six were fresh. A routed adapter whose vendor reports
        // the WHOLE prompt must subtract before filling these in.
        let u = crate::Usage {
            fresh: 6,
            cache_read: 2_376_982,
            cache_written: 0,
            output: 100,
        };
        assert_eq!(u.input(), 2_376_988, "what the prompt weighed");
        assert_eq!(u.billable(), 6, "what the agent actually did");
    }
}

/// **Told before its ceiling** (#1821).
#[cfg(test)]
mod near_the_end {
    use super::*;
    use std::time::{Duration, Instant};

    /// Once, in its window, and not before it or after its deadline.
    #[test]
    fn it_is_said_once_in_its_window() {
        let now = Instant::now();
        let later = NearTheEnd::new(
            now + Duration::from_secs(60),
            now + Duration::from_secs(120),
        );
        assert_eq!(later.note(), None, "not yet");
        let past = NearTheEnd::new(now - Duration::from_secs(120), now - Duration::from_secs(1));
        assert_eq!(past.note(), None, "past its deadline");
        let due = NearTheEnd::new(now - Duration::from_secs(1), now + Duration::from_secs(300));
        let said = due.after("done".into());
        assert!(
            said.starts_with("done\n\n[About 5 minute(s) left in this turn. Note on the row now"),
            "{said}"
        );
        assert_eq!(due.after("again".into()), "again", "once");
    }

    /// Ten minutes, or a quarter of a shorter ceiling.
    #[test]
    fn ten_minutes_or_a_quarter() {
        assert_eq!(
            note_progress_before(Duration::from_secs(3 * 3600)),
            Duration::from_secs(600)
        );
        assert_eq!(
            note_progress_before(Duration::from_secs(8)),
            Duration::from_secs(2)
        );
    }
}
