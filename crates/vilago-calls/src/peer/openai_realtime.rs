//! **OpenAI's realtime API, behind the call-backend seam** (#2216 PR 2):
//! today's path, moved and not changed. A WebRTC leg of its own, the session
//! in a multipart POST to `{base_url}/realtime/calls`, its events on the
//! `oai-events` data channel, `conversation.item.create` for the opening and
//! a tool's result, and `response.create` to make the agent speak.
//!
//! The helpers it is built from -- `session`, `post_offer`, `voice_for`,
//! `asks_after_jotting`, `usage_line` and the rest -- stay in `peer`, where
//! their tests are.

use super::{
    asks_after_jotting, framed_note,
    openai::{Events, Transport},
    post_offer, sent_line, session, usage_line, voice_for,
};
use crate::backend::{
    Backend, Boxed, Capabilities, Heard, Listener, Media, MediaIo, Opened, Opening, Say, Setup,
    Turn, Usage, Who,
};
use anyhow::{bail, Result};
use std::sync::Arc;
use std::time::Instant;
use webrtc::data_channel::RTCDataChannel;

/// What asks the model to speak.
const RESUME: &str = r#"{"type":"response.create"}"#;

/// **The realtime backend**: where, with which key, and which model.
pub(crate) struct OpenAiRealtime {
    base_url: String,
    /// The Live fallback carries the same key and health observer.
    key: vilago_core::openai_key::Key,
    model: String,
}

impl OpenAiRealtime {
    pub(crate) fn new(
        base_url: impl Into<String>,
        key: impl Into<vilago_core::openai_key::Key>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            // Trailing slash trimmed here rather than at every use, the same
            // way `vilago-openai` does it.
            base_url: base_url.into().trim_end_matches('/').to_string(),
            key: key.into(),
            model: model.into(),
        }
    }
}

impl Backend for OpenAiRealtime {
    /// Audio only: the session has no video, and the phone leg forwards none
    /// to it (#2216 PR 1).
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            video: &[],
            media: Media::OpusPassThrough,
        }
    }

    fn open<'a>(&'a self, call: Setup<'a>) -> Boxed<'a, Result<Opened>> {
        Box::pin(open(self, call))
    }
}

