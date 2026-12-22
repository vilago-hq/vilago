//! A [`Runtime`] for everything that speaks OpenAI Chat Completions.
//!
//! That is one adapter and several configurations, not several adapters:
//! OpenRouter is compatible by design, Ollama serves `/v1/chat/completions`
//! beside its native API, and most of the newer providers do the same. The
//! differences that remain are a base URL, an auth header and a model id.
//!
//! **This is the routed shape.** There is no process, so the harness runs the
//! tool loop: tools go out as JSON schemas, `tool_calls` come back, and this
//! adapter calls [`vilago_core::ToolSurface`] once per invocation rather than
//! executing anything itself. The authority gate is below that surface, in the
//! registry, which is the whole reason the loop is allowed to live out here.
//!
//! **Streamed on the wire, atomic in the room.** Every request sets
//! `stream: true`, and the chunks are put back together here into one
//! finished answer before anything is posted: a chat message is atomic, so
//! the harness posts one finished reply to a room and nobody watches it being
//! typed. The stream is for the read timeout, not for the reader -- see
//! `SILENCE_BEFORE_GIVING_UP`. Buffered, a long generation and a dead socket
//! look the same, and five work turns died of that on one row.
//!
//! **Cached where the provider can be told how.** Claude through OpenRouter
//! is told where the fixed instructions end and where the conversation so far
//! ends, and OpenRouter and OpenAI are sent a key that stays the same for the
//! same instructions: see `mark_cache` and `cache_key`.
//!
//! **Blocking, and it must not be called from inside an async context.** The
//! harness wraps a turn in `spawn_blocking`; the seam is synchronous because a
//! turn is one call out and back.
//!
//! ## What this does NOT reach
//!
//! Claude, except through OpenRouter, which takes Chat Completions for every
//! model it serves and translates. No Claude model on Bedrock supports Chat
//! Completions — they speak Converse or the Anthropic Messages API — and the
//! direct Anthropic API is Messages too. That wants a second adapter, which
//! then serves both first-party Anthropic and Claude-on-Bedrock for the price
//! of one, since they are the same wire format behind different base URLs.

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use std::time::Duration;
use vilago_core::history::{Entry, ToolCall, ToolFunction};
use vilago_core::{
    Answer, Ask, Continuity, Exchange, Runtime, Seen, ToolDef, Usage, RESERVED_FOR_RECORDING,
};

/// A hard stop on request rounds, independent of the tool budget.
///
/// The budget bounds *tool calls*; this bounds *round trips*, which is not the
/// same number and is what stops a model that answers every result with another
/// call. Tools stop being offered at the last round, and **past it the loop
/// ends** (#1519 B3): a model can send calls it wasn't offered, and that
/// used to go on, a request a round, for as long as it did.
///
/// **It has to stay above the budget or the budget is inert.** A model that
/// makes one call per round -- the ordinary case -- reaches this first, so
/// with 32 rounds a `TOOL_BUDGET` above 32 could never be spent and raising
/// the budget alone would change nothing. 64 leaves room for the rounds that
/// answer without calling anything, so the budget is the binding constraint
/// and the one a turn is told about.
///
/// This is the termination guarantee, so it is raised deliberately rather
/// than as a side effect: a turn is still bounded three ways -- this, the
/// phase's wall clock, and the silence timeout on each request.
///
/// **256 since #1646** (Yuki, 2026-11-15): a row's work turn now makes up to
/// 200 calls, and this stays above that with the same room to spare. The
/// harness checks at build time that it does (`turn_routed`).
pub const MAX_ROUNDS: usize = 256;

/// A runtime speaking OpenAI Chat Completions, wherever it is served.
///
/// Named for the protocol rather than the vendor because the vendor is a
/// constructor argument: the same type is OpenRouter, OpenAI, Ollama or any
/// of the providers that adopted the same wire format.
pub struct ChatCompletions {
    name: String,
    base_url: String,
    /// [`Secret`](vilago_core::Secret) rather than `String`: this struct has
    /// no `Debug` today, and the TYPE rather than that absence is what keeps a
    /// key out of a formatter if somebody adds one.
    api_key: Option<vilago_core::Secret>,
    model: String,
    /// **Sent as `reasoning_effort`, and only when it was asked for.** `None`
    /// leaves the key out entirely rather than sending a default, because a
    /// provider that has no reasoning knob and one that was told "medium" are
    /// different situations and only one of them is a choice somebody made.
    effort: Option<vilago_core::Effort>,
    /// **Whether the model reads pictures**, from the provider's model list
    /// (#539). `Some(false)` turns each picture into a line of text saying
    /// so; `None`, unknown, sends them as before.
    sees_images: Option<bool>,
    /// **The model's window**, from the provider's model list (#540).
    window: Option<vilago_core::Window>,
    /// **Whether each request asks for providers that collect no data**:
    /// OpenRouter's `provider.data_collection: "deny"` (#632). True for an
    /// OpenRouter address.
    deny_data_collection: bool,
    /// **Whether each request asks for providers that take every parameter
    /// in it**: OpenRouter's `provider.require_parameters: true`. True for an
    /// OpenRouter address. See the function `require_parameters`.
    require_parameters: bool,
    /// **Whether each request marks where its cached part ends**, the way
    /// Claude needs it: `cache_control` on the fixed instructions and on the
    /// last message. True for a Claude model through OpenRouter. See the
    /// function `mark_cache`.
    mark_cache: bool,
    /// **Whether each request carries a `prompt_cache_key`**, the same one
    /// for every request with the same fixed instructions. True for
    /// OpenRouter and for OpenAI. See the function `cache_key`.
    cache_key: bool,
    /// **Whether a request may offer OpenRouter's own web search** (#1119),
    /// its `openrouter:web_search` server tool, where the surface offers it
    /// ([`vilago_core::ToolSurface::web_search`]). True for an OpenRouter
    /// address: OpenAI and Ollama don't know it.
    server_tools: bool,
    /// **How long one answer is read for, at most**: [`ANSWER_WITHIN`], which
    /// only a test changes (`with_answer_within`).
    answer_within: Duration,
    /// **Set once OpenRouter has said no host of the model takes every
    /// parameter sent**, so the turn's later rounds go without asking for
    /// that rather than each being refused and sent again. A turn builds its
    /// own adapter, as each judgement does, so this lasts one turn. See `post`.
    parameters_unmet: std::sync::atomic::AtomicBool,
    /// **Built on first use, not at construction.**
    ///
    /// Building a runtime from inside an async context panics. That was true of
    /// `reqwest::blocking::ClientBuilder::build()`, which starts one and waits
    /// for it, and it is true of the runtime [`Http`] now owns directly --
    /// documented, and MEASURED here on 2026-09-17 in the blocking form:
    ///
    /// ```text
    ///  7: reqwest::blocking::wait::enter
    ///  9: <reqwest::blocking::client::ClientHandle>::new
    /// 10: <reqwest::blocking::client::ClientBuilder>::build
    ///     Cannot drop a runtime in a context where blocking is not allowed.
    /// ```
    ///
    /// `ChatCompletions::new` is called from the harness's async turn path, so
    /// building there put a panic one call away from every routed turn -- and a
    /// panicking turn produced no triage, no sign of life and no outcome, which
    /// the room reads as somebody having nothing to add.
    ///
    /// Lazy here rather than fixed at the call site, because the call site is
    /// not what knows this: any future caller constructing one in async code
    /// would find the same trap. `ask` runs on a blocking thread, so first use
    /// is always somewhere building is allowed -- MEASURED again when the
    /// client moved to an owned runtime, since "the blocking wrapper was fine
    /// there" is not evidence that building one by hand is.
    client: std::sync::OnceLock<Http>,
}

/// The async client and the runtime that drives it.
///
/// **This is what `reqwest::blocking` is underneath**, written out because the
/// blocking wrapper does not expose the one setting that matters here.
///
/// **Both are shared by the whole process** (#363): one runtime, and one
/// client per base URL, so a turn reuses the connection the last turn to the
/// same provider opened instead of starting a new one. Every routed turn
/// builds a new `ChatCompletions`, and each used to build a runtime and a
/// client of its own.
struct Http {
    rt: &'static tokio::runtime::Runtime,
    client: reqwest::Client,
}

/// The one runtime every adapter's requests run on.
///
/// **Multi-thread**, because several turns send requests at once, each from
/// its own blocking thread through `block_on`; the workers drive their
/// connections' I/O. Built on first use, from a blocking thread, and never
/// dropped.
fn shared_runtime() -> Result<&'static tokio::runtime::Runtime> {
    static RT: std::sync::Mutex<Option<&'static tokio::runtime::Runtime>> =
        std::sync::Mutex::new(None);
    let mut rt = RT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = *rt {
        return Ok(r);
    }
    let built = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("vilago-http")
        .enable_all()
        .build()
        .context("building the HTTP runtime")?;
    let r: &'static tokio::runtime::Runtime = Box::leak(Box::new(built));
    *rt = Some(r);
    Ok(r)
}

/// The client for `base_url`, built the first time any adapter asks for it.
/// A `reqwest::Client` is a handle on one connection pool, so the clone each
/// adapter keeps shares that pool.
fn shared_client(base_url: &str) -> Result<reqwest::Client> {
    static CLIENTS: std::sync::Mutex<std::collections::BTreeMap<String, reqwest::Client>> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());
    let mut clients = CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = clients.get(base_url) {
        return Ok(c.clone());
    }
    let client = reqwest::Client::builder()
        // **Per read, not per request.** See `SILENCE_BEFORE_GIVING_UP`:
        // the old total timeout cut off long generations and slow stalls
        // identically, because with a buffered response they look the same.
        .read_timeout(SILENCE_BEFORE_GIVING_UP)
        // **No redirect is followed** (#451). A turn is a POST carrying the
        // whole prompt, and a 307 or 308 re-sends that body to wherever it
        // points; since #437 a provider's address can be one a person typed.
        // No provider this talks to needs one, so a redirect is refused with
        // its status, as any other answer that is not a success is.
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(30))
        .build()
        .context("building the HTTP client")?;
    clients.insert(base_url.to_string(), client.clone());
    Ok(client)
}

/// **How long a turn may go with NOTHING arriving.**
///
/// Not how long it may take. `reqwest`'s read timeout resets on every chunk, so
/// a generation that streams for twenty minutes is fine and a connection that
/// goes quiet for ninety seconds is not -- which is the distinction the old
/// total timeout could not make.
///
/// MEASURED 2026-09-17, and this is the failure it exists for: five work turns
/// on one row died at exactly 300s with `stream: false` set. The provider sent
/// 200 headers and then buffered, so zero bytes arrived until the whole
/// completion was ready -- and zero bytes is what a dead connection looks like
/// too. Every one of those turns may have been seconds from finishing; there
/// was no way to tell, and no partial work survived.
///
/// Ninety seconds because a model that has said nothing for that long while
/// streaming has stopped, not paused: chunks arrive every few hundred
/// milliseconds once generation starts. The wait before the FIRST chunk is the
/// real exposure -- queueing at the provider -- and that is what makes this
/// generous rather than tight.
const SILENCE_BEFORE_GIVING_UP: Duration = Duration::from_secs(90);

/// **The most of one streamed answer that is read** (#451): 16 MiB. An
/// answer, tool calls included, is kilobytes; more than this is a server
/// that does not stop, read into memory for nothing.
const ANSWER_LIMIT: usize = 16 * 1024 * 1024;

/// **How long one answer is read for, at most** (#451): an hour.
///
/// Not the silence timeout, which a stream that sends a byte a minute never
/// trips. Long, so it does not bring back what `SILENCE_BEFORE_GIVING_UP`
/// replaced -- a generation cut off for being slow: MEASURED 2026-09-27, a
/// local Ollama on base's CPU writes 5.6 tokens/s, so 8,000 tokens take
/// about 24 minutes. Checked between chunks, so one read can add up to the
/// silence timeout to it. Two seconds in tests, so the check can be run.
const ANSWER_WITHIN: Duration = if cfg!(test) {
    Duration::from_secs(2)
} else {
    Duration::from_secs(60 * 60)
};

/// The most of a refusal's body that is read: its reason is at the start.
const REFUSAL_LIMIT: usize = 64 * 1024;

impl ChatCompletions {
    /// The general case: anything that serves `POST {base_url}/chat/completions`.
    ///
    /// `name` is what the timeline records as having answered, so it should say
    /// which provider this is rather than which protocol — "openrouter", not
    /// "openai-compatible".
    pub fn new(
        name: impl Into<String>,
        base_url: impl Into<String>,
        api_key: Option<vilago_core::Secret>,
        model: impl Into<String>,
    ) -> Result<Self> {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        let model = model.into();
        let openrouter = vilago_core::http::is_openrouter(&base_url);
        Ok(Self {
            name: name.into(),
            api_key,
            mark_cache: openrouter && is_claude(&model),
            cache_key: openrouter || is_openai(&base_url),
            base_url,
            model,
            effort: None,
            sees_images: None,
            window: None,
            deny_data_collection: openrouter,
            require_parameters: openrouter,
            server_tools: openrouter,
            answer_within: ANSWER_WITHIN,
            parameters_unmet: std::sync::atomic::AtomicBool::new(false),
            client: std::sync::OnceLock::new(),
        })
    }

    /// Whether every request marks where its cached part ends: true for a
    /// Claude model through OpenRouter. Set rather than read from the address
    /// in a test, as [`Self::denies_data_collection`] is.
    pub fn marks_cache(&self) -> bool {
        self.mark_cache
    }

    /// **A longer deadline for one answer, in a test.** `ANSWER_WITHIN` is two
    /// seconds under test so the deadline's own test can run; a test of another
    /// limit sets this long enough that only that limit can end the read.
    #[cfg(test)]
    fn with_answer_within(mut self, within: Duration) -> Self {
        self.answer_within = within;
        self
    }

    #[cfg(test)]
    fn with_cache_marked(mut self, mark: bool) -> Self {
        self.mark_cache = mark;
        self
    }

    /// Whether every request carries a `prompt_cache_key`: true for
    /// OpenRouter and OpenAI. Set in a test as the others are.
    pub fn sends_cache_key(&self) -> bool {
        self.cache_key
    }

    #[cfg(test)]
    fn with_cache_key(mut self, send: bool) -> Self {
        self.cache_key = send;
        self
    }

    /// Whether a request may offer OpenRouter's web search (#1119): true
    /// for OpenRouter. Set rather than read from the address in a test, as
    /// [`Self::denies_data_collection`] is.
    pub fn offers_server_tools(&self) -> bool {
        self.server_tools
    }

    #[cfg(test)]
    fn with_server_tools(mut self, offer: bool) -> Self {
        self.server_tools = offer;
        self
    }

    /// Whether every request says `data_collection: "deny"`: true for
    /// OpenRouter (#632). Set rather than read from the address in a test,
    /// so a stand-in can be told to.
    pub fn denies_data_collection(&self) -> bool {
        self.deny_data_collection
    }

    #[cfg(test)]
    fn with_data_collection_denied(mut self, deny: bool) -> Self {
        self.deny_data_collection = deny;
        self
    }

    /// Whether every request says `require_parameters: true`: true for
    /// OpenRouter. Set rather than read from the address in a test, as
    /// [`Self::denies_data_collection`] is.
    pub fn requires_parameters(&self) -> bool {
        self.require_parameters
    }

    #[cfg(test)]
    fn with_parameters_required(mut self, require: bool) -> Self {
        self.require_parameters = require;
        self
    }

    /// Whether the model reads pictures, from what its provider lists (#539).
    pub fn with_image_input(mut self, sees_images: Option<bool>) -> Self {
        self.sees_images = sees_images;
        self
    }

    /// An assistant entry, marked with the model that wrote it (#543).
    fn written(&self, e: Entry) -> Entry {
        Entry {
            model: Some(format!("{}/{}", self.name, self.model)),
            ..e
        }
    }

    /// The model's window, from what its provider lists (#540).
    pub fn with_window(mut self, window: Option<vilago_core::Window>) -> Self {
        self.window = window;
        self
    }

    /// How hard to think, from the agent's definition.
    ///
    /// **A server that does not know `reasoning_effort` ignores an unknown
    /// key**, which is the same tolerance `stream_options` already relies on
    /// here. So this cannot break a provider that has no such concept -- but
    /// it also means a silently-ignored effort is indistinguishable from an
    /// honoured one on the wire, and nothing in a response says which happened.
    pub fn with_effort(mut self, effort: Option<vilago_core::Effort>) -> Self {
        self.effort = effort;
        self
    }

    pub fn openrouter(
        api_key: impl Into<vilago_core::Secret>,
        model: impl Into<String>,
    ) -> Result<Self> {
        Self::new(
            "openrouter",
            "https://openrouter.ai/api/v1",
            Some(api_key.into()),
            model,
        )
    }

    pub fn openai(
        api_key: impl Into<vilago_core::Secret>,
        model: impl Into<String>,
    ) -> Result<Self> {
        Self::new(
            "openai",
            "https://api.openai.com/v1",
            Some(api_key.into()),
            model,
        )
    }

    /// Local, and **no API key** — which is why the header is optional rather
    /// than an empty string. An `Authorization: Bearer ` with nothing after it
    /// is rejected by some servers and ignored by others, so it is left off.
    pub fn ollama(model: impl Into<String>) -> Result<Self> {
        Self::new("ollama", "http://localhost:11434/v1", None, model)
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    /// The HTTP client, built the first time it is needed.
    ///
    /// **Always on a blocking thread**, because `ask` is called through
    /// `spawn_blocking` and nothing else touches this. See the field's note for
    /// what building it in an async context does.
    fn http(&self) -> Result<&Http> {
        if let Some(c) = self.client.get() {
            return Ok(c);
        }
        // MEASURED 2026-09-17 that building a runtime and calling `block_on`
        // inside `spawn_blocking` does NOT panic -- worth measuring rather than
        // assuming, since this crate already carries a panic from doing
        // runtime work in the wrong context.
        let rt = shared_runtime()?;
        let client = shared_client(&self.base_url)?;
        // A second caller racing here wins or loses harmlessly: both hold the
        // same runtime and a handle on the same pool.
        let _ = self.client.set(Http { rt, client });
        self.client.get().context("the HTTP client went missing")
    }

    /// Which service this is, for a refusal's words (#957).
    fn service(&self) -> vilago_core::Service {
        vilago_core::Service::of_base(&self.name, &self.base_url)
    }

    /// One round: `body` with this address's provider preferences, sent.
    ///
    /// **Sent once more without `require_parameters` when no host takes every
    /// parameter in it**, and only then: OpenRouter's 404 that says so, which
    /// the preference itself caused. The agent then gets an answer from a host
    /// that may ignore a setting, as it did before the preference was sent,
    /// rather than "this model isn't available" for a model that is.
    ///
    /// MEASURED 2026-11-12 on OpenRouter, with tools, `reasoning_effort: "low"`
    /// and `data_collection: "deny"`: `mistralai/mistral-nemo` and
    /// `meta-llama/llama-3.1-8b-instruct`, which list no `reasoning`, were
    /// refused with that 404 and answered 200 without the preference.
    /// `moonshotai/kimi-k2.6`, which lists `reasoning` on all 15 hosts and
    /// `reasoning_effort` on none, answered 200 with it, so OpenRouter reads
    /// one for the other.
    ///
    /// Not sent again: a model that is gone (OpenRouter's 400 "not a valid
    /// model ID", or a 404 "No endpoints found for" it), and a model no host
    /// serves with tools (a 404 "No endpoints found that support tool use",
    /// MEASURED to come with or without the preference). Those still read as
    /// the model being unavailable. Nor a refusal on the second sending, which
    /// reads as any other: it is sent twice at most.
    ///
    /// **Once is enough for the turn**: the later rounds go without the
    /// preference (`parameters_unmet`), since the model's hosts and the
    /// settings sent are the same each round.
    fn post(&self, body: &Value) -> Result<Value> {
        use std::sync::atomic::Ordering;
        let require = self.require_parameters && !self.parameters_unmet.load(Ordering::Relaxed);
        match self.send(&self.routed(body, require), require) {
            Err(e) if e.is::<NoHostTakesEveryParameter>() => {
                self.parameters_unmet.store(true, Ordering::Relaxed);
                eprintln!(
                    "vilago: {}",
                    sent_again_without_requiring(&self.name, &self.model, body)
                );
                self.send(&self.routed(body, false), false)
            }
            r => r,
        }
    }

    /// **`body` with this address's provider preferences**: to OpenRouter,
    /// only providers that collect no data (#632), and, when `require` says
    /// so, only ones that take every parameter sent. **And for Claude there,
    /// the cache's marks**, on the copy sent: what is stored stays as it was,
    /// so it replays byte for byte.
    fn routed<'a>(&self, body: &'a Value, require: bool) -> std::borrow::Cow<'a, Value> {
        if !self.deny_data_collection && !require && !self.mark_cache {
            return std::borrow::Cow::Borrowed(body);
        }
        let mut b = body.clone();
        if self.deny_data_collection {
            b = vilago_core::http::deny_data_collection(b);
        }
        if require {
            b = require_parameters(b);
        }
        if self.mark_cache {
            b = mark_cache(b);
        }
        std::borrow::Cow::Owned(b)
    }

    /// `body` sent as it is. `required` says whether it asks for providers
    /// that take every parameter, so a refusal for that alone comes back as
    /// [`NoHostTakesEveryParameter`] for `post` to send it again.
    fn send(&self, body: &Value, required: bool) -> Result<Value> {
        let url = format!("{}/chat/completions", self.base_url);
        let h = self.http()?;
        h.rt.block_on(async {
            let mut req = h.client.post(&url).json(body);
            if let Some(k) = &self.api_key {
                // The one caller that has to send it.
                req = req.bearer_auth(k.expose());
            }
            let mut resp = req.send().await.with_context(|| format!("POST {url}"))?;
            let status = resp.status();
            // **A rate limit's reset, when the provider says** (#957): whole
            // seconds; the HTTP-date form is not read.
            let retry_after = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok());
            if !status.is_success() {
                // The body, not just the code. A 400 from these APIs carries
                // the reason -- an unknown model, a tool schema it would not
                // accept -- and a bare status turns a fixable mistake into a
                // mystery.
                //
                // At most `REFUSAL_LIMIT` of it: a body that never ends would
                // otherwise be read for as long as it kept coming (#451).
                let mut body = Vec::new();
                while body.len() < REFUSAL_LIMIT {
                    match resp.chunk().await {
                        Ok(Some(c)) => body.extend_from_slice(&c),
                        _ => break,
                    }
                }
                let text = String::from_utf8_lossy(&body);
                // **A 401 is a refused key, and says so by its type** (#587),
                // so the room is told which key to replace rather than that
                // the turn failed. 401 only: OpenRouter answers 403 for input
                // its moderation flagged, OpenAI for a region it does not
                // serve, and 402 is credits -- none of them a key to replace.
                if status == reqwest::StatusCode::UNAUTHORIZED {
                    return Err(anyhow::Error::new(vilago_core::LoginRefused(refusal_text(
                        &self.name,
                        &status.to_string(),
                        &text,
                    ))));
                }
                // **Refused for the preference alone**, which `post` drops
                // and sends again.
                if required && no_host_takes_every_parameter(status.as_u16(), &text) {
                    return Err(anyhow::Error::new(NoHostTakesEveryParameter(refusal_text(
                        &self.name,
                        &status.to_string(),
                        &text,
                    ))));
                }
                // **A refusal a person can act on says so by its type** (#957):
                // credits, a rate limit, the model, an overload.
                if let Some(r) = vilago_core::refusal::of_http(
                    self.service(),
                    status.as_u16(),
                    &text,
                    &self.model,
                    retry_after,
                    vilago_core::now(),
                    refusal_text(&self.name, &status.to_string(), &text),
                ) {
                    return Err(anyhow::Error::new(r));
                }
                return Err(refusal(&self.name, &status.to_string(), &text));
            }

            // **Read as it arrives.** The point is not speed -- nothing here
            // shows a partial answer to anybody -- it is that the read timeout
            // now measures SILENCE. A buffered response gives one read at the
            // very end, so a slow generation and a dead socket are the same
            // observation until it is too late for either.
            let mut acc = Assembling::default();
            let (started, mut read) = (std::time::Instant::now(), 0usize);
            loop {
                if started.elapsed() > self.answer_within {
                    bail!(
                        "{} kept sending its answer for more than {} s; it was not read further",
                        self.name,
                        self.answer_within.as_secs()
                    );
                }
                // **The body read fails on its own, and that error survives.**
                // It was `unwrap_or_default()` once, which turned a read
                // timeout into an empty string attached to an already-captured
                // 200, and the turn was reported as a JSON fault.
                let chunk = resp.chunk().await.with_context(|| {
                    format!(
                        "{} returned {status} and then failed while the body was being read",
                        self.name
                    )
                })?;
                let Some(chunk) = chunk else { break };
                read += chunk.len();
                if read > ANSWER_LIMIT {
                    bail!(
                        "{} sent more than {} MiB for one answer; it was not read further",
                        self.name,
                        ANSWER_LIMIT / (1024 * 1024)
                    );
                }
                // Complete lines only: a chunk boundary falls anywhere,
                // including the middle of a UTF-8 sequence or a JSON payload.
                acc.take(&chunk)?;
                if acc.done {
                    break;
                }
            }
            acc.finish(&self.name, &status.to_string())
        })
    }
}

