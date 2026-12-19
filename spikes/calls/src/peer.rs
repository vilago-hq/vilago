//! Being a Delta Chat peer, and bridging its audio to the vendor.
//!
//! [ADR 0007](../../../docs/adr/0007-calls.md) §1: a relay cannot carry the
//! call, because Delta Chat's calls are a closed protocol between Delta Chat
//! peers. So the harness holds BOTH peer connections —
//!
//! ```text
//! phone ── leg A (WebRTC) ── harness ── leg B (WebRTC) ── vendor
//!   dc-core messages                    POST /v1/realtime/calls
//!   iceTrickling id 1                   oai-events
//!   mutedState   id 3
//!   Opus RTP ──────────── forwarded ──────────── Opus RTP
//! ```
//!
//! **Audio is forwarded as RTP and never decoded.** Both legs are Opus/48000/2,
//! so a packet read off one leg is written to the other with its payload
//! untouched. That is why there is no codec here, no resampler and no jitter
//! buffer: we do not reassemble a stream, so we never have to smooth one. The
//! vendor's decoder does the work it would have done anyway and in-band FEC
//! passes straight through.

use anyhow::{Context as _, Result};
use std::sync::Arc;
use std::time::{Duration, Instant};
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_OPUS};
use webrtc::api::APIBuilder;
use webrtc::data_channel::data_channel_init::RTCDataChannelInit;
use webrtc::data_channel::RTCDataChannel;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::interceptor::registry::Registry;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtp_transceiver::rtp_codec::RTCRtpCodecCapability;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;
use webrtc::track::track_local::TrackLocal;

/// Opus as both legs negotiate it. Stated once: if these ever differ between
/// the legs the payload type has to be rewritten per packet, and the forwarding
/// below quietly stops being correct.
fn opus() -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: MIME_TYPE_OPUS.to_owned(),
        clock_rate: 48000,
        channels: 2,
        sdp_fmtp_line: "minptime=10;useinbandfec=1".to_owned(),
        rtcp_feedback: vec![],
    }
}

async fn peer_connection(ice: Vec<RTCIceServer>) -> Result<Arc<RTCPeerConnection>> {
    let mut m = MediaEngine::default();
    m.register_default_codecs()?;
    let registry = register_default_interceptors(Registry::new(), &mut m)?;
    // **Do not let the liveness detector end a working call.** The defaults are
    // 5s to `disconnected` and 25s to `failed` on unanswered consent checks
    // (webrtc-ice `agent_config.rs`). MEASURED 2026-09-18, twice and to the
    // tenth of a second: the vendor leg went `ICE disconnected` at 35.4s --
    // consent stopping at ~30.4s plus the 5s timeout -- while audio had been
    // flowing in both directions until the model simply stopped talking.
    //
    // Whether consent genuinely fails or the far end just declines to answer
    // it, being wrong in this direction ends a call that works. Being wrong the
    // other way keeps a dead call open a little longer, which a person notices
    // and hangs up on.
    let mut se = webrtc::api::setting_engine::SettingEngine::default();
    se.set_ice_timeouts(
        Some(Duration::from_secs(60)),
        Some(Duration::from_secs(120)),
        Some(Duration::from_secs(2)),
    );
    let api = APIBuilder::new()
        .with_media_engine(m)
        .with_interceptor_registry(registry)
        .with_setting_engine(se)
        .build();
    let cfg = RTCConfiguration {
        ice_servers: ice,
        ..Default::default()
    };
    Ok(Arc::new(api.new_peer_connection(cfg).await?))
}