/// The leg to the voice vendor: the session, its control channel, our offer
/// and its answer, and the vendor's audio forwarded to the phone.
async fn open(b: &OpenAiRealtime, call: Setup<'_>) -> Result<Opened> {
    let Setup {
        ringing,
        tools,
        media: MediaIo::OpusPassThrough { audio, .. },
        listener,
    } = call;
    let voice = voice_for(&ringing.agent);
    println!(
        "  peer: {} {} in {voice}",
        ringing.agent,
        if ringing.outgoing { "calls" } else { "answers" }
    );
    let session_json = session(
        &ringing.instructions,
        ringing.opening.as_deref(),
        &b.model,
        voice,
        tools,
    );
    // **How big the brief is, once per call** (#2216 PR 1): sizes, not words.
    println!(
        "  peer: sent to the vendor: {}",
        sent_line(
            &ringing.instructions,
            ringing.opening.as_deref(),
            &ringing.seed,
            tools,
            &session_json
        )
    );
    let transport = Transport::new(&audio, None).await?;
    let events = Arc::clone(&transport.events);
    // The session travels in the POST below, so nothing is sent here to
    // configure it. The harness sends the opening and the greeting once the
    // channel is open (`peer::vendor_leg`).
    let (opened, ready) = tokio::sync::oneshot::channel();
    let mut opened = Some(opened);
    events.on_open(Box::new(move || {
        let opened = opened.take();
        Box::pin(async move {
            crate::call_trace!("  peer: oai-events open");
            if let Some(o) = opened {
                let _ = o.send(());
            }
        })
    }));
    // **Both halves or neither.** Half a transcript is worse than none: it
    // reads as a record and is confidently one-sided. The caller's half only
    // exists because the session asks for input transcription -- it is off by
    // default, MEASURED on this account, and without it a call leaves behind
    // what the agent said and no sign of what it was answering.
    {
        let back = Arc::clone(&events);
        events.on_message(Box::new(move |msg| {
            let text = String::from_utf8_lossy(&msg.data).to_string();
            let back = Arc::clone(&back);
            let listener = Arc::clone(&listener);
            Box::pin(async move {
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
                    return;
                };
                if v["type"].as_str() == Some("response.done") {
                    // **What it cost** (#2216 PR 1): counts only. The last
                    // line of a call is its total.
                    if let Some((detail, i, o)) = usage_line(&v["response"]) {
                        let spent = Heard::Usage(Usage {
                            tokens_in: i,
                            tokens_out: o,
                            cached_tokens: v["response"]["usage"]["input_token_details"]
                                ["cached_tokens"]
                                .as_u64()
                                .unwrap_or(0),
                            detail,
                            ..Usage::default()
                        });
                        tell(&*listener, &back, spent).await;
                    }
                    // **A reply after jotting, only when nothing was said**
                    // (#1882 §1): see `asks_after_jotting`. A jot's output
                    // went out before this, because the listener runs the
                    // tool and its result is sent before this handler
                    // returns, and the data channel hands it one message at a
                    // time (webrtc 0.17.2): a tool run moved off this handler
                    // would break that order.
                    if asks_after_jotting(&v["response"]) {
                        let _ = back.send_text(RESUME.to_string()).await;
                    }
                    // **The agent hangs up by finishing its goodbye**: on
                    // `response.done` rather than the transcript event, which
                    // completes while the audio is still going out.
                    tell(&*listener, &back, Heard::ReplyDone).await;
                } else if let Some(e) = heard(&v, &text) {
                    tell(&*listener, &back, e).await;
                }
            })
        }));
    }

    let offer = transport.offer().await?;
    let (status, call_id, v_answer) =
        post_offer(&b.base_url, b.key.secret().expose(), &offer, &session_json).await?;
    if let Some(why) = b.key.refused(status, &v_answer) {
        return Err(why.into());
    }
    if !(200..300).contains(&status) || !v_answer.starts_with("v=0") {
        bail!(
            "vendor refused our offer (HTTP {status}): {}",
            &v_answer[..v_answer.floor_char_boundary(200)]
        );
    }
    // The provider accepted the key even if the phone leg fails later.
    b.key.accepted();
    println!(
        "  peer: vendor call {}",
        call_id.clone().unwrap_or_else(|| "?".into())
    );
    let session = transport.answer(v_answer).await?;
    Ok(Opened {
        voice_fallback: false,
        model: (b.model == "gpt-realtime-2.1").then_some(vilago_core::calls::CallModel::Realtime),
        backend_model: None,
        leg: Box::new(transport.leg),
        session: Arc::new(session),
        pending_opening: Some(super::opening(&ringing.seed, ringing.outgoing)),
        ready,
    })
}

/// **One thing heard, handed up, and its answer sent**, before the handler
/// reads the next message.
async fn tell(listener: &dyn Listener, back: &Arc<RTCDataChannel>, e: Heard) {
    for what in listener.heard(e).await {
        say_on(back, what).await;
    }
}

/// **A realtime event in the seam's words**: the lines, a tool call and an
/// error. `response.done` is read where it arrives, for its usage and the jot
/// rule; anything else is `None`.
fn heard(v: &serde_json::Value, text: &str) -> Option<Heard> {
    let of = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let item = || v["item_id"].as_str().map(str::to_string);
    Some(match v["type"].as_str().unwrap_or("?") {
        "response.output_audio_transcript.done" => Heard::Utterance {
            who: Who::Agent,
            text: of("transcript"),
            item: item(),
        },
        "conversation.item.input_audio_transcription.completed" => Heard::Utterance {
            who: Who::Caller,
            text: of("transcript"),
            item: item(),
        },
        "response.function_call_arguments.done" => Heard::ToolCall {
            id: of("call_id"),
            name: of("name"),
            args: of("arguments"),
        },
        "error" => Heard::Error(text.to_string()),
        _ => return None,
    })
}