/// **`body` with OpenRouter told to use only providers that take every
/// parameter in it.** Yuki agreed to this in his review of the Nod providers
/// report (`docs/2026-11-11-nod-providers-and-prompts.md`), and to leaving
/// fallbacks on.
///
/// DOCUMENTED, OpenRouter's provider routing guide, read 2026-11-12: by
/// default a provider that lacks a parameter "can still receive the request,
/// but will ignore unknown parameters"; with `require_parameters` "the
/// request won't even be routed to that provider". With this,
/// `reasoning_effort` counts, and a model none of whose providers take what
/// was sent is refused -- a 404, "No endpoints found that can handle the
/// requested parameters". That refusal is not passed on: the request is sent
/// again without this, once (`ChatCompletions::post`), so the agent is
/// answered by a host that may ignore its effort rather than told a model
/// that is up isn't available.
///
/// **Tools are checked without this.** MEASURED 2026-11-12: a model none of
/// whose hosts serves tools is refused with a different 404, "No endpoints
/// found that support tool use", with or without `require_parameters`; this
/// file said once that such a request went anyway with the tools dropped.
///
/// **Fallbacks stay on**: `allow_fallbacks` is not sent, so its default,
/// true, holds, and one provider being down does not stop an agent answering.
/// Nod pins the first provider instead (`allow_fallbacks: false`).
///
/// Into the body's `provider` object, keeping anything else already there,
/// as [`vilago_core::http::deny_data_collection`] does; a body that is not an
/// object is returned as it is.
fn require_parameters(mut body: Value) -> Value {
    if let Some(o) = body.as_object_mut() {
        let p = o.entry("provider").or_insert_with(|| json!({}));
        if !p.is_object() {
            *p = json!({});
        }
        p["require_parameters"] = json!(true);
    }
    body
}

/// **A Claude model, by its OpenRouter id**: `anthropic/...`, or one of
/// OpenRouter's `~anthropic/...-latest` aliases.
fn is_claude(model: &str) -> bool {
    model
        .strip_prefix('~')
        .unwrap_or(model)
        .starts_with("anthropic/")
}

/// **OpenAI's own API**, by its address, as `is_openrouter` reads one.
fn is_openai(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h.eq_ignore_ascii_case("api.openai.com"))
        })
        .unwrap_or(false)
}

/// **`body` with where its cached part ends marked, for Claude through
/// OpenRouter**: `cache_control` on the system message, which is the fixed
/// instructions, and on the last message that has text.
///
/// **Claude caches nothing unless asked.** OpenRouter's prompt caching guide
/// (read 2026-11-12): explicit `cache_control` breakpoints "work across all
/// Anthropic-compatible providers including Bedrock and Vertex", at most
/// four, lasting 5 minutes from their last use; a write costs 1.25 times
/// the input price. A read costs a tenth of it on Haiku 5.5 and a twentieth
/// on Sonnet 5.5 and Opus 5.5 (OpenRouter's model list, the same day). The
/// guide also offers one `cache_control` at the top of the request; marks on
/// the messages are what it says works on every provider.
///
/// **The whole system message is the fixed part.** The harness builds it from
/// who the agent is and which chat this is, and puts everything that changes
/// from turn to turn -- the time, memories, notes -- in the message instead
/// (`turn::prepare`). So its end is where the fixed instructions end, and the
/// tools, which Claude reads before it, are cached with it.
///
/// **And the last message**, so the next round reads the whole conversation so
/// far, not just the instructions: a routed turn sends all of it again every
/// round. Pi does the same (`openai-completions.ts`, `applyAnthropicCacheControl`).
///
/// MEASURED 2026-11-12 through OpenRouter, `anthropic/claude-haiku-5.5`, the
/// harness's prompt files and one tool (about 3,300 tokens), a tool call then
/// its answer: with no mark nothing was cached; with the system message
/// marked the second round read 3,267 tokens from the cache and cost 83% less;
/// with the last message marked too it read 3,371 and wrote 68. The first
/// round costs about a quarter more, for the write. And through this adapter
/// (`live_claude_through_openrouter_reads_from_the_cache`), on Haiku 5.5 and
/// Sonnet 5.5 alike: the second round read all 8,521 tokens the first wrote,
/// and the next turn read all 8,577 of the turn before.
fn mark_cache(mut body: Value) -> Value {
    let Some(msgs) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return body;
    };
    let Some((first, rest)) = msgs.split_first_mut() else {
        return body;
    };
    if first.get("role").and_then(Value::as_str) == Some("system") {
        mark(first);
    }
    // Back past any message with no text: an assistant's that only called
    // tools, or an empty answer.
    for m in rest.iter_mut().rev() {
        if mark(m) {
            break;
        }
    }
    body
}

/// **`cache_control` on the last text in `m`**, a string becoming the one
/// text part it is. False, and `m` left alone, when it has no text: Anthropic
/// refuses a mark on an empty text.
fn mark(m: &mut Value) -> bool {
    let ephemeral = || json!({"type": "ephemeral"});
    let Some(content) = m.get_mut("content") else {
        return false;
    };
    match content {
        Value::String(s) if !s.is_empty() => {
            let text = std::mem::take(s);
            *content = json!([{"type": "text", "text": text, "cache_control": ephemeral()}]);
            true
        }
        Value::Array(parts) => {
            let text = parts.iter_mut().rev().find(|p| {
                p.get("type").and_then(Value::as_str) == Some("text")
                    && p.get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|t| !t.is_empty())
            });
            match text {
                Some(p) => {
                    p["cache_control"] = ephemeral();
                    true
                }
                None => false,
            }
        }
        _ => false,
    }
}

/// **The `prompt_cache_key` for these fixed instructions**: `vilago-` and
/// the first 16 hex digits of their SHA-256. So it is the same for every
/// request an agent sends in one chat for one kind of turn, and changes when
/// they do, which is when the cached prefix is gone anyway. A hash, so it
/// says nothing about who or which chat.
///
/// DOCUMENTED, both read 2026-11-12:
/// - **OpenRouter's prompt caching guide**: with no `session_id`, it "falls
///   back to the OpenAI-style `prompt_cache_key` request field as the sticky
///   routing key", so a conversation keeps going to the provider that holds
///   its cache. Fallbacks are on (see `require_parameters`), and each
///   provider keeps its own cache.
/// - **OpenAI's prompt caching guide**: before GPT-5.6 it "helps optimize
///   cache routing"; from GPT-5.6, which caches up to the latest message by
///   itself, it keeps groups of requests from sharing a cache, so one chat
///   cannot probe another's. About 15 requests a minute per key, which one
///   agent in one chat stays well under.
///
/// MEASURED 2026-11-12: OpenRouter, with `require_parameters`, answered a
/// request carrying it for `anthropic/claude-haiku-5.5`,
/// `deepseek/deepseek-v4.1-flash` and `openai/gpt-6.1-sol`. Not sent anywhere
/// else, where an unknown field might be refused.
fn cache_key(system: &str) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(system.as_bytes());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("vilago-{hex}")
}

/// **OpenRouter refusing a request because no host takes every parameter in
/// it**, which only `require_parameters` causes. Inside this crate only:
/// `post` sends the request again and never returns it.
#[derive(Debug)]
struct NoHostTakesEveryParameter(String);

impl std::fmt::Display for NoHostTakesEveryParameter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoHostTakesEveryParameter {}

/// **Whether a refusal is that one**: a 404 whose routing stopped at
/// OpenRouter's "Filter by Parameters" step, or whose message says no
/// endpoint "can handle the requested parameters". Either is enough, so a
/// change to the words or to the metadata alone still reads.
///
/// MEASURED 2026-11-12, the whole body for `mistralai/mistral-nemo` with an
/// effort set:
///
/// ```text
/// {"error":{"message":"No endpoints found that can handle the requested
/// parameters. To learn more about provider routing, visit: ...","code":404,
/// "metadata":{"routing_funnel":[{"step":"Initial Endpoints","endpoint_count":5},
/// {"step":"Filter by Tool Compatibility","endpoint_count":3}],
/// "failed_routing_step":"Filter by Parameters"}}}
/// ```
///
/// Not "No endpoints found for" a model, nor "No endpoints found that support
/// tool use" (its step is "Filter by Tool Compatibility").
fn no_host_takes_every_parameter(status: u16, body: &str) -> bool {
    if status != 404 {
        return false;
    }
    let step = serde_json::from_str::<Value>(body).ok().and_then(|v| {
        v.pointer("/error/metadata/failed_routing_step")
            .and_then(Value::as_str)
            .map(str::to_string)
    });
    step.as_deref() == Some("Filter by Parameters")
        || body
            .to_ascii_lowercase()
            .contains("can handle the requested parameters")
}

/// **What is logged when a request is sent again without
/// `require_parameters`**: the model, and the setting no host took.
///
/// Which setting is not in the refusal, so it is read from what was sent:
/// every field but the ones that cannot be it. `model`, `messages` and
/// `stream` every host takes; `stream_options` is not a parameter OpenRouter
/// filters on (none of its 468 models lists it, and every request carries
/// it); `provider` is OpenRouter's own; `tools` has a step of its own before
/// this one, and a request refused there is not sent again; and
/// `prompt_cache_key` was MEASURED with `require_parameters` on, answered 200
/// (#1513). Today that leaves `reasoning_effort`; a setting sent later is
/// named without a change here.
fn sent_again_without_requiring(name: &str, model: &str, body: &Value) -> String {
    const NOT_IT: [&str; 7] = [
        "model",
        "messages",
        "stream",
        "stream_options",
        "provider",
        "tools",
        "prompt_cache_key",
    ];
    let settings: Vec<String> = body
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| !NOT_IT.contains(&k.as_str()))
        .map(|(k, v)| match v {
            Value::String(s) => format!("{k}: {s}"),
            other => format!("{k}: {other}"),
        })
        .collect();
    let settings = if settings.is_empty() {
        "none it could name".to_string()
    } else {
        settings.join(", ")
    };
    format!(
        "{name}: no host of {model} takes every setting sent ({settings}); \
         sent again without require_parameters, so a host may ignore it"
    )
}

/// Render the tool surface as this API expects it: each of the harness's
/// tools, and **OpenRouter's own web search** after them when `search` says
/// this request may offer it (#1119) -- a server tool, which OpenRouter runs
/// and whose results the model is handed within the same request, so no call
/// of it comes back here.
///
/// DOCUMENTED, OpenRouter's web search server tool guide, read 2026-12-19:
/// `{"type": "openrouter:web_search", "parameters": {"max_uses": n}}` in
/// `tools`, beside function tools; `max_uses` caps the request's searches,
/// enforced by OpenRouter for its own engines and forwarded only to
/// Anthropic's native search. In beta.
fn tools_json(defs: &[ToolDef], search: Option<vilago_core::WebSearch>) -> Value {
    let mut tools: Vec<Value> = defs
        .iter()
        .map(|t| {
            json!({
                "type": "function",
                "function": {
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.schema,
                }
            })
        })
        .collect();
    if let Some(s) = search {
        tools.push(json!({
            "type": "openrouter:web_search",
            "parameters": {"max_uses": s.max_uses},
        }));
    }
    Value::Array(tools)
}

/// **How many web searches an answer says ran** (#1119): OpenRouter's
/// `usage.server_tool_use_details.web_search_requests`, which counts a
/// provider's native search too; or Anthropic's spelling,
/// `usage.server_tool_use.web_search_requests`, which OpenRouter's Messages
/// API uses and the issue first named. Nothing said is none.
fn web_searches(usage: &Value) -> u32 {
    ["server_tool_use_details", "server_tool_use"]
        .iter()
        .find_map(|k| usage.get(k)?.get("web_search_requests")?.as_u64())
        .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX))
}

/// **The room's recent history as the entries a fresh conversation starts
/// with.**
///
/// Everyone who is not this agent becomes a `user` turn labelled with who spoke.
/// A group chat has more than two parties and this API has only two roles, so
/// the speaker has to survive in the text or the model cannot tell who said
/// what — which is the whole substance of a room.
///
/// **One function for what is sent and what is stored** (#294). The seed used
/// to be rendered straight into the request and left out of what the turn
/// added, so a routed agent was sent the room's last 40 events once and, from
/// its second turn in a conversation, no longer had them. Built as entries and
/// sent through [`from_conversation`] -- the renderer every later turn uses --
/// the stored copy replays byte for byte, which is what the cached prefix
/// needs.
fn seed(history: &[Exchange]) -> Vec<Entry> {
    history
        .iter()
        .map(|e| {
            if e.ours {
                Entry::assistant(e.text.clone())
            } else {
                Entry::user(format!("{}: {}", e.speaker, e.text))
            }
        })
        .collect()
}

/// Normalise this API's usage into [`Usage`]'s disjoint fields.
///
/// **This is the trap the whole type exists for.** `prompt_tokens` here is the
/// WHOLE prompt, with cached tokens as a *subset* of it — while Claude Code
/// reports disjoint parts to be summed. Filling `fresh` with `prompt_tokens`
/// and `cache_read` with the cached count would double-count the cache, which
/// on a warm session is nearly the whole number and is wrong in the direction
/// that looks plausible. So the cached part is *subtracted* out here, once, at
/// the adapter's edge, exactly as `docs/architecture.md` requires.
fn normalise_usage(u: &Value) -> Option<Usage> {
    let n = |v: Option<&Value>| v.and_then(Value::as_u64).unwrap_or(0);
    let prompt = n(u.get("prompt_tokens"));
    let output = n(u.get("completion_tokens"));
    if prompt == 0 && output == 0 {
        return None;
    }
    let details = u.get("prompt_tokens_details");
    let cache_read = n(details.and_then(|d| d.get("cached_tokens")));
    // MEASURED against the live OpenRouter API 2026-09-13: cache writes come
    // back as prompt_tokens_details.cache_write_tokens. The other two spellings
    // were guessed and are wrong -- with no cache write in the response they
    // read as zero and the field simply never fills, so the error would have
    // surfaced as cache writes silently counted as FRESH tokens on a warm
    // session. Both kept, because other compatible servers do use them.
    let cache_written = n(details.and_then(|d| d.get("cache_write_tokens")))
        + n(details.and_then(|d| d.get("cache_creation_tokens")))
        + n(u.get("cache_creation_input_tokens"));
    Some(Usage {
        // saturating_sub, not `-`: a server that reports more cached than
        // prompt tokens is wrong, but underflowing to 18 quintillion turns its
        // small error into a budget that never spends again.
        fresh: prompt
            .saturating_sub(cache_read)
            .saturating_sub(cache_written),
        cache_read,
        cache_written,
        output,
    })
}

fn add(a: Usage, b: Usage) -> Usage {
    Usage {
        fresh: a.fresh + b.fresh,
        cache_read: a.cache_read + b.cache_read,
        cache_written: a.cache_written + b.cache_written,
        output: a.output + b.output,
    }
}

impl Runtime for ChatCompletions {
    fn name(&self) -> &str {
        &self.name
    }

    /// The harness keeps the conversation. These APIs store nothing between
    /// calls, so every request carries the whole message list and there is no
    /// handle to hand back.
    fn continuity(&self) -> Continuity {
        Continuity::Harness
    }

    /// **Through `Ask::tools`.** The harness runs the loop here: it counts each
    /// call against `tool_budget` and stops offering tools when it runs out, so
    /// every surface check in the conformance suite is a property this runtime
    /// actually has -- unlike a spawned one, which reaches the registry over
    /// MCP and is handed `NoTools`.
    fn tool_reach(&self) -> vilago_core::ToolReach {
        vilago_core::ToolReach::Surface
    }

    fn window(&self) -> Option<vilago_core::Window> {
        self.window
    }

    /// **A refusal that means "this no longer fits" comes back as
    /// [`vilago_core::TooMuchContext`]** (#587). The words that say so are
    /// this provider family's, so they are read here, where the wire is; the
    /// harness's trim-and-retry asks for the type and imports nothing from
    /// this crate. It used to call [`looks_like_too_much_context`] itself.
    /// A provider's other refusals come back as [`vilago_core::Refused`] (#957).
    fn ask(&self, ask: Ask<'_>) -> Result<Answer> {
        self.asked(ask).map_err(|e| {
            // **An error sent mid-stream is typed here**, where the service
            // and the model are known (#957).
            if let Some(m) = e.downcast_ref::<MidStream>() {
                if let Some(r) = vilago_core::refusal::of_stream_error(
                    self.service(),
                    &m.0,
                    &self.model,
                    vilago_core::now(),
                    format!("{e:#}"),
                ) {
                    return anyhow::Error::new(r);
                }
            }
            if e.downcast_ref::<vilago_core::LoginRefused>().is_none()
                && e.downcast_ref::<vilago_core::Refused>().is_none()
                && looks_like_too_much_context(&e)
            {
                anyhow::Error::new(vilago_core::TooMuchContext(format!("{e:#}")))
            } else {
                e
            }
        })
    }
}

