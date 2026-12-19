//! Leg B as WebRTC again, with one thing changed: **we generate the RTP.**
//!
//! [ADR 0007](../../../docs/adr/0007-calls.md) §1 recorded that the vendor ends
//! every WebRTC call at ~30s. That is not what was measured. The same spike's
//! elimination table has a Chromium page holding the same vendor for over two
//! minutes, so the vendor plainly does not end every WebRTC call -- **ours**
//! ended at ~30s and a browser's did not.
//!
//! The published explanation -- that the vendor mishandles STUN transaction IDs
//! and a strict RFC 7675 client declares the path dead -- does not survive
//! reading `webrtc-ice`. `validate_selected_pair` measures staleness from
//! `selected_pair.remote.last_received()`, and `validate_non_stun_traffic`
//! refreshes that on **any** inbound packet, RTP included. So consent checks
//! cannot time a call out while media is still arriving: our ICE disconnect at
//! 30s and 35.4s could only fire after the vendor had already gone silent.
//!
//! What differed between the browser and us was never tested. The old bridge
//! forwarded the caller's packets with [`TrackLocalStaticRTP::write_rtp`],
//! which rewrites exactly two fields:
//!
//! ```text
//! pkt.header.ssrc = b.ssrc;
//! pkt.header.payload_type = b.payload_type;
//! ```
//!
//! Sequence numbers, timestamps, the marker bit and **the RTP header
//! extensions** all crossed untouched. Extension IDs are negotiated per peer
//! connection: the id Delta Chat assigned to, say, audio level on leg A is
//! whatever the vendor assigned to something else on leg B. The browser sent
//! RTP it had built itself, for the session it was actually in.
//!
//! So this writes samples instead of packets. `TrackLocalStaticSample`
//! packetizes with leg B's own sequence numbers, timestamps and extension
//! mapping, and carries nothing across from leg A but the Opus payload -- still
//! no codec, no resampler, no jitter buffer.
//!
//! Each packet's duration comes from the caller's RTP timestamps rather than a
//! fixed 20 ms, so a gap the caller's encoder left out (Opus DTX stops sending
//! during silence) stays a gap instead of being closed up.

use anyhow::{bail, Context as _, Result};
use std::sync::Arc;
use std::time::{Duration, Instant};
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
    // **Not `register_default_interceptors`.** That registers NACK, the RTCP
    // reports, and `configure_twcc_receiver_only` -- which, despite the name,
    // is the half that GENERATES feedback for media we receive. The half it
    // leaves out, `Sender`, is what puts the transport-wide sequence number
    // extension on the RTP we send.
    //
    // We offer `a=rtcp-fb:111 transport-cc` and the vendor's answer carries
    // `a=extmap:1 transport-wide-cc`, so the vendor expects that extension on
    // every packet from us and never gets one: it cannot measure our uplink at
    // all. `configure_twcc` registers both halves and is what a browser does.
    let mut registry = Registry::new();
    registry = webrtc::api::interceptor_registry::configure_nack(registry, &mut m);
    registry = webrtc::api::interceptor_registry::configure_rtcp_reports(registry);
    registry = webrtc::api::interceptor_registry::configure_twcc(registry, &mut m)?;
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
        // **Read it as RTCP, not as bytes.** Draining is required either way --
        // it is what pumps the interceptor chain -- but the far end announces
        // an ended stream in here, and the previous version threw that away
        // unparsed. A `Goodbye` from the vendor would say plainly who ended the
        // call, which four rounds of reasoning have not.
        loop {
            match sender.read_rtcp().await {
                Ok((pkts, _)) => {
                    for p in pkts {
                        let name = format!("{p:?}");
                        let head = name.split_whitespace().next().unwrap_or("?").to_string();
                        if head.contains("Goodbye")
                            || head.contains("PictureLossIndication")
                            || head.contains("FullIntraRequest")
                        {
                            println!("  {label}: RTCP {head}");
                        }
                    }
                }
                Err(e) => {
                    println!("  {label}: rtcp drain ended: {e}");
                    return;
                }
            }
        }
    });
}