/// **What was going on before the call, as this API takes it**: real turns,
/// then the call-start marker. MEASURED 2026-09-19: assistant-role items are
/// accepted before the first response, so prior context alternates rather
/// than being pasted into the instructions -- which would read to the model as
/// something it was told rather than something it said.
///
/// A `user` item for a note, because `user` and `assistant` are the two roles
/// measured to be accepted here. `system` may well work and was not tried.
pub(super) fn items(o: &Opening) -> Vec<serde_json::Value> {
    let mut items: Vec<serde_json::Value> = o
        .prior
        .iter()
        .map(|t| match t {
            Turn::Person(t) | Turn::Note(t) => framed_note(t),
            Turn::Agent(t) => serde_json::json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": t }],
                },
            }),
        })
        .collect();
    items.push(framed_note(o.marker));
    items
}

/// **Say it on the realtime channel.**
async fn say_on(back: &Arc<RTCDataChannel>, what: Say) {
    match what {
        Say::Opening(o) => {
            // **Every item or say so.** Breaking out quietly and then logging
            // success is how the exact bug this marker exists to fix would
            // reappear silently: the marker is the LAST item, so a send that
            // fails part way leaves the room's history as the most recent
            // thing the model saw and the agent answers the last message
            // again -- with a log line claiming it was told the call started.
            let items = items(&o);
            let want = items.len();
            let mut sent = 0usize;
            for item in items {
                if back.send_text(item.to_string()).await.is_err() {
                    break;
                }
                sent += 1;
            }
            if sent == want {
                println!(
                    "  peer: seeded {} prior line(s) and marked the call as starting",
                    o.prior.len()
                );
            } else {
                eprintln!(
                    "  peer: only {sent} of {want} opening item(s) reached the vendor; \
                     the agent may answer the room instead of greeting the caller"
                );
            }
        }
        // What it says is in the session instructions, so this only has to
        // ask for a response -- an override here would be a turn without the
        // persona.
        Say::Now(None) => {
            let _ = back.send_text(RESUME.to_string()).await;
        }
        Say::Now(Some(note)) => {
            let _ = back.send_text(framed_note(&note).to_string()).await;
            let _ = back.send_text(RESUME.to_string()).await;
        }
        Say::ToolResult { id, output, resume } => {
            let item = serde_json::json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "function_call_output",
                    "call_id": id,
                    "output": output,
                },
            });
            if back.send_text(item.to_string()).await.is_err() {
                return;
            }
            // **Ask for the reply.** Without this the result sits in the
            // conversation and the caller hears nothing back: the model does
            // not speak again of its own accord after a tool call.
            if resume {
                let _ = back.send_text(RESUME.to_string()).await;
            }
        }
        // No video on this backend.
        Say::Camera(_) | Say::CameraMissing => {}
    }
}

impl crate::backend::Session for Events {
    fn say(&self, what: Say) -> Boxed<'_, bool> {
        Box::pin(async move {
            say_on(&self.channel, what).await;
            true
        })
    }

    fn watch_states(&self, t0: Instant) {
        self.watch_states(t0);
    }

    fn pulse(&self) -> Box<dyn crate::backend::Pulse> {
        self.pulse(true)
    }
}

#[cfg(test)]
mod tests {
    use super::super::stand_in::{connect, next, StandIn, DEADLINE};
    use super::*;
    use std::time::Duration;

    fn heard_of(v: serde_json::Value) -> Option<Heard> {
        heard(&v, &v.to_string())
    }