impl ChatCompletions {
    /// [`Runtime::ask`], before a refusal is classified.
    fn asked(&self, ask: Ask<'_>) -> Result<Answer> {
        // **The stored conversation when there is one, the room's recent
        // history when there is not.** Those are the two situations, not two
        // ways to do one thing: a conversation that has not started is seeded
        // from what the room said, and after that the file carries it -- with
        // the tool exchanges, which an `Exchange` cannot hold.
        let seeded = if ask.conversation.is_empty() {
            seed(ask.history)
        } else {
            Vec::new()
        };
        // **A picture for a model that cannot read one is said in words**
        // (#539), as pi does: sent, it is at best ignored and at worst the
        // whole request refused. What is sent is also what is stored.
        let (message, images) = match self.sees_images {
            Some(false) if !ask.images.is_empty() => (
                format!(
                    "{}\n\n{}",
                    ask.message,
                    pictures_not_seen(&self.model, ask.images.len())
                ),
                &[][..],
            ),
            _ => (ask.message.to_string(), ask.images),
        };
        let mut msgs = if ask.conversation.is_empty() {
            from_conversation(ask.system, &seeded, &message, images)
        } else {
            from_conversation(ask.system, ask.conversation, &message, images)
        };
        // What this turn adds, for the harness to append. The user turn goes in
        // now because it is what was SENT, whatever happens next -- and a fresh
        // conversation's seed goes in ahead of it, for the same reason (#294).
        let mut added = seeded;
        added.push(Entry::user(&message));
        let mut calls: u32 = 0;
        let mut usage: Option<Usage> = None;
        let mut rounds = 0usize;
        // The same on every round and every turn with these instructions.
        let key = self.cache_key.then(|| cache_key(ask.system));
        // The last two calls run, with their arguments and results, for
        // noticing the same call made a third time (#545), and what this turn
        // has withheld (#1217): the turn's own guard when the surface keeps
        // one across its asks (#1227's review, n5), else this ask's.
        let own = std::sync::Mutex::new(vilago_core::Repeats::default());
        let mut repeats = ask
            .tools
            .guard()
            .unwrap_or(&own)
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        loop {
            rounds += 1;
            // **Nothing more is asked once the turn has closed** (#1519 B3):
            // past its deadline, or stopped, nobody reads the answer, and a
            // request with the whole context is paid for all the same. It
            // used to go, with no tools offered.
            if ask.tools.remaining() == Some(Duration::ZERO) {
                bail!(
                    "this turn closed after {} round(s) of {}: its time ran out or it was \
                     stopped, so nothing more was asked",
                    rounds - 1,
                    self.name
                );
            }
            // **Nor past the round cap** (#1519 B3), which ends the loop.
            if rounds > MAX_ROUNDS {
                bail!(
                    "{} asked for tools after {MAX_ROUNDS} rounds without answering, so the \
                     turn was ended",
                    self.name
                );
            }
            // **Asked every round, not once**, because what may be offered
            // depends on how much budget is left: the last calls of a turn
            // narrow to the tools that record an outcome. See
            // `ToolSurface::list_within` for the measurement behind that.
            let left = ask.tool_budget.saturating_sub(calls);
            // **Less what this turn has withheld** (#1217): a tool refused
            // again and again is offered no more, and a model cannot ask for
            // a tool it is not offered.
            let defs: Vec<ToolDef> = ask
                .tools
                .list_within(left)
                .iter()
                .filter(|d| repeats.withheld(&d.name).is_none())
                .cloned()
                .collect();
            // Tools stop being offered once the budget is gone or the round cap
            // is reached. A model that cannot see a tool cannot ask for one, so
            // the next answer is text and the loop ends.
            let offer = !defs.is_empty() && left > 0 && rounds < MAX_ROUNDS;

            let mut body = Map::new();
            body.insert("model".into(), json!(self.model));
            body.insert("messages".into(), Value::Array(msgs.clone()));
            // **Streamed, so the read timeout measures silence.** See
            // `SILENCE_BEFORE_GIVING_UP`: buffered, a long generation and a
            // dead socket are the same observation, and five work turns died
            // of that confusion on one row.
            body.insert("stream".into(), json!(true));
            // Usage arrives in a final chunk only if asked for. A provider that
            // does not know the option ignores it, and `usage: None` is already
            // a valid answer meaning "this adapter was not told".
            body.insert("stream_options".into(), json!({"include_usage": true}));
            // Absent unless the definition asked, so the provider's own
            // default stays reachable. Sent VERBATIM: which rungs exist is a
            // property of the model -- MEASURED 2026-09-19, thirteen distinct
            // ladders across three providers -- so this layer has no business
            // rewriting the level it was given.
            if let Some(e) = &self.effort {
                body.insert("reasoning_effort".into(), json!(e.as_str()));
            }
            // **Where this provider takes one.** See `cache_key`.
            if let Some(k) = &key {
                body.insert("prompt_cache_key".into(), json!(k));
            }
            // **OpenRouter's web search, where the surface offers it**
            // (#1119), and never where no tools are offered, nor on the last
            // calls of the budget, which are kept for recording.
            let search = (self.server_tools && offer && left > RESERVED_FOR_RECORDING)
                .then(|| ask.tools.web_search())
                .flatten();
            let tools = offer.then(|| tools_json(&defs, search));
            // What this round should cost the server to read, for noticing
            // one that read far less (#592).
            let sent = estimated_prompt_tokens(&msgs, tools.as_ref());
            if let Some(t) = tools {
                body.insert("tools".into(), t);
            }
            let resp = self.post(&Value::Object(body))?;

            // **The searches it ran, told to the surface** (#1119), which
            // counts them for the turn.
            if let Some(n) = resp.get("usage").map(web_searches).filter(|n| *n > 0) {
                ask.tools.searched(n);
            }
            if let Some(u) = resp.get("usage").and_then(normalise_usage) {
                // **A server that cut the prompt says so only here** (#592).
                // MEASURED 2026-09-30, Ollama 0.35.0 at a 2048-token window:
                // a 9,041-token prompt was answered 200, with no error, from
                // the 1,026 tokens it kept -- and answered wrong. Such an
                // answer is set aside as `TooMuchContext`, which the harness
                // trims for and retries, as it does for a server that refuses.
                if let Some(why) = cut_short(&self.name, u.input(), sent) {
                    return Err(anyhow::Error::new(vilago_core::TooMuchContext(why)));
                }
                usage = Some(match usage {
                    Some(prev) => add(prev, u),
                    None => u,
                });
            }

            let choice = resp
                .get("choices")
                .and_then(|c| c.as_array())
                .and_then(|c| c.first())
                .with_context(|| {
                    format!("{} returned no choices: {}", self.name, truncate(&resp))
                })?;
            let msg = choice
                .get("message")
                .with_context(|| format!("{} returned a choice with no message", self.name))?;
            let content = msg
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let requested = msg
                .get("tool_calls")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            // **A reply cut off at the output limit** (#545): its calls'
            // arguments may be cut off too, so none of them is run. pi's rule
            // (`agent-loop.ts:478-502`).
            let cut_off = choice.get("finish_reason").and_then(Value::as_str) == Some("length");

            if requested.is_empty() {
                if !content.trim().is_empty() {
                    added.push(self.written(Entry::assistant(&content)));
                }
                return Ok(Answer {
                    text: content,
                    // Nothing to resume: this API stores no conversation.
                    handle: None,
                    usage,
                    tool_calls: calls,
                    added,
                });
            }

            // Echo the assistant turn back verbatim. Every tool_call_id in it
            // MUST get a reply below or the next request is rejected, which is
            // why the budget refuses a call rather than dropping it.
            msgs.push(msg.clone());
            // **The assistant's request, stored with its pairing intact.** The
            // wire requires every `tool_calls` entry to be followed by a `tool`
            // entry carrying the matching id; a stored conversation missing
            // either half is one whose next request is rejected.
            added.push(self.written(assistant_asking(msg, &requested)));

            for tc in &requested {
                let id = tc.get("id").and_then(Value::as_str).unwrap_or("");
                let f = tc.get("function");
                let name = f
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                // Arguments arrive as a JSON *string*. Malformed JSON is
                // ordinary, and must not fail the turn -- but it is said, and
                // the call not run (#545). It used to reach the tool as `{}`,
                // which then complained of a missing field the model had sent.
                let raw = f
                    .and_then(|f| f.get("arguments"))
                    .and_then(Value::as_str)
                    .unwrap_or("");

                // **The reserve holds call by call** (#1519 B3): what is
                // offered is worked out once a round, so a reply with several
                // calls could spend the calls kept for recording -- three
                // `run`s with three left, and the work turn couldn't move its
                // row. A call the surface narrows away once the reserve is
                // reached -- one it lists, and doesn't keep for recording --
                // is answered, not run, and not counted.
                let left_now = ask.tool_budget.saturating_sub(calls);
                let has = |l: &[ToolDef]| l.iter().any(|d| d.name == name);
                let kept_back = (1..=RESERVED_FOR_RECORDING).contains(&left_now)
                    && has(ask.tools.list())
                    && !has(ask.tools.list_within(left_now));
                let content = if kept_back {
                    format!(
                        "{name} was not run: the last {left_now} tool call(s) of this turn are \
                         kept for recording what happened. Record it now."
                    )
                } else if calls < ask.tool_budget {
                    calls += 1;
                    let args = if cut_off {
                        Err(format!(
                            "your reply hit the output limit before this call's arguments were \
                             complete, so {name} was not run; make the call again with shorter \
                             arguments"
                        ))
                    } else {
                        parse_arguments(raw).map_err(|why| {
                            format!(
                                "your arguments for {name} were not valid JSON ({why}), so it \
                                 was not run; call it again with a JSON object"
                            )
                        })
                    };
                    let out = match (repeats.withheld(name), args) {
                        // **Not run once withheld** (#1217): offered no more, a
                        // call of it that arrives anyway is answered with why,
                        // whatever its arguments (#1227's review, n1).
                        (Some(why), _) => why,
                        // The #545 note, in `vilago_core::Repeats` since #589 so
                        // the MCP server a spawned CLI calls says the same thing.
                        (None, Ok(args)) => {
                            let said = repeats.after(name, raw, ask.tools.call(name, &args));
                            // **And recorded when it withheld one** (m5).
                            for w in repeats.newly_withheld() {
                                ask.tools.withheld(&w.tool, &w.describe());
                            }
                            said
                        }
                        (None, Err(why)) => why,
                    };
                    // **Said out loud at the edge of the reserve.** A tool list
                    // that silently shrinks is a turn discovering it has lost a
                    // capability with no idea why. The narrowing is what
                    // enforces the reserve; this is what makes it legible.
                    let after = ask.tool_budget.saturating_sub(calls);
                    if after > 0 && after <= RESERVED_FOR_RECORDING {
                        format!(
                            "{out}\n\n{}",
                            vilago_core::runtime::reserve_note(after, ask.work_turn)
                        )
                    } else {
                        out
                    }
                } else {
                    // Answered, not skipped: the id has to be accounted for.
                    "the tool budget for this turn is used up; answer with what you have".into()
                };
                added.push(Entry::tool_result(id, &content));
                msgs.push(json!({
                    "role": "tool",
                    "tool_call_id": id,
                    "content": content,
                }));
            }
        }
    }
}

/// **What a call's arguments say, or why they say nothing** (#545).
///
/// - Nothing at all is no arguments, as a tool that takes none is called.
/// - An object is the arguments.
/// - A string that holds an object is the arguments: some models encode them
///   twice.
/// - Anything else is refused with the reason, for the model to read.
fn parse_arguments(raw: &str) -> std::result::Result<Value, String> {
    if raw.trim().is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(v @ Value::Object(_)) => Ok(v),
        Ok(Value::String(inner)) => match serde_json::from_str::<Value>(&inner) {
            Ok(v @ Value::Object(_)) => Ok(v),
            _ => Err("a string, not an object".into()),
        },
        Ok(other) => Err(format!("{other} is not an object")),
        Err(e) => Err(e.to_string()),
    }
}

fn truncate(v: &Value) -> String {
    v.to_string().chars().take(300).collect()
}

/// **An error a provider sent inside a 200 stream**, kept whole so `ask` can
/// type it (#957). Displays as the stream's error always read.
#[derive(Debug)]
struct MidStream(Value);

impl std::fmt::Display for MidStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the provider reported an error mid-stream: {}",
            truncate(&self.0)
        )
    }
}

