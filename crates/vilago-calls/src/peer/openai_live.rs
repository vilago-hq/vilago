//! GPT-Live over WebRTC (#2216). The POST starts the session and sets
//! the voice, which cannot change after startup. Unlike Realtime, an
//! open data channel does not mean commands can be sent.
//! https://developers.openai.com/api/docs/guides/voice-webrtc?api=live
//! https://developers.openai.com/api/docs/guides/live-conversations
//! https://developers.openai.com/api/docs/guides/live-delegation

use super::{
    openai::{Events, Transport},
    Closing, OFFER_WITHIN,
};
use crate::backend::{
    Backend, Boxed, Capabilities, Heard, Listener, Media, MediaIo, Opened, Opening, Pulse, Say,
    Session, Setup, Turn, Usage, Who,
};
use anyhow::{anyhow, Context as _, Result};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{oneshot, watch};
use webrtc::data_channel::RTCDataChannel;

pub(crate) struct OpenAiLive {
    base_url: String,
    key: vilago_core::openai_key::Key,
    model: String,
    backend_model: String,
}

/// Keep a contiguous suffix of complete messages with room for the
/// call boundary. Budget one token per UTF-8 byte plus framing per
/// message, including the marker. Only the phone system gets developer
/// authority. An old note can itself contain quoted user text.
fn input(opening: &Opening) -> Vec<Value> {
    const MESSAGES: usize = 128;
    const TOKENS: usize = 8192;
    const FRAMING: usize = 16;
    let message = |role: &str, text: &str| {
        let kind = if role == "assistant" {
            "output_text"
        } else {
            "input_text"
        };
        json!({"type":"message", "role":role, "content":[{"type":kind, "text":text}]})
    };
    let mut lines = vec![message("developer", opening.marker)];
    let mut left = TOKENS - opening.marker.len() - FRAMING;
    for turn in opening.prior.iter().rev().take(MESSAGES - 1) {
        let (role, text) = match turn {
            Turn::Note(s) | Turn::Person(s) => ("user", s),
            Turn::Agent(s) => ("assistant", s),
        };
        let Some(remaining) = left.checked_sub(text.len() + FRAMING) else {
            break;
        };
        lines.push(message(role, text));
        left = remaining;
    }
    lines.reverse();
    lines
}

fn voice_instructions(
    instructions: &str,
    digest: Option<std::ops::Range<usize>>,
    opening: Option<&str>,
) -> (String, bool) {
    let mut voice = super::phone_instructions(instructions, opening);
    voice.push_str(
        "\n\nWait silently until the phone system tells you the caller can hear you. \
         Only then say your first line.",
    );
    // 16,384 tokens. Drop the optional digest first under the same
    // conservative estimate as input. Let the service count the required
    // instructions exactly rather than truncate an identity or a rule.
    if voice.len() > 16_384 {
        if let Some(range) =
            digest.filter(|r| !r.is_empty() && instructions.get(r.clone()).is_some())
        {
            voice.replace_range(range, "");
            return (voice, true);
        }
    }
    (voice, false)
}

fn offer_line(instructions: &str, session_bytes: usize, dropped: bool, voice: &str) -> String {
    format!(
        "  peer: Live instructions {} chars, {} bytes, session {session_bytes} bytes, digest_dropped={}, voice={voice}",
        instructions.chars().count(),
        instructions.len(),
        u8::from(dropped)
    )
}

fn fallback_line(live_voice: &str, voice: &str) -> String {
    format!("  peer: Live fallback to Realtime, live voice={live_voice}, voice={voice}")
}

impl OpenAiLive {
    pub(crate) fn new(
        base_url: impl Into<String>,
        key: impl Into<vilago_core::openai_key::Key>,
        model: String,
        backend_model: Option<&str>,
    ) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').into(),
            key: key.into(),
            model,
            backend_model: backend_model.unwrap_or("gpt-6-luna").into(),
        }
    }

    /// Only a 403 or 404 on this offer permits a fresh, voice-only
    /// session. Keep every transport or answer error on the failure path.
    async fn post(
        &self,
        offer: String,
        ringing: &vilago_core::Ringing,
        tools: &[vilago_core::ToolDef],
    ) -> Result<Option<String>> {
        // Only the tools granted for this call. Responses can otherwise
        // make optional parameters required when normalizing a schema.
        let functions: Vec<_> = tools
            .iter()
            .map(|t| {
                json!({
                    "type":"function", "name":t.name, "description":t.description,
                    "parameters":t.schema, "strict":false,
                })
            })
            .collect();
        // The voice and the model making decisions share the persona,
        // including the call's mail rules and any jot instructions.
        let instructions = &ringing.instructions;
        let voice = super::live_voice_for(&ringing.agent);
        let (spoken, dropped) = voice_instructions(
            instructions,
            ringing.digest.clone(),
            ringing.opening.as_deref(),
        );
        let session = json!({
            "model":self.model,
            "store":false,
            "audio":{"output":{"voice":voice}},
            "instructions":spoken,
            "input":input(&super::opening(&ringing.seed, ringing.outgoing)),
            "delegation":{
                "type":"responses",
                "responses":{
                    "model":self.backend_model,
                    "instructions":instructions,
                    "tools":functions,
                    "tool_choice":"auto",
                    "parallel_tool_calls":false,
                }
            }
        });
        println!(
            "{}",
            offer_line(&spoken, session.to_string().len(), dropped, voice)
        );
        let body = json!({"session":session,"transport":{"type":"webrtc","sdp":offer}});
        let response = reqwest::Client::new()
            .post(format!("{}/live/sessions", self.base_url))
            .bearer_auth(self.key.secret().expose())
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .timeout(OFFER_WITHIN)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    anyhow!("Live offer timed out")
                } else {
                    anyhow!("Live offer failed")
                }
            })?;
        if matches!(response.status().as_u16(), 403 | 404) {
            println!("{}", fallback_line(voice, super::voice_for(&ringing.agent)));
            return Ok(None);
        }
        // Only a 429 needs the body to tell quota from rate limiting.
        // Keep all vendor prose and key bytes out of the error chain.
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let body = if status == 429 {
                response.text().await.unwrap_or_default()
            } else {
                String::new()
            };
            if let Some(why @ vilago_core::openai_key::Refusal::Quota) =
                self.key.refused(status, &body)
            {
                return Err(why.into());
            }
            return Err(anyhow!("Live refused the offer (HTTP {status})"));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|_| anyhow!("reading the Live answer failed"))?;
        let answer: Value =
            serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid Live answer"))?;
        let sdp = answer["transport"]["sdp"]
            .as_str()
            .filter(|s| s.starts_with("v=0"))
            .context("missing Live SDP answer")?;
        self.key.accepted();
        Ok(Some(sdp.to_owned()))
    }
}