/// The two channels that make us a peer rather than a lookalike.
///
/// `negotiated: Some(id)` is the whole point — Delta Chat opens these with
/// `negotiated: true` and fixed ids and never announces them in band, so a peer
/// that waits to be told about them waits for ever. Ids read from the shipped
/// desktop bundle, 2026-09-18; see ADR 0007 §1.
async fn delta_chat_channels(pc: &Arc<RTCPeerConnection>) -> Result<Arc<RTCDataChannel>> {
    let ice_trickling = pc
        .create_data_channel(
            "iceTrickling",
            Some(RTCDataChannelInit {
                negotiated: Some(1),
                ..Default::default()
            }),
        )
        .await?;
    ice_trickling.on_message(Box::new(|msg| {
        // The caller's late candidates. Adding them is what the relay design
        // could never do, and what Android reacts to when it is missing.
        let text = String::from_utf8_lossy(&msg.data).to_string();
        Box::pin(async move {
            println!(
                "  peer: remote ICE candidate over iceTrickling: {}",
                &text[..text.len().min(90)]
            );
        })
    }));

    let muted = pc
        .create_data_channel(
            "mutedState",
            Some(RTCDataChannelInit {
                negotiated: Some(3),
                ..Default::default()
            }),
        )
        .await?;
    let m2 = Arc::clone(&muted);
    muted.on_open(Box::new(move || {
        let m2 = Arc::clone(&m2);
        Box::pin(async move {
            // Say what we are, once. Delta Chat sends this and logs a complaint
            // rather than failing when it is malformed, so the shape matters
            // more than the timing.
            let _ = m2
                .send_text(r#"{"audioEnabled":true,"videoEnabled":false}"#.to_string())
                .await;
            println!("  peer: mutedState open, sent our state");
        })
    }));
    muted.on_message(Box::new(|msg| {
        let text = String::from_utf8_lossy(&msg.data).to_string();
        Box::pin(async move {
            println!("  peer: remote mutedState: {text}");
        })
    }));
    Ok(ice_trickling)
}

/// Drain RTCP from a sender, for its side effects.
///
/// **Not optional, and its absence is silent.** `add_track` returns a sender
/// whose `read()` is what pumps received RTCP through the interceptor chain —
/// receiver reports, NACK, and the keepalive traffic that keeps a path alive.
/// Drop the sender and nothing errors; the connection simply dies about thirty
/// seconds later when ICE consent expires.
///
/// MEASURED 2026-09-18, twice: the vendor leg went `ICE disconnected` at 30s
/// and 35.4s, with the caller's leg still sending, on two calls where both
/// senders were dropped on the floor.
fn drain_rtcp(sender: Arc<webrtc::rtp_transceiver::rtp_sender::RTCRtpSender>, label: &'static str) {
    tokio::spawn(async move {
        let mut buf = vec![0u8; 1500];
        while sender.read(&mut buf).await.is_ok() {}
        println!("  {label}: rtcp drain ended");
    });
}

/// Everything: the caller's peer connection, the vendor's WebSocket, and the
/// two codec paths between them.
///
/// Returns the answer to hand to `accept_incoming_call`, plus the connection so
/// the caller can keep it alive — dropping it ends the call.
pub async fn bridge_ws(
    offer_sdp: &str,
    ice: Vec<RTCIceServer>,
    key: &str,
    session_json: &str,
) -> Result<(String, Arc<RTCPeerConnection>)> {
    // One clock for the whole call, so the pacer and the gate below agree on
    // when audio was last played.
    let t0 = Instant::now();

    // ---- leg B: a WebSocket, because every WebRTC call to the vendor is ended
    // by the vendor at ~30s (ADR 0007 §1, revised on measurement).
    let (vendor, mut from_vendor) = crate::vendor_ws::connect(key, session_json)?;
    let vendor = Arc::new(vendor);
    vendor.speak_now();

    // ---- leg A: the caller, unchanged and working.
    let phone = peer_connection(ice).await?;
    let to_phone = Arc::new(TrackLocalStaticSample::new(
        opus(),
        "audio".to_owned(),
        "vilago-agent".to_owned(),
    ));
    let sender = phone
        .add_track(Arc::clone(&to_phone) as Arc<dyn TrackLocal + Send + Sync>)
        .await?;
    drain_rtcp(sender, "phone-rtcp");
    delta_chat_channels(&phone).await?;

    // ---- vendor -> caller: resample, encode, and send ON THE WALL CLOCK.
    //
    // **Paced, not as fast as it arrives.** The vendor sends a response's audio
    // in a burst, well faster than real time. Writing each frame as it is
    // encoded puts RTP timestamps 20 ms apart on packets that all leave at
    // once, and the caller's jitter buffer has nothing sensible to do with
    // that: MEASURED 2026-09-18, it sounds like skipping. So encoded frames go
    // into a queue and one leaves every 20 ms.
    /// What the pacer is told to do.
    ///
    /// `Flush` exists because the vendor abandons a response the moment the
    /// caller speaks over it, and a queue that keeps playing the abandoned one
    /// is the caller hearing a reply that has already been superseded.
    enum Play {
        Frame(Vec<u8>),
        Flush,
    }
    let (frames_tx, mut frames_rx) = tokio::sync::mpsc::unbounded_channel::<Play>();
    {
        let to_phone = Arc::clone(&to_phone);
        tokio::spawn(async move {
            // A little depth before starting, so a late frame does not become a
            // gap. 100 ms is enough to absorb ordinary jitter and short enough
            // that nobody hears the delay.
            const PREBUFFER: usize = 5;
            let mut queue: std::collections::VecDeque<Vec<u8>> = Default::default();
            let mut playing = false;
            // **A fixed schedule, not an interval.** `tokio::time::interval`
            // with `MissedTickBehavior::Delay` re-arms 20ms after the previous
            // tick COMPLETED, so every `write_sample` that takes a moment
            // pushes the next one later and the output drifts below 50
            // frames/second. The caller's jitter buffer then starves
            // periodically, which is heard as skipping -- and the queue is
            // never empty, so no counter here notices. Sending at
            // `start + n * 20ms` cannot drift.
            let start = Instant::now();
            let mut n_tick: u32 = 0;
            let mut sent: u64 = 0;
            let mut starved: u64 = 0;
            let mut dropped: u64 = 0;
            let mut starved_run: u32 = 0;
            let mut quiet_since = Instant::now();
            loop {
                tokio::select! {
                    got = frames_rx.recv() => match got {
                        Some(Play::Frame(f)) => {
                            queue.push_back(f);
                            // **A safety valve, not a policy.** A response
                            // arrives far faster than real time, so the queue
                            // legitimately holds a whole reply -- that is how
                            // every voice client works, and the caller simply
                            // hears it played out. Capping tightly was worse:
                            // at 3 seconds it dropped audio from the MIDDLE of
                            // a reply, which is itself the skipping it was
                            // meant to cure. This only stops unbounded growth.
                            const CAP: usize = 3000; // 60 seconds
                            while queue.len() > CAP {
                                queue.pop_front();
                                dropped += 1;
                            }
                            starved_run = 0;
                            if queue.len() >= PREBUFFER {
                                playing = true;
                            }
                        }
                        Some(Play::Flush) => {
                            if !queue.is_empty() {
                                println!("  encode: flushed {} frames on barge-in", queue.len());
                            }
                            queue.clear();
                            playing = false;
                        }
                        None => return,
                    },
                    _ = tokio::time::sleep_until(
                        tokio::time::Instant::from_std(start + Duration::from_millis(20 * n_tick as u64)),
                    ) => {
                        n_tick += 1;
                        if !playing {
                            continue;
                        }
                        match queue.pop_front() {
                            Some(frame) => {
                                let sample = webrtc::media::Sample {
                                    data: frame.into(),
                                    duration: Duration::from_millis(20),
                                    ..Default::default()
                                };
                                if to_phone.write_sample(&sample).await.is_err() {
                                    println!("  encode: the caller's track closed");
                                    return;
                                }
                                sent += 1;
                                if sent.is_multiple_of(250) {
                                    println!(
                                        "  encode: {sent} sent ({}s), {starved} gaps, {dropped} dropped, {} queued",
                                        sent / 50,
                                        queue.len()
                                    );
                                }
                            }
                            // Nothing this tick. **Not a reason to stop.**
                            // A brief underrun mid-reply is ordinary — the
                            // vendor's audio arrives in chunks — and treating
                            // it as the end of playback demanded a fresh
                            // prebuffer each time, which the caller hears as
                            // fading out. MEASURED 2026-09-18: three of those
                            // in one call, reported as "you faded out".
                            //
                            // So skip the tick and keep playing. Only a long
                            // silence means the model has actually finished,
                            // and then re-arming the prebuffer is right so the
                            // next utterance starts smoothly.
                            None => {
                                starved += 1;
                                if starved_run == 0 {
                                    quiet_since = Instant::now();
                                }
                                starved_run += 1;
                                if quiet_since.elapsed() > Duration::from_millis(400) {
                                    playing = false;
                                    starved_run = 0;
                                }
                            }
                        }
                    }
                }
            }
        });
    }
    {
        let t_audio = Instant::now();
        tokio::spawn(async move {
            let mut agent = match crate::downstream::Agent::new() {
                Ok(a) => a,
                Err(e) => {
                    println!("  encode: no encoder ({e:#})");
                    return;
                }
            };
            // Exactly what the vendor sent, before we touch it. If this plays
            // cleanly the arrival is fine and the fault is ours; if it skips,
            // the fault is upstream of every queue we have.
            let raw = std::path::Path::new("/tmp/callspike-agent-raw24k.wav");
            let mut raw_pcm: Vec<i16> = Vec::new();
            let mut last_write = Instant::now();
            while let Some(msg) = from_vendor.recv().await {
                match msg {
                    crate::vendor_ws::FromVendor::Audio(pcm) => {
                        raw_pcm.extend_from_slice(&pcm);
                        let out = agent.push(&pcm);
                        if last_write.elapsed() > Duration::from_secs(5) {
                            last_write = Instant::now();
                            let _ = crate::upstream::write_wav(
                                raw,
                                &raw_pcm,
                                crate::upstream::VENDOR_HZ,
                            );
                            // What the encoder is fed, at 48 kHz: the last
                            // thing in this path never checked by ear.
                            let _ = crate::upstream::write_wav(
                                std::path::Path::new("/tmp/callspike-agent-48k.wav"),
                                agent.tapped(),
                                crate::upstream::OPUS_HZ,
                            );
                            println!(
                                "  vendor-audio: {:.1}s received, {:.1}s fed to the encoder",
                                raw_pcm.len() as f32 / crate::upstream::VENDOR_HZ as f32,
                                agent.tapped().len() as f32 / crate::upstream::OPUS_HZ as f32,
                            );
                        }
                        for frame in out {
                            if frames_tx.send(Play::Frame(frame)).is_err() {
                                return;
                            }
                        }
                    }
                    crate::vendor_ws::FromVendor::Said(t) => println!("  IT SAID: {t:?}"),
                    crate::vendor_ws::FromVendor::Heard(t) => println!("  YOU SAID: {t:?}"),
                    crate::vendor_ws::FromVendor::Event(e) => {
                        // The caller talking over it, or the vendor discarding
                        // what it had queued: either way what we hold is stale.
                        // **Never on `speech_started`.** MEASURED twice,
                        // 2026-09-18: with it, 82.8s of reply arrived and 10s
                        // reached the caller -- the rest flushed, 291 frames at
                        // a time. On an open phone line that event fires
                        // constantly, almost certainly the handset's speaker
                        // feeding the agent's own voice back into its mic, so
                        // the more it talks the more of its reply we discard.
                        //
                        // Only a response the vendor has actually abandoned is
                        // stale. Barge-in still works, because the vendor
                        // cancels its own response and tells us.
                        if e == "output_audio_buffer.cleared" || e == "response.cancelled" {
                            let _ = frames_tx.send(Play::Flush);
                        }
                        // Timed, so a call says whether the vendor's voice
                        // detector is firing where the caller actually spoke.
                        println!("  [{:>5.1}s] vendor: {e}", t_audio.elapsed().as_secs_f32());
                    }
                    crate::vendor_ws::FromVendor::Closed(r) => {
                        println!("  vendor-ws CLOSED: {r}");
                        return;
                    }
                }
            }
        });
    }

    // ---- caller -> vendor: decode and queue.
    {
        let vendor = Arc::clone(&vendor);
        phone.on_track(Box::new(move |track, _, _| {
            let vendor = Arc::clone(&vendor);
            Box::pin(async move {
                println!("  peer: caller track {} arrived", track.kind());
                tokio::spawn(async move {
                    let mut caller = match crate::upstream::Caller::new() {
                        Ok(c) => c,
                        Err(e) => {
                            println!("  decode: no decoder ({e:#})");
                            return;
                        }
                    };
                    let mut sent = 0usize;
                    let started = Instant::now();
                    while let Ok((pkt, _)) = track.read_rtp().await {
                        caller.push(&pkt.payload, pkt.header.timestamp);
                        // Ship whatever is ready, per packet: audio held back
                        // is audio arriving late, and late is audible.
                        let pcm = caller.drain24();
                        if !pcm.is_empty() {
                            sent += pcm.len();
                            vendor.send_audio(&pcm);
                        }
                        let (ok, bad, gaps, filled) = caller.stats();
                        if ok > 0 && ok.is_multiple_of(500) {
                            // **The number that matters is the last one.**
                            // Audio sent should track wall clock; every second
                            // it falls behind is a second of the caller's
                            // silence that the vendor never hears, and silence
                            // is how the vendor knows a turn ended.
                            let audio = sent as f32 / crate::upstream::VENDOR_HZ as f32;
                            let wall = started.elapsed().as_secs_f32();
                            println!(
                                "  decode: {ok} packets, {bad} bad, {gaps} gaps \
                                 ({filled:.1}s silence restored), {audio:.1}s sent \
                                 vs {wall:.1}s of call (behind by {:.1}s)",
                                wall - audio,
                            );
                        }
                    }
                    println!("  decode: the caller's track ended");
                });
            })
        }));
    }

    let name = "caller".to_string();
    let n2 = name.clone();
    phone.on_peer_connection_state_change(Box::new(move |s| {
        let name = name.clone();
        Box::pin(async move {
            println!(
                "  [{:>5.1}s] peer: {name} connection {s}",
                t0.elapsed().as_secs_f32()
            )
        })
    }));
    phone.on_ice_connection_state_change(Box::new(move |s| {
        let n2 = n2.clone();
        Box::pin(async move {
            println!(
                "  [{:>5.1}s] peer: {n2} ICE {s}",
                t0.elapsed().as_secs_f32()
            )
        })
    }));

    phone
        .set_remote_description(RTCSessionDescription::offer(offer_sdp.to_string())?)
        .await?;
    let answer = phone.create_answer(None).await?;
    let mut gather = phone.gathering_complete_promise().await;
    phone.set_local_description(answer).await?;
    // Non-trickle: our answer travels by mail, so it carries every candidate it
    // is ever going to have. The caller's late ones arrive over iceTrickling.
    let _ = gather.recv().await;
    let a = phone.local_description().await.context("answer")?;
    Ok((a.sdp, phone))
}