/// Read RTP off one leg and write its Opus payload to the other.
///
/// **The payload crosses; the header does not.** Everything the far end needs
/// to place this audio in ITS session -- sequence number, timestamp, extension
/// ids -- is generated by the track we write to. See the module docs for why
/// that is the one difference being tested.
fn forward(
    from: Arc<webrtc::track::track_remote::TrackRemote>,
    to: Arc<TrackLocalStaticSample>,
    label: &'static str,
    last_seq: Option<Arc<std::sync::atomic::AtomicU32>>,
) {
    tokio::spawn(async move {
        let mut n: u64 = 0;
        let mut bytes: u64 = 0;
        let mut last_ts: Option<u32> = None;
        loop {
            match from.read_rtp().await {
                Ok((pkt, _)) => {
                    n += 1;
                    bytes += pkt.payload.len() as u64;
                    if let Some(seq) = &last_seq {
                        seq.store(
                            pkt.header.sequence_number as u32,
                            std::sync::atomic::Ordering::Relaxed,
                        );
                    }
                    // How much audio this packet stands for, from the sender's
                    // own 48 kHz clock. Clamped because a reordered packet
                    // gives a negative step and a DTX gap can be seconds.
                    let step = match last_ts {
                        Some(prev) => pkt.header.timestamp.wrapping_sub(prev),
                        None => 960,
                    };
                    last_ts = Some(pkt.header.timestamp);
                    let dur = Duration::from_micros(step as u64 * 1_000_000 / 48_000)
                        .clamp(Duration::from_millis(10), Duration::from_millis(400));
                    if n == 1 || n.is_multiple_of(250) {
                        println!("  {label}: {n} packets, {bytes} bytes of Opus");
                    }
                    let sample = webrtc::media::Sample {
                        data: pkt.payload.clone(),
                        duration: dur,
                        ..Default::default()
                    };
                    if let Err(e) = to.write_sample(&sample).await {
                        println!("  {label}: write stopped: {e}");
                        return;
                    }
                }
                Err(e) => {
                    println!("  {label}: read stopped after {n} packets: {e}");
                    return;
                }
            }
        }
    });
}