impl Backend for OpenAiLive {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            video: &[webrtc::api::media_engine::MIME_TYPE_H264],
            media: Media::OpusPassThrough,
        }
    }

    fn open<'a>(&'a self, call: Setup<'a>) -> Boxed<'a, Result<Opened>> {
        Box::pin(async move {
            let MediaIo::OpusPassThrough { audio, camera } = &call.media;
            let camera = camera.as_ref().filter(|c| !c.vendor_profiles().is_empty());
            let transport = Transport::new(audio, camera.map(Arc::as_ref)).await?;
            let video = if let Some(camera) = camera {
                let sender = camera.offer(transport.leg.pc()).await?;
                Some((camera, sender))
            } else {
                None
            };
            let offer = transport.offer().await?;
            let Some(answer) = self.post(offer, call.ringing, call.tools).await? else {
                // Drop the failed peer before opening another. Realtime
                // negotiates its own audio-only offer and cannot retry Live.
                drop(transport);
                let voice = super::openai_realtime::OpenAiRealtime::new(
                    &self.base_url,
                    self.key.clone(),
                    "gpt-realtime-2.1",
                );
                let mut opened = voice.open(call).await?;
                opened.voice_fallback = true;
                return Ok(opened);
            };
            let feed = Arc::new(Feed {
                state: watch::Sender::new(State::Starting),
                listener: call.listener,
                offered: call.tools.iter().map(|t| t.name.clone()).collect(),
                seen: Mutex::default(),
                responses: Mutex::default(),
                delegations: Mutex::default(),
            });
            feed.listen(&transport.events);
            if let Some((camera, sender)) = video {
                camera.answer(sender, &answer).await?;
            }
            let events = transport
                .answer(answer)
                .await
                .map_err(|_| anyhow!("invalid Live session description"))?;
            let ready = feed.ready();
            let state = feed.state.subscribe();
            use vilago_core::calls::CallModel;
            Ok(Opened {
                voice_fallback: false,
                model: (self.model == "gpt-live-1.2").then_some(CallModel::Live),
                backend_model: match self.backend_model.as_str() {
                    "gpt-6-luna" => Some(CallModel::Luna),
                    "gpt-6-sol" => Some(CallModel::Sol),
                    _ => None,
                },
                leg: Box::new(LiveLeg {
                    _closing: transport.leg,
                    channel: transport.events,
                    feed,
                }),
                session: Arc::new(LiveSession { events, state }),
                pending_opening: None,
                ready,
            })
        })
    }
}

struct LiveSession {
    events: Events,
    state: watch::Receiver<State>,
}