impl std::error::Error for MidStream {}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// One whole response, as the wire now sends it.
    ///
    /// **The scripts stay written as whole responses** -- that is what a test
    /// is about -- and this turns each one into the stream a provider would
    /// actually send. So every test here exercises the SSE path end to end
    /// without a single one of them having to know it exists.
    ///
    /// The content is deliberately split across two deltas. A stub that sent
    /// each answer in one piece would agree with an assembler that only ever
    /// handled one piece, which is the shape of the bug it exists to catch.
    pub(crate) fn as_sse(reply: &Value) -> String {
        let mut out = String::new();
        let mut line = |v: Value| {
            out.push_str(&format!("data: {v}\n\n"));
        };
        // An error script stays an error: it arrives mid-stream, after a 200,
        // which is exactly how a real provider reports one.
        if reply.get("error").is_some() {
            line(reply.clone());
            out.push_str("data: [DONE]\n\n");
            return out;
        }
        let msg = &reply["choices"][0]["message"];
        let text = msg.get("content").and_then(Value::as_str).unwrap_or("");
        // Halfway, or the character boundary just before it.
        let mut half = text.len() / 2;
        while !text.is_char_boundary(half) {
            half -= 1;
        }
        let (a, b) = text.split_at(half);
        line(json!({"choices":[{"delta":{"role":"assistant","content":a}}]}));
        if !b.is_empty() {
            line(json!({"choices":[{"delta":{"content":b}}]}));
        }
        if let Some(tcs) = msg.get("tool_calls").and_then(Value::as_array) {
            for (i, tc) in tcs.iter().enumerate() {
                let mut d = tc.clone();
                d["index"] = json!(i);
                line(json!({"choices":[{"delta":{"tool_calls":[d]}}]}));
            }
        }
        if let Some(r) = reply["choices"][0].get("finish_reason") {
            line(json!({"choices":[{"delta":{},"finish_reason":r}]}));
        }
        if let Some(u) = reply.get("usage") {
            line(json!({"choices": [], "usage": u}));
        }
        out.push_str("data: [DONE]\n\n");
        out
    }

    /// A scripted Chat Completions server.
    ///
    /// Not a mock of our own client: it speaks the wire format, so a change that
    /// broke the request shape would be caught here rather than agreeing with
    /// itself. It records every request body for assertions.
    pub(crate) struct Stub {
        url: String,
        seen: Arc<Mutex<Vec<Value>>>,
    }

    impl Stub {
        pub(crate) fn serving(replies: Vec<Value>) -> Self {
            Self::cutting(replies, |_| None)
        }

        /// **As [`Stub::serving`], with the `i`th answer's body sent in two
        /// writes, cut at byte `cut(i)`** (#1516 B1), the second after a
        /// pause, so the client reads the two apart: what a network does to
        /// a body anywhere, the middle of a character included.
        pub(crate) fn cutting(replies: Vec<Value>, cut: fn(usize) -> Option<usize>) -> Self {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/v1", l.local_addr().unwrap());
            let seen = Arc::new(Mutex::new(Vec::new()));
            let sink = seen.clone();
            std::thread::spawn(move || {
                for (i, stream) in l.incoming().enumerate() {
                    let mut s = match stream {
                        Ok(s) => s,
                        Err(_) => break,
                    };
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut len = 0usize;
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 {
                            break;
                        }
                        let t = line.trim_end();
                        if t.is_empty() {
                            break;
                        }
                        if let Some(v) = t.strip_prefix("content-length: ") {
                            len = v.parse().unwrap_or(0);
                        } else if let Some(v) = t.strip_prefix("Content-Length: ") {
                            len = v.parse().unwrap_or(0);
                        }
                    }
                    let mut buf = vec![0u8; len];
                    r.read_exact(&mut buf).ok();
                    if let Ok(v) = serde_json::from_slice::<Value>(&buf) {
                        sink.lock().unwrap().push(v);
                    }
                    let reply = replies
                        .get(i)
                        .cloned()
                        .unwrap_or_else(|| json!({"error": "the stub ran out of replies"}));
                    // A refusal script is answered as one, before any stream:
                    // its status and its body. See `refused_with`.
                    if let Some(status) = reply.get("refused_with").and_then(Value::as_str) {
                        let body = reply["body"].to_string();
                        let _ = write!(
                            s,
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = s.flush();
                        continue;
                    }
                    let body = as_sse(&reply);
                    if let Some(k) = cut(i).filter(|k| (1..body.len()).contains(k)) {
                        let _ = s.set_nodelay(true);
                        let _ = write!(
                            s,
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len(),
                        );
                        let _ = s.write_all(&body.as_bytes()[..k]);
                        let _ = s.flush();
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        let _ = s.write_all(&body.as_bytes()[k..]);
                        let _ = s.flush();
                        continue;
                    }
                    let _ = write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = s.flush();
                }
            });
            Self { url, seen }
        }

        pub(crate) fn adapter(&self) -> ChatCompletions {
            ChatCompletions::new("stub", &self.url, Some("k".into()), "test-model").unwrap()
        }

        pub(crate) fn requests(&self) -> Vec<Value> {
            self.seen.lock().unwrap().clone()
        }
    }

    /// **Characters of two, three and four bytes**, in a reply's text and a
    /// tool call's arguments (#1516 B1): Hungarian, a dash and an emoji.
    pub(crate) const SPLIT_TEXT: &str = "Árvíztűrő tükörfúrógép — kész 🍇";
    pub(crate) const SPLIT_ARGS: &str = r#"{"path":"jegyzet.md","text":"Szőlő 🍇 és körte"}"#;

    pub(crate) fn split_reply() -> Value {
        json!({"choices": [{"message": {
            "role": "assistant",
            "content": SPLIT_TEXT,
            "tool_calls": [{
                "id": "c1",
                "type": "function",
                "function": {"name": "write_file", "arguments": SPLIT_ARGS}
            }]
        }, "finish_reason": "tool_calls"}]})
    }

    /// The text and the first tool call's arguments of an assembled answer.
    pub(crate) fn text_and_args(v: &Value) -> (String, String) {
        let m = &v["choices"][0]["message"];
        (
            m["content"].as_str().unwrap_or("").to_string(),
            m["tool_calls"][0]["function"]["arguments"]
                .as_str()
                .unwrap_or("")
                .to_string(),
        )
    }

    /// **Every body cut at every byte arrives whole** (#1516 B1; j2's code
    /// review, G). The stub sent each body in one write, which agreed with
    /// a reader that decoded each read on its own: a character split across
    /// two reads became two U+FFFD. Here the same answer is sent once for
    /// each byte it could be cut at, in two writes with a pause between, and
    /// each time its text and its tool's arguments are what was sent.
    #[test]
    fn every_body_cut_at_every_byte_arrives_whole() {
        let len = as_sse(&split_reply()).len();
        let stub = Stub::cutting(vec![split_reply(); len - 1], |i| Some(i + 1));
        let rt = stub.adapter();
        for k in 1..len {
            let v = rt.post(&json!({"messages": []})).unwrap();
            assert_eq!(
                text_and_args(&v),
                (SPLIT_TEXT.to_string(), SPLIT_ARGS.to_string()),
                "cut at byte {k} of {len}"
            );
        }
    }

    pub(crate) fn text_reply(s: &str) -> Value {
        json!({"choices": [{"message": {"role": "assistant", "content": s}}]})
    }

    /// A script the stub answers with `status` and `body`, as a provider
    /// refuses a request before it streams anything.
    fn refused_with(status: &str, body: Value) -> Value {
        json!({"refused_with": status, "body": body})
    }

    pub(crate) fn tool_reply(id: &str, name: &str, args: &str) -> Value {
        json!({"choices": [{"message": {
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": id,
                "type": "function",
                "function": {"name": name, "arguments": args}
            }]
        }}]})
    }

    #[test]
    fn the_whole_prompt_minus_the_cached_part_is_what_is_fresh() {
        // THE trap. prompt_tokens is the whole prompt with cached tokens as a
        // subset; Claude Code reports disjoint parts. Filling both without
        // subtracting double-counts the cache, which on a warm session is
        // nearly the entire number.
        let u = normalise_usage(&json!({
            "prompt_tokens": 2_376_988,
            "completion_tokens": 100,
            "prompt_tokens_details": {"cached_tokens": 2_376_982}
        }))
        .unwrap();
        assert_eq!(u.fresh, 6, "six were actually new");
        assert_eq!(u.cache_read, 2_376_982);
        assert_eq!(u.input(), 2_376_988, "and the parts still sum to the whole");
        assert_eq!(u.billable(), 6, "which is what a budget should see");
    }

    #[test]
    fn the_real_openrouter_usage_shape_is_split_correctly() {
        // Copied from an actual OpenRouter response, 2026-09-13. The field is
        // cache_write_tokens; this repository had guessed two other spellings,
        // and the failure mode was quiet -- a cache write counted as a fresh
        // token, which is the expensive half of the bill.
        let u = normalise_usage(&json!({
            "prompt_tokens": 1_000,
            "completion_tokens": 4,
            "prompt_tokens_details": {
                "cached_tokens": 600,
                "cache_write_tokens": 300,
                "audio_tokens": 0,
                "video_tokens": 0
            }
        }))
        .unwrap();
        assert_eq!(u.cache_read, 600);
        assert_eq!(u.cache_written, 300);
        assert_eq!(u.fresh, 100, "what was left after both cache parts");
        assert_eq!(
            u.input(),
            1_000,
            "and the disjoint parts still sum to the whole"
        );
    }

    #[test]
    fn a_server_reporting_more_cache_than_prompt_does_not_underflow_the_budget() {
        // Wrong input, but underflowing to ~1.8e19 would turn a small server
        // bug into a budget that never spends again.
        let u = normalise_usage(&json!({
            "prompt_tokens": 10,
            "completion_tokens": 1,
            "prompt_tokens_details": {"cached_tokens": 99}
        }))
        .unwrap();
        assert_eq!(u.fresh, 0);
    }

    #[test]
    fn no_usage_reported_is_none_rather_than_zero() {
        assert!(normalise_usage(&json!({})).is_none());
        assert!(normalise_usage(&json!({"prompt_tokens": 0, "completion_tokens": 0})).is_none());
    }

    #[test]
    fn a_group_chat_keeps_who_said_what_through_a_two_role_api() {
        let h = vec![
            Exchange {
                speaker: "Yuki".into(),
                text: "ship it".into(),
                ours: false,
            },
            Exchange {
                speaker: "j2".into(),
                text: "on it".into(),
                ours: true,
            },
            Exchange {
                speaker: "Dana".into(),
                text: "wait".into(),
                ours: false,
            },
        ];
        let m = from_conversation("be useful", &seed(&h), "[message from Yuki]\nwell?", &[]);
        assert_eq!(m[0]["role"], "system");
        assert_eq!(m[1]["role"], "user");
        assert_eq!(
            m[1]["content"], "Yuki: ship it",
            "a room has more than two parties and this API has two roles, so the \
             speaker has to survive in the text"
        );
        assert_eq!(m[2]["role"], "assistant");
        assert_eq!(m[3]["content"], "Dana: wait");
        assert_eq!(m[4]["role"], "user");
    }

    /// **The absence case is the one that matters.** An effort nobody asked
    /// for must not become a level on the wire: `reasoning_effort` missing
    /// leaves the provider on its own default, and sending "medium" because
    /// the field was `None` would silently overrule it everywhere.
    #[test]
    fn no_effort_sends_no_reasoning_effort_key() {
        let stub = Stub::serving(vec![text_reply("ok")]);
        let rt = stub.adapter();
        rt.ask(Ask {
            conversation: &[],
            system: "s",
            message: "hi",
            history: &[],
            handle: None,
            tools: &vilago_core::NoTools,
            images: &[],
            tool_budget: 4,
            work_turn: false,
        })
        .unwrap();
        assert!(
            stub.requests()[0].get("reasoning_effort").is_none(),
            "an unasked-for effort must not appear on the wire"
        );
    }

    /// **A surface that offers the provider's web search** (#1119): `run` and
    /// `task_act`, then only `task_act` at the reserve, as the real one;
    /// three searches a request when `offers`; and the searches it was told
    /// ran.
    struct Searching {
        all: Vec<vilago_core::ToolDef>,
        recording: Vec<vilago_core::ToolDef>,
        offers: bool,
        searched: std::sync::atomic::AtomicU32,
    }

    impl Searching {
        fn new(offers: bool) -> Self {
            Self {
                all: vec![def("run"), def("task_act")],
                recording: vec![def("task_act")],
                offers,
                searched: std::sync::atomic::AtomicU32::new(0),
            }
        }

        fn without_tools() -> Self {
            Self {
                all: Vec::new(),
                recording: Vec::new(),
                ..Self::new(true)
            }
        }

        fn searched(&self) -> u32 {
            self.searched.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl vilago_core::ToolSurface for Searching {
        fn list(&self) -> &[vilago_core::ToolDef] {
            &self.all
        }
        fn list_within(&self, left: u32) -> &[vilago_core::ToolDef] {
            if left > RESERVED_FOR_RECORDING {
                &self.all
            } else {
                &self.recording
            }
        }
        fn call(&self, _name: &str, _args: &Value) -> vilago_core::Told {
            vilago_core::Told::done("ok")
        }
        fn withheld(&self, _name: &str, _why: &str) {}
        fn guard(&self) -> Option<&Mutex<vilago_core::Repeats>> {
            None
        }
        fn web_search(&self) -> Option<vilago_core::WebSearch> {
            self.offers
                .then_some(vilago_core::WebSearch { max_uses: 3 })
        }
        fn searched(&self, n: u32) {
            self.searched
                .fetch_add(n, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// The server tools a request offered.
    fn server_tools(req: &Value) -> Vec<Value> {
        req["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["type"] != "function")
            .cloned()
            .collect()
    }

    /// The function tools a request offered, by name.
    fn function_tools(req: &Value) -> Vec<String> {
        req["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["type"] == "function")
            .map(|t| t["function"]["name"].as_str().unwrap_or("").to_string())
            .collect()
    }

    /// **OpenRouter offers its own web search beside the tools, where the
    /// surface does** (#1119): `openrouter:web_search`, with the request's
    /// `max_uses`, after the function tools, every round. Not where the
    /// surface doesn't offer it, nor from an address that isn't OpenRouter's,
    /// which wouldn't know it.
    #[test]
    fn openrouter_offers_its_web_search_beside_the_tools_where_the_surface_does() {
        let replies = || vec![calls_reply(&[("c1", "run")]), text_reply("found it")];
        let stub = Stub::serving(replies());
        let surface = Searching::new(true);
        let a = stub
            .adapter()
            .with_server_tools(true)
            .ask(asking(&surface, 10))
            .unwrap();
        assert_eq!(a.text, "found it");
        let reqs = stub.requests();
        assert_eq!(reqs.len(), 2);
        for r in &reqs {
            assert_eq!(function_tools(r), ["run", "task_act"]);
            assert_eq!(
                server_tools(r),
                [json!({"type": "openrouter:web_search", "parameters": {"max_uses": 3}})]
            );
        }
        let not_offered = Stub::serving(replies());
        not_offered
            .adapter()
            .with_server_tools(true)
            .ask(asking(&Searching::new(false), 10))
            .unwrap();
        assert!(server_tools(&not_offered.requests()[0]).is_empty());
        let elsewhere = Stub::serving(replies());
        elsewhere
            .adapter()
            .ask(asking(&Searching::new(true), 10))
            .unwrap();
        assert!(server_tools(&elsewhere.requests()[0]).is_empty());
        assert!(ChatCompletions::openrouter("sk", "m")
            .unwrap()
            .offers_server_tools());
        assert!(!ChatCompletions::openai("sk", "m")
            .unwrap()
            .offers_server_tools());
        assert!(!ChatCompletions::ollama("m").unwrap().offers_server_tools());
    }

    /// **The web search is left out where only the recording tools are
    /// offered, or none** (#1119): the last calls of the budget are kept for
    /// recording what happened, and a request with no tools offers no server
    /// tool either.
    #[test]
    fn the_web_search_is_left_out_where_only_recording_tools_or_none_are_offered() {
        let stub = Stub::serving(vec![
            calls_reply(&[("c1", "run")]),
            calls_reply(&[("c2", "task_act")]),
            text_reply("done"),
        ]);
        let surface = Searching::new(true);
        stub.adapter()
            .with_server_tools(true)
            .ask(asking(&surface, 3))
            .unwrap();
        let reqs = stub.requests();
        assert_eq!(reqs.len(), 3);
        assert_eq!(server_tools(&reqs[0]).len(), 1, "3 calls left: offered");
        assert_eq!(function_tools(&reqs[1]), ["task_act"]);
        assert!(
            server_tools(&reqs[1]).is_empty(),
            "2 left: kept for recording"
        );
        assert!(
            server_tools(&reqs[2]).is_empty(),
            "1 left: kept for recording"
        );
        let none = Stub::serving(vec![text_reply("hi")]);
        none.adapter()
            .with_server_tools(true)
            .ask(asking(&Searching::without_tools(), 10))
            .unwrap();
        assert!(none.requests()[0].get("tools").is_none());
    }

    /// **The searches an answer says ran are told to the surface** (#1119),
    /// which counts them for the turn: OpenRouter's
    /// `usage.server_tool_use_details.web_search_requests`, and Anthropic's
    /// `server_tool_use` spelling. None said is none.
    #[test]
    fn the_searches_an_answer_says_ran_are_told_to_the_surface() {
        let mut first = calls_reply(&[("c1", "run")]);
        first["usage"] = json!({"prompt_tokens": 10, "completion_tokens": 2,
            "server_tool_use_details": {"web_search_requests": 2, "tool_calls_requested": 2}});
        let mut second = text_reply("found it");
        second["usage"] = json!({"prompt_tokens": 12, "completion_tokens": 3,
            "server_tool_use": {"web_search_requests": 1}});
        let stub = Stub::serving(vec![first, second]);
        let surface = Searching::new(true);
        stub.adapter()
            .with_server_tools(true)
            .ask(asking(&surface, 10))
            .unwrap();
        assert_eq!(surface.searched(), 3);
        assert_eq!(web_searches(&json!({"prompt_tokens": 5})), 0);
        assert_eq!(
            web_searches(&json!({"server_tool_use_details": {"tool_calls_requested": 1}})),
            0
        );
    }

    /// **OpenRouter's requests ask for providers that collect no data, every
    /// round** (#632): `provider.data_collection: "deny"`. Set for an
    /// OpenRouter address, and for nowhere else.
    #[test]
    fn openrouter_is_asked_for_providers_that_collect_no_data() {
        let ask = || Ask {
            conversation: &[],
            system: "s",
            message: "hi",
            history: &[],
            handle: None,
            tools: &vilago_core::NoTools,
            images: &[],
            tool_budget: 4,
            work_turn: false,
        };
        let stub = Stub::serving(vec![text_reply("ok")]);
        stub.adapter()
            .with_data_collection_denied(true)
            .ask(ask())
            .unwrap();
        assert_eq!(
            stub.requests()[0]["provider"],
            json!({"data_collection": "deny"})
        );
        let plain = Stub::serving(vec![text_reply("ok")]);
        plain.adapter().ask(ask()).unwrap();
        assert!(plain.requests()[0].get("provider").is_none());
        assert!(ChatCompletions::openrouter("sk", "m")
            .unwrap()
            .denies_data_collection());
        assert!(!ChatCompletions::ollama("m")
            .unwrap()
            .denies_data_collection());
    }

    /// **OpenRouter's requests ask for providers that take every parameter,
    /// every round, and leave fallbacks on**: `provider` is exactly the two
    /// preferences, with no `allow_fallbacks`, on a round that offers tools
    /// and an effort and on the round after the call. Set for an OpenRouter
    /// address, and for nowhere else.
    #[test]
    fn openrouter_is_asked_for_providers_that_take_every_parameter() {
        let stub = Stub::serving(vec![
            tool_reply("call_1", "conformance_probe", r#"{"note":"x"}"#),
            text_reply("noted it"),
        ]);
        let surface = Recorder {
            defs: vec![vilago_core::ToolDef {
                name: "conformance_probe".into(),
                description: "probe".into(),
                schema: json!({"type":"object","properties":{}}),
            }],
            ..Default::default()
        };
        stub.adapter()
            .with_data_collection_denied(true)
            .with_parameters_required(true)
            .with_effort(Some(serde_json::from_value(json!("low")).unwrap()))
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "do it",
                history: &[],
                handle: None,
                tools: &surface,
                images: &[],
                tool_budget: 4,
                work_turn: false,
            })
            .unwrap();
        let reqs = stub.requests();
        assert_eq!(reqs.len(), 2, "one round to ask, one to answer");
        assert!(
            reqs[0].get("tools").is_some(),
            "the first round offers tools"
        );
        for r in &reqs {
            assert_eq!(
                r["provider"],
                json!({"data_collection": "deny", "require_parameters": true}),
                "and nothing else: fallbacks are left at OpenRouter's default, on"
            );
            assert_eq!(r["reasoning_effort"], "low");
        }

        let plain = Stub::serving(vec![text_reply("ok")]);
        plain
            .adapter()
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "hi",
                history: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images: &[],
                tool_budget: 4,
                work_turn: false,
            })
            .unwrap();
        assert!(plain.requests()[0].get("provider").is_none());

        assert!(ChatCompletions::openrouter("sk", "m")
            .unwrap()
            .requires_parameters());
        assert!(!ChatCompletions::ollama("m").unwrap().requires_parameters());
        assert!(!ChatCompletions::openai("sk", "m")
            .unwrap()
            .requires_parameters());
    }

    /// **Into `provider`, keeping what is there**, as `deny_data_collection`
    /// does: a `provider` that is not an object is replaced, and a body that
    /// is not an object is left alone.
    #[test]
    fn require_parameters_keeps_the_other_preferences() {
        assert_eq!(
            require_parameters(json!({"model": "m", "provider": {"data_collection": "deny"}})),
            json!({"model": "m", "provider": {"data_collection": "deny", "require_parameters": true}})
        );
        assert_eq!(
            require_parameters(json!({"provider": "x"})),
            json!({"provider": {"require_parameters": true}})
        );
        assert_eq!(require_parameters(json!([1])), json!([1]));
    }

    /// One round that calls a tool and one that answers, offering one tool.
    fn a_call_then_an_answer(adapter: ChatCompletions, stub: &Stub, system: &str) -> Answer {
        let surface = Recorder {
            defs: vec![vilago_core::ToolDef {
                name: "conformance_probe".into(),
                description: "probe".into(),
                schema: json!({"type":"object","properties":{}}),
            }],
            ..Default::default()
        };
        let a = adapter
            .ask(Ask {
                conversation: &[],
                system,
                message: "Yuki: do it",
                history: &[],
                handle: None,
                tools: &surface,
                images: &[],
                tool_budget: 4,
                work_turn: false,
            })
            .unwrap();
        assert_eq!(stub.requests().len(), 2, "one round to ask, one to answer");
        a
    }

    /// **Claude through OpenRouter is told where the fixed instructions end,
    /// and where the conversation so far ends, every round**: `cache_control`
    /// on the system message and on the last message, and nowhere else. On
    /// the copy sent only: what the turn stores is as it was.
    #[test]
    fn claude_through_openrouter_marks_the_fixed_instructions_and_the_last_message() {
        let stub = Stub::serving(vec![
            tool_reply("call_1", "conformance_probe", r#"{"note":"x"}"#),
            text_reply("did it"),
        ]);
        let a = a_call_then_an_answer(stub.adapter().with_cache_marked(true), &stub, "you are j9");
        let reqs = stub.requests();
        let marked = |text: &str| json!([{"type": "text", "text": text, "cache_control": {"type": "ephemeral"}}]);
        for r in &reqs {
            assert_eq!(r["messages"][0]["role"], "system");
            assert_eq!(r["messages"][0]["content"], marked("you are j9"));
            assert_eq!(
                r.to_string().matches("cache_control").count(),
                2,
                "two marks a round, of Claude's four: {r}"
            );
        }
        // The first round ends on the person's message, the second on the
        // tool's result, and that message is no longer marked there.
        assert_eq!(reqs[0]["messages"][1]["content"], marked("Yuki: do it"));
        let second = reqs[1]["messages"].as_array().unwrap();
        assert_eq!(second[1]["content"], "Yuki: do it");
        assert_eq!(second[2]["role"], "assistant");
        assert!(second[2].get("tool_calls").is_some());
        assert_eq!(second[3]["role"], "tool");
        assert_eq!(second[3]["content"], marked("noted"));

        // Stored as sent before the marks: strings, replayed byte for byte.
        assert!(a.added.iter().all(|e| !e.content.contains("cache_control")));
        assert_eq!(a.added[0].content, "Yuki: do it");

        // Not marked when not asked: another model, or another provider.
        let plain = Stub::serving(vec![
            tool_reply("call_1", "conformance_probe", r#"{"note":"x"}"#),
            text_reply("did it"),
        ]);
        a_call_then_an_answer(plain.adapter(), &plain, "you are j9");
        for r in plain.requests() {
            assert!(!r.to_string().contains("cache_control"), "{r}");
            assert_eq!(r["messages"][0]["content"], "you are j9");
        }
    }

    /// **Which runtimes mark**: a Claude model through OpenRouter, by its id
    /// or an alias; not another model there, and not Claude's name elsewhere.
    #[test]
    fn only_claude_through_openrouter_is_marked() {
        for m in [
            "anthropic/claude-sonnet-5.5",
            "~anthropic/claude-haiku-latest",
        ] {
            assert!(
                ChatCompletions::openrouter("sk", m).unwrap().marks_cache(),
                "{m}"
            );
        }
        for m in [
            "openai/gpt-6.1-sol",
            "deepseek/deepseek-v4.1-flash",
            "claude-sonnet-5.5",
        ] {
            assert!(
                !ChatCompletions::openrouter("sk", m).unwrap().marks_cache(),
                "{m}"
            );
        }
        assert!(
            !ChatCompletions::openai("sk", "anthropic/claude-sonnet-5.5")
                .unwrap()
                .marks_cache()
        );
        assert!(!ChatCompletions::ollama("anthropic/claude-sonnet-5.5")
            .unwrap()
            .marks_cache());
    }

    /// **The mark goes on the last text there is**: back past an empty
    /// message or one that only called tools, on a picture's words rather
    /// than the picture, and never on an empty system message.
    #[test]
    fn the_last_mark_skips_what_has_no_text() {
        let eph = json!({"type": "ephemeral"});
        let b = mark_cache(json!({"messages": [
            {"role": "system", "content": ""},
            {"role": "user", "content": "look"},
            {"role": "assistant", "content": "", "tool_calls": [{"id": "c"}]},
            {"role": "tool", "tool_call_id": "c", "content": ""},
        ]}));
        let m = b["messages"].as_array().unwrap();
        assert_eq!(m[0]["content"], "", "an empty system message is left alone");
        assert_eq!(m[1]["content"][0]["cache_control"], eph);
        assert_eq!(m[2]["content"], "");
        assert_eq!(m[3]["content"], "");

        let b = mark_cache(json!({"messages": [
            {"role": "system", "content": "s"},
            {"role": "user", "content": [
                {"type": "text", "text": "this one"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AA"}},
            ]},
        ]}));
        let parts = b["messages"][1]["content"].as_array().unwrap();
        assert_eq!(parts[0]["cache_control"], eph);
        assert!(parts[1].get("cache_control").is_none());

        // Nothing to mark is nothing changed.
        assert_eq!(mark_cache(json!({"messages": []})), json!({"messages": []}));
        assert_eq!(mark_cache(json!([1])), json!([1]));
    }

    /// **The same `prompt_cache_key` on every round and every turn with the
    /// same instructions**, another for other instructions, and none where
    /// it is not sent: OpenRouter and OpenAI send one, Ollama does not.
    #[test]
    fn the_cache_key_is_steady_for_the_same_instructions() {
        let stub = Stub::serving(vec![
            tool_reply("call_1", "conformance_probe", r#"{"note":"x"}"#),
            text_reply("did it"),
        ]);
        a_call_then_an_answer(stub.adapter().with_cache_key(true), &stub, "you are j9");
        let reqs = stub.requests();
        let key = reqs[0]["prompt_cache_key"].as_str().unwrap().to_string();
        assert_eq!(reqs[1]["prompt_cache_key"], key.as_str());
        assert_eq!(
            key,
            cache_key("you are j9"),
            "and the next turn's is the same"
        );
        assert!(
            key.starts_with("vilago-") && key.len() == "vilago-".len() + 16,
            "{key}"
        );
        assert!(!key.contains("j9"), "a hash says nothing of what it is of");
        assert_ne!(cache_key("you are j9"), cache_key("you are j8"));

        let plain = Stub::serving(vec![text_reply("ok")]);
        plain
            .adapter()
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "hi",
                history: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images: &[],
                tool_budget: 4,
                work_turn: false,
            })
            .unwrap();
        assert!(plain.requests()[0].get("prompt_cache_key").is_none());

        assert!(ChatCompletions::openrouter("sk", "m")
            .unwrap()
            .sends_cache_key());
        assert!(ChatCompletions::openai("sk", "m")
            .unwrap()
            .sends_cache_key());
        assert!(!ChatCompletions::ollama("m").unwrap().sends_cache_key());
        assert!(
            !ChatCompletions::new("x", "https://api.example.com/v1", None, "m")
                .unwrap()
                .sends_cache_key()
        );
    }

    /// **Claude through OpenRouter reads from the cache from the second
    /// round on** (on home by hand, with `--ignored`): the key from the file
    /// `VILAGO_LIVE_OPENROUTER_KEY_FILE`, the model `VILAGO_LIVE_CLAUDE` or
    /// `anthropic/claude-haiku-5.5`. A turn that calls a tool and then
    /// answers, and a second turn continuing it. No key is printed.
    #[test]
    #[ignore]
    fn live_claude_through_openrouter_reads_from_the_cache() {
        let file = std::env::var("VILAGO_LIVE_OPENROUTER_KEY_FILE")
            .expect("VILAGO_LIVE_OPENROUTER_KEY_FILE names the key this check sends with");
        let key = std::fs::read_to_string(file).unwrap().trim().to_string();
        let model = std::env::var("VILAGO_LIVE_CLAUDE")
            .unwrap_or_else(|_| "anthropic/claude-haiku-5.5".into());
        let rt = ChatCompletions::openrouter(key, &model).unwrap();
        assert!(rt.marks_cache() && rt.sends_cache_key());
        // Over the most any Claude model needs before it caches, 4,096 tokens,
        // and new each run, so nothing an earlier run cached is read.
        let mut system = format!("You are j9, Yuki's agent. Run {}.\n", vilago_core::now());
        for i in 0..300 {
            system.push_str(&format!(
                "Rule {i}: say what you did in plain words, briefly, to the person it is for.\n"
            ));
        }
        system
            .push_str("When Yuki asks for a note, call the note tool once, then say it's done.\n");
        let surface = Recorder {
            defs: vec![vilago_core::ToolDef {
                name: "note".into(),
                description: "Put a note on the board.".into(),
                schema: json!({"type": "object", "properties": {"text": {"type": "string"}},
                               "required": ["text"]}),
            }],
            ..Default::default()
        };
        let ask = |conversation: &[Entry], message: &str| {
            rt.ask(Ask {
                conversation,
                system: &system,
                message,
                history: &[],
                handle: None,
                tools: &surface,
                images: &[],
                tool_budget: 4,
                work_turn: false,
            })
            .unwrap()
        };
        let first = ask(&[], "Yuki: put a note on the board saying 'cache test'.");
        let u = first.usage.expect("usage");
        eprintln!(
            "first turn, {} call(s): fresh {} written {} read {} out {}",
            first.tool_calls, u.fresh, u.cache_written, u.cache_read, u.output
        );
        assert_eq!(first.tool_calls, 1, "the note, so two rounds");
        assert!(
            u.cache_written > 4_000,
            "the first round wrote the instructions"
        );
        assert!(u.cache_read > 4_000, "the second round read them back");

        let second = ask(&first.added, "Yuki: thanks.");
        let v = second.usage.expect("usage");
        eprintln!(
            "second turn, {} call(s): fresh {} written {} read {} out {}",
            second.tool_calls, v.fresh, v.cache_written, v.cache_read, v.output
        );
        assert!(
            v.cache_read >= u.cache_read,
            "the next turn read the instructions and the turn before"
        );
    }

    /// OpenRouter's whole 404 for a request no host takes in full, MEASURED
    /// 2026-11-12: `mistralai/mistral-nemo`, tools and an effort.
    fn no_host_takes_them() -> Value {
        json!({"error": {
            "message": "No endpoints found that can handle the requested parameters. To learn more about provider routing, visit: https://openrouter.ai/docs/guides/routing/provider-selection",
            "code": 404,
            "metadata": {
                "routing_funnel": [
                    {"step": "Initial Endpoints", "endpoint_count": 5},
                    {"step": "Filter by Tool Compatibility", "endpoint_count": 3}
                ],
                "failed_routing_step": "Filter by Parameters"
            }
        }})
    }

    /// OpenRouter's whole 404 for tools no host of the model serves,
    /// MEASURED the same day (`kt/midm-k-3.0-pro`), with or without
    /// `require_parameters`.
    fn no_host_serves_tools() -> Value {
        json!({"error": {
            "message": "No endpoints found that support tool use. Try disabling \"run\". To learn more about provider routing, visit: https://openrouter.ai/docs/guides/routing/provider-selection",
            "code": 404,
            "metadata": {
                "routing_funnel": [{"step": "Initial Endpoints", "endpoint_count": 1}],
                "failed_routing_step": "Filter by Tool Compatibility"
            }
        }})
    }

    fn probe_surface() -> Recorder {
        Recorder {
            defs: vec![vilago_core::ToolDef {
                name: "conformance_probe".into(),
                description: "probe".into(),
                schema: json!({"type":"object","properties":{}}),
            }],
            ..Default::default()
        }
    }

    /// **A request no host takes in full is sent again without requiring
    /// that, once, and the turn's later rounds go without it**, so the agent
    /// gets its answer. The second sending is the first with only
    /// `require_parameters` gone: `data_collection: "deny"`, the effort and
    /// Claude's cache marks stay.
    #[test]
    fn a_request_no_host_takes_in_full_is_sent_again_without_requiring_it() {
        let stub = Stub::serving(vec![
            refused_with("404 Not Found", no_host_takes_them()),
            tool_reply("call_1", "conformance_probe", r#"{"note":"x"}"#),
            text_reply("noted it"),
        ]);
        let surface = probe_surface();
        let a = stub
            .adapter()
            .with_data_collection_denied(true)
            .with_parameters_required(true)
            .with_cache_marked(true)
            .with_effort(Some(serde_json::from_value(json!("low")).unwrap()))
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "do it",
                history: &[],
                handle: None,
                tools: &surface,
                images: &[],
                tool_budget: 4,
                work_turn: false,
            })
            .unwrap();
        assert_eq!(a.text, "noted it");
        assert_eq!(surface.names(), vec!["conformance_probe"], "the call ran");
        let reqs = stub.requests();
        assert_eq!(
            reqs.len(),
            3,
            "refused, sent again, then the round after the call, sent once"
        );
        assert_eq!(
            reqs[0]["provider"],
            json!({"data_collection": "deny", "require_parameters": true})
        );
        let unrouted = |r: &Value| {
            let mut r = r.clone();
            r.as_object_mut().unwrap().remove("provider");
            r
        };
        assert_eq!(unrouted(&reqs[1]), unrouted(&reqs[0]), "the same request");
        assert!(reqs[1].get("tools").is_some());
        assert_eq!(
            reqs[1]["messages"][0]["content"][0]["cache_control"],
            json!({"type": "ephemeral"}),
            "marked, as the first sending was"
        );
        for r in &reqs[1..] {
            assert_eq!(
                r["provider"],
                json!({"data_collection": "deny"}),
                "without requiring every parameter, and still collecting no data"
            );
            assert_eq!(r["reasoning_effort"], "low", "the effort is still sent");
        }
    }

    /// **Nothing else is sent again, and nothing twice**: each of these still
    /// reads as the model being unavailable. A gone model (OpenRouter's 404
    /// and 400), a model no host serves with tools, the parameters refusal
    /// when nothing asked for every parameter, and that refusal on the second
    /// sending. Each stub would answer the next request, so a wrong retry
    /// shows as a success.
    #[test]
    fn only_that_refusal_is_sent_again_and_only_once() {
        let gone = json!({"error": {"message": "No endpoints found for test-model.", "code": 404}});
        let invalid =
            json!({"error": {"message": "test-model is not a valid model ID", "code": 400}});
        let cases = [
            (
                "a gone model",
                true,
                vec![refused_with("404 Not Found", gone), text_reply("ok")],
                1,
            ),
            (
                "an id that is not a model",
                true,
                vec![refused_with("400 Bad Request", invalid), text_reply("ok")],
                1,
            ),
            (
                "no host serves tools",
                true,
                vec![
                    refused_with("404 Not Found", no_host_serves_tools()),
                    text_reply("ok"),
                ],
                1,
            ),
            (
                "nothing required",
                false,
                vec![
                    refused_with("404 Not Found", no_host_takes_them()),
                    text_reply("ok"),
                ],
                1,
            ),
            (
                "refused again",
                true,
                vec![
                    refused_with("404 Not Found", no_host_takes_them()),
                    refused_with("404 Not Found", no_host_takes_them()),
                    text_reply("ok"),
                ],
                2,
            ),
        ];
        for (why, required, replies, sent) in cases {
            let stub = Stub::serving(replies);
            let surface = probe_surface();
            let e = stub
                .adapter()
                .with_data_collection_denied(true)
                .with_parameters_required(required)
                .ask(Ask {
                    conversation: &[],
                    system: "s",
                    message: "do it",
                    history: &[],
                    handle: None,
                    tools: &surface,
                    images: &[],
                    tool_budget: 4,
                    work_turn: false,
                })
                .expect_err(why);
            assert_eq!(
                e.downcast_ref::<vilago_core::Refused>()
                    .map(|r| r.kind.clone()),
                Some(vilago_core::Kind::ModelUnavailable {
                    model: Some("test-model".into())
                }),
                "{why}: {e:#}"
            );
            assert_eq!(stub.requests().len(), sent, "{why}");
        }
    }

    /// **The parameters refusal is known by its step or by its words**, either
    /// alone, and only on a 404.
    #[test]
    fn the_parameters_refusal_is_known_by_its_step_or_its_words() {
        assert!(no_host_takes_every_parameter(
            404,
            &no_host_takes_them().to_string()
        ));
        assert!(no_host_takes_every_parameter(
            404,
            r#"{"error":{"message":"x","code":404,"metadata":{"failed_routing_step":"Filter by Parameters"}}}"#
        ));
        assert!(no_host_takes_every_parameter(
            404,
            "No endpoints found that can handle the requested parameters."
        ));
        assert!(!no_host_takes_every_parameter(
            400,
            &no_host_takes_them().to_string()
        ));
        assert!(!no_host_takes_every_parameter(
            404,
            &no_host_serves_tools().to_string()
        ));
        assert!(!no_host_takes_every_parameter(
            404,
            r#"{"error":{"message":"No endpoints found for m.","code":404}}"#
        ));
    }

    /// **What is logged names the model and the setting no host took**: what
    /// was sent, less the fields that cannot be it.
    #[test]
    fn the_line_logged_names_the_model_and_the_setting() {
        let body = json!({
            "model": "mistralai/mistral-nemo",
            "messages": [{"role": "user", "content": "hi"}],
            "stream": true,
            "stream_options": {"include_usage": true},
            "reasoning_effort": "low",
            "tools": [],
            "prompt_cache_key": "vilago-0123456789abcdef",
            "provider": {"data_collection": "deny", "require_parameters": true}
        });
        assert_eq!(
            sent_again_without_requiring("openrouter", "mistralai/mistral-nemo", &body),
            "openrouter: no host of mistralai/mistral-nemo takes every setting sent \
             (reasoning_effort: low); sent again without require_parameters, so a \
             host may ignore it"
        );
        let bare = sent_again_without_requiring("openrouter", "m", &json!({"model": "m"}));
        assert!(bare.contains("(none it could name)"), "{bare}");
    }

    /// **A model none of whose hosts takes an effort still answers through
    /// OpenRouter with one set** (on home by hand, with `--ignored`): the key
    /// from the file `VILAGO_LIVE_OPENROUTER_KEY_FILE`, the model
    /// `VILAGO_LIVE_UNMET` or `mistralai/mistral-nemo`, which lists tools and
    /// no reasoning. A tool is on offer. It is refused once, then answered.
    /// No key is printed.
    #[test]
    #[ignore]
    fn live_a_model_no_host_takes_an_effort_for_still_answers() {
        let file = std::env::var("VILAGO_LIVE_OPENROUTER_KEY_FILE")
            .expect("VILAGO_LIVE_OPENROUTER_KEY_FILE names the key this check sends with");
        let key = std::fs::read_to_string(file).unwrap().trim().to_string();
        let model =
            std::env::var("VILAGO_LIVE_UNMET").unwrap_or_else(|_| "mistralai/mistral-nemo".into());
        let rt = ChatCompletions::openrouter(key, &model)
            .unwrap()
            .with_effort(Some(serde_json::from_value(json!("low")).unwrap()));
        assert!(rt.requires_parameters() && rt.denies_data_collection());
        let surface = probe_surface();
        let a = rt
            .ask(Ask {
                conversation: &[],
                system: "Answer in one short sentence.",
                message: "Yuki: say hello.",
                history: &[],
                handle: None,
                tools: &surface,
                images: &[],
                tool_budget: 2,
                work_turn: false,
            })
            .unwrap();
        eprintln!(
            "{model}: {:?}, {} call(s), sent again: {}",
            a.text,
            a.tool_calls,
            rt.parameters_unmet
                .load(std::sync::atomic::Ordering::Relaxed)
        );
        assert!(
            rt.parameters_unmet
                .load(std::sync::atomic::Ordering::Relaxed),
            "refused for the effort, then sent again"
        );
        assert!(!a.text.trim().is_empty(), "and answered");
    }

    /// **Verbatim, including a rung this crate has never heard of.** The
    /// ladder belongs to the model, not to this adapter: MEASURED 2026-09-19,
    /// `gpt-5.6-terra` accepts `none` and `xhigh` while `gpt-5-nano` accepts
    /// `minimal` and neither of the others does. An adapter that normalised
    /// what it was given would have to know all of that, and would be wrong
    /// the next time a model ships.
    #[test]
    fn effort_reaches_the_wire_exactly_as_written() {
        for level in ["none", "low", "medium", "high", "xhigh", "max", "minimal"] {
            let stub = Stub::serving(vec![text_reply("ok")]);
            let rt = stub
                .adapter()
                .with_effort(Some(serde_json::from_value(json!(level)).unwrap()));
            rt.ask(Ask {
                conversation: &[],
                system: "s",
                message: "hi",
                history: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images: &[],
                tool_budget: 4,
                work_turn: false,
            })
            .unwrap();
            assert_eq!(stub.requests()[0]["reasoning_effort"], level);
        }
    }

    #[test]
    fn a_plain_answer_is_one_round_trip_and_no_tools_field() {
        let stub = Stub::serving(vec![text_reply("hello there")]);
        let rt = stub.adapter();
        let a = rt
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "hi",
                history: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images: &[],
                tool_budget: 4,
                work_turn: false,
            })
            .unwrap();
        assert_eq!(a.text, "hello there");
        assert_eq!(a.tool_calls, 0);
        assert!(a.handle.is_none(), "this API stores no conversation");
        let reqs = stub.requests();
        assert_eq!(reqs.len(), 1);
        assert!(
            reqs[0].get("tools").is_none(),
            "an empty surface must not send an empty tools array, which some \
             servers reject"
        );
        // **Streamed, and the request has to say so.** Not a style choice: the
        // read timeout can only measure silence if bytes arrive as they are
        // produced. Buffered, a long generation and a dead socket are the same
        // observation -- MEASURED, five work turns on one row died of exactly
        // that confusion at 300s each.
        assert_eq!(reqs[0]["stream"], json!(true));
        assert_eq!(
            reqs[0]["stream_options"]["include_usage"],
            json!(true),
            "usage only arrives in the final chunk if it was asked for"
        );
    }

    #[test]
    fn a_tool_call_goes_back_through_the_surface_and_its_result_is_returned_to_the_model() {
        let stub = Stub::serving(vec![
            tool_reply("call_1", "conformance_probe", r#"{"note":"x"}"#),
            text_reply("noted it"),
        ]);
        let rt = stub.adapter();
        let surface = Recorder::default();
        let a = rt
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "do it",
                history: &[],
                handle: None,
                tools: &surface,
                images: &[],
                tool_budget: 4,
                work_turn: false,
            })
            .unwrap();
        assert_eq!(a.text, "noted it");
        assert_eq!(a.tool_calls, 1);
        assert_eq!(surface.names(), vec!["conformance_probe"]);

        let reqs = stub.requests();
        assert_eq!(reqs.len(), 2, "one round to ask, one to answer");
        let second = reqs[1]["messages"].as_array().unwrap();
        let tool_msg = second.last().unwrap();
        assert_eq!(tool_msg["role"], "tool");
        assert_eq!(
            tool_msg["tool_call_id"], "call_1",
            "the id has to match or the request is rejected"
        );
        assert_eq!(tool_msg["content"], "noted");
    }

    /// Ask once with `replies` scripted, on a surface that records what ran;
    /// hand back the answer, what ran, and each tool result the model was
    /// sent, in order.
    fn with_tools(replies: Vec<Value>) -> (Answer, Vec<(String, Value)>, Vec<Value>) {
        let stub = Stub::serving(replies);
        let surface = Recorder::default();
        let a = stub
            .adapter()
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "m",
                history: &[],
                handle: None,
                tools: &surface,
                images: &[],
                tool_budget: 8,
                work_turn: false,
            })
            .unwrap();
        let ran = surface.seen.lock().unwrap().clone();
        let results = stub.requests().last().unwrap()["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "tool")
            .cloned()
            .collect();
        (a, ran, results)
    }

    /// **Arguments that are not JSON are said, and the call is not run**
    /// (#545). They used to reach the tool as `{}`, which then named a
    /// missing field the model had sent. The turn goes on, and the id is
    /// answered, so the next request is valid.
    #[test]
    fn malformed_tool_arguments_are_said_and_the_call_is_not_run() {
        let (a, ran, results) = with_tools(vec![
            tool_reply("c1", "conformance_probe", "{not json at all"),
            text_reply("ok"),
        ]);
        assert!(ran.is_empty(), "not run: {ran:?}");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["tool_call_id"], "c1");
        let said = results[0]["content"].as_str().unwrap();
        assert!(
            said.starts_with("your arguments for conformance_probe were not valid JSON ("),
            "{said}"
        );
        assert_eq!(a.tool_calls, 1, "it counts against the budget");
        assert_eq!(a.text, "ok");
    }

    /// **Arguments encoded twice -- an object inside a JSON string -- are the
    /// object** (#545), and nothing at all is no arguments.
    #[test]
    fn arguments_encoded_twice_are_read_and_none_at_all_is_an_empty_object() {
        let (_, ran, _) = with_tools(vec![
            tool_reply("c1", "run", r#""{\"command\":\"ls\"}""#),
            tool_reply("c2", "list_files", ""),
            text_reply("ok"),
        ]);
        assert_eq!(ran[0], ("run".to_string(), json!({"command": "ls"})));
        assert_eq!(ran[1], ("list_files".to_string(), json!({})));
    }

    /// **A reply cut off at the output limit runs none of its calls** (#545):
    /// their arguments may be cut off too. Each is answered, saying why.
    #[test]
    fn a_reply_cut_off_at_the_output_limit_runs_none_of_its_calls() {
        let mut cut = tool_reply("c1", "run", r#"{"command":"ls"}"#);
        cut["choices"][0]["finish_reason"] = json!("length");
        let (a, ran, results) = with_tools(vec![cut, text_reply("ok")]);
        assert!(ran.is_empty(), "not run: {ran:?}");
        let said = results[0]["content"].as_str().unwrap();
        assert!(said.contains("hit the output limit"), "{said}");
        assert_eq!(a.text, "ok");

        let mut done = tool_reply("c1", "run", r#"{"command":"ls"}"#);
        done["choices"][0]["finish_reason"] = json!("tool_calls");
        let (_, ran, _) = with_tools(vec![done, text_reply("ok")]);
        assert_eq!(ran.len(), 1, "any other reason runs it");
    }

    /// **The third identical call with the same result is told so** (#545),
    /// and still run: a command that polls is called again on purpose.
    #[test]
    fn the_third_identical_call_with_the_same_result_is_told_so() {
        let same = || tool_reply("c", "run", r#"{"command":"make status"}"#);
        let (_, ran, results) = with_tools(vec![same(), same(), same(), text_reply("done")]);
        assert_eq!(ran.len(), 3, "all three ran");
        let said: Vec<&str> = results
            .iter()
            .map(|r| r["content"].as_str().unwrap())
            .collect();
        assert_eq!(said[0], "noted");
        assert_eq!(said[1], "noted");
        // Word for word, written out rather than read from the constant, so a
        // change to what the model is told fails here (#589: the note moved
        // into `vilago_core::Repeats`, and this pins that it did not change).
        assert_eq!(
            said[2],
            "noted\n\n[this is the third identical call with the same result; it will not \
             change by asking again]"
        );

        let (_, _, results) = with_tools(vec![
            same(),
            tool_reply("c", "run", r#"{"command":"make other"}"#),
            same(),
            text_reply("done"),
        ]);
        assert!(
            !results[2]["content"]
                .as_str()
                .unwrap()
                .contains("identical"),
            "not three in a row"
        );
    }

    /// A surface whose `take_on` is always refused, for the same reason, and
    /// whose `remember` is done.
    #[derive(Default)]
    struct Refuser {
        seen: Mutex<Vec<String>>,
        /// What it was told the turn withheld (#1227's review, m5).
        told: Mutex<Vec<(String, String)>>,
    }

    impl vilago_core::ToolSurface for Refuser {
        fn list(&self) -> &[vilago_core::ToolDef] {
            static DEFS: std::sync::OnceLock<Vec<vilago_core::ToolDef>> =
                std::sync::OnceLock::new();
            DEFS.get_or_init(|| {
                ["take_on", "remember"]
                    .iter()
                    .map(|n| vilago_core::ToolDef {
                        name: n.to_string(),
                        description: "d".into(),
                        schema: json!({"type": "object"}),
                    })
                    .collect()
            })
        }
        fn call(&self, name: &str, _args: &Value) -> vilago_core::Told {
            self.seen.lock().unwrap().push(name.to_string());
            if name == "take_on" {
                vilago_core::Told::refused(
                    "tasks.rs:1",
                    "options are for a decision you raise for your human (verb decide)",
                )
            } else {
                vilago_core::Told::done("kept")
            }
        }
        fn withheld(&self, name: &str, why: &str) {
            self.told
                .lock()
                .unwrap()
                .push((name.to_string(), why.to_string()));
        }
        fn guard(&self) -> Option<&Mutex<vilago_core::Repeats>> {
            None
        }
    }

    /// **A tool refused three times running is not offered again this turn**
    /// (#1217). MEASURED on home, 2026-10-24: in one turn, a routed j1 sent a
    /// refused `take_on` 48 times in about four minutes. The request after the
    /// third refusal offers the turn's other tools and not that one, and a
    /// call of it that arrives anyway is answered with why and not run,
    /// whatever its arguments (#1227's review, n1). The surface is told it
    /// was withheld, for the record (m5).
    #[test]
    fn a_tool_refused_three_times_running_is_not_offered_again() {
        let call = |id: &str| {
            tool_reply(
                id,
                "take_on",
                r#"{"title":"x","pointer":"y","verb":"do","options":[]}"#,
            )
        };
        let stub = Stub::serving(vec![
            call("c1"),
            call("c2"),
            call("c3"),
            tool_reply("c4", "take_on", "{not json"),
            text_reply("I couldn't take it on"),
        ]);
        let surface = Refuser::default();
        let a = stub
            .adapter()
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "m",
                history: &[],
                handle: None,
                tools: &surface,
                images: &[],
                tool_budget: 8,
                work_turn: false,
            })
            .unwrap();
        assert_eq!(a.text, "I couldn't take it on");
        assert_eq!(
            surface.seen.lock().unwrap().len(),
            3,
            "the fourth was not run"
        );
        let reqs = stub.requests();
        let offered = |i: usize| -> Vec<String> {
            reqs[i]["tools"]
                .as_array()
                .map(|t| {
                    t.iter()
                        .map(|d| d["function"]["name"].as_str().unwrap().to_string())
                        .collect()
                })
                .unwrap_or_default()
        };
        assert!(
            offered(2).contains(&"take_on".to_string()),
            "{:?}",
            offered(2)
        );
        assert_eq!(
            offered(3),
            vec!["remember".to_string()],
            "not after the third"
        );
        let results: Vec<String> = reqs.last().unwrap()["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "tool")
            .map(|m| m["content"].as_str().unwrap().to_string())
            .collect();
        assert!(
            results[2].contains("isn't offered again this turn"),
            "{}",
            results[2]
        );
        assert!(results[3].contains("take_on was not run"), "{}", results[3]);
        let told = surface.told.lock().unwrap().clone();
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].0, "take_on");
        assert!(told[0].1.contains("code tasks.rs:1"), "{}", told[0].1);
    }

    /// **A turn's guard lasts across its asks** (#1227's review, n5): a
    /// routed turn asks again after a too-long refusal, and what it withheld
    /// stays withheld. Two asks through one `Guarded`, as `ask_or_trim_once`
    /// makes them.
    #[test]
    fn a_turns_guard_lasts_across_its_asks() {
        let refuser = Refuser::default();
        let guarded = vilago_core::runtime::Guarded::new(&refuser);
        let ask = |stub: &Stub| {
            stub.adapter()
                .ask(Ask {
                    conversation: &[],
                    system: "s",
                    message: "m",
                    history: &[],
                    handle: None,
                    tools: &guarded,
                    images: &[],
                    tool_budget: 8,
                    work_turn: false,
                })
                .unwrap()
        };
        let call = |id: &str| tool_reply(id, "take_on", r#"{"title":"x","pointer":"y"}"#);
        let first = Stub::serving(vec![call("c1"), call("c2"), call("c3"), text_reply("no")]);
        ask(&first);
        let second = Stub::serving(vec![text_reply("still no")]);
        ask(&second);
        let names: Vec<String> = second.requests()[0]["tools"]
            .as_array()
            .map(|t| {
                t.iter()
                    .map(|d| d["function"]["name"].as_str().unwrap().to_string())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(names, vec!["remember".to_string()], "withheld still");
    }

    /// **Identical polls that are done are all run** (#545, kept by #1217):
    /// only refusals and failures are counted.
    #[test]
    fn identical_polls_that_are_done_are_all_run() {
        let same = || tool_reply("c", "run", r#"{"command":"make status"}"#);
        let (_, ran, _) = with_tools(vec![
            same(),
            same(),
            same(),
            same(),
            same(),
            text_reply("done"),
        ]);
        assert_eq!(ran.len(), 5);
    }

    #[test]
    fn past_the_budget_every_call_is_still_answered_so_the_next_request_is_valid() {
        // The subtle one. Every tool_call_id in an assistant message must have a
        // matching tool message or the API rejects the whole request. So an
        // exhausted budget REFUSES a call, it does not drop it.
        let stub = Stub::serving(vec![
            tool_reply("c1", "conformance_probe", "{}"),
            tool_reply("c2", "conformance_probe", "{}"),
            text_reply("done"),
        ]);
        let rt = stub.adapter();
        let surface = Recorder::default();
        let a = rt
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "m",
                history: &[],
                handle: None,
                tools: &surface,
                images: &[],
                tool_budget: 1,
                work_turn: false,
            })
            .unwrap();
        assert_eq!(a.tool_calls, 1, "the ceiling held");
        assert_eq!(surface.names().len(), 1, "and the surface saw only one");
        let reqs = stub.requests();
        let last = reqs.last().unwrap();
        assert!(
            last.get("tools").is_none(),
            "with the budget gone the tools are withdrawn, which is what makes \
             the loop terminate"
        );
        let msgs = last["messages"].as_array().unwrap();
        let refused = msgs.iter().find(|m| m["tool_call_id"] == "c2").unwrap();
        assert!(
            refused["content"].as_str().unwrap().contains("used up"),
            "c2 was answered rather than dropped"
        );
    }

    /// Read one request to its end: headers, then as much body as
    /// `Content-Length` says. Answering before that sends an RST (see
    /// `an_http_error_carries_the_body_because_that_is_where_the_reason_is`).
    fn read_request(s: &mut std::net::TcpStream) {
        use std::io::Read;
        let mut seen = Vec::new();
        let mut byte = [0u8; 1];
        while !seen.ends_with(b"\r\n\r\n") {
            match s.read(&mut byte) {
                Ok(0) | Err(_) => break,
                Ok(_) => seen.push(byte[0]),
            }
        }
        let len = String::from_utf8_lossy(&seen)
            .to_ascii_lowercase()
            .split("content-length:")
            .nth(1)
            .and_then(|t| t.split("\r\n").next().map(str::trim).map(str::to_string))
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or(0);
        let mut rest = vec![0u8; len];
        let _ = s.read_exact(&mut rest);
    }

    /// A server for one request: it reads it, then `respond` answers.
    fn one_answer(respond: impl FnOnce(&mut std::net::TcpStream) + Send + 'static) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        std::thread::spawn(move || {
            if let Ok(mut s) = l.incoming().next().unwrap() {
                read_request(&mut s);
                respond(&mut s);
            }
        });
        url
    }

    /// 200 and an event stream, then `piece` every `every`, until the reader
    /// hangs up or `for_at_most` has passed. **It always stops**, so an
    /// answer read without its limit or its deadline fails in seconds rather
    /// than running away (#439's measured runaway).
    fn a_stream(
        piece: &'static [u8],
        every: Duration,
        for_at_most: Duration,
    ) -> impl FnOnce(&mut std::net::TcpStream) + Send + 'static {
        move |s| {
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            );
            let started = std::time::Instant::now();
            while started.elapsed() < for_at_most && s.write_all(piece).is_ok() {
                std::thread::sleep(every);
            }
        }
    }

    fn ask_it(url: &str) -> (String, Duration) {
        ask_adapter(ChatCompletions::new("stub", url, None, "m").unwrap())
    }

    /// [`ask_it`], with the adapter the caller built.
    fn ask_adapter(adapter: ChatCompletions) -> (String, Duration) {
        let started = std::time::Instant::now();
        let e = adapter
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "m",
                history: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images: &[],
                tool_budget: 1,
                work_turn: false,
            })
            .unwrap_err();
        (format!("{e:#}"), started.elapsed())
    }

    /// **A redirect is not followed** (#451): a 307 would re-send the whole
    /// prompt to the address it names, which is never asked.
    #[test]
    fn a_redirect_is_not_followed_with_the_prompt() {
        let second = TcpListener::bind("127.0.0.1:0").unwrap();
        let elsewhere = format!(
            "http://{}/v1/chat/completions",
            second.local_addr().unwrap()
        );
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let a = asked.clone();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = second.accept() {
                a.store(true, std::sync::atomic::Ordering::SeqCst);
                read_request(&mut s);
                let _ =
                    s.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n");
            }
        });
        let url = one_answer(move |s| {
            let _ = write!(
                s,
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: {elsewhere}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        });
        let (e, _) = ask_it(&url);
        assert!(e.contains("307"), "{e}");
        assert!(
            !asked.load(std::sync::atomic::Ordering::SeqCst),
            "the prompt was sent on to the redirect's address"
        );
    }

    /// **An answer past its limit is not read further.** The stub writes
    /// past 16 MiB as fast as it is read, and stops at 17 MiB or when the
    /// client hangs up. It wrote 64 KiB a millisecond for one second of wall
    /// time, which under load (#671) did not reach 16 MiB: the answer then
    /// ended with nothing in it, and the test failed on that instead.
    ///
    /// **Only the size limit can end this read** (#2130). Under load the
    /// two-second deadline of a test ran out before 16 MiB had moved, and the
    /// deadline's message was the one asserted on. The deadline here is twice
    /// as long as the stub keeps writing, so the deadline cannot come first;
    /// the deadline has its own test.
    #[test]
    fn an_answer_past_its_limit_is_refused() {
        static PIECE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        let piece = PIECE.get_or_init(|| {
            let mut p = b": ".to_vec();
            p.extend(std::iter::repeat_n(b'x', 64 * 1024));
            p.push(b'\n');
            p
        });
        let stub_stops_after = Duration::from_secs(60);
        let url = one_answer(move |s: &mut std::net::TcpStream| {
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            );
            let (mut sent, started) = (0usize, std::time::Instant::now());
            while sent < 17 * 1024 * 1024
                && started.elapsed() < stub_stops_after
                && s.write_all(piece).is_ok()
            {
                sent += piece.len();
            }
        });
        let (e, _) = ask_adapter(
            ChatCompletions::new("stub", &url, None, "m")
                .unwrap()
                .with_answer_within(stub_stops_after * 2),
        );
        assert!(e.contains("more than 16 MiB"), "{e}");
    }

    /// **An answer that never ends is stopped at its deadline**: a keep-alive
    /// every 100 ms never lets the silence timeout fire, so only the deadline
    /// ends it -- two seconds under test.
    #[test]
    fn an_answer_that_never_ends_is_stopped_at_its_deadline() {
        let url = one_answer(a_stream(
            b":\n",
            Duration::from_millis(100),
            Duration::from_secs(30),
        ));
        let (e, took) = ask_it(&url);
        assert!(e.contains("kept sending its answer"), "{e}");
        // Without the deadline it reads the whole 30 s stream; the deadline is
        // 2 s (#848: a bound a few seconds under the broken case fails a correct build under load).
        assert!(took < Duration::from_secs(15), "{took:?}");
    }

    /// **A refusal's body is read only so far**: its reason is at the start,
    /// and one that never ends is not read to its end.
    #[test]
    fn a_refusals_body_is_read_only_so_far() {
        let url = one_answer(|s| {
            let _ = s.write_all(
                b"HTTP/1.1 500 Internal Server Error\r\nConnection: close\r\n\r\n{\"error\":\"overloaded\"}",
            );
            let started = std::time::Instant::now();
            let bytes = [b'x'; 8192];
            while started.elapsed() < Duration::from_secs(30) && s.write_all(&bytes).is_ok() {
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        let (e, took) = ask_it(&url);
        assert!(e.contains("500") && e.contains("overloaded"), "{e}");
        // Read to its end, the body takes 30 s (#848: a bound a few seconds under the broken case fails a correct build under load).
        assert!(took < Duration::from_secs(15), "read to its end: {took:?}");
    }

    #[test]
    fn an_http_error_carries_the_body_because_that_is_where_the_reason_is() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        std::thread::spawn(move || {
            if let Ok(mut s) = l.incoming().next().unwrap() {
                // **Read the request before answering it.** Replying and
                // closing while the client is still writing sends an RST, and
                // the client then reports "received unexpected message from
                // connection" instead of the 400 this test is about. It is a
                // race, so it passed until the suite got slow enough to lose
                // it -- MEASURED once the `run` tool's tests started spawning
                // processes beside it.
                use std::io::Read;
                let mut seen = Vec::new();
                let mut byte = [0u8; 1];
                while !seen.ends_with(b"\r\n\r\n") {
                    match s.read(&mut byte) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => seen.push(byte[0]),
                    }
                }
                let len = String::from_utf8_lossy(&seen)
                    .to_ascii_lowercase()
                    .split("content-length:")
                    .nth(1)
                    .and_then(|t| t.split("\r\n").next().map(str::trim).map(str::to_string))
                    .and_then(|n| n.parse::<usize>().ok())
                    .unwrap_or(0);
                let mut rest = vec![0u8; len];
                let _ = s.read_exact(&mut rest);

                let body = r#"{"error":{"message":"model `nope` not found"}}"#;
                let _ = write!(
                    s,
                    "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
            }
        });
        let rt = ChatCompletions::new("stub", &url, None, "nope").unwrap();
        let e = rt
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "m",
                history: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images: &[],
                tool_budget: 1,
                work_turn: false,
            })
            .unwrap_err();
        let s = format!("{e:#}");
        assert!(s.contains("400"), "{s}");
        assert!(
            s.contains("not found"),
            "a bare status turns a fixable mistake into a mystery: {s}"
        );
    }

    /// A stub answering one request with `status` and `body`.
    fn refusing(status: &'static str, body: &'static str) -> String {
        one_answer(move |s| {
            let _ = write!(
                s,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        })
    }

    fn refusing_with(status: &'static str, headers: &'static str, body: &'static str) -> String {
        one_answer(move |s| {
            let _ = write!(
                s,
                "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        })
    }

    /// **A provider's refusal comes back as `Refused`, by kind** (#957), and
    /// still reads as it always did: status and reason.
    #[test]
    fn a_refusal_comes_back_typed_and_reads_as_before() {
        let e = ask_once(&refusing(
            "402 Payment Required",
            r#"{"error":{"message":"Insufficient credits","code":402}}"#,
        ));
        let r = e.downcast_ref::<vilago_core::Refused>().expect("typed");
        assert_eq!(r.kind, vilago_core::Kind::NoCredits);
        assert_eq!(r.service, vilago_core::Service::Other("stub".into()));
        let said = format!("{e:#}");
        assert!(
            said.contains("402") && said.contains("Insufficient credits"),
            "{said}"
        );

        let e = ask_once(&refusing(
            "404 Not Found",
            r#"{"error":{"message":"No endpoints found for m","code":404}}"#,
        ));
        assert_eq!(
            e.downcast_ref::<vilago_core::Refused>()
                .map(|r| r.kind.clone()),
            Some(vilago_core::Kind::ModelUnavailable {
                model: Some("m".into())
            }),
            "the model asked for is named: {e:#}"
        );

        // The control: a 500 is not a refusal and reads as before.
        let e = ask_once(&refusing("500 Internal Server Error", "boom"));
        assert!(e.downcast_ref::<vilago_core::Refused>().is_none(), "{e:#}");
        assert!(format!("{e:#}").contains("500"), "{e:#}");
    }

    /// **A 429's `Retry-After` becomes its reset** (#957).
    #[test]
    fn a_rate_limit_brings_its_retry_after() {
        let before = vilago_core::now();
        let e = ask_once(&refusing_with(
            "429 Too Many Requests",
            "Retry-After: 20\r\n",
            r#"{"error":{"message":"Rate limit exceeded","code":429}}"#,
        ));
        let r = e.downcast_ref::<vilago_core::Refused>().expect("typed");
        assert_eq!(r.kind, vilago_core::Kind::RateLimited);
        let until = r.until.expect("a reset");
        assert!(
            (before + 19..=vilago_core::now() + 21).contains(&until),
            "{until}"
        );
    }

    /// **An error inside a 200 stream is typed too** (#957): it is how
    /// providers report rate limits after the headers have gone.
    #[test]
    fn an_error_mid_stream_is_typed() {
        let stub = Stub::serving(vec![
            json!({"error":{"code":429,"message":"Rate limit exceeded"}}),
        ]);
        let e = ask_once(&stub.url);
        assert_eq!(
            e.downcast_ref::<vilago_core::Refused>()
                .map(|r| r.kind.clone()),
            Some(vilago_core::Kind::RateLimited),
            "{e:#}"
        );
        assert!(
            format!("{e:#}").contains("mid-stream"),
            "reads as before: {e:#}"
        );
    }

    fn ask_once(url: &str) -> anyhow::Error {
        ChatCompletions::new("stub", url, None, "m")
            .unwrap()
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "m",
                history: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images: &[],
                tool_budget: 1,
                work_turn: false,
            })
            .unwrap_err()
    }

    /// **A 401 is a refused key, by its type; a 403 is not** (#587). The 403
    /// is the control: OpenRouter sends one for input its moderation flagged,
    /// and a mapping that took every 4xx would send the room to replace a key
    /// that works.
    #[test]
    fn a_401_is_a_refused_login_and_a_403_is_not() {
        let e = ask_once(&refusing(
            "401 Unauthorized",
            r#"{"error":{"message":"No auth credentials found","code":401}}"#,
        ));
        assert!(
            e.downcast_ref::<vilago_core::LoginRefused>().is_some(),
            "a 401 is a refused login: {e:#}"
        );
        // It reads as a refusal always has, status and reason both.
        let said = format!("{e:#}");
        assert!(
            said.contains("401") && said.contains("No auth credentials"),
            "{said}"
        );

        let e = ask_once(&refusing(
            "403 Forbidden",
            r#"{"error":{"message":"Input was flagged by moderation","code":403}}"#,
        ));
        assert!(
            e.downcast_ref::<vilago_core::LoginRefused>().is_none(),
            "a 403 is not a refused login: {e:#}"
        );
    }

    /// **A refusal on length comes back as `TooMuchContext`, and another 400
    /// does not** (#587): the harness asks for the type.
    #[test]
    fn a_refusal_on_length_is_typed_and_another_400_is_not() {
        let e = ask_once(&refusing(
            "400 Bad Request",
            r#"{"error":{"message":"This model's maximum context length is 8192 tokens","code":"context_length_exceeded"}}"#,
        ));
        assert!(
            e.downcast_ref::<vilago_core::TooMuchContext>().is_some(),
            "{e:#}"
        );
        assert!(format!("{e:#}").contains("maximum context length"), "{e:#}");

        let e = ask_once(&refusing(
            "400 Bad Request",
            r#"{"error":{"message":"model `nope` not found"}}"#,
        ));
        assert!(
            e.downcast_ref::<vilago_core::TooMuchContext>().is_none(),
            "{e:#}"
        );
    }

    /// A reply that reports reading `prompt_tokens`, or no usage at all.
    fn answered_having_read(prompt_tokens: Option<u64>) -> Value {
        let mut r = text_reply("marigold? no: minutes");
        if let Some(n) = prompt_tokens {
            r["usage"] = json!({"prompt_tokens": n, "completion_tokens": 5, "total_tokens": n + 5});
        }
        r
    }

    fn ask_with(
        rt: &ChatCompletions,
        message: &str,
        images: &[vilago_core::Seen],
    ) -> anyhow::Result<Answer> {
        rt.ask(Ask {
            conversation: &[],
            system: "s",
            message,
            history: &[],
            handle: None,
            tools: &vilago_core::NoTools,
            images,
            tool_budget: 0,
            work_turn: false,
        })
    }

    /// **A server that read far less than it was sent has its answer set
    /// aside** (#592), as `TooMuchContext`, which the harness trims for. The
    /// shape MEASURED from Ollama 0.35.0 at a 2048-token window: 200, no
    /// error, and a `prompt_tokens` a fraction of what was sent. The controls:
    /// a count that matches, and no count at all.
    #[test]
    fn a_server_that_read_far_less_than_it_was_sent_is_not_believed() {
        // About 5,500 tokens by the estimate.
        let long = "The committee reviewed the item and recorded no objection. ".repeat(340);

        let stub = Stub::serving(vec![answered_having_read(Some(1_026))]);
        let e = ask_with(&stub.adapter(), &long, &[]).unwrap_err();
        assert!(
            e.downcast_ref::<vilago_core::TooMuchContext>().is_some(),
            "{e:#}"
        );
        let said = format!("{e:#}");
        assert!(said.contains("stub read 1026 of about"), "{said}");
        assert!(said.contains("set `context`"), "{said}");

        let stub = Stub::serving(vec![answered_having_read(Some(5_000))]);
        assert!(
            ask_with(&stub.adapter(), &long, &[]).is_ok(),
            "a count that matches"
        );

        let stub = Stub::serving(vec![answered_having_read(None)]);
        assert!(
            ask_with(&stub.adapter(), &long, &[]).is_ok(),
            "no count at all"
        );
    }

    /// **A picture is not counted by its base64** (#592): servers count one
    /// by its tiles, so a short message with a large picture read as a few
    /// hundred tokens is not a cut.
    #[test]
    fn a_pictures_base64_is_not_counted_as_prompt() {
        let picture = vilago_core::Seen {
            media_type: "image/png".into(),
            base64: "A".repeat(400_000),
            name: "big.png".into(),
        };
        let stub = Stub::serving(vec![answered_having_read(Some(900))]);
        assert!(ask_with(
            &stub.adapter(),
            "what is in this?",
            std::slice::from_ref(&picture)
        )
        .is_ok());
    }

    #[test]
    fn ollama_sends_no_authorization_header() {
        let rt = ChatCompletions::ollama("qwen3").unwrap();
        assert!(rt.api_key.is_none());
        assert_eq!(rt.base_url, "http://localhost:11434/v1");
        assert_eq!(rt.name(), "ollama");
    }

    #[test]
    fn a_trailing_slash_in_the_base_url_does_not_become_a_double_slash() {
        let rt = ChatCompletions::new("x", "https://example.org/v1/", None, "m").unwrap();
        assert_eq!(rt.base_url, "https://example.org/v1");
    }

    /// The conformance suite, against this adapter, over the wire format.
    ///
    /// The suite asks four times; the script answers each one the way a
    /// well-behaved model would, including calling the probe so the tool checks
    /// are actually exercised rather than reported N/A.
    #[test]
    fn the_adapter_passes_the_conformance_suite() {
        use vilago_core::conformance;
        let usage = json!({"prompt_tokens": 120, "completion_tokens": 8,
                           "prompt_tokens_details": {"cached_tokens": 100}});
        let with_usage = |mut v: Value| {
            v.as_object_mut()
                .unwrap()
                .insert("usage".into(), usage.clone());
            v
        };
        let stub = Stub::serving(vec![
            // 1. a_turn_completes / text / handle / usage
            with_usage(text_reply("hello")),
            // 2. the ceiling: asked for two, budget is one
            with_usage(tool_reply("c1", "conformance_probe", r#"{"note":"one"}"#)),
            with_usage(text_reply("stopped at one")),
            // 3. budget of zero: tools are never offered, so answer directly
            with_usage(text_reply("no tools for me")),
            // 4. a refusal must not fail the turn
            with_usage(tool_reply("c3", "conformance_probe", r#"{"note":"x"}"#)),
            with_usage(text_reply("it refused, so here is what I have")),
        ]);
        let rt = stub.adapter();
        let report = conformance::run(&rt);
        assert!(report.passed(), "{}", report.summary());
        // **Backlog is not a pass.** `passed()` sees only `Fail` and
        // `unexercised()` only `NotExercised`, so a check that APPLIES and
        // cannot be run yet is invisible to both -- which is how the largest
        // untested invariant in the suite could have sat in a list nothing
        // read. A routed adapter has none, and asserting that here is what
        // keeps it true when one appears.
        assert!(
            report.unreachable().is_empty(),
            "a routed runtime should have nothing unreachable:\n{}",
            report.summary()
        );
        assert!(
            report.unexercised().is_empty(),
            "the script calls tools, so every check should have run:\n{}",
            report.summary()
        );
    }

    #[derive(Default)]
    pub(crate) struct Recorder {
        pub(crate) defs: Vec<vilago_core::ToolDef>,
        pub(crate) seen: Mutex<Vec<(String, Value)>>,
    }

    impl Recorder {
        fn names(&self) -> Vec<String> {
            self.seen
                .lock()
                .unwrap()
                .iter()
                .map(|(n, _)| n.clone())
                .collect()
        }
    }

    impl vilago_core::ToolSurface for Recorder {
        fn list(&self) -> &[vilago_core::ToolDef] {
            &self.defs
        }
        fn call(&self, name: &str, args: &Value) -> vilago_core::Told {
            self.seen
                .lock()
                .unwrap()
                .push((name.to_string(), args.clone()));
            vilago_core::Told::done("noted")
        }
        fn withheld(&self, _name: &str, _why: &str) {}
        fn guard(&self) -> Option<&Mutex<vilago_core::Repeats>> {
            None
        }
    }

    /// A surface shaped like the real one: everything, until the reserve, then
    /// only the tool that records an outcome.
    struct Reserving {
        all: Vec<vilago_core::ToolDef>,
        recording: Vec<vilago_core::ToolDef>,
        offered: std::sync::Mutex<Vec<usize>>,
        /// The calls that reached a tool, in order.
        ran: std::sync::Mutex<Vec<String>>,
        closes_after: Option<usize>,
    }

    impl Reserving {
        pub(crate) fn new() -> Self {
            let all = vec![def("run"), def("task_act")];
            let recording = vec![def("task_act")];
            Self {
                all,
                recording,
                offered: std::sync::Mutex::new(Vec::new()),
                ran: std::sync::Mutex::new(Vec::new()),
                closes_after: None,
            }
        }

        /// Closed, as a turn's surface is past its deadline, once `n` calls
        /// have run.
        fn closing_after(mut self, n: usize) -> Self {
            self.closes_after = Some(n);
            self
        }
    }

    fn def(n: &str) -> vilago_core::ToolDef {
        vilago_core::ToolDef {
            name: n.into(),
            description: n.into(),
            schema: json!({"type":"object","properties":{}}),
        }
    }

    impl vilago_core::ToolSurface for Reserving {
        fn list(&self) -> &[vilago_core::ToolDef] {
            &self.all
        }
        fn list_within(&self, left: u32) -> &[vilago_core::ToolDef] {
            let out = if left > RESERVED_FOR_RECORDING {
                &self.all
            } else {
                &self.recording
            };
            self.offered.lock().unwrap().push(out.len());
            out
        }
        fn call(&self, name: &str, _args: &Value) -> vilago_core::Told {
            self.ran.lock().unwrap().push(name.to_string());
            vilago_core::Told::done("ok")
        }
        fn withheld(&self, _name: &str, _why: &str) {}
        fn guard(&self) -> Option<&Mutex<vilago_core::Repeats>> {
            None
        }
        fn remaining(&self) -> Option<Duration> {
            let n = self.closes_after?;
            Some(if self.ran.lock().unwrap().len() >= n {
                Duration::ZERO
            } else {
                Duration::from_secs(60)
            })
        }
    }

    /// A reply asking for each of `calls`, `(id, tool)`, at once.
    fn calls_reply(calls: &[(&str, &str)]) -> Value {
        let tool_calls: Vec<Value> = calls
            .iter()
            .map(|(id, name)| {
                json!({"id": id, "type": "function",
                    "function": {"name": name, "arguments": "{}"}})
            })
            .collect();
        json!({"choices": [{"message": {
            "role": "assistant", "content": null, "tool_calls": tool_calls}}]})
    }

    fn asking<'a>(surface: &'a dyn vilago_core::ToolSurface, budget: u32) -> Ask<'a> {
        Ask {
            conversation: &[],
            system: "s",
            message: "m",
            history: &[],
            handle: None,
            tools: surface,
            images: &[],
            tool_budget: budget,
            work_turn: false,
        }
    }

    /// **A model that keeps calling gets its budget, and is told at its
    /// reserve as its kind of turn is** (#1646): a row's work turn, 200 calls
    /// and that its next turn picks up from its notes; a chat turn, 50 and to
    /// record what happened. Each is told at 2 and at 1 left, and no more
    /// often.
    #[test]
    fn a_turn_that_keeps_calling_gets_its_budget_and_is_told_at_its_reserve() {
        for (work_turn, budget, told) in [
            (
                true,
                200u32,
                "Note what you've done and what's next on the row: its next turn picks up from \
                 there.",
            ),
            (false, 50, "Use them to record what happened."),
        ] {
            let ids: Vec<String> = (0..budget + 4).map(|n| format!("c{n}")).collect();
            let mut replies: Vec<Value> = ids
                .iter()
                .map(|id| calls_reply(&[(id.as_str(), "task_act")]))
                .collect();
            replies.push(text_reply("done"));
            let stub = Stub::serving(replies);
            let surface = Reserving::new();
            let a = stub
                .adapter()
                .ask(Ask {
                    work_turn,
                    ..asking(&surface, budget)
                })
                .unwrap();
            assert_eq!(a.tool_calls, budget, "a work turn: {work_turn}");
            assert_eq!(surface.ran.lock().unwrap().len(), budget as usize);
            let said: Vec<&str> = a
                .added
                .iter()
                .filter(|e| e.content.contains("tool call(s) left in this turn"))
                .map(|e| e.content.as_str())
                .collect();
            assert_eq!(said.len(), 2, "a work turn: {work_turn}: {said:?}");
            assert!(
                said[0].contains("[2 tool call(s) left") && said[0].contains(told),
                "{said:?}"
            );
            assert!(
                said[1].contains("[1 tool call(s) left") && said[1].contains(told),
                "{said:?}"
            );
        }
    }

    /// **Parallel calls can't spend the recording reserve** (#1519 B3): what
    /// is offered was worked out once a round, so four `run`s asked at once
    /// with four calls left all ran, and the work turn's `task_act` found
    /// the budget gone. Two run; the two past the reserve are answered, not
    /// run, and the call that records still goes.
    #[test]
    fn parallel_calls_cannot_spend_the_recording_reserve() {
        let stub = Stub::serving(vec![
            calls_reply(&[("c1", "run"), ("c2", "run"), ("c3", "run"), ("c4", "run")]),
            calls_reply(&[("c5", "task_act")]),
            text_reply("done"),
        ]);
        let surface = Reserving::new();
        let a = stub.adapter().ask(asking(&surface, 4)).unwrap();
        assert_eq!(*surface.ran.lock().unwrap(), ["run", "run", "task_act"]);
        assert_eq!(a.tool_calls, 3, "what didn't run isn't counted");
        let kept: Vec<&str> = a
            .added
            .iter()
            .filter(|e| e.content.contains("kept for recording"))
            .map(|e| e.content.as_str())
            .collect();
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert!(kept[0].starts_with("run was not run"), "{kept:?}");
    }

    /// **No request is sent after the surface closes** (#1519 B3): a turn
    /// past its deadline, or stopped, closes its surface, and the next
    /// round's request -- the whole context, paid for -- still went, with no
    /// tools offered, for nobody to read. One closed before the first round
    /// sends nothing; one that closes during a round's calls sends nothing
    /// more.
    #[test]
    fn no_request_is_sent_after_the_surface_closes() {
        let stub = Stub::serving(vec![tool_reply("c1", "run", "{}"), text_reply("unread")]);
        let surface = Reserving::new().closing_after(1);
        let e = stub.adapter().ask(asking(&surface, 8)).unwrap_err();
        assert!(format!("{e:#}").contains("closed after 1 round"), "{e:#}");
        assert_eq!(stub.requests().len(), 1, "a request after it closed");
        assert_eq!(*surface.ran.lock().unwrap(), ["run"]);
        // Closed before it began, as `Until` is past its deadline.
        let stub = Stub::serving(vec![text_reply("unread")]);
        let inner = Reserving::new();
        let past = std::time::Instant::now() - Duration::from_secs(1);
        let until = vilago_core::runtime::Until::new(&inner, past);
        assert!(stub.adapter().ask(asking(&until, 8)).is_err());
        assert!(stub.requests().is_empty(), "{:?}", stub.requests());
    }

    /// **The round cap ends the loop** (#1519 B3): it only stopped offering
    /// tools, and a model that asked for one anyway, round after round, was
    /// answered and asked again for as long as it went on.
    #[test]
    fn a_model_that_never_stops_calling_tools_is_ended_at_the_round_cap() {
        let replies: Vec<Value> = (0..MAX_ROUNDS + 6)
            .map(|i| tool_reply(&format!("c{i}"), "run", "{}"))
            .collect();
        let stub = Stub::serving(replies);
        let surface = Reserving::new();
        let e = stub.adapter().ask(asking(&surface, 1000)).unwrap_err();
        assert!(
            format!("{e:#}").contains(&format!("after {MAX_ROUNDS} rounds")),
            "{e:#}"
        );
        assert_eq!(stub.requests().len(), MAX_ROUNDS);
    }

    /// **The whole point, end to end.** MEASURED 2026-09-15 23:22: j1 made
    /// exactly 16 `run` calls against a `TOOL_BUDGET` of 16 -- its value then --
    /// hunting for a Go
    /// toolchain that was not installed, and had no call left to fail its row.
    /// `#t37` is still Open.
    ///
    /// The model here does the same thing -- asks for `run` every round -- and
    /// the adapter must narrow what it is offered before the budget is gone,
    /// rather than at the cliff where nothing is offered at all.
    #[test]
    fn a_turn_that_spends_everything_exploring_is_still_offered_the_tool_that_records() {
        let budget = 6u32;
        // One `run` per round, more than the budget allows.
        let mut replies: Vec<Value> = (0..budget as usize + 2)
            .map(|i| tool_reply(&format!("c{i}"), "run", "{}"))
            .collect();
        replies.push(text_reply("done"));
        let stub = Stub::serving(replies);
        let rt = stub.adapter();
        let surface = Reserving::new();

        rt.ask(Ask {
            conversation: &[],
            system: "s",
            message: "m",
            history: &[],
            handle: None,
            tools: &surface,
            images: &[],
            tool_budget: budget,
            work_turn: false,
        })
        .unwrap();

        let offered = surface.offered.lock().unwrap().clone();
        assert!(
            offered.contains(&1),
            "the narrowed list was never offered: {offered:?}"
        );
        assert_eq!(
            *offered.last().unwrap(),
            1,
            "the last rounds of a turn must offer only the recording tool"
        );
        // And the narrowing happens BEFORE the cliff: there is a round where
        // one tool is offered, not zero.
        let first_narrow = offered.iter().position(|n| *n == 1).unwrap();
        assert!(
            first_narrow < offered.len() - 1,
            "narrowed only on the very last round, which is the cliff again"
        );
    }
}

/// **Constructing an adapter must be safe from async code.**
#[cfg(test)]
mod construction {
    use super::*;

    /// MEASURED 2026-09-17: `ChatCompletions::new` built a
    /// `reqwest::blocking::Client` at construction, the routed turn is
    /// async, and `ClientBuilder::build()` starts a background runtime and
    /// waits for it -- which panics inside an async context:
    ///
    /// ```text
    ///  9: <reqwest::blocking::client::ClientHandle>::new
    /// 10: <reqwest::blocking::client::ClientBuilder>::build
    ///     Cannot drop a runtime in a context where blocking is not allowed.
    /// ```
    ///
    /// The turn then produced no triage, no sign of life and no outcome, and
    /// the room reads that as somebody having nothing to add.
    ///
    /// This test is the guard: it constructs one on a tokio worker, which is
    /// exactly where it panicked.
    #[tokio::test]
    async fn an_adapter_can_be_constructed_inside_an_async_context() {
        let rt = ChatCompletions::new("probe", "http://127.0.0.1:1/v1", None, "m")
            .expect("construction must not touch the network or a runtime");
        assert_eq!(rt.model(), "m");
        // And the continuity answer, which the turn path asks for BEFORE it
        // hands the adapter to a blocking thread, must not need the client.
        assert_eq!(rt.continuity(), Continuity::Harness);
    }

    /// The other half: the client really is built later, so a construction that
    /// silently kept building eagerly would not pass the test above by luck.
    #[test]
    fn the_client_does_not_exist_until_it_is_used() {
        let rt = ChatCompletions::new("probe", "http://127.0.0.1:1/v1", None, "m").unwrap();
        assert!(
            rt.client.get().is_none(),
            "constructing must not build the HTTP client"
        );
        // Port 1 refuses, so this fails fast -- and the failure proves the
        // client was built on demand rather than never.
        let _ = rt.post(&json!({}));
        assert!(rt.client.get().is_some(), "first use must build it");
    }

    /// **Two adapters for one URL use one connection** (#363). Every routed
    /// turn builds its own `ChatCompletions`; each used to build a client of
    /// its own, so no turn reused the last one's connection. A local server
    /// counts the connections it accepts and answers every request on each
    /// with a 400, keeping the connection open as HTTP/1.1 does by default.
    #[test]
    fn two_adapters_for_one_url_reuse_one_connection() {
        use std::io::{BufRead, Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = accepted.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                counter.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    let mut reader = std::io::BufReader::new(stream);
                    loop {
                        let mut length = 0usize;
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                return;
                            }
                            if line == "\r\n" {
                                break;
                            }
                            if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                                length = v.trim().parse().unwrap_or(0);
                            }
                        }
                        let mut body = vec![0u8; length];
                        if reader.read_exact(&mut body).is_err() {
                            return;
                        }
                        let reply =
                            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\n\
                                     Content-Length: 2\r\n\r\n{}";
                        if out.write_all(reply.as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        let url = format!("http://127.0.0.1:{port}/v1");
        for n in 0..2 {
            if n > 0 {
                // **The first connection goes back into the pool on a runtime
                // worker**, after its response has been read. A second request
                // sent before that finds the pool empty and opens a connection
                // of its own. MEASURED: without this wait the test failed once
                // in a full-suite run on base and passed alone. A client per
                // adapter opens a second connection however long this waits.
                std::thread::sleep(Duration::from_millis(200));
            }
            let rt = ChatCompletions::new("probe", url.as_str(), None, "m").unwrap();
            let e = rt.post(&json!({})).unwrap_err();
            assert!(
                format!("{e:#}").contains("400"),
                "the server answered: {e:#}"
            );
        }
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            1,
            "the second adapter opened a connection of its own"
        );
        // **And one runtime.** A runtime per adapter would still reuse the
        // pool, and leave two worker threads behind for every turn.
        let a = ChatCompletions::new("probe", url.as_str(), None, "m").unwrap();
        let b = ChatCompletions::new("probe", "http://127.0.0.1:2/v1", None, "m").unwrap();
        assert!(
            std::ptr::eq(a.http().unwrap().rt, b.http().unwrap().rt),
            "each adapter built a runtime of its own"
        );
    }
}

/// **A streamed completion, put back together.**
///
/// The wire sends `data: {...}` lines carrying DELTAS, and the rest of this
/// adapter reads a whole response. So this reassembles one: the same shape
/// `choices[0].message` would have had, built from the pieces. Nothing
/// downstream knows the difference, which is the point -- the tool loop, the
/// usage normalisation and the conformance suite are untouched.
///
/// **Tool arguments arrive in fragments and are concatenated, never parsed.**
/// A model emits `{"pa`, `th": "sr`, `c/x"}` across three chunks; parsing a
/// fragment fails, and parsing the whole and re-emitting it would edit what the
/// model said and break the byte-stability the stored conversation depends on.
#[derive(Default)]
struct Assembling {
    /// **The bytes after the last line ending read** (#1516 B1), kept as
    /// bytes until their line is whole: see [`Assembling::take`].
    pending: Vec<u8>,
    /// How much of `pending` is known to hold no line ending, so a long line
    /// arriving in many reads is searched once, not once a read.
    scanned: usize,
    content: String,
    calls: Vec<PartialCall>,
    usage: Option<Value>,
    /// The provider said `[DONE]`. Distinct from "the connection ended",
    /// which is what a truncated stream looks like.
    done: bool,
    /// Anything at all arrived. An empty stream is its own failure and must
    /// not read as an empty answer.
    saw_any: bool,
    /// Why the model stopped, when it said (#545): `"length"` means its reply
    /// hit the output limit, and any tool call in it may be cut off.
    finish_reason: Option<String>,
}

/// One tool call, still arriving. Keyed by the wire's `index`, because that is
/// the only thing every fragment carries -- `id` and `name` come once, in
/// whichever fragment the provider felt like.
struct PartialCall {
    index: u64,
    id: String,
    kind: String,
    name: String,
    args: String,
}

impl Assembling {
    /// **What one read brought, as bytes** (#1516 B1): each line it
    /// completes is read as text and fed, and the rest is kept for the next
    /// read. A read ends anywhere, the middle of a character included, and
    /// each chunk decoded on its own turned a character split across two
    /// reads into two U+FFFD -- in a reply, in a tool's arguments (a
    /// `write_file`'s text), and then in the stored conversation. A line is
    /// decoded only once it is whole: `\n` is never a byte of a multi-byte
    /// character, so a line ends where a character does.
    fn take(&mut self, chunk: &[u8]) -> Result<()> {
        self.pending.extend_from_slice(chunk);
        while let Some(i) = self.pending[self.scanned..]
            .iter()
            .position(|&b| b == b'\n')
        {
            let line: Vec<u8> = self.pending.drain(..=self.scanned + i).collect();
            self.scanned = 0;
            self.feed(String::from_utf8_lossy(&line).trim_end())?;
        }
        self.scanned = self.pending.len();
        Ok(())
    }

    /// One line off the wire. Returns an error only for a payload that says the
    /// request failed; anything unrecognised is skipped, because providers put
    /// comments, keep-alives and their own extensions in this stream.
    fn feed(&mut self, line: &str) -> Result<()> {
        let line = line.trim();
        // Blank lines separate events; `:` starts an SSE comment, which is what
        // a keep-alive usually is. Both are ordinary and neither is data.
        if line.is_empty() || line.starts_with(':') {
            return Ok(());
        }
        let Some(payload) = line.strip_prefix("data:") else {
            return Ok(());
        };
        let payload = payload.trim();
        if payload == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        let Ok(v) = serde_json::from_str::<Value>(payload) else {
            // A fragment that is not JSON is not fatal on its own -- but it is
            // worth nothing either, and silently dropping it is how a truncated
            // answer becomes a confident short one.
            return Ok(());
        };
        // **An error can arrive mid-stream, after a 200.** Rate limits and
        // upstream failures do exactly this, and treating it as a finished
        // answer would hand the room whatever text came before it.
        if let Some(e) = v.get("error") {
            return Err(anyhow::Error::new(MidStream(e.clone())));
        }
        self.saw_any = true;
        if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
            self.usage = Some(u.clone());
        }
        let Some(choice) = v
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|c| c.first())
        else {
            return Ok(());
        };
        if let Some(r) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish_reason = Some(r.to_string());
        }
        // `delta` while streaming; `message` from a provider that streams a
        // single whole chunk, which some do for short answers.
        let part = choice.get("delta").or_else(|| choice.get("message"));
        let Some(part) = part else { return Ok(()) };
        if let Some(t) = part.get("content").and_then(Value::as_str) {
            self.content.push_str(t);
        }
        if let Some(tcs) = part.get("tool_calls").and_then(Value::as_array) {
            for tc in tcs {
                self.merge_call(tc);
            }
        }
        Ok(())
    }

    /// Fold one tool-call fragment into the call it belongs to.
    fn merge_call(&mut self, tc: &Value) {
        // **Index, with position as the fallback.** The spec says every
        // fragment carries `index`; a provider that omits it is assumed to be
        // sending one call at a time, which is what the omission means in
        // practice.
        let index = tc
            .get("index")
            .and_then(Value::as_u64)
            .unwrap_or(self.calls.len().saturating_sub(1) as u64);
        let slot = match self.calls.iter_mut().find(|c| c.index == index) {
            Some(c) => c,
            None => {
                self.calls.push(PartialCall {
                    index,
                    id: String::new(),
                    kind: "function".into(),
                    name: String::new(),
                    args: String::new(),
                });
                self.calls.last_mut().expect("just pushed")
            }
        };
        // Set once, whenever they turn up. Never overwritten with an empty
        // string: a later fragment carrying only arguments must not erase the
        // id the first one established.
        if let Some(id) = tc
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            slot.id = id.to_string();
        }
        if let Some(k) = tc
            .get("type")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            slot.kind = k.to_string();
        }
        if let Some(f) = tc.get("function") {
            if let Some(n) = f
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                slot.name = n.to_string();
            }
            // Concatenated verbatim. This is the fragment case.
            if let Some(a) = f.get("arguments").and_then(Value::as_str) {
                slot.args.push_str(a);
            }
        }
    }

    /// The response, in the shape the rest of this adapter reads.
    fn finish(mut self, name: &str, status: &str) -> Result<Value> {
        // A last line with no newline after it, which is allowed.
        let rest = std::mem::take(&mut self.pending);
        let rest = String::from_utf8_lossy(&rest);
        if !rest.trim().is_empty() {
            self.feed(rest.trim_end())?;
        }
        if !self.saw_any {
            bail!(
                "{name} returned {status} and then streamed NOTHING -- it accepted the \
                 request, answered with no data at all, and reported no error"
            );
        }
        // **A stream that ended without `[DONE]` and with nothing in it.** The
        // connection closed early. Saying "it answered with nothing" is more
        // use than handing back an empty assistant turn, which reads as an
        // agent choosing to stay silent.
        if !self.done && self.content.is_empty() && self.calls.is_empty() {
            bail!("{name} returned {status} and then closed the stream before saying anything");
        }
        // Wire order, not arrival order: fragments interleave and the ids must
        // pair with the results in the order the model asked for them.
        self.calls.sort_by_key(|c| c.index);
        let mut msg = serde_json::Map::new();
        msg.insert("role".into(), json!("assistant"));
        msg.insert("content".into(), json!(self.content));
        if !self.calls.is_empty() {
            msg.insert(
                "tool_calls".into(),
                Value::Array(
                    self.calls
                        .iter()
                        .map(|c| {
                            json!({
                                "id": c.id,
                                "type": c.kind,
                                "function": {"name": c.name, "arguments": c.args},
                            })
                        })
                        .collect(),
                ),
            );
        }
        let mut out = serde_json::Map::new();
        let mut choice = serde_json::Map::new();
        choice.insert("message".into(), Value::Object(msg));
        if let Some(r) = self.finish_reason {
            choice.insert("finish_reason".into(), json!(r));
        }
        out.insert("choices".into(), Value::Array(vec![Value::Object(choice)]));
        if let Some(u) = self.usage {
            out.insert("usage".into(), u);
        }
        Ok(Value::Object(out))
    }
}