/// Everything, in the order the two handshakes force.
///
/// Returns the answer to hand to `accept_incoming_call`, plus both connections
/// so the caller can keep them alive — dropping either ends the call.
pub async fn bridge(
    offer_sdp: &str,
    ice: Vec<RTCIceServer>,
    post: impl FnOnce(String) -> Result<(u32, Option<String>, String)>,
    session_json: &str,
) -> Result<(
    String,
    Option<String>,
    Arc<RTCPeerConnection>,
    Arc<RTCPeerConnection>,
)> {
    // ---- leg B first: the vendor, because leg A's answer must not wait on it.
    let vendor = peer_connection(vec![]).await?;
    let to_vendor = Arc::new(TrackLocalStaticSample::new(
        opus(),
        "audio".to_owned(),
        "vilago-caller".to_owned(),
    ));
    let vendor_sender = vendor
        .add_track(Arc::clone(&to_vendor) as Arc<dyn TrackLocal + Send + Sync>)
        .await?;
    drain_rtcp(vendor_sender, "vendor-rtcp");
    // The vendor's control channel, created BEFORE the offer so the m-line
    // exists. This replaces the sideband, which the vendor resets the moment a
    // peer connects -- measured every time, all day, on 2026-09-18.
    let events = vendor
        .create_data_channel("oai-events", None)
        .await
        .context("oai-events")?;
    let session = session_json.to_string();
    let ev2 = Arc::clone(&events);
    events.on_open(Box::new(move || {
        let ev2 = Arc::clone(&ev2);
        let session = session.clone();
        Box::pin(async move {
            println!("  peer: oai-events open");
            if !session.is_empty() {
                let _ = ev2.send_text(session).await;
            }
            let _ = ev2
                .send_text(r#"{"type":"response.create"}"#.to_string())
                .await;
            println!("  peer: asked the vendor to speak");
        })
    }));
    events.on_message(Box::new(|msg| {
        let text = String::from_utf8_lossy(&msg.data).to_string();
        Box::pin(async move {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                let kind = v["type"].as_str().unwrap_or("?");
                if kind == "response.output_audio_transcript.done" {
                    println!("  IT SAID: {:?}", v["transcript"].as_str().unwrap_or(""));
                } else if kind == "conversation.item.input_audio_transcription.completed" {
                    // The caller's half. Half a transcript is worse than none:
                    // it reads as a record and is confidently one-sided.
                    println!("  YOU SAID: {:?}", v["transcript"].as_str().unwrap_or(""));
                } else if !kind.ends_with(".delta") {
                    println!("  vendor: {kind}");
                }
            }
        })
    }));

    let v_offer = vendor.create_offer(None).await?;
    let mut gather = vendor.gathering_complete_promise().await;
    vendor.set_local_description(v_offer).await?;
    let _ = gather.recv().await;
    let v_local = vendor.local_description().await.context("vendor offer")?;
    println!(
        "  peer: our offer to the vendor: {} bytes, {} candidates",
        v_local.sdp.len(),
        v_local.sdp.matches("a=candidate:").count()
    );
    let (status, call_id, v_answer) = post(v_local.sdp)?;
    if !(200..300).contains(&status) || !v_answer.starts_with("v=0") {
        bail!(
            "vendor refused our offer (HTTP {status}): {}",
            &v_answer[..v_answer.len().min(200)]
        );
    }
    println!(
        "  peer: vendor call {}",
        call_id.clone().unwrap_or_else(|| "?".into())
    );
    vendor
        .set_remote_description(RTCSessionDescription::answer(v_answer)?)
        .await?;

    // ---- leg A: the phone.
    let phone = peer_connection(ice).await?;
    let to_phone = Arc::new(TrackLocalStaticSample::new(
        opus(),
        "audio".to_owned(),
        "vilago-agent".to_owned(),
    ));
    let phone_sender = phone
        .add_track(Arc::clone(&to_phone) as Arc<dyn TrackLocal + Send + Sync>)
        .await?;
    drain_rtcp(phone_sender, "phone-rtcp");
    delta_chat_channels(&phone).await?;

    // Forward in both directions as tracks arrive.
    let tp = Arc::clone(&to_phone);
    // The newest sequence number seen from the vendor, for the receiver reports
    // below. A report that claims to have received nothing is worse than none.
    let seq = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let seq_rr = Arc::clone(&seq);
    let vendor_rr = Arc::clone(&vendor);
    vendor.on_track(Box::new(move |track, _, _| {
        let tp = Arc::clone(&tp);
        let seq = Arc::clone(&seq);
        let seq_rr = Arc::clone(&seq_rr);
        let pc = Arc::clone(&vendor_rr);
        Box::pin(async move {
            println!("  peer: vendor track {} arrived", track.kind());
            let their_ssrc = track.ssrc();
            forward(track, tp, "vendor->phone", Some(Arc::clone(&seq)));

            // **Tell the vendor we are still listening, every second.**
            //
            // MEASURED 2026-09-19, four calls: the vendor sends an SCTP ABORT
            // with cause `User Initiated Abort` at ~30s, mid-conversation,
            // straight after a `response.created`. Nothing is refused and
            // nothing errors -- it is the far end's application deciding the
            // session is over. Thirty seconds of silence from a receiver is
            // what an RTP sender times out on, and a browser talking to the
            // same endpoint held for minutes.
            //
            // So this sends what a browser sends: a compound RTCP packet, a
            // receiver report followed by an SDES carrying our CNAME, on the
            // wall clock rather than as a side effect of anything else.
            tokio::spawn(async move {
                use webrtc::rtcp::receiver_report::ReceiverReport;
                use webrtc::rtcp::reception_report::ReceptionReport;
                use webrtc::rtcp::source_description::{
                    SdesType, SourceDescription, SourceDescriptionChunk, SourceDescriptionItem,
                };
                let our_ssrc = 0xdeadbeefu32;
                let mut sent: u64 = 0;
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let rr = ReceiverReport {
                        ssrc: our_ssrc,
                        reports: vec![ReceptionReport {
                            ssrc: their_ssrc,
                            last_sequence_number: seq_rr.load(std::sync::atomic::Ordering::Relaxed),
                            ..Default::default()
                        }],
                        ..Default::default()
                    };
                    let sdes = SourceDescription {
                        chunks: vec![SourceDescriptionChunk {
                            source: our_ssrc,
                            items: vec![SourceDescriptionItem {
                                sdes_type: SdesType::SdesCname,
                                text: "vilago-caller".to_string().into(),
                            }],
                        }],
                    };
                    match pc.write_rtcp(&[Box::new(rr), Box::new(sdes)]).await {
                        Ok(_) => {
                            sent += 1;
                            if sent == 1 || sent.is_multiple_of(15) {
                                println!("  vendor-rr: {sent} receiver reports sent");
                            }
                        }
                        Err(e) => {
                            println!("  vendor-rr: stopped after {sent}: {e}");
                            return;
                        }
                    }
                }
            });
        })
    }));
    // **A switch, for one experiment.** The browser control sent the vendor no
    // audio at all and the call lived 48s; our peer forwards the caller's audio
    // and the vendor ends the call at ~30s. So the question is whether what we
    // forward is the trigger. CALLSPIKE_MUTE_UPSTREAM=1 reads the caller's
    // track and throws it away: the caller cannot be heard, and if the call
    // then survives past 30s the forwarded RTP is implicated.
    let mute_upstream = std::env::var("CALLSPIKE_MUTE_UPSTREAM").is_ok();
    let tv = Arc::clone(&to_vendor);
    phone.on_track(Box::new(move |track, _, _| {
        let tv = Arc::clone(&tv);
        Box::pin(async move {
            println!("  peer: phone track {} arrived", track.kind());
            if mute_upstream {
                println!("  peer: NOT forwarding the caller upstream (experiment)");
                tokio::spawn(async move { while track.read_rtp().await.is_ok() {} });
            } else {
                forward(track, tv, "phone->vendor", None);
            }
        })
    }));
    // Timestamped, and ICE state as well as connection state. The vendor leg
    // dropped at roughly 30 seconds on the first working call, which is the ICE
    // consent-freshness window (RFC 7675) -- so the question is whether ICE
    // goes `disconnected` first, which would say consent checks stopped being
    // answered, or whether the connection state moves on its own.
    let t0 = Instant::now();
    for (pc, name) in [(&phone, "phone"), (&vendor, "vendor")] {
        let name = name.to_string();
        let n2 = name.clone();
        pc.on_peer_connection_state_change(Box::new(move |s| {
            let name = name.clone();
            Box::pin(async move {
                println!(
                    "  [{:>5.1}s] peer: {name} connection {s}",
                    t0.elapsed().as_secs_f32()
                )
            })
        }));
        pc.on_ice_connection_state_change(Box::new(move |s| {
            let n2 = n2.clone();
            Box::pin(async move {
                println!(
                    "  [{:>5.1}s] peer: {n2} ICE {s}",
                    t0.elapsed().as_secs_f32()
                )
            })
        }));
    }

    // A heartbeat, because the packet counters go quiet precisely when the
    // question is whether anything is still flowing.
    {
        let phone = Arc::clone(&phone);
        let vendor = Arc::clone(&vendor);
        let events = Arc::clone(&events);
        tokio::spawn(async move {
            let t = Instant::now();
            loop {
                tokio::time::sleep(Duration::from_secs(10)).await;
                // **Bytes RECEIVED on the vendor leg is the number that
                // matters.** Everything from that side -- media, transcription
                // and the data channel -- went quiet together at ~30s while we
                // kept sending, which is what a one-way path looks like. If
                // received stops climbing while sent does not, the path is
                // dead; if both climb and the vendor is still silent, it is the
                // vendor.
                // **Not filtered on `nominated`.** That filter matched
                // nothing and printed `rx 0 tx 0` all through the calls this
                // heartbeat existed to explain. The busiest pair is the one
                // carrying the call.
                let (mut rx, mut tx) = (0u64, 0u64);
                for (_, s) in vendor.get_stats().await.reports {
                    if let webrtc::stats::StatsReportType::CandidatePair(p) = s {
                        if p.bytes_received + p.bytes_sent > rx + tx {
                            rx = p.bytes_received;
                            tx = p.bytes_sent;
                        }
                    }
                }
                println!(
                    "  [{:>5.1}s] still: phone {} / vendor {} | vendor leg rx {rx} tx {tx} | oai-events {:?}",
                    t.elapsed().as_secs_f32(),
                    phone.connection_state(),
                    vendor.connection_state(),
                    events.ready_state()
                );
            }
        });
    }

    phone
        .set_remote_description(RTCSessionDescription::offer(offer_sdp.to_string())?)
        .await?;
    let answer = phone.create_answer(None).await?;
    let mut gather = phone.gathering_complete_promise().await;
    phone.set_local_description(answer).await?;
    // Non-trickle: our answer travels by mail, so it carries every candidate it
    // is ever going to have. The caller's late ones arrive over iceTrickling.
    let _ = gather.recv().await;
    let a = phone.local_description().await.context("phone answer")?;
    Ok((a.sdp, call_id, phone, vendor))
}