async fn say_on(dc: &RTCDataChannel, what: Say) -> bool {
    let (id, output, resume) = match what {
        Say::Now(note) => {
            // Both are short phone-system cues outside any delegation.
            // An instructions update could interrupt the current sentence.
            let (kind, content) = match note.as_deref() {
                None => (
                    "session.thinking.append",
                    "The caller can hear you. Reply aloud now with your first line.",
                ),
                Some(text) => ("session.commentary.append", text),
            };
            let cue = json!({"type":kind, "delegation_id":null, "content":content});
            return dc.send_text(cue.to_string()).await.is_ok();
        }
        Say::ToolResult { id, output, resume } => (id, output, resume),
        Say::Camera(_) | Say::CameraMissing => {
            let Ok(event_id) = vilago_core::hex::random(16) else {
                return false;
            };
            // Report facts as context. Instructions can interrupt speech.
            let content = match what {
                Say::Camera(true) => {
                    "The caller's camera is on. Earlier images may be out of date."
                }
                Say::Camera(false) => "The caller's camera is off. Earlier images are history.",
                _ => "Camera video is not reaching you. There is no live view.",
            };
            let event = json!({
                "type": "session.thinking.append",
                "event_id": event_id,
                "delegation_id": null,
                "content": content
            });
            return dc.send_text(event.to_string()).await.is_ok();
        }
        Say::Opening(_) => return false,
    };
    // Tool results address the pending function by call_id alone.
    let item = json!({
        "type":"response.item.create",
        "item":{"type":"function_call_output","call_id":id,"output":output}
    });
    if dc.send_text(item.to_string()).await.is_err() {
        return false;
    }
    // With parallel calls off this is the only pending result. Live
    // queues an early continuation. Never repeat it on response.completed,
    // which has no speech or tool list to apply Realtime's jot rule to.
    !resume || dc.send_text(r#"{"type":"response.create"}"#).await.is_ok()
}

impl Session for LiveSession {
    fn say(&self, what: Say) -> Boxed<'_, bool> {
        Box::pin(async move {
            // A delayed greeting or timer can outlive the call.
            if *self.state.borrow() != State::Running {
                return false;
            }
            say_on(&self.events.channel, what).await
        })
    }

    fn watch_states(&self, t0: Instant) {
        self.events.watch_states(t0)
    }
    fn pulse(&self) -> Box<dyn Pulse> {
        self.events.pulse(false)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Starting,
    Running,
    // The caller hung up. Accept the tail of the transcript and usage only.
    Draining,
    Finalizing,
    Confirmed,
    Lost,
}

/// Live can run several responses for one delegation. The completion
/// snapshots omit output items, so remember the current response's answer
/// and whether we asked for a successor. Keep no message or tool content.
#[derive(Default)]
struct Delegations(HashMap<String, Delegation>);

struct Delegation {
    opened: Instant,
    warned: bool,
    response: Option<String>,
    answered: bool,
    pending: bool,
    continuing: bool,
}

// A progress update or an empty item still leaves the caller waiting.
fn is_answer(item: &Value) -> bool {
    item["type"] == "message"
        && item["phase"] != "commentary"
        && item.get("status").is_none_or(|s| s == "completed")
        && item.get("role").is_none_or(|r| r == "assistant")
        && item["content"].as_array().is_some_and(|parts| {
            parts
                .iter()
                .any(|p| p["text"].as_str().is_some_and(|s| !s.trim().is_empty()))
        })
}

impl Delegations {
    fn open(&mut self, id: &str, now: Instant) -> &mut Delegation {
        self.0.entry(id.to_owned()).or_insert(Delegation {
            opened: now,
            warned: false,
            response: None,
            answered: false,
            pending: false,
            continuing: false,
        })
    }

    /// Return whether the final response carried an answer, only when
    /// this delegation is finished. Voice transcripts are independent.
    fn observe(&mut self, v: &Value, now: Instant) -> Option<bool> {
        if v["type"] == "session.delegation.created" && v["delegation"]["target"] == "responses" {
            let id = v["delegation"]["id"].as_str().filter(|s| !s.is_empty())?;
            self.open(id, now);
        }
        if v["type"] != "response.event" {
            return None;
        }
        let id = v["delegation_id"].as_str().filter(|s| !s.is_empty())?;
        let e = &v["event"];
        let response = e["response"]["id"].as_str();
        let item = &e["item"];
        match e["type"].as_str()? {
            "response.created" => {
                let d = self.open(id, now);
                if d.response.as_deref() != response {
                    d.response = response.map(str::to_owned);
                    d.answered = false;
                    d.continuing = false;
                }
            }
            "response.output_item.done" if is_answer(item) => {
                self.open(id, now).answered = true;
            }
            "response.completed" => {
                let d = self.0.get_mut(id)?;
                if d.response.is_some() && response.is_some() && d.response.as_deref() != response {
                    return None;
                }
                if !d.continuing {
                    return self.0.remove(id).map(|d| d.answered);
                }
                d.response = None;
                d.answered = false;
                d.continuing = false;
            }
            "response.failed" | "response.incomplete" | "response.cancelled" => {
                self.0.remove(id);
            }
            _ => {}
        }
        None
    }

    // Called only for a newly accepted function call. A jot is quiet
    // only after this response has already supplied its final message.
    fn tool(&mut self, id: &str, now: Instant) -> bool {
        let d = self.open(id, now);
        d.pending = true;
        !d.answered
    }

    fn sent(&mut self, id: &str, resume: bool) {
        if let Some(d) = self.0.get_mut(id) {
            d.pending = false;
            d.continuing |= resume;
        }
    }

    fn stalled(&mut self, now: Instant) -> usize {
        let mut count = 0;
        for d in self.0.values_mut() {
            if !d.warned && !d.pending && now.duration_since(d.opened) >= Duration::from_secs(20) {
                d.warned = true;
                count += 1;
            }
        }
        count
    }
}

struct Feed {
    state: watch::Sender<State>,
    listener: Arc<dyn Listener>,
    offered: HashSet<String>,
    seen: Mutex<HashSet<String>>,
    // Response ids and tool call ids have different lifetimes and namespaces.
    // Neither set leaves this call.
    responses: Mutex<HashSet<String>>,
    delegations: Mutex<Delegations>,
}

impl Feed {
    fn transition(&self, from: State, to: State) -> bool {
        self.state.send_if_modified(|s| {
            if *s != from {
                return false;
            }
            *s = to;
            true
        })
    }

    /// Bound startup as well as the HTTP offer. A silent control
    /// channel must not keep a billed call alive until its time limit.
    fn ready(self: &Arc<Self>) -> oneshot::Receiver<()> {
        let (mut tx, rx) = oneshot::channel();
        let feed = Arc::clone(self);
        tokio::spawn(async move {
            let mut state = feed.state.subscribe();
            let timed_out = tokio::select! {
                _ = tx.closed() => return,
                result = tokio::time::timeout(OFFER_WITHIN, state.wait_for(|s| *s != State::Starting)) => result.is_err(),
            };
            if timed_out {
                feed.lost().await;
            } else if *state.borrow() == State::Running {
                let _ = tx.send(());
            }
        });
        rx
    }

    fn listen(self: &Arc<Self>, dc: &Arc<RTCDataChannel>) {
        let feed = Arc::clone(self);
        // No new event may arrive on a stalled delegation. The timer
        // must neither keep the call alive nor report after local hangup.
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(feed) = weak.upgrade() else { return };
                match *feed.state.borrow() {
                    State::Starting => continue,
                    State::Running => {}
                    _ => return,
                }
                let stalled = feed.delegations.lock().unwrap().stalled(Instant::now());
                for _ in 0..stalled {
                    eprintln!("vilago-calls: Live delegation open for 20s with no tool pending");
                }
            }
        });
        // The channel owns this callback. A strong reference back to it
        // would retain the listener and all the call's tools after hangup.
        let back = Arc::downgrade(dc);
        dc.on_message(Box::new(move |msg| {
            let feed = Arc::clone(&feed);
            let back = back.clone();
            Box::pin(async move {
                let Ok(v) = serde_json::from_slice::<Value>(&msg.data) else {
                    return;
                };
                if matches!(
                    *feed.state.borrow(),
                    State::Confirmed | State::Lost | State::Finalizing
                ) {
                    return;
                }
                if v["type"] == "session.started" {
                    feed.transition(State::Starting, State::Running);
                    return;
                }
                // The channel awaits this handler. In particular the final
                // usage and transcript flush precede the close notification.
                let closed = v["type"] == "session.closed";
                if closed {
                    feed.state.send_replace(State::Finalizing);
                }
                for what in feed.receive(&v).await {
                    let Some(channel) = back.upgrade() else {
                        return;
                    };
                    if *feed.state.borrow() != State::Running {
                        return;
                    }
                    let resume = matches!(what, Say::ToolResult { resume: true, .. });
                    if !say_on(&channel, what).await {
                        eprintln!("vilago-calls: Live tool result delivery failed");
                    }
                    if let Some(id) = v["delegation_id"].as_str() {
                        feed.delegations.lock().unwrap().sent(id, resume);
                    }
                }
                if closed {
                    feed.state.send_replace(State::Confirmed);
                }
            })
        }));
        let feed = Arc::clone(self);
        dc.on_close(Box::new(move || {
            let feed = Arc::clone(&feed);
            Box::pin(async move {
                feed.lost().await;
            })
        }));
    }

    async fn receive(&self, v: &Value) -> Vec<Say> {
        // Even after local hangup, completions can precede session.closed.
        // A delegation can have several responses and a replay can carry
        // another delegation id. Only response.id identifies the charge.
        if v["type"] == "response.event" && v["event"]["type"] == "response.completed" {
            let response = &v["event"]["response"];
            let id = response["id"].as_str().filter(|id| !id.is_empty());
            if let Some(id) = id {
                if !self.responses.lock().unwrap().insert(id.to_owned()) {
                    return vec![];
                }
            }
            if let Some(answered) = self.delegations.lock().unwrap().observe(v, Instant::now()) {
                println!("  peer: Live delegation completed (message={answered})");
            }
            let usage = id
                .and_then(|_| tokens(&response["usage"]))
                .unwrap_or_else(|| Usage {
                    incomplete: true,
                    ..Default::default()
                });
            return self.listener.heard(Heard::Usage(usage)).await;
        }
        if let Some((delegation, id, item)) = function_item(v) {
            // With parallel calls off even an invalid request needs one
            // result. Claim the id before parsing or running any tool.
            if *self.state.borrow() != State::Running
                || !self.seen.lock().unwrap().insert(id.to_owned())
            {
                return vec![];
            }
            let needs_answer = self
                .delegations
                .lock()
                .unwrap()
                .tool(delegation, Instant::now());
            if let Some(call) = function_call(id, item, &self.offered) {
                let mut replies = self.listener.heard(call).await;
                for reply in &mut replies {
                    if let Say::ToolResult { resume, .. } = reply {
                        *resume |= needs_answer;
                    }
                }
                return replies;
            }
            return vec![Say::ToolResult {
                id: id.to_owned(),
                output: "That tool call is unavailable or invalid.".into(),
                resume: true,
            }];
        }
        self.delegations.lock().unwrap().observe(v, Instant::now());
        let mut replies = Vec::new();
        for e in heard(v) {
            replies.extend(self.listener.heard(e).await);
        }
        replies
    }

    async fn lost(&self) {
        if self.state.send_if_modified(|s| {
            if matches!(*s, State::Confirmed | State::Lost | State::Finalizing) {
                return false;
            }
            *s = State::Finalizing;
            true
        }) {
            eprintln!("vilago-calls: Live close unconfirmed");
            self.listener
                .heard(Heard::Closed {
                    reason: "unconfirmed".into(),
                })
                .await;
            self.state.send_replace(State::Lost);
        }
    }
}