    /// **The realtime path's events, in the seam's words** (#2216 PR 2):
    /// each line, a tool call and an error, as the old handler read them.
    #[test]
    fn a_realtime_event_is_heard_as_the_seam_says_it() {
        assert_eq!(
            heard_of(serde_json::json!({
                "type": "response.output_audio_transcript.done",
                "item_id": "item_1",
                "transcript": "Hi Yuki, j1 here",
            })),
            Some(Heard::Utterance {
                who: Who::Agent,
                text: "Hi Yuki, j1 here".into(),
                item: Some("item_1".into()),
            })
        );
        assert_eq!(
            heard_of(serde_json::json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "item_id": "item_2",
                "transcript": "what's on the board",
            })),
            Some(Heard::Utterance {
                who: Who::Caller,
                text: "what's on the board".into(),
                item: Some("item_2".into()),
            })
        );
        assert_eq!(
            heard_of(serde_json::json!({
                "type": "response.function_call_arguments.done",
                "call_id": "call_9",
                "name": "room_tasks",
                "arguments": "{}",
            })),
            Some(Heard::ToolCall {
                id: "call_9".into(),
                name: "room_tasks".into(),
                args: "{}".into(),
            })
        );
        let e = serde_json::json!({ "type": "error", "error": { "message": "nope" } });
        assert_eq!(heard_of(e.clone()), Some(Heard::Error(e.to_string())));
    }

    /// Everything else the vendor sends is nothing the harness acts on, as
    /// before -- `response.done` included, which the handler reads itself.
    #[test]
    fn other_realtime_events_are_not_heard() {
        for t in [
            "session.created",
            "response.created",
            "response.output_audio_transcript.delta",
            "response.done",
            "input_audio_buffer.speech_started",
        ] {
            assert_eq!(heard_of(serde_json::json!({ "type": t })), None, "{t}");
        }
        assert_eq!(heard_of(serde_json::json!({})), None);
    }

    /// **A missing field reads as empty, as it always did**: a line with no
    /// transcript is an empty line, not a dropped one.
    #[test]
    fn a_line_with_no_transcript_is_an_empty_line() {
        assert_eq!(
            heard_of(serde_json::json!({ "type": "response.output_audio_transcript.done" })),
            Some(Heard::Utterance {
                who: Who::Agent,
                text: String::new(),
                item: None,
            })
        );
    }

    /// **A tool's result reaches the vendor before the reply it asks for**
    /// (#1882 §1; #2216 PR 2). The vendor sends a jot and, straight after,
    /// the `response.done` that says nothing was said; the tool takes 300 ms.
    /// The result must go out first, then the `response.create` the jot rule
    /// asks for -- the order the old handler kept by awaiting the tool, and
    /// that the seam keeps by reading the next event only once the listener
    /// is done.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_tools_result_goes_out_before_the_reply_after_it() {
        let StandIn {
            vendor,
            dc,
            mut got,
            heards,
            leg,
        } = connect(false).await;
        for e in [
            serde_json::json!({
                "type": "response.function_call_arguments.done",
                "call_id": "call_1",
                "name": vilago_core::JOT_TOOL,
                "arguments": "{}",
            }),
            serde_json::json!({
                "type": "response.done",
                "response": {
                    "status": "completed",
                    "output": [{ "type": "function_call", "name": vilago_core::JOT_TOOL }],
                },
            }),
        ] {
            dc.send_text(e.to_string()).await.unwrap();
        }
        let first: serde_json::Value = serde_json::from_str(&next(&mut got).await).unwrap();
        assert_eq!(
            first["item"]["type"], "function_call_output",
            "the tool's result first: {first}"
        );
        assert_eq!(first["item"]["call_id"], "call_1", "{first}");
        assert_eq!(
            next(&mut got).await,
            RESUME,
            "then the reply the jot rule asks for"
        );
        // The reply done is heard once its `response.create` is sent.
        let start = std::time::Instant::now();
        while heards.0.lock().unwrap().len() < 2 && start.elapsed() < DEADLINE {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            *heards.0.lock().unwrap(),
            vec![
                Heard::ToolCall {
                    id: "call_1".into(),
                    name: vilago_core::JOT_TOOL.into(),
                    args: "{}".into(),
                },
                Heard::ReplyDone,
            ]
        );
        drop(leg);
        let _ = vendor.close().await;
    }

    #[test]
    fn the_endpoint_is_configuration_and_is_normalised() {
        let r = OpenAiRealtime::new("https://api.openai.com/v1/", "k", "gpt-realtime-2.1");
        assert_eq!(r.base_url, "https://api.openai.com/v1");
        assert_eq!(r.model, "gpt-realtime-2.1");
        assert_eq!(r.capabilities().media, Media::OpusPassThrough);
        assert!(r.capabilities().video.is_empty(), "no video yet");
    }
}