/// The vendor leg alone, fed a tone we generate — no caller, no Delta Chat.
///
/// **The last bisect between our stack and what we forward.** The browser page
/// holds this endpoint for over a minute sending a 440 Hz tone it made itself,
/// with an offer MEASURED smaller and simpler than ours (1,443 bytes, no video,
/// one extmap). Every call of ours that died was forwarding Delta Chat's Opus
/// payloads through `write_sample`. This sends the same shape of audio the page
/// does, from the same code path that dies, and needs no phone: if it survives
/// past 30s the fault is in what we forward, and if it aborts the fault is in
/// `webrtc-rs` itself.
pub async fn solo(
    post: impl FnOnce(String) -> Result<(u32, Option<String>, String)>,
    secs: u64,
) -> Result<()> {
    let vendor = peer_connection(vec![]).await?;
    let to_vendor = Arc::new(TrackLocalStaticSample::new(
        opus(),
        "audio".to_owned(),
        "vilago-caller".to_owned(),
    ));
    let sender = vendor
        .add_track(Arc::clone(&to_vendor) as Arc<dyn TrackLocal + Send + Sync>)
        .await?;
    drain_rtcp(sender, "vendor-rtcp");

    let events = vendor
        .create_data_channel("oai-events", None)
        .await
        .context("oai-events")?;
    let ev2 = Arc::clone(&events);
    events.on_open(Box::new(move || {
        let ev2 = Arc::clone(&ev2);
        Box::pin(async move {
            println!("  solo: oai-events open");
            // **Does the vendor accept a seeded ASSISTANT turn?** ADR 0007 §5
            // says user-role items before the first response are documented
            // and assistant-role ones are not, and that if they are refused,
            // prior context folds into the instructions instead. That is a
            // rendering decision that needs an answer, and this is the cheapest
            // place to get one: no phone, no caller, one run.
            if std::env::var("CALLSPIKE_SEED").is_ok() {
                for (role, text) in [
                    ("user", "Earlier you agreed to look at the invoice."),
                    (
                        "assistant",
                        "Yes -- I said I would check it this afternoon.",
                    ),
                ] {
                    let item = serde_json::json!({
                        "type": "conversation.item.create",
                        "item": {
                            "type": "message",
                            "role": role,
                            "content": [{
                                "type": if role == "user" { "input_text" } else { "output_text" },
                                "text": text,
                            }],
                        },
                    });
                    let _ = ev2.send_text(item.to_string()).await;
                    println!("  seed: sent a {role} item");
                }
            }
            let _ = ev2
                .send_text(r#"{"type":"response.create"}"#.to_string())
                .await;
        })
    }));
    events.on_message(Box::new(|msg| {
        let text = String::from_utf8_lossy(&msg.data).to_string();
        Box::pin(async move {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                let kind = v["type"].as_str().unwrap_or("?");
                if kind == "error" {
                    println!("  vendor ERROR: {text}");
                } else if kind == "response.output_audio_transcript.done" {
                    println!("  IT SAID: {:?}", v["transcript"].as_str().unwrap_or(""));
                } else if !kind.ends_with(".delta") {
                    println!("  vendor: {kind}");
                }
            }
        })
    }));
    events.on_close(Box::new(|| {
        Box::pin(async move { println!("  solo: oai-events CLOSED") })
    }));

    let offer = vendor.create_offer(None).await?;
    let mut gather = vendor.gathering_complete_promise().await;
    vendor.set_local_description(offer).await?;
    let _ = gather.recv().await;
    let local = vendor.local_description().await.context("offer")?;
    println!("  solo: our offer is {} bytes", local.sdp.len());
    let (status, _id, answer) = post(local.sdp)?;
    if !(200..300).contains(&status) || !answer.starts_with("v=0") {
        bail!("vendor refused (HTTP {status})");
    }
    vendor
        .set_remote_description(RTCSessionDescription::answer(answer)?)
        .await?;

    // A 440 Hz tone, encoded and paced exactly as forwarded audio is.
    {
        let track = Arc::clone(&to_vendor);
        tokio::spawn(async move {
            let mut enc = match ropus::Encoder::builder(
                48_000,
                ropus::Channels::Mono,
                ropus::Application::Voip,
            )
            .build()
            {
                Ok(e) => e,
                Err(e) => {
                    println!("  solo: no encoder ({e:?})");
                    return;
                }
            };
            let start = Instant::now();
            let mut n_tick: u32 = 0;
            let mut phase = 0f32;
            let mut sent: u64 = 0;
            loop {
                tokio::time::sleep_until(tokio::time::Instant::from_std(
                    start + Duration::from_millis(20 * n_tick as u64),
                ))
                .await;
                n_tick += 1;
                let mut pcm = [0i16; 960];
                for s in pcm.iter_mut() {
                    *s = (phase.sin() * 3000.0) as i16;
                    phase += std::f32::consts::TAU * 440.0 / 48_000.0;
                }
                let mut out = vec![0u8; 1275];
                let Ok(n) = enc.encode(&pcm, &mut out) else {
                    continue;
                };
                out.truncate(n);
                let sample = webrtc::media::Sample {
                    data: out.into(),
                    duration: Duration::from_millis(20),
                    ..Default::default()
                };
                if track.write_sample(&sample).await.is_err() {
                    println!("  solo: track closed after {sent}");
                    return;
                }
                sent += 1;
            }
        });
    }

    // **Keep the association from going idle.** MEASURED 2026-09-19 with
    // `RUST_LOG=webrtc_sctp=trace`: after the first reply, not one SCTP chunk
    // crosses in either direction for 25 seconds, and then the vendor aborts.
    // `webrtc-sctp` only ANSWERS heartbeats -- `handle_heartbeat` builds a
    // `ChunkHeartbeatAck` and nothing in the crate ever constructs a
    // `ChunkHeartbeat` to send, so it never probes an idle path the way RFC
    // 4960 says to and the way usrsctp, which is what Chrome runs, does.
    //
    // CALLSPIKE_KEEPALIVE=off turns this off, because the comparison is the
    // point of the mode.
    if std::env::var("CALLSPIKE_KEEPALIVE").as_deref() != Ok("off") {
        let ev = Arc::clone(&events);
        tokio::spawn(async move {
            let mut n = 0u32;
            loop {
                tokio::time::sleep(Duration::from_secs(10)).await;
                n += 1;
                if ev
                    .send_text(
                        r#"{"type":"session.update","session":{"type":"realtime"}}"#.to_string(),
                    )
                    .await
                    .is_err()
                {
                    println!("  keepalive: channel gone after {n}");
                    return;
                }
                println!("  keepalive: {n} sent");
            }
        });
    }

    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        tokio::time::sleep(Duration::from_secs(5)).await;
        println!(
            "  [{:>5.1}s] solo: {} | oai-events {:?}",
            t.elapsed().as_secs_f32(),
            vendor.connection_state(),
            events.ready_state()
        );
    }
    Ok(())
}