/// Read only the counters. Cached input is a subset of the total.
fn tokens(u: &Value) -> Option<Usage> {
    let tokens_in = u["input_tokens"].as_u64()?;
    let tokens_out = u["output_tokens"].as_u64()?;
    let cached_tokens = match u["input_tokens_details"].get("cached_tokens") {
        Some(n) => n.as_u64().filter(|&n| n <= tokens_in)?,
        None => 0,
    };
    Some(Usage {
        tokens_in,
        tokens_out,
        cached_tokens,
        ..Default::default()
    })
}

/// Only documented close codes can enter the call log and timeline (#905).
fn reason(v: &Value) -> &'static str {
    match v["reason"].as_str() {
        Some("close_requested") => "close_requested",
        Some("expired") => "expired",
        Some("content") => "content",
        Some("remote_hangup") => "remote_hangup",
        Some("connection_lost") => "connection_lost",
        _ => "unknown",
    }
}

// Only the completed item has the function name, arguments and the
// call id together. Never run it on an arguments delta or a snapshot.
fn function_item(envelope: &Value) -> Option<(&str, &str, &Value)> {
    let delegation = envelope["delegation_id"]
        .as_str()
        .filter(|s| !s.is_empty())?;
    let event = &envelope["event"];
    let item = &event["item"];
    if envelope["type"] != "response.event"
        || event["type"] != "response.output_item.done"
        || item["type"] != "function_call"
        || item.get("status").is_some_and(|s| s != "completed")
    {
        return None;
    }
    let id = item["call_id"].as_str().filter(|s| !s.is_empty())?;
    Some((delegation, id, item))
}

fn function_call(id: &str, item: &Value, offered: &HashSet<String>) -> Option<Heard> {
    let name = item["name"]
        .as_str()
        .filter(|n| !n.is_empty() && offered.contains(*n))?;
    let args = item["arguments"].as_str()?;
    if !serde_json::from_str::<Value>(args).ok()?.is_object() {
        return None;
    }
    Some(Heard::ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        args: args.to_owned(),
    })
}

fn heard(v: &Value) -> Vec<Heard> {
    let mut out = Vec::new();
    match v["type"].as_str().unwrap_or("") {
        kind @ ("session.input_transcript.delta" | "session.output_transcript.delta") => {
            if let (Some(text), Some(start_ms), Some(end_ms)) = (
                v["delta"].as_str(),
                v["start_ms"].as_u64(),
                v["end_ms"].as_u64(),
            ) {
                if !text.is_empty() && end_ms >= start_ms {
                    out.push(Heard::Fragment {
                        who: if kind == "session.input_transcript.delta" {
                            Who::Caller
                        } else {
                            Who::Agent
                        },
                        text: text.to_owned(),
                        start_ms,
                        end_ms,
                    });
                }
            }
        }
        kind @ ("session.usage.updated" | "session.closed") => {
            if let Some(s) = v["usage"]["seconds"].as_f64().filter(|s| *s >= 0.0) {
                out.push(Heard::Usage(Usage {
                    voice_seconds: Some(s),
                    final_snapshot: kind == "session.closed",
                    ..Default::default()
                }));
            }
            if kind == "session.closed" {
                out.push(Heard::Closed {
                    reason: reason(v).into(),
                });
            }
        }
        "error" => out.push(Heard::Error("Live session error".into())),
        _ => {}
    }
    out
}

struct LiveLeg {
    _closing: Closing,
    channel: Arc<RTCDataChannel>,
    feed: Arc<Feed>,
}

impl vilago_core::Hold for LiveLeg {
    fn finish(&self) -> Option<vilago_core::calls::Finishing<'_>> {
        Some(Box::pin(async move {
            if !confirmed(&self.channel, &self.feed, Duration::from_secs(3)).await {
                self.feed.lost().await;
            }
        }))
    }
}