/// A refusal, with the reason the provider gave.
///
/// The body, not just the code. A 400 from these APIs carries the reason -- an
/// unknown model, a tool schema it would not accept -- and a bare status turns
/// a fixable mistake into a mystery.
fn refusal(name: &str, status: &str, text: &str) -> anyhow::Error {
    anyhow::anyhow!(refusal_text(name, status, text))
}

/// What a refusal says: who, the status, and the start of the body.
fn refusal_text(name: &str, status: &str, text: &str) -> String {
    format!(
        "{name} returned {status}: {}",
        text.chars().take(600).collect::<String>()
    )
}

/// The message a turn is answering, **with anything it was shown**.
///
/// **One shape, four providers.** OpenAI defined `content` as either a string
/// or an array of parts, and OpenRouter, Ollama and every other
/// OpenAI-compatible server followed it -- so an image is
/// `{"type":"image_url","image_url":{"url":"data:image/png;base64,..."}}` on
/// all of them. Anthropic's own API uses a different shape
/// (`{"type":"image","source":{...}}`), and is reached here through
/// OpenRouter, which translates. The one provider not covered by this file at
/// all is Claude Code, which is a spawned CLI and takes a prompt string.
///
/// **A plain string when there are no images**, which is nearly every turn.
/// Not politeness: a server that accepts the array form for text-only messages
/// is not guaranteed, and the string form is what every one of them has always
/// taken. The array is the exception and is only reached when it has to be.
fn message_with(message: &str, images: &[Seen]) -> Value {
    if images.is_empty() {
        return json!({"role": "user", "content": message});
    }
    let mut parts = vec![json!({"type": "text", "text": message})];
    for i in images {
        parts.push(json!({
            "type": "image_url",
            "image_url": {"url": format!("data:{};base64,{}", i.media_type, i.base64)},
        }));
    }
    json!({"role": "user", "content": Value::Array(parts)})
}

