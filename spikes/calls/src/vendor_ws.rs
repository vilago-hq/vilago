//! Leg B, as a WebSocket rather than a peer connection.
//!
//! [ADR 0007](../../../docs/adr/0007-calls.md) §1, revised: the vendor ends
//! every WebRTC call at ~30 seconds and a plain WebSocket session held for four
//! minutes and was still open at the ceiling. So this replaces the second peer
//! connection entirely — no ICE, no consent verification, no `call_id`, and
//! nothing for a strict RFC 7675 client and a lenient server to disagree about.
//!
//! **One thread owns the socket.** `tungstenite`'s synchronous `WebSocket`
//! cannot be split into a reader and a writer, so instead of sharing it behind
//! a lock — where a blocking read would hold the lock and starve every send —
//! a single pump alternates: drain the outgoing queue, then read with a short
//! timeout. Everything else talks to it through channels.
//!
//! The audio contract is the vendor's: **PCM16, 24 kHz, mono, base64**, in
//! `input_audio_buffer.append` going out and `response.output_audio.delta`
//! coming back.

use anyhow::{Context as _, Result};
use base64::Engine as _;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// What comes back from the vendor that the rest of the bridge cares about.
pub enum FromVendor {
    /// PCM16 at 24 kHz, to be resampled, encoded and sent to the caller.
    Audio(Vec<i16>),
    /// What it said, for the timeline.
    Said(String),
    /// What the caller said, transcribed by the vendor.
    Heard(String),
    /// A named event, for the log.
    Event(String),
    Closed(String),
}

pub struct Vendor {
    pub out: UnboundedSender<String>,
}

impl Vendor {
    /// Queue a chunk of the caller's audio.
    ///
    /// Base64 of little-endian PCM16, which is what the vendor documents. The
    /// samples arrive already at 24 kHz from [`crate::upstream`].
    pub fn send_audio(&self, pcm24: &[i16]) {
        if pcm24.is_empty() {
            return;
        }
        let mut bytes = Vec::with_capacity(pcm24.len() * 2);
        for s in pcm24 {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let msg = format!(r#"{{"type":"input_audio_buffer.append","audio":"{b64}"}}"#);
        let _ = self.out.send(msg);
    }

    pub fn speak_now(&self) {
        let _ = self.out.send(r#"{"type":"response.create"}"#.to_string());
    }
}

/// Connect, configure, and start pumping.
///
/// Returns a handle for sending and a receiver for everything coming back. The
/// pump lives on a blocking thread and ends when the socket does.
pub fn connect(key: &str, session: &str) -> Result<(Vendor, UnboundedReceiver<FromVendor>)> {
    use tungstenite::{client::IntoClientRequest, connect, Message};

    let model = std::env::var("CALLSPIKE_MODEL").unwrap_or_else(|_| "gpt-realtime-2.1".into());
    let url = format!("wss://api.openai.com/v1/realtime?model={model}");
    let mut req = url.into_client_request()?;
    req.headers_mut()
        .insert("Authorization", format!("Bearer {key}").parse()?);
    let (mut ws, resp) = connect(req).context("vendor websocket")?;
    println!("  vendor-ws: HTTP {}", resp.status());

    // A read timeout, so the pump can alternate between sending and receiving
    // instead of blocking in either.
    if let tungstenite::stream::MaybeTlsStream::Rustls(s) = ws.get_mut() {
        let _ = s
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(20)));
    }

    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let (in_tx, in_rx) = tokio::sync::mpsc::unbounded_channel::<FromVendor>();

    // The session is configured over the socket rather than in a URL: this
    // transport has no creation call to carry it.
    let _ = out_tx.send(format!(
        r#"{{"type":"session.update","session":{session}}}"#
    ));

    std::thread::spawn(move || {
        loop {
            // Everything queued, first: audio waiting behind a read is audio
            // arriving late, and late is audible.
            while let Ok(msg) = out_rx.try_recv() {
                if ws.send(Message::Text(msg)).is_err() {
                    let _ = in_tx.send(FromVendor::Closed("send failed".into()));
                    return;
                }
            }
            match ws.read() {
                Ok(Message::Text(t)) => {
                    let v: serde_json::Value = serde_json::from_str(&t).unwrap_or_default();
                    let kind = v["type"].as_str().unwrap_or("?");
                    match kind {
                        "response.output_audio.delta" => {
                            if let Some(b64) = v["delta"].as_str() {
                                if let Ok(bytes) =
                                    base64::engine::general_purpose::STANDARD.decode(b64)
                                {
                                    let pcm: Vec<i16> = bytes
                                        .as_chunks::<2>()
                                        .0
                                        .iter()
                                        .map(|c| i16::from_le_bytes(*c))
                                        .collect();
                                    let _ = in_tx.send(FromVendor::Audio(pcm));
                                }
                            }
                        }
                        "response.output_audio_transcript.done" => {
                            let _ = in_tx.send(FromVendor::Said(
                                v["transcript"].as_str().unwrap_or("").to_string(),
                            ));
                        }
                        "conversation.item.input_audio_transcription.completed" => {
                            let _ = in_tx.send(FromVendor::Heard(
                                v["transcript"].as_str().unwrap_or("").to_string(),
                            ));
                        }
                        k if k.ends_with(".delta") => {}
                        "error" => {
                            let _ = in_tx.send(FromVendor::Event(format!("ERROR {t}")));
                        }
                        k => {
                            let _ = in_tx.send(FromVendor::Event(k.to_string()));
                        }
                    }
                }
                Ok(Message::Close(c)) => {
                    let _ = in_tx.send(FromVendor::Closed(format!("{c:?}")));
                    return;
                }
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => {
                    let _ = in_tx.send(FromVendor::Closed(e.to_string()));
                    return;
                }
            }
        }
    });

    Ok((Vendor { out: out_tx }, in_rx))
}