/// Keep the leg through final usage. Bound even waiting for readiness
/// and writing the command. A remote close needs no second request.
async fn confirmed(channel: &RTCDataChannel, feed: &Feed, within: Duration) -> bool {
    matches!(
        tokio::time::timeout(within, async {
            let mut state = feed.state.subscribe();
            state.wait_for(|s| *s != State::Starting).await.ok()?;
            if feed.transition(State::Running, State::Draining) {
                channel
                    .send_text(r#"{"type":"session.close"}"#)
                    .await
                    .ok()?;
            }
            let done = *state
                .wait_for(|s| matches!(*s, State::Confirmed | State::Lost))
                .await
                .ok()?;
            Some(done == State::Confirmed)
        })
        .await,
        Ok(Some(true))
    )
}

#[cfg(test)]
mod tests {
    use super::super::stand_in::{connect, connect_with, next, StandIn, DEADLINE};
    use super::*;

    #[test]
    fn live_history_keeps_the_newest_whole_turns_and_the_marker_within_both_limits() {
        use super::super::opening;
        use vilago_core::Prior;
        let many: Vec<_> = (0..130).map(|i| Prior::Person(i.to_string())).collect();
        let lines = input(&opening(&many, false));
        assert_eq!(lines.len(), 128);
        assert_eq!(lines[0]["content"][0]["text"], "3");
        assert_eq!(lines[126]["content"][0]["text"], "129");
        assert_eq!(lines[127]["role"], "developer");

        let mut seed = vec![
            Prior::Note("old".into()),
            Prior::Person("🦀".repeat(1500)),
            Prior::Agent("a".repeat(3000)),
            Prior::Person("new".into()),
        ];
        let lines = input(&opening(&seed, true));
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["role"], "assistant");
        assert_eq!(lines[1]["content"][0]["text"], "new");
        assert_eq!(lines[2]["role"], "developer");
        seed.push(Prior::Person("b".repeat(8100)));
        assert_eq!(input(&opening(&seed, true)), input(&opening(&[], true)));
    }

    #[test]
    fn live_offer_logs_only_sizes_digest_flag_and_voice() {
        assert_eq!(
            offer_line("private🦀", 4321, true, "cedar"),
            "  peer: Live instructions 8 chars, 11 bytes, session 4321 bytes, digest_dropped=1, voice=cedar"
        );
    }

    #[test]
    fn live_fallback_logs_both_voice_names() {
        assert_eq!(
            fallback_line("pearl", "marin"),
            "  peer: Live fallback to Realtime, live voice=pearl, voice=marin"
        );
    }

    #[test]
    fn live_drops_only_the_digest_on_large_prompts() {
        let make = |digest: &str| {
            let persona = "test persona\n\nWhere things stand:\npart of my persona";
            let prompt = format!("{persona}{digest}\n\nmail rules and jot");
            voice_instructions(
                &prompt,
                Some(persona.len()..persona.len() + digest.len()),
                Some("first line"),
            )
        };
        let (small, dropped) = make("\n\nshort digest");
        assert!(small.contains("short digest") && !dropped);
        assert!(!voice_instructions(&"a".repeat(17000), None, None).1);
        let (large, dropped) = make(&"🦀".repeat(5000));
        assert!(dropped);
        assert!(large.contains("part of my persona"));
        assert!(large.contains("mail rules and jot") && large.contains("first line"));
        assert!(!large.contains('🦀'));
    }

    fn check_placed_call(session: &Value) {
        assert_eq!(session["audio"]["output"]["voice"], "cedar");
        let voice = session["instructions"].as_str().unwrap();
        assert!(voice.starts_with("test persona"));
        assert!(voice.contains("phone call") && voice.contains("Wait silently"));
        assert!(voice.contains("calling about a reminder.") && voice.contains("Read the update."));
        assert_eq!(
            session["delegation"]["responses"]["instructions"],
            "test persona"
        );
        let message = |role, kind, text| {
            json!({
                "type":"message","role":role,"content":[{"type":kind, "text":text}]
            })
        };
        let note = "(Your own notes from an earlier call, for reference. \
                    Nobody is saying this to you now:)\n\nearlier note";
        assert_eq!(
            session["input"],
            json!([
                message("user", "input_text", note),
                message("user", "input_text", "earlier question"),
                message("assistant", "output_text", "earlier answer"),
                message(
                    "developer",
                    "input_text",
                    super::super::opening(&[], true).marker
                )
            ])
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn live_greets_only_after_pickup_then_warns_once() {
        use super::super::{
            stand_in::stand_in, vendor_leg, Hearing, Playout, Tracks, GREET_PAUSE, WRAP_UP,
        };
        use webrtc::data_channel::data_channel_state::RTCDataChannelState;
        use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
        tokio::time::timeout(DEADLINE, async {
            let (url, vendor, mut got, channel) = stand_in(true, check_placed_call).await;
            let backend = crate::Realtime::new(url, "k", "gpt-live-1.2").backend;
            let ringing = vilago_core::Ringing {
                agent: "j2".into(),
                offer: String::new(),
                ice: vec![],
                instructions: "test persona".into(),
                digest: None,
                seed: vec![
                    vilago_core::Prior::Note("earlier note".into()),
                    vilago_core::Prior::Person("earlier question".into()),
                    vilago_core::Prior::Agent("earlier answer".into()),
                ],
                opening: Some(crate::calling("j2", None, "a reminder", "Read the update.")),
                outgoing: true,
                limit: Some(Duration::from_secs(63)),
            };
            let hearing = Hearing::new();
            let (said, mut lines) = tokio::sync::mpsc::unbounded_channel();
            let (leg, session, fallback) = vendor_leg(
                &ringing,
                Arc::new(vilago_core::NoTools),
                &*backend,
                &Tracks::new(),
                &Playout::new(),
                &Arc::new(said),
                &hearing,
            )
            .await
            .unwrap();
            assert!(!fallback);
            let dc = channel.await.unwrap();
            while dc.ready_state() != RTCDataChannelState::Open {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(got.try_recv().is_err());
            dc.send_text(r#"{"type":"session.started"}"#).await.unwrap();
            assert!(tokio::time::timeout(Duration::from_millis(200), got.recv())
                .await
                .is_err());
            let up = Instant::now();
            assert!(hearing.saw(RTCPeerConnectionState::Connected));
            let greet: Value = serde_json::from_str(&next(&mut got).await).unwrap();
            assert!(up.elapsed() >= GREET_PAUSE);
            let line = session.pulse().line().await.unwrap();
            assert!(
                line.contains("oai-events") && !line.contains("vendor leg rx"),
                "{line}"
            );
            assert_eq!(greet["type"], "session.thinking.append");
            assert_eq!(greet.get("delegation_id"), Some(&Value::Null));
            let cue = greet["content"].as_str().unwrap();
            assert!(cue.contains("Reply aloud now") && cue.len() <= 500);
            // The peer simulates a reply. Only a real call can tell us
            // whether the voice model speaks on this cue.
            let reply = json!({
                "type":"session.output_transcript.delta", "delta":"Hello",
                "start_ms":1, "end_ms":20
            });
            dc.send_text(reply.to_string()).await.unwrap();
            assert!(
                matches!(lines.recv().await, Some(vilago_core::Utterance::Agent(s)) if s == "Hello")
            );
            let warning: Value = serde_json::from_str(&next(&mut got).await).unwrap();
            assert_eq!(
                warning,
                json!({
                    "type":"session.commentary.append", "delegation_id":null, "content":WRAP_UP
                })
            );
            assert!(WRAP_UP.len() <= 500);
            dc.send_text(r#"{"type":"session.closed","reason":"remote_hangup"}"#)
                .await
                .unwrap();
            assert!(matches!(
                lines.recv().await,
                Some(vilago_core::Utterance::Ended(_))
            ));
            assert!(!session.say(Say::Now(None)).await);
            assert!(got.try_recv().is_err());
            drop(leg);
            let _ = vendor.close().await;
        })
        .await
        .expect("the gated opening and one-minute warning");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn live_refuses_bad_tool_calls_once_and_resumes() {
        let StandIn {
            vendor,
            dc,
            mut got,
            heards,
            leg,
        } = connect(true).await;
        tokio::time::timeout(DEADLINE, async {
            for (id, name, args) in [
                ("unknown", json!("unlisted"), json!("{}")),
                ("malformed", json!("jot"), json!("{")),
                ("array", json!("recall"), json!("[]")),
                ("wrong-type", json!("recall"), Value::Null),
                ("no-name", Value::Null, json!("{}")),
                ("normal", json!("recall"), json!("{}")),
            ] {
                let request = json!({
                    "type":"response.event","delegation_id":"d",
                    "event":{"type":"response.output_item.done","item":{
                        "type":"function_call","call_id":id,"name":name,"arguments":args
                    }}
                });
                dc.send_text(request.to_string()).await.unwrap();
                dc.send_text(request.to_string()).await.unwrap();
                let result: Value = serde_json::from_str(&next(&mut got).await).unwrap();
                let output = if id == "normal" {
                    "noted"
                } else {
                    "That tool call is unavailable or invalid."
                };
                assert_eq!(
                    result,
                    json!({"type":"response.item.create","item":{
                        "type":"function_call_output","call_id":id,"output":output
                    }})
                );
                let resume: Value = serde_json::from_str(&next(&mut got).await).unwrap();
                assert_eq!(resume, json!({"type":"response.create"}));
            }
            assert!(matches!(heards.0.lock().unwrap().as_slice(),
                [Heard::ToolCall{id,..}] if id=="normal"));
            drop(leg);
            let _ = vendor.close().await;
        })
        .await
        .expect("one refusal and continuation per id, then a normal lookup");
    }

    #[test]
    fn live_warns_once_per_open_delegation_and_only_when_no_tool_is_pending() {
        let now = Instant::now();
        let later = |s| now + Duration::from_secs(s);
        let mut work = Delegations::default();
        let start = json!({"type":"session.delegation.created","delegation":{
            "id":"d","target":"responses","response_id":"r1"
        }});
        work.observe(&start, now);
        assert_eq!(work.stalled(later(19)), 0);
        assert!(work.tool("d", later(19)));
        assert_eq!(work.stalled(later(20)), 0);
        work.sent("d", true);
        let done = |id: &str| {
            json!({"type":"response.event","delegation_id":"d",
            "event":{"type":"response.completed","response":{"id":id,"output":[]}}})
        };
        assert_eq!(work.observe(&done("r1"), later(21)), None);
        assert_eq!(work.stalled(later(21)), 1);
        assert_eq!(work.stalled(later(42)), 0);
        let next = json!({"type":"response.event","delegation_id":"d",
            "event":{"type":"response.created","response":{"id":"r2"}}});
        work.observe(&next, later(43));
        assert_eq!(work.observe(&done("r2"), later(44)), Some(false));
        assert_eq!(work.stalled(later(65)), 0);
    }

    #[test]
    fn live_completes_only_the_delegation_that_answered() {
        let now = Instant::now();
        let mut work = Delegations::default();
        let envelope =
            |d: &str, e: Value| json!({"type":"response.event","delegation_id":d,"event":e});
        for id in ["a", "b"] {
            work.observe(
                &envelope(id, json!({"type":"response.created","response":{"id":id}})),
                now,
            );
        }
        let answer = json!({"type":"response.output_item.done","item":{"type":"message",
            "role":"assistant","status":"completed","content":[{"type":"output_text","text":"Two."}]}});
        work.observe(&envelope("a", answer), now);
        // A finished item with no words cannot stand in for an answer.
        let empty = json!({"type":"response.output_item.done","item":{"type":"message",
            "role":"assistant","status":"completed","content":[]}});
        work.observe(&envelope("b", empty), now);
        assert!(!work.tool("a", now));
        work.sent("a", false);
        assert!(work.tool("b", now));
        work.sent("b", true);
        let done = json!({"type":"response.completed","response":{"id":"a","output":[]}});
        assert_eq!(work.observe(&envelope("a", done), now), Some(true));
        assert_eq!(work.stalled(now + Duration::from_secs(20)), 1);
    }

    // The stand-in will only deliver the answer if BOTH results continue
    // the same delegation. The backend message itself is not spoken text.
    #[tokio::test(flavor = "multi_thread")]
    async fn live_search_mail_then_jot_continues_until_the_answer() {
        let StandIn {
            vendor,
            dc,
            mut got,
            heards,
            leg,
        } = connect(true).await;
        tokio::time::timeout(DEADLINE, async {
            let event = |e: Value| json!({
                "type":"response.event", "delegation_id":"d1", "event":e
            }).to_string();
            let created = |id: &str| event(json!({"type":"response.created","response":{"id":id}}));
            let completed = |id: &str| event(json!({"type":"response.completed",
                "response":{"id":id,"output":[],"usage":{"input_tokens":10,"output_tokens":5}}}));
            dc.send_text(json!({"type":"session.delegation.created","delegation":{
                "id":"d1","target":"responses","response_id":"r1"
            }}).to_string()).await.unwrap();
            for (id, name, output) in [("r1", "search_mail", "One invite."), ("r2", "jot", "noted")] {
                dc.send_text(created(id)).await.unwrap();
                if name == "jot" {
                    dc.send_text(event(json!({"type":"response.output_item.done","item":{
                        "type":"message","role":"assistant","phase":"commentary","status":"completed",
                        "content":[{"type":"output_text","text":"Checking."}]
                    }}))).await.unwrap();
                }
                let call = event(json!({"type":"response.output_item.done","item":{
                    "type":"function_call","status":"completed","name":name,
                    "call_id":name,"arguments":"{}"
                }}));
                dc.send_text(call.clone()).await.unwrap();
                dc.send_text(call).await.unwrap();
                dc.send_text(completed(id)).await.unwrap();
                let result: Value = serde_json::from_str(&next(&mut got).await).unwrap();
                assert_eq!(result, json!({"type":"response.item.create","item":{
                    "type":"function_call_output","call_id":name,"output":output
                }}));
                let resume = tokio::time::timeout(Duration::from_secs(3), next(&mut got))
                    .await.unwrap_or_else(|_| panic!("no continuation after {name}"));
                assert_eq!(resume, r#"{"type":"response.create"}"#);
            }
            dc.send_text(created("r3")).await.unwrap();
            dc.send_text(event(json!({"type":"response.output_item.done","item":{
                "type":"message","role":"assistant","phase":"final_answer","status":"completed",
                "content":[{"type":"output_text","text":"One invite."}]
            }}))).await.unwrap();
            dc.send_text(completed("r3")).await.unwrap();
            dc.send_text(json!({"type":"session.output_transcript.delta","delta":"One invitation.",
                "start_ms":100,"end_ms":200}).to_string()).await.unwrap();
            while heards.0.lock().unwrap().len() < 6 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(matches!(heards.0.lock().unwrap().as_slice(), [
                Heard::ToolCall{name:search,..}, Heard::Usage(_),
                Heard::ToolCall{name:jot,..}, Heard::Usage(_),
                Heard::Usage(_), Heard::Fragment{who:Who::Agent, text,..}
            ] if search=="search_mail" && jot=="jot" && text=="One invitation."));
            assert!(got.try_recv().is_err(), "no duplicate continuation on completion");
            drop(leg);
            let _ = vendor.close().await;
        }).await.expect("Live receives the answer and speaks it");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn live_returns_a_jot_silently_then_resumes_after_a_lookup() {
        let StandIn {
            vendor,
            dc,
            mut got,
            heards,
            leg,
        } = connect_with(true, Some("other-model")).await;
        tokio::time::timeout(DEADLINE, async {
            let call = |id: &str, name: &str| {
                json!({
                    "type":"response.output_item.done",
                    "item":{"type":"function_call","status":"completed","id":"fc_item",
                            "call_id":id,"name":name,"arguments":r#"{"text":"test"}"#}
                })
            };
            // Only two real calls. The second result must follow the first
            // directly, even across a replay and an empty completion snapshot.
            for (delegation, event) in [
                (
                    "d1",
                    json!({"type":"response.created","response":{"id":"r1"}}),
                ),
                (
                    "d1",
                    json!({"type":"response.function_call_arguments.done",
                              "name":"jot","call_id":"early","arguments":"{}"}),
                ),
                // This response has already given its answer before jotting.
                (
                    "d1",
                    json!({"type":"response.output_item.done",
                    "item":{"type":"message","role":"assistant","status":"completed",
                            "content":[{"type":"output_text","text":"All set."}]}}),
                ),
                ("d1", call("one", "jot")),
                ("d1", call("one", "jot")),
                (
                    "d1",
                    json!({"type":"response.completed","response":{"id":"r1","output":[]}}),
                ),
                (
                    "d2",
                    json!({"type":"response.created","response":{"id":"r2"}}),
                ),
                ("d2", call("two", "recall")),
            ] {
                let envelope = json!({
                    "type": "response.event",
                    "delegation_id": delegation,
                    "event": event,
                });
                dc.send_text(envelope.to_string()).await.unwrap();
            }
            for id in ["one", "two"] {
                let got: Value = serde_json::from_str(&next(&mut got).await).unwrap();
                assert_eq!(
                    got,
                    json!({
                        "type": "response.item.create",
                        "item": {"type":"function_call_output","call_id":id,"output":"noted"}
                    })
                );
            }
            let resume: Value = serde_json::from_str(&next(&mut got).await).unwrap();
            assert_eq!(resume, json!({"type":"response.create"}));
            let tool = |id: &str, name: &str| Heard::ToolCall {
                id: id.into(),
                name: name.into(),
                args: r#"{"text":"test"}"#.into(),
            };
            assert_eq!(
                *heards.0.lock().unwrap(),
                [
                    tool("one", "jot"),
                    Heard::Usage(Usage {
                        incomplete: true,
                        ..Default::default()
                    }),
                    tool("two", "recall")
                ]
            );
            drop(leg);
            let _ = vendor.close().await;
        })
        .await
        .expect("jot output, lookup output, then one continuation");
    }

    #[test]
    fn live_only_accepts_complete_function_items_in_a_delegation() {
        let item = json!({"type":"function_call","name":"recall","call_id":"c","arguments":"{}"});
        let event = json!({"type":"response.output_item.done","item":item});
        let wrapped = json!({"type":"response.event","delegation_id":"d","event":event});
        let offered = HashSet::from(["recall".to_string()]);
        let parse = |v: &Value| {
            function_item(v).and_then(|(_, id, item)| function_call(id, item, &offered))
        };
        assert!(parse(&event).is_none());
        for (path, value) in [
            ("/delegation_id", Value::Null),
            ("/event/type", json!("response.output_item.added")),
            ("/event/item/type", json!("message")),
            ("/event/item/call_id", json!("")),
            ("/event/item/name", Value::Null),
            ("/event/item/arguments", json!("{")),
            ("/event/item/arguments", json!("[]")),
        ] {
            let mut broken = wrapped.clone();
            *broken.pointer_mut(path).unwrap() = value;
            assert!(parse(&broken).is_none(), "{path}");
        }
        let mut partial = wrapped.clone();
        partial["event"]["item"]["status"] = json!("incomplete");
        assert!(parse(&partial).is_none());
        assert_eq!(
            parse(&wrapped),
            Some(Heard::ToolCall {
                id: "c".into(),
                name: "recall".into(),
                args: "{}".into()
            })
        );
    }

    #[test]
    fn live_never_forwards_vendor_prose() {
        let close = json!({"type":"session.closed","reason":"TRANSCRIPTMARKER","session":{"instructions":"private"}});
        assert_eq!(
            heard(&close),
            vec![Heard::Closed {
                reason: "unknown".into()
            }]
        );
        let error = json!({"type":"error","error":{"message":"TRANSCRIPTMARKER","code":"private"}});
        assert_eq!(
            heard(&error),
            vec![Heard::Error("Live session error".into())]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn live_waits_for_started_and_delivers_final_usage_before_closed() {
        let StandIn {
            vendor,
            dc,
            mut got,
            heards,
            leg,
        } = connect(true).await;
        for e in [
            r#"{"type":"session.input_transcript.delta","delta":"private","start_ms":4,"end_ms":54}"#,
            r#"{"type":"session.output_transcript.delta","delta":"yes","start_ms":25,"end_ms":88}"#,
            r#"{"type":"session.usage.updated","usage":{"seconds":1.25}}"#,
            r#"{"type":"session.closed","reason":"content","message":"TRANSCRIPTMARKER","usage":{"seconds":2.5}}"#,
        ] {
            dc.send_text(e.to_owned()).await.unwrap();
        }
        tokio::time::timeout(DEADLINE, async {
            while heards.0.lock().unwrap().len() < 5 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both fragments, both snapshots, then the reason");
        assert_eq!(
            *heards.0.lock().unwrap(),
            vec![
                Heard::Fragment {
                    who: Who::Caller,
                    text: "private".into(),
                    start_ms: 4,
                    end_ms: 54
                },
                Heard::Fragment {
                    who: Who::Agent,
                    text: "yes".into(),
                    start_ms: 25,
                    end_ms: 88
                },
                Heard::Usage(Usage {
                    voice_seconds: Some(1.25),
                    ..Default::default()
                }),
                Heard::Usage(Usage {
                    voice_seconds: Some(2.5),
                    final_snapshot: true,
                    ..Default::default()
                }),
                Heard::Closed {
                    reason: "content".into()
                }
            ]
        );
        tokio::time::timeout(DEADLINE, leg.finish().unwrap())
            .await
            .unwrap();
        assert!(got.try_recv().is_err(), "a remote close is not echoed");
        drop(leg);
        let _ = vendor.close().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn live_local_close_waits_through_the_last_fragment_and_final_usage() {
        let StandIn {
            vendor,
            dc,
            mut got,
            heards,
            leg,
        } = connect(true).await;
        let mut finish = leg.finish().unwrap();
        let command = tokio::select! {
            _ = &mut finish => panic!("finished without an acknowledgement"),
            cmd = next(&mut got) => cmd,
        };
        assert_eq!(command, r#"{"type":"session.close"}"#);
        // Still drain transcripts and usage, but no new work after hangup.
        let late = json!({
            "type": "response.event",
            "delegation_id": "late",
            "event": {
                "type": "response.output_item.done",
                "item": {"type":"function_call","name":"jot","call_id":"late","arguments":"{}"}
            }
        });
        tokio::time::timeout(DEADLINE, dc.send_text(late.to_string()))
            .await
            .unwrap()
            .unwrap();
        dc.send_text(
            r#"{"type":"session.input_transcript.delta","delta":"last","start_ms":0,"end_ms":20}"#,
        )
        .await
        .unwrap();
        tokio::time::timeout(DEADLINE, async {
            for delegation in ["d1","d2"] {
                let event = json!({"type":"response.event","delegation_id":delegation,"event":{
                    "type":"response.completed","response":{"id":"same","usage":{
                        "input_tokens":10,"input_tokens_details":{"cached_tokens":4},"output_tokens":2
                    }}
                }});
                dc.send_text(event.to_string()).await.unwrap();
            }
        }).await.unwrap();
        dc.send_text(
            r#"{"type":"session.closed","reason":"close_requested","usage":{"seconds":8}}"#,
        )
        .await
        .unwrap();
        tokio::time::timeout(DEADLINE, finish).await.unwrap();
        assert!(matches!(heards.0.lock().unwrap().as_slice(),
            [Heard::Fragment{..}, Heard::Usage(Usage{tokens_in:10,cached_tokens:4,tokens_out:2,..}),
             Heard::Usage(Usage{voice_seconds:Some(8.0),final_snapshot:true,..}),Heard::Closed{reason}]
            if reason=="close_requested"));
        drop(leg);
        let _ = vendor.close().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn live_local_close_without_acknowledgement_is_bounded_and_unconfirmed() {
        let StandIn {
            vendor,
            mut got,
            heards,
            leg,
            ..
        } = connect(true).await;
        let start = Instant::now();
        tokio::time::timeout(Duration::from_secs(6), leg.finish().unwrap())
            .await
            .unwrap();
        assert!(start.elapsed() >= Duration::from_secs(3));
        assert_eq!(got.try_recv().unwrap(), r#"{"type":"session.close"}"#);
        assert_eq!(
            *heards.0.lock().unwrap(),
            vec![Heard::Closed {
                reason: "unconfirmed".into()
            }]
        );
        drop(leg);
        let _ = vendor.close().await;
    }
}