/// What a model that reads no pictures is told in their place (#539).
fn pictures_not_seen(model: &str, n: usize) -> String {
    if n == 1 {
        format!("(a picture was sent here; {model} cannot see pictures)")
    } else {
        format!("({n} pictures were sent here; {model} cannot see pictures)")
    }
}

/// The stored conversation, rendered into this API's message list.
///
/// **The system prompt is rebuilt every turn and never stored**, so a persona
/// edit reaches the next turn instead of being frozen out by the first one.
/// Everything after it is replayed exactly as it was recorded, which is what
/// keeps a provider's cached prefix alive across a restart.
fn from_conversation(system: &str, stored: &[Entry], message: &str, images: &[Seen]) -> Vec<Value> {
    let mut out = vec![json!({"role": "system", "content": system})];
    for e in stored {
        let mut m = serde_json::Map::new();
        m.insert("role".into(), json!(e.role));
        m.insert("content".into(), json!(e.content));
        if !e.tool_calls.is_empty() {
            m.insert(
                "tool_calls".into(),
                Value::Array(
                    e.tool_calls
                        .iter()
                        .map(|c| {
                            json!({
                                "id": c.id,
                                "type": c.kind,
                                "function": {"name": c.function.name, "arguments": c.function.arguments},
                            })
                        })
                        .collect(),
                ),
            );
        }
        if let Some(id) = &e.tool_call_id {
            m.insert("tool_call_id".into(), json!(id));
        }
        out.push(Value::Object(m));
    }
    out.push(message_with(message, images));
    out
}

/// One assistant turn that asked for tools, as a stored entry.
///
/// **The model's own spelling of its arguments is carried verbatim.** The wire
/// gives them as a JSON string; parsing and re-emitting would be an edit of
/// what the model said, and would break the byte-stability the cached prefix
/// depends on.
fn assistant_asking(msg: &Value, requested: &[Value]) -> Entry {
    Entry {
        role: "assistant".into(),
        content: msg
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        tool_calls: requested
            .iter()
            .map(|tc| {
                let f = tc.get("function");
                ToolCall {
                    id: tc
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    kind: tc
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("function")
                        .to_string(),
                    function: ToolFunction {
                        name: f
                            .and_then(|f| f.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        arguments: f
                            .and_then(|f| f.get("arguments"))
                            .and_then(Value::as_str)
                            .unwrap_or("{}")
                            .to_string(),
                    },
                }
            })
            .collect(),
        tool_call_id: None,
        kind: None,
        model: None,
    }
}

/// **A routed agent's conversation, kept by the harness.**
#[cfg(test)]
mod keeping_the_conversation {
    use super::tests::{text_reply, tool_reply, Recorder, Stub};
    use super::*;

    /// The turn as SENT and as answered, in the order the wire needs it.
    #[test]
    fn a_plain_turn_records_what_was_asked_and_what_came_back() {
        let stub = Stub::serving(vec![text_reply("the answer")]);
        let a = stub
            .adapter()
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "Yuki: the question",
                history: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images: &[],
                tool_budget: 4,
                work_turn: false,
            })
            .unwrap();
        assert_eq!(a.added.len(), 2, "{:?}", a.added);
        assert_eq!(a.added[0].role, "user");
        assert_eq!(a.added[0].content, "Yuki: the question");
        assert_eq!(a.added[1].role, "assistant");
        assert_eq!(a.added[1].content, "the answer");
    }

    /// **The tool exchange is part of the conversation**, and its pairing is
    /// required: the wire rejects a request whose `tool_calls` entry has no
    /// matching `tool` entry, so a stored conversation missing either half is
    /// one whose NEXT turn fails.
    #[test]
    fn a_tool_exchange_is_recorded_with_its_pairing_intact() {
        let stub = Stub::serving(vec![
            tool_reply("call_9", "conformance_probe", r#"{"note":"x"}"#),
            text_reply("done"),
        ]);
        let surface = Recorder {
            defs: vec![vilago_core::ToolDef {
                name: "conformance_probe".into(),
                description: "probe".into(),
                schema: json!({"type":"object","properties":{}}),
            }],
            ..Default::default()
        };
        let a = stub
            .adapter()
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "do it",
                history: &[],
                handle: None,
                tools: &surface,
                images: &[],
                tool_budget: 4,
                work_turn: false,
            })
            .unwrap();

        let roles: Vec<&str> = a.added.iter().map(|e| e.role.as_str()).collect();
        assert_eq!(
            roles,
            vec!["user", "assistant", "tool", "assistant"],
            "{roles:?}"
        );

        let asking = &a.added[1];
        assert_eq!(asking.tool_calls.len(), 1);
        assert_eq!(asking.tool_calls[0].id, "call_9");
        // Verbatim: parsing and re-emitting would be an edit of what the model
        // said, and would break the byte-stability the cached prefix needs.
        assert_eq!(asking.tool_calls[0].function.arguments, r#"{"note":"x"}"#);
        assert_eq!(a.added[2].tool_call_id.as_deref(), Some("call_9"));
        assert_eq!(a.added[2].content, "noted");
    }

    /// **Each reply is stored with the model that wrote it, and that is never
    /// sent** (#543): the asking entry and the final answer carry
    /// `"<provider>/<model>"`, the question and the tool result carry none,
    /// and a later request built from them has no `model` in any message.
    #[test]
    fn each_reply_is_stored_with_its_model_and_it_is_never_sent() {
        let stub = Stub::serving(vec![
            tool_reply("call_9", "conformance_probe", r#"{"note":"x"}"#),
            text_reply("done"),
            text_reply("again"),
        ]);
        let surface = Recorder::default();
        let rt = stub.adapter();
        fn ask<'a>(conversation: &'a [Entry], message: &'a str, surface: &'a Recorder) -> Ask<'a> {
            Ask {
                conversation,
                system: "s",
                message,
                history: &[],
                handle: None,
                tools: surface,
                images: &[],
                tool_budget: 4,
                work_turn: false,
            }
        }
        let a = rt.ask(ask(&[], "do it", &surface)).unwrap();
        let models: Vec<Option<&str>> = a.added.iter().map(|e| e.model.as_deref()).collect();
        assert_eq!(
            models,
            vec![None, Some("stub/test-model"), None, Some("stub/test-model")]
        );
        rt.ask(ask(&a.added, "and?", &surface)).unwrap();
        let sent = stub.requests()[2]["messages"].as_array().unwrap().clone();
        assert!(sent.len() > 4, "{sent:?}");
        assert!(
            sent.iter().all(|m| m.get("model").is_none()),
            "a stored model reached the wire: {sent:?}"
        );
    }

    /// **The second turn is built from the file, not from the room.** This is
    /// the whole point: a routed agent used to see a window of the timeline,
    /// MEASURED at two messages on a real room, and now sees what it actually
    /// said.
    #[test]
    fn a_stored_conversation_is_replayed_rather_than_the_rooms_window() {
        let stub = Stub::serving(vec![text_reply("second")]);
        let stored = vec![
            vilago_core::history::Entry::user("Yuki: remember the sieve bound"),
            vilago_core::history::Entry::assistant("n(ln n + ln ln n)"),
        ];
        stub.adapter()
            .ask(Ask {
                conversation: &stored,
                system: "FRAMING",
                message: "what was the bound?",
                // Deliberately contradictory: if the window were used, this
                // would appear in the request and the stored turns would not.
                history: &[Exchange {
                    speaker: "Yuki".into(),
                    text: "SHOULD NOT BE SENT".into(),
                    ours: false,
                }],
                handle: None,
                tools: &vilago_core::NoTools,
                images: &[],
                tool_budget: 1,
                work_turn: false,
            })
            .unwrap();

        let sent = &stub.requests()[0];
        let body = serde_json::to_string(&sent["messages"]).unwrap();
        assert!(
            body.contains("ln ln n"),
            "the stored turn was not replayed: {body}"
        );
        assert!(
            !body.contains("SHOULD NOT BE SENT"),
            "the window was used: {body}"
        );
        // And the framing is the one from THIS turn, never a stored copy.
        assert_eq!(sent["messages"][0]["role"], "system");
        assert_eq!(sent["messages"][0]["content"], "FRAMING");
    }

    /// An empty conversation is the FIRST turn in a room, and is seeded from
    /// what the room recently said — otherwise the agent arrives knowing
    /// nothing about a conversation already in progress.
    #[test]
    fn the_first_turn_is_seeded_from_the_rooms_window() {
        let stub = Stub::serving(vec![text_reply("hi")]);
        stub.adapter()
            .ask(Ask {
                conversation: &[],
                system: "s",
                message: "now",
                history: &[Exchange {
                    speaker: "Yuki".into(),
                    text: "said before this agent arrived".into(),
                    ours: false,
                }],
                handle: None,
                tools: &vilago_core::NoTools,
                images: &[],
                tool_budget: 1,
                work_turn: false,
            })
            .unwrap();
        let body = serde_json::to_string(&stub.requests()[0]["messages"]).unwrap();
        assert!(body.contains("said before this agent arrived"), "{body}");
    }
}

/// Does this refusal mean the conversation no longer fits?
///
/// **A heuristic over provider prose, and named as one.** There is no status
/// code or error type for "too long" that every OpenAI-compatible server
/// agrees on: OpenAI says `context_length_exceeded`, others say "maximum
/// context length", "too many tokens", or simply return 400 with prose. So
/// this matches a 400 carrying any of the phrases they use.
///
/// **Wrong in the safe direction.** A false negative is the turn failing
/// exactly as it does today. A false positive costs one trim and one retry on
/// a turn that was going to fail anyway.
///
/// Private since #587: [`Runtime::ask`] turns a match into
/// [`vilago_core::TooMuchContext`], which is what the harness asks for.
fn looks_like_too_much_context(e: &anyhow::Error) -> bool {
    let m = format!("{e:#}").to_lowercase();
    if !m.contains("400") {
        return false;
    }
    [
        "context length",
        "context_length",
        "maximum context",
        "too many tokens",
        "too long",
        "reduce the length",
        "exceeds the",
    ]
    .iter()
    .any(|p| m.contains(p))
}

/// **Below this many tokens sent, a short count is not read as a cut**
/// (#592): the estimate is bytes over 3.6, which is rough for a small prompt,
/// and a small prompt fits any window a model is served with.
const CUT_FLOOR: u64 = 1024;

/// **What a request should cost the server to read, roughly** (#592): the
/// text it carries -- every message's words, the tool calls it repeats, the
/// tools offered -- at 3.6 bytes a token, the harness's own fit estimate
/// (`turn_routed::estimate`). Pictures are left out: a server counts one by
/// its tiles, not by its base64.
fn estimated_prompt_tokens(msgs: &[Value], tools: Option<&Value>) -> u64 {
    fn text_bytes(v: &Value) -> usize {
        match v {
            Value::String(s) => s.len(),
            Value::Array(a) => a.iter().map(text_bytes).sum(),
            Value::Object(o) => {
                if o.get("type").and_then(Value::as_str) == Some("image_url") {
                    return 0;
                }
                o.values().map(text_bytes).sum()
            }
            _ => 0,
        }
    }
    let bytes: usize =
        msgs.iter().map(text_bytes).sum::<usize>() + tools.map_or(0, |t| t.to_string().len());
    bytes as u64 * 10 / 36
}

/// **Whether a server read so much less than it was sent that it cut the
/// prompt** (#592), and what to say if so: under half of an estimate of at
/// least [`CUT_FLOOR`]. A server that reports no usage is never taken for
/// one that cut.
fn cut_short(name: &str, read: u64, sent: u64) -> Option<String> {
    (sent >= CUT_FLOOR && read.saturating_mul(2) < sent).then(|| {
        format!(
            "{name} read {read} of about {sent} tokens and dropped the rest, so its answer \
             was set aside. Raise its window or set `context` on the provider."
        )
    })
}

/// **Recognising a refusal that means "this no longer fits".**
#[cfg(test)]
mod too_much_context {
    use super::*;

    fn err(s: &str) -> anyhow::Error {
        anyhow::anyhow!(s.to_string())
    }

    /// The shapes real servers actually use. There is no status code or error
    /// type they agree on, which is why this matches prose at all.
    #[test]
    fn the_phrases_providers_actually_use_are_recognised() {
        for m in [
            "openrouter returned 400 Bad Request: {\"error\":{\"message\":\"This model's maximum context length is 128000 tokens\",\"code\":\"context_length_exceeded\"}}",
            "ollama returned 400 Bad Request: {\"error\":{\"message\":\"input is too long\"}}",
            "x returned 400: please reduce the length of the messages",
            "y returned 400: the request exceeds the model's context window",
        ] {
            assert!(looks_like_too_much_context(&err(m)), "missed: {m}");
        }
    }

    /// **Wrong in the safe direction, and this is the half that keeps it
    /// there.** A false positive costs one trim and one retry on a turn that
    /// was failing anyway; treating an auth failure or a bad model name as
    /// "too long" would silently throw away a conversation for no reason.
    #[test]
    fn other_refusals_are_not_mistaken_for_it() {
        for m in [
            "openrouter returned 401 Unauthorized: invalid api key",
            "ollama returned 404 Not Found: model 'nope' not found",
            "x returned 429: rate limited",
            "y returned 500: internal error",
            "a connection error sending request",
            // A 400 for something else entirely.
            "z returned 400 Bad Request: unknown field 'tolls'",
        ] {
            assert!(!looks_like_too_much_context(&err(m)), "false positive: {m}");
        }
    }
}

/// **A refusal carries the reason the provider gave.**
#[cfg(test)]
mod reading_a_refusal {
    use super::*;

    #[test]
    fn it_shows_the_body_and_not_only_the_status() {
        let m = format!(
            "{:#}",
            refusal(
                "openrouter",
                "400 Bad Request",
                "{\"error\":{\"message\":\"unknown model\"}}"
            )
        );
        assert!(m.contains("400"), "{m}");
        assert!(
            m.contains("unknown model"),
            "the reason, not just the code: {m}"
        );
    }

    /// Bounded: a provider that returns an HTML error page must not put the
    /// whole page in the room.
    #[test]
    fn it_is_bounded() {
        let m = format!("{:#}", refusal("x", "500", &"y".repeat(5000)));
        assert!(m.len() < 700, "{} chars", m.len());
    }
}

/// **Putting a streamed completion back together.**
///
/// The wire sends deltas; the rest of this adapter reads a whole response. Every
/// test here feeds literal `data:` lines, because the shapes below are what
/// providers actually send and none of them needs a server to reproduce.
#[cfg(test)]
mod assembling_a_stream {
    use super::*;

    fn run(lines: &[&str]) -> Result<Value> {
        let mut a = Assembling::default();
        for l in lines {
            a.feed(l)?;
        }
        a.finish("openrouter", "200 OK")
    }

    fn text_of(v: &Value) -> String {
        v["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or("")
            .to_string()
    }

    /// The ordinary answer, arriving a word at a time.
    #[test]
    fn content_deltas_are_concatenated_in_order() {
        let v = run(&[
            r#"data: {"choices":[{"delta":{"role":"assistant","content":"Hello"}}]}"#,
            r#"data: {"choices":[{"delta":{"content":", "}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"room"}}]}"#,
            "data: [DONE]",
        ])
        .unwrap();
        assert_eq!(text_of(&v), "Hello, room");
    }

    /// **The fragment case, and the reason arguments are never parsed
    /// mid-stream.** A model emits its JSON across chunks that split anywhere,
    /// including inside a string. Parsing a fragment fails; parsing the whole
    /// and re-emitting it would edit what the model said and break the
    /// byte-stability the stored conversation depends on.
    #[test]
    fn tool_arguments_are_concatenated_verbatim_across_fragments() {
        let v = run(&[
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"write_file","arguments":""}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"pa"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\": \"sr"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"c/x\"}"}}]}}]}"#,
            "data: [DONE]",
        ])
        .unwrap();
        let tc = &v["choices"][0]["message"]["tool_calls"][0];
        assert_eq!(tc["id"], "call_1");
        assert_eq!(tc["type"], "function");
        assert_eq!(tc["function"]["name"], "write_file");
        assert_eq!(
            tc["function"]["arguments"], r#"{"path": "src/x"}"#,
            "the model's own spelling, reassembled and not re-serialised"
        );
    }

    /// **An id established once must not be erased by a later fragment.** Only
    /// the first fragment of a call carries `id` and `name`; every one after it
    /// carries arguments and an empty or absent id.
    #[test]
    fn a_later_fragment_does_not_wipe_the_id_or_the_name() {
        let v = run(&[
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_9","function":{"name":"run","arguments":"{"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"","function":{"name":"","arguments":"}"}}]}}]}"#,
            "data: [DONE]",
        ])
        .unwrap();
        let tc = &v["choices"][0]["message"]["tool_calls"][0];
        assert_eq!(tc["id"], "call_9", "the id survived");
        assert_eq!(tc["function"]["name"], "run", "so did the name");
        assert_eq!(tc["function"]["arguments"], "{}");
    }

    /// **Two calls interleave, and they come back in the order the model asked
    /// for them** -- not the order their fragments happened to arrive. The ids
    /// have to pair with the results, and the results are produced in this
    /// order.
    #[test]
    fn interleaved_calls_are_returned_in_wire_order() {
        let v = run(&[
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"b","function":{"name":"second","arguments":"{}"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"first","arguments":"{}"}}]}}]}"#,
            "data: [DONE]",
        ])
        .unwrap();
        let tcs = v["choices"][0]["message"]["tool_calls"].as_array().unwrap();
        assert_eq!(tcs.len(), 2);
        assert_eq!(tcs[0]["id"], "a", "index 0 first, though it arrived second");
        assert_eq!(tcs[1]["id"], "b");
    }

    /// Keep-alive comments, blank lines between events, and anything that is
    /// not `data:` are ordinary traffic and must not become content.
    #[test]
    fn comments_and_blank_lines_are_not_content() {
        let v = run(&[
            ": keep-alive",
            "",
            "event: message",
            r#"data: {"choices":[{"delta":{"content":"x"}}]}"#,
            "",
            ": another",
            "data: [DONE]",
        ])
        .unwrap();
        assert_eq!(text_of(&v), "x");
    }

    /// **An error can arrive after a 200**, which is what a rate limit hit
    /// mid-generation looks like. Treating it as the end of a good answer would
    /// hand the room whatever text came before it as though it were finished.
    #[test]
    fn an_error_mid_stream_fails_the_turn_rather_than_truncating_it() {
        let mut a = Assembling::default();
        a.feed(r#"data: {"choices":[{"delta":{"content":"partial"}}]}"#)
            .unwrap();
        let e = a
            .feed(r#"data: {"error":{"message":"rate limited","code":429}}"#)
            .unwrap_err();
        let m = format!("{e:#}");
        assert!(m.contains("mid-stream"), "{m}");
        assert!(m.contains("rate limited"), "it must carry the reason: {m}");
    }

    /// **The failure this whole change exists for**, in its two shapes. A
    /// stream that carries nothing is not an empty answer -- an empty answer
    /// reads as an agent choosing to say nothing, which is a thing the room has
    /// a mark for and this is not that.
    #[test]
    fn a_stream_that_says_nothing_is_an_error_and_not_an_empty_answer() {
        let e = run(&[]).unwrap_err();
        assert!(format!("{e:#}").contains("streamed NOTHING"), "{e:#}");

        // Headers, one keep-alive, then the connection closes.
        let e = run(&[r#"data: {"choices":[{"delta":{}}]}"#]).unwrap_err();
        let m = format!("{e:#}");
        assert!(
            m.contains("closed the stream before saying anything"),
            "{m}"
        );
    }

    /// A model that legitimately answers with no text but a tool call is NOT
    /// the empty case -- this is the commonest shape of a work turn.
    #[test]
    fn a_tool_call_with_no_text_is_a_real_answer() {
        let v = run(&[
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"run","arguments":"{}"}}]}}]}"#,
            "data: [DONE]",
        ])
        .unwrap();
        assert_eq!(text_of(&v), "");
        assert!(v["choices"][0]["message"]["tool_calls"].is_array());
    }

    /// Usage arrives in a final chunk when it was asked for, and the rest of
    /// the adapter normalises it exactly as before.
    #[test]
    fn usage_from_the_final_chunk_is_carried_through() {
        let v = run(&[
            r#"data: {"choices":[{"delta":{"content":"hi"}}]}"#,
            r#"data: {"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":5,"prompt_tokens_details":{"cached_tokens":80}}}"#,
            "data: [DONE]",
        ])
        .unwrap();
        let u = normalise_usage(&v["usage"]).expect("usage must survive reassembly");
        assert_eq!(u.fresh, 20, "100 prompt less 80 cached");
        assert_eq!(u.cache_read, 80);
        assert_eq!(u.output, 5);
    }

    /// **A character split across two reads arrives whole** (#1516 B1):
    /// the stream of an answer with characters of two, three and four bytes
    /// in its text and its tool's arguments, cut into two reads at every
    /// byte, reads as the answer every time. Each read was decoded on its
    /// own, so a cut inside a character made it two U+FFFD.
    #[test]
    fn a_character_split_across_two_reads_arrives_whole() {
        use super::tests::{as_sse, split_reply, text_and_args, SPLIT_ARGS, SPLIT_TEXT};
        let body = as_sse(&split_reply()).into_bytes();
        let whole = (SPLIT_TEXT.to_string(), SPLIT_ARGS.to_string());
        for k in 0..=body.len() {
            let mut a = Assembling::default();
            a.take(&body[..k]).unwrap();
            a.take(&body[k..]).unwrap();
            let v = a.finish("openrouter", "200 OK").unwrap();
            assert_eq!(text_and_args(&v), whole, "cut at byte {k}");
        }
        // And a byte at a time, with the last line given no line ending.
        let mut a = Assembling::default();
        let trimmed = body.strip_suffix(b"\n\n").unwrap();
        for b in trimmed {
            a.take(std::slice::from_ref(b)).unwrap();
        }
        assert_eq!(
            text_and_args(&a.finish("openrouter", "200 OK").unwrap()),
            whole
        );
    }

    /// A provider that streams one whole `message` instead of deltas -- some do
    /// for short answers -- still reassembles.
    #[test]
    fn a_single_whole_message_chunk_works_too() {
        let v = run(&[
            r#"data: {"choices":[{"message":{"role":"assistant","content":"done"}}]}"#,
            "data: [DONE]",
        ])
        .unwrap();
        assert_eq!(text_of(&v), "done");
    }
}

/// **An image on the wire, across every provider that speaks this format.**
#[cfg(test)]
mod showing_a_model_a_picture {
    use super::*;

    fn shot() -> Seen {
        Seen {
            media_type: "image/png".into(),
            base64: "iVBORw0KGgo=".into(),
            name: "screenshot.png".into(),
        }
    }

    /// **The shape OpenAI defined and everyone else followed.** OpenRouter,
    /// Ollama and every OpenAI-compatible server take
    /// `{"type":"image_url","image_url":{"url":"data:..."}}`. Anthropic's own
    /// API uses a different shape and is reached here through OpenRouter,
    /// which translates -- so one encoding covers all four providers this
    /// adapter talks to.
    #[test]
    fn an_image_rides_as_a_data_uri_in_a_content_array() {
        let m = message_with("what is wrong with this?", &[shot()]);
        assert_eq!(m["role"], "user");
        let parts = m["content"]
            .as_array()
            .expect("an array when there is an image");
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[0]["text"], "what is wrong with this?");
        assert_eq!(parts[1]["type"], "image_url");
        assert_eq!(
            parts[1]["image_url"]["url"],
            "data:image/png;base64,iVBORw0KGgo="
        );
    }

    /// **A plain string when there is no image**, which is nearly every turn.
    /// Not politeness: every one of these servers has always taken the string
    /// form, and not all of them are guaranteed to take the array form for a
    /// text-only message. The array is the exception and is only reached when
    /// it has to be.
    #[test]
    fn a_message_with_no_images_is_still_a_plain_string() {
        let m = message_with("just words", &[]);
        assert!(m["content"].is_string(), "{m}");
        assert_eq!(m["content"], "just words");
    }

    /// Several images in one message is ordinary -- somebody sending two
    /// screenshots of the same problem -- and they keep their order, because
    /// "the first one" and "the second one" is how a person refers to them.
    #[test]
    fn several_images_keep_their_order_after_the_text() {
        let two = vec![
            Seen {
                name: "one.png".into(),
                ..shot()
            },
            Seen {
                base64: "AAAA".into(),
                name: "two.png".into(),
                ..shot()
            },
        ];
        let m = message_with("compare these", &two);
        let parts = m["content"].as_array().unwrap();
        assert_eq!(parts.len(), 3, "text then both images");
        assert_eq!(
            parts[1]["image_url"]["url"],
            "data:image/png;base64,iVBORw0KGgo="
        );
        assert_eq!(parts[2]["image_url"]["url"], "data:image/png;base64,AAAA");
    }

    /// **A model that reads no pictures is told one was sent, in words**
    /// (#539), and what is stored is what was sent. A model that reads them,
    /// or one nothing is known about, is sent the picture as before.
    #[test]
    fn a_model_that_reads_no_pictures_is_told_in_words_and_others_get_the_picture() {
        use super::tests::{text_reply, Stub};
        let ask = |rt: &ChatCompletions, images: &[Seen]| {
            rt.ask(Ask {
                conversation: &[],
                system: "s",
                message: "what is this?",
                history: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images,
                tool_budget: 4,
                work_turn: false,
            })
            .unwrap()
        };
        let last = |stub: &Stub| {
            stub.requests()[0]["messages"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()
                .clone()
        };

        let stub = Stub::serving(vec![text_reply("ok")]);
        let blind = stub.adapter().with_image_input(Some(false));
        let two = [shot(), shot()];
        let answer = ask(&blind, &two);
        let sent = last(&stub);
        assert_eq!(
            sent["content"],
            "what is this?\n\n(2 pictures were sent here; test-model cannot see pictures)",
            "a string, not an array with an image_url: {sent}"
        );
        assert_eq!(
            answer.added[0].content, sent["content"],
            "stored as it was sent"
        );

        for sees in [Some(true), None] {
            let stub = Stub::serving(vec![text_reply("ok")]);
            ask(&stub.adapter().with_image_input(sees), &[shot()]);
            let sent = last(&stub);
            assert_eq!(sent["content"][1]["type"], "image_url", "{sees:?}: {sent}");
        }
    }

    /// The media type is carried rather than assumed: a provider validates the
    /// `data:` prefix against the bytes, and declaring PNG over a JPEG is a
    /// refusal that reads as "the image is broken".
    #[test]
    fn the_media_type_is_the_one_the_image_actually_is() {
        let jpeg = Seen {
            media_type: "image/jpeg".into(),
            ..shot()
        };
        let m = message_with("look", &[jpeg]);
        let url = m["content"][1]["image_url"]["url"].as_str().unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"), "{url}");
    }
}

/// **A fresh routed conversation keeps the seed it was sent** (#294).
#[cfg(test)]
mod storing_the_seed {
    use super::tests::{text_reply, Stub};
    use super::*;

    fn room() -> Vec<Exchange> {
        vec![
            Exchange {
                speaker: "Yuki".into(),
                text: "we are on Postgres now".into(),
                ours: false,
            },
            Exchange {
                speaker: "you".into(),
                text: "noted".into(),
                ours: true,
            },
        ]
    }

    fn ask<'a>(conversation: &'a [Entry], history: &'a [Exchange], message: &'a str) -> Ask<'a> {
        Ask {
            conversation,
            system: "s",
            message,
            history,
            handle: None,
            tools: &vilago_core::NoTools,
            images: &[],
            tool_budget: 1,
            work_turn: false,
        }
    }

    /// Read in code 2026-09-24: `added` held the message alone, so the 40
    /// events a fresh conversation is sent were gone from its second turn on.
    #[test]
    fn a_fresh_conversation_stores_the_seed_ahead_of_the_message() {
        let stub = Stub::serving(vec![text_reply("the answer")]);
        let a = stub
            .adapter()
            .ask(ask(&[], &room(), "which database?"))
            .unwrap();
        let got: Vec<(&str, &str)> = a
            .added
            .iter()
            .map(|e| (e.role.as_str(), e.content.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("user", "Yuki: we are on Postgres now"),
                ("assistant", "noted"),
                ("user", "which database?"),
                ("assistant", "the answer"),
            ]
        );
    }

    /// **The point of storing it**: the second turn, built from the file, is
    /// still sent what the room said before the agent's first turn.
    #[test]
    fn the_second_turn_is_sent_the_seed() {
        let stub = Stub::serving(vec![text_reply("first"), text_reply("second")]);
        let rt = stub.adapter();
        let first = rt.ask(ask(&[], &room(), "which database?")).unwrap();
        let later = vec![Exchange {
            speaker: "Yuki".into(),
            text: "SHOULD NOT BE SENT".into(),
            ours: false,
        }];
        rt.ask(ask(&first.added, &later, "and the port?")).unwrap();
        let body = serde_json::to_string(&stub.requests()[1]["messages"]).unwrap();
        assert!(body.contains("we are on Postgres now"), "{body}");
        assert!(!body.contains("SHOULD NOT BE SENT"), "{body}");
    }

    /// **Byte for byte**, because a provider's cached prefix is: the seed as
    /// replayed from the file is exactly the seed as first sent.
    #[test]
    fn the_stored_seed_replays_exactly_as_it_was_sent() {
        let stub = Stub::serving(vec![text_reply("first"), text_reply("second")]);
        let rt = stub.adapter();
        let first = rt.ask(ask(&[], &room(), "which database?")).unwrap();
        rt.ask(ask(&first.added, &[], "and the port?")).unwrap();
        let reqs = stub.requests();
        // system, the two seed entries, and the first message: the prefix both
        // requests share.
        let (sent, replayed) = (
            reqs[0]["messages"].as_array().unwrap(),
            reqs[1]["messages"].as_array().unwrap(),
        );
        assert!(
            sent.len() >= 4 && replayed.len() >= 4,
            "{sent:?} / {replayed:?}"
        );
        for (i, (x, y)) in sent.iter().zip(replayed).take(4).enumerate() {
            assert_eq!(
                serde_json::to_string(x).unwrap(),
                serde_json::to_string(y).unwrap(),
                "message {i} differs between the first request and its replay"
            );
        }
    }

    #[test]
    fn a_conversation_that_was_not_fresh_stores_no_seed() {
        let stub = Stub::serving(vec![text_reply("ok")]);
        let stored = vec![Entry::user("Yuki: earlier"), Entry::assistant("yes")];
        let a = stub.adapter().ask(ask(&stored, &room(), "now")).unwrap();
        let roles: Vec<&str> = a.added.iter().map(|e| e.role.as_str()).collect();
        assert_eq!(roles, vec!["user", "assistant"], "{:?}", a.added);
        assert_eq!(a.added[0].content, "now");
    }
}
