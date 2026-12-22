//! End-to-end checks with a phone peer, both bridge legs and an HTTP/WebRTC vendor.
use super::stand_in::{stand_in, DEADLINE};
use super::*;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use webrtc::api::media_engine::{MIME_TYPE_H264, MIME_TYPE_VP8};
use webrtc::data_channel::data_channel_state::RTCDataChannelState;
use webrtc::media::Sample;
use webrtc::rtcp::payload_feedbacks::{
    full_intra_request::{FirEntry, FullIntraRequest},
    picture_loss_indication::PictureLossIndication,
};
use webrtc::rtp_transceiver::rtp_sender::RTCRtpSender;

fn ringing(offer: String) -> vilago_core::Ringing {
    vilago_core::Ringing {
        outgoing: offer.is_empty(),
        offer,
        agent: "j1".into(),
        ice: vec![],
        instructions: "test".into(),
        digest: None,
        seed: vec![],
        opening: None,
        limit: None,
    }
}

fn track(video: Option<&str>) -> Arc<TrackLocalStaticSample> {
    let capability = match video {
        None => opus(),
        Some(name) => RTCRtpCodecCapability {
            mime_type: name.into(),
            clock_rate: 90000,
            sdp_fmtp_line: if name == MIME_TYPE_H264 {
                "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f".into()
            } else {
                String::new()
            },
            ..Default::default()
        },
    };
    Arc::new(TrackLocalStaticSample::new(
        capability,
        if video.is_some() { "camera" } else { "mic" }.into(),
        "caller".into(),
    ))
}
async fn local(pc: &RTCPeerConnection, desc: RTCSessionDescription) -> String {
    let mut g = pc.gathering_complete_promise().await;
    pc.set_local_description(desc).await.unwrap();
    let _ = g.recv().await;
    pc.local_description().await.unwrap().sdp
}
async fn sender(pc: &RTCPeerConnection, t: &Arc<TrackLocalStaticSample>) -> Arc<RTCRtpSender> {
    pc.add_track(Arc::clone(t) as Arc<dyn TrackLocal + Send + Sync>)
        .await
        .unwrap()
}
fn video_line(sdp: &str) -> &str {
    sdp.split("m=")
        .find(|s| s.starts_with("video "))
        .expect("video section")
}
#[tokio::test(flavor = "multi_thread")]
async fn camera_offer_is_recvonly_for_live_and_absent_for_realtime() {
    tokio::time::timeout(DEADLINE, async {
        for (model, video) in [("gpt-realtime-2.1", false), ("gpt-live-1.2", true)] {
            let b = crate::Realtime::new("http://127.0.0.1:9", "k", model).backend;
            let call = dial(
                ringing(String::new()),
                Arc::new(vilago_core::NoTools),
                b,
                None,
            )
            .await
            .unwrap();
            assert_eq!(call.offer.contains("m=video"), video);
            if video {
                let v = video_line(&call.offer);
                assert!(v.contains("a=recvonly") && v.contains("H264/90000"));
                assert!(!v.contains("VP8") && !v.contains("VP9") && !v.contains("AV1"));
            }
        }
    })
    .await
    .unwrap();
}
fn completed(response: Value) -> String {
    json!({"type":"response.event","delegation_id":"private",
           "event":{"type":"response.completed","response":response}})
    .to_string()
}

// Called within the phone peer's deadline.
async fn finish(call: &mut vilago_core::Taken) -> vilago_core::calls::CallUsage {
    if let Some(done) = call.hold.finish() {
        done.await;
    }
    let mut bills = std::iter::from_fn(|| call.said.try_recv().ok()).filter_map(|u| match u {
        vilago_core::Utterance::Usage(bill) => Some(bill),
        _ => None,
    });
    let bill = bills.next().expect("one usage line at hangup");
    assert!(bills.next().is_none());
    bill
}

// A phone keeps sending Opus as the SRTP receivers start up. One UDP
// packet immediately after the handshake can disappear under gate load.
// Keep the enclosing deadline and require actual upstream audio.
async fn microphone<T>(
    mic: &TrackLocalStaticSample,
    received: &mut mpsc::UnboundedReceiver<T>,
) -> T {
    let sample = Sample {
        data: vec![0xab; 80].into(),
        duration: Duration::from_millis(20),
        ..Default::default()
    };
    for _ in 0..100 {
        mic.write_sample(&sample).await.unwrap();
        if let Ok(first) = tokio::time::timeout(sample.duration, received.recv()).await {
            return first.expect("vendor receiver still open");
        }
    }
    panic!("no caller audio at the vendor after 100 samples");
}

async fn audio_only(live: bool, phone_codec: &str) {
    audio_only_after(live, phone_codec, None).await;
}

async fn audio_only_after(live: bool, phone_codec: &str, refusal: Option<u16>) {
    // Even a warm icon and a phone that decodes VP8 must stay audio-only.
    let icon = glow::pulse(true);
    let caller = peer_connection(vec![]).await.unwrap();
    let mic = track(None);
    drain_rtcp(sender(&caller, &mic).await, "test");
    let camera = sender(&caller, &track(Some(phone_codec))).await;
    let t = caller
        .get_transceivers()
        .await
        .into_iter()
        .find(|t| t.kind() == RTPCodecType::Video)
        .unwrap();
    t.set_codec_preferences(
        camera
            .get_parameters()
            .await
            .rtp_parameters
            .codecs
            .into_iter()
            .filter(|c| {
                c.capability.mime_type == phone_codec || c.capability.mime_type == MIME_TYPE_VP8
            })
            .collect(),
    )
    .await
    .unwrap();
    delta_chat_channels(&caller, None, None).await.unwrap();
    let offer = local(&caller, caller.create_offer(None).await.unwrap()).await;
    assert_eq!(
        video_line(&offer).contains("H264/"),
        phone_codec == MIME_TYPE_H264
    );
    let (url, vendor, _, channel) = if refusal.is_some() {
        super::stand_in::stand_in_on(
            peer_connection(vec![]).await.unwrap(),
            false,
            refusal.map(|code| (code, "marin")),
            |_| {},
        )
        .await
    } else if live && phone_codec == MIME_TYPE_H264 {
        // A Live peer that accepts the audio but rejects our video.
        let pc = peer_with_engine(vec![], video::engine(&[]).unwrap())
            .await
            .unwrap();
        super::stand_in::stand_in_on(pc, true, None, |_| {}).await
    } else {
        stand_in(live, |_| {}).await
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    vendor.on_track(Box::new(move |track, _, _| {
        let tx = tx.clone();
        Box::pin(async move {
            let _ = tx.send(track.kind());
        })
    }));
    let b = crate::Realtime::new(
        url,
        "k",
        if live {
            "gpt-live-1.2"
        } else {
            "gpt-realtime-2.1"
        },
    )
    .backend;
    let result = bridge(
        ringing(offer),
        Arc::new(vilago_core::NoTools),
        &*b,
        Some(icon),
    )
    .await;
    if let Some(code) = refusal.filter(|c| !matches!(c, 403 | 404)) {
        let error = result.err().expect("no retry").to_string();
        assert_eq!(error, format!("Live refused the offer (HTTP {code})"));
        let _ = caller.close().await;
        let _ = vendor.close().await;
        return;
    }
    let mut call = result.unwrap();
    assert_eq!(call.voice_fallback, refusal.is_some());
    let live = live && !call.voice_fallback;
    assert_eq!(
        vendor
            .remote_description()
            .await
            .unwrap()
            .sdp
            .contains("m=video"),
        live && phone_codec == MIME_TYPE_H264
    );
    assert!(call.answer.contains("opus/48000") && !call.answer.contains("m=audio 0 "));
    let video = video_line(&call.answer);
    assert!(!video.contains("vilago-agent glow"));
    if live || call.voice_fallback {
        assert!(video.starts_with("video 0 "));
        // webrtc-rs tries to bind a sender even on a rejected line. Honor
        // the rejection on our fake phone, as on the Live leg.
        camera.replace_track(None).await.unwrap();
    } else {
        // Realtime must keep the phone's original negotiation even though
        // no video is sent on to the vendor.
        assert!(!video.starts_with("video 0 ") && video.contains("H264/90000"));
        assert!(call.answer.contains("PCMU/8000") && call.answer.contains("PCMA/8000"));
    }
    caller
        .set_remote_description(RTCSessionDescription::answer(call.answer.clone()).unwrap())
        .await
        .unwrap();
    let dc = channel.await.unwrap();
    while caller.connection_state()
        != webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState::Connected
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(microphone(&mic, &mut rx).await, RTPCodecType::Audio);
    while dc.ready_state() != RTCDataChannelState::Open {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    if live {
        dc.send_text(r#"{"type":"session.started"}"#).await.unwrap();
        dc.send_text(r#"{"type":"session.usage.updated","usage":{"seconds":4.25}}"#)
            .await
            .unwrap();
        if phone_codec == MIME_TYPE_H264 {
            // Neither a missing id nor a malformed count can silently price a call.
            for response in [
                json!({"usage":{"input_tokens":4,"output_tokens":6}}),
                json!({"id":"bad","usage":{"input_tokens":-4,"output_tokens":6}}),
            ] {
                dc.send_text(completed(response)).await.unwrap();
            }
            dc.send_text(r#"{"type":"session.closed","usage":{"seconds":5}}"#)
                .await
                .unwrap();
        }
    } else {
        dc.send_text(
            r#"{"type":"response.done","response":{"usage":{"input_tokens":9,"output_tokens":3}}}"#,
        )
        .await
        .unwrap();
        // On the ordered data channel this follows the usage event.
        dc.send_text(r#"{"type":"conversation.item.input_audio_transcription.completed","transcript":"private"}"#).await.unwrap();
        assert!(matches!(
            call.said.recv().await,
            Some(vilago_core::Utterance::Caller(_))
        ));
    }
    let bill = finish(&mut call).await;
    assert_eq!(bill.video_seconds, 0.0);
    if !live {
        assert_eq!(bill.model, Some(vilago_core::calls::CallModel::Realtime));
        assert_eq!(
            (bill.input_tokens, bill.output_tokens, bill.responses),
            (9, 3, 1)
        );
        assert!(bill.backend_model.is_none());
    } else if phone_codec == MIME_TYPE_H264 {
        assert!(bill.incomplete && !bill.unconfirmed);
        assert_eq!(bill.responses, 0);
    } else {
        assert!(bill.unconfirmed);
        assert_eq!(bill.voice_seconds, Some(4.25));
    }
    drop(call);
    let _ = vendor.close().await;
    let _ = caller.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn live_and_realtime_post_their_own_voices() {
    let shared = [
        "marin", "cedar", "alloy", "ash", "ballad", "coral", "echo", "sage", "shimmer", "verse",
    ];
    let first_ten = shared
        .into_iter()
        .enumerate()
        .map(|(i, v)| (format!("j{}", i + 1), v, v));
    for (agent, voice, fallback_voice) in first_ten.chain([
        ("j11".into(), "pearl", "marin"),
        ("j12".into(), "quartz", "cedar"),
        ("scout".into(), "marin", "marin"),
    ]) {
        tokio::time::timeout(DEADLINE, async {
            let (url, vendor, _, _) = super::stand_in::stand_in_on(
                peer_connection(vec![]).await.unwrap(),
                false,
                Some((403, fallback_voice)),
                move |session| {
                    // WebRTC negotiates the format. Only the voice belongs here.
                    assert_eq!(session["audio"], json!({"output":{"voice":voice}}));
                },
            )
            .await;
            let backend = crate::Realtime::new(url, "k", "gpt-live-1.2").backend;
            let mut call = ringing(String::new());
            call.agent = agent;
            let (said, _lines) = mpsc::unbounded_channel();
            let (_leg, _, fallback) = vendor_leg(
                &call,
                Arc::new(vilago_core::NoTools),
                &*backend,
                &Tracks::new(),
                &Playout::new(),
                &Arc::new(said),
                &Hearing::new(),
            )
            .await
            .unwrap();
            assert!(fallback);
            let _ = vendor.close().await;
        })
        .await
        .expect("both offers");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn live_offer_retries_in_voice_only_for_403_and_404() {
    for status in [401, 429, 500, 403, 404] {
        tokio::time::timeout(
            DEADLINE,
            audio_only_after(true, MIME_TYPE_H264, Some(status)),
        )
        .await
        .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn realtime_accepts_video_and_keeps_the_default_audio_codecs() {
    tokio::time::timeout(DEADLINE, audio_only(false, MIME_TYPE_H264))
        .await
        .unwrap();
}
#[tokio::test(flavor = "multi_thread")]
async fn camera_declined_without_a_common_codec() {
    tokio::time::timeout(DEADLINE, audio_only(true, MIME_TYPE_VP8))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn camera_declined_by_vendor_keeps_the_audio() {
    tokio::time::timeout(DEADLINE, audio_only(true, MIME_TYPE_H264))
        .await
        .unwrap();
}

// With two webrtc-rs peers on loopback, the bridge's first status can create
// SCTP stream 3 on the fake phone before the phone opens its negotiated
// channel. That open then fails with "there already exists a stream" and
// mutedState stays Connecting. Hold the first send until both sides are open.
// Scope the signal to this call, even when the two tests run together.
tokio::task_local! {
    static PHONE_READY: Arc<tokio::sync::Notify>;
}

// Capture in the call's task. The on_open callback runs in a different task.
pub(super) fn wait_for_phone() -> impl std::future::Future<Output = ()> {
    let ready = PHONE_READY.try_with(Arc::clone).ok();
    async move {
        if let Some(ready) = ready {
            tokio::time::timeout(DEADLINE, ready.notified())
                .await
                .expect("fake phone ready");
        }
    }
}

async fn camera_channel(
    caller: &RTCPeerConnection,
) -> (Arc<RTCDataChannel>, tokio::sync::oneshot::Receiver<Value>) {
    let muted = caller
        .create_data_channel(
            "mutedState",
            Some(RTCDataChannelInit {
                negotiated: Some(3),
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut first = Some(tx);
    muted.on_message(Box::new(move |msg| {
        if let Some(tx) = first.take() {
            let _ = tx.send(serde_json::from_slice(&msg.data).unwrap_or(Value::Null));
        }
        Box::pin(async {})
    }));
    (muted, rx)
}

async fn wait_for_channels(
    vendor: &RTCDataChannel,
    muted: &RTCDataChannel,
    mut initial: tokio::sync::oneshot::Receiver<Value>,
) {
    while vendor.ready_state() != RTCDataChannelState::Open
        || muted.ready_state() != RTCDataChannelState::Open
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        matches!(
            initial.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ),
        "bridge sent state before phone signalled readiness"
    );
    PHONE_READY.with(|ready| ready.notify_one());
    assert_eq!(
        initial.await.unwrap(),
        json!({"audioEnabled":true,"videoEnabled":false})
    );
}

async fn camera_event(got: &mut mpsc::UnboundedReceiver<String>, expected: &str) -> String {
    loop {
        let event: Value = serde_json::from_str(&got.recv().await.unwrap()).unwrap();
        // The delayed greeting can arrive while we wait for camera state.
        if event["type"] == "session.thinking.append"
            && event["content"]
                .as_str()
                .is_some_and(|text| text.contains("Reply aloud now"))
        {
            continue;
        }
        assert_eq!(event["type"], "session.thinking.append");
        assert_eq!(event.get("delegation_id"), Some(&Value::Null));
        let content = event["content"].as_str().unwrap();
        assert!(content.contains(expected) && content.len() <= 500);
        return event["event_id"].as_str().unwrap().to_owned();
    }
}

async fn keyframe(s: &RTCRtpSender, ssrc: u32, fir: bool) {
    loop {
        for packet in s.read_rtcp().await.unwrap().0 {
            if fir {
                if let Some(p) = packet.as_any().downcast_ref::<FullIntraRequest>() {
                    assert_eq!(p.fir[0].ssrc, ssrc);
                    return;
                }
            } else if let Some(p) = packet.as_any().downcast_ref::<PictureLossIndication>() {
                assert_eq!(p.media_ssrc, ssrc);
                return;
            }
        }
    }
}

async fn frame(cam: &TrackLocalStaticSample, byte: u8) {
    let mut data = vec![byte; 3200];
    data[0] = 0x65;
    cam.write_sample(&Sample {
        data: data.into(),
        duration: Duration::from_millis(33),
        ..Default::default()
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn camera_only_forwards_when_enabled_and_routes_both_keyframe_requests() {
    let test = async {
        let caller = peer_connection(vec![]).await.unwrap();
        let mic = track(None);
        let cam = track(Some(MIME_TYPE_H264));
        drain_rtcp(sender(&caller, &mic).await, "test");
        let camera = sender(&caller, &cam).await;
        let phone_ssrc = camera.get_parameters().await.encodings[0].ssrc;
        let t = caller
            .get_transceivers()
            .await
            .into_iter()
            .find(|t| t.kind() == RTPCodecType::Video)
            .unwrap();
        t.set_codec_preferences(
            camera
                .get_parameters()
                .await
                .rtp_parameters
                .codecs
                .into_iter()
                .filter(|c| {
                    c.capability.sdp_fmtp_line.contains("42e01f")
                        && c.capability.sdp_fmtp_line.contains("packetization-mode=1")
                })
                .collect(),
        )
        .await
        .unwrap();
        let (muted, initial) = camera_channel(&caller).await;
        let offer = local(&caller, caller.create_offer(None).await.unwrap()).await;
        let (url, vendor, mut got, channel) = stand_in(true, |s| {
            assert_eq!(s["delegation"]["responses"]["model"], "gpt-6-luna")
        })
        .await;
        let (tx, mut packets) = mpsc::unbounded_channel();
        vendor.on_track(Box::new(move |track, _, _| {
            let tx = tx.clone();
            Box::pin(async move {
                tokio::spawn(async move {
                    while let Ok((pkt, _)) = track.read_rtp().await {
                        if tx.send((track.kind(), pkt)).is_err() {
                            break;
                        }
                    }
                });
            })
        }));
        let b = crate::Realtime::new(url, "k", "gpt-live-1.2").backend;
        let mut call = bridge(ringing(offer), Arc::new(vilago_core::NoTools), &*b, None)
            .await
            .unwrap();
        let vendor_offer = vendor.remote_description().await.unwrap();
        let v = video_line(&vendor_offer.sdp);
        assert!(v.contains("a=sendonly") && v.contains("H264/90000") && !v.contains("VP8"));
        let answer = video_line(&call.answer);
        assert!(
            answer.contains("a=recvonly") && answer.contains("42e01f") && !answer.contains("VP8")
        );
        caller
            .set_remote_description(RTCSessionDescription::answer(call.answer.clone()).unwrap())
            .await
            .unwrap();
        let dc = channel.await.unwrap();
        wait_for_channels(&dc, &muted, initial).await;
        dc.send_text(r#"{"type":"session.started"}"#).await.unwrap();
        let on = json!({"videoEnabled":true}).to_string();
        frame(&cam, 0xbb).await;
        let (kind, pkt) = microphone(&mic, &mut packets).await;
        assert_eq!(kind, RTPCodecType::Audio);
        assert_eq!(&pkt.payload[..], &[0xab; 80]);
        // Even a late packet must be microphone data while sharing is off.
        let quiet = Duration::from_millis(150);
        while let Ok(packet) = tokio::time::timeout(quiet, packets.recv()).await {
            let (kind, pkt) = packet.unwrap();
            assert_eq!(kind, RTPCodecType::Audio);
            assert_eq!(&pkt.payload[..], &[0xab; 80]);
        }
        muted.send_text(on.clone()).await.unwrap();
        let start = camera_event(&mut got, "camera is on").await;
        keyframe(&camera, phone_ssrc, false).await;
        muted.send_text(on.clone()).await.unwrap();
        frame(&cam, 0xcc).await;
        let mut count = 0;
        let video_ssrc = loop {
            let (kind, pkt) = packets.recv().await.unwrap();
            assert_eq!(kind, RTPCodecType::Video);
            assert_eq!(pkt.payload[0] & 31, 28);
            assert!(pkt.payload[2..].iter().all(|&b| b == 0xcc));
            count += pkt.payload.len() - 2;
            if pkt.header.marker {
                break pkt.header.ssrc;
            }
        };
        assert_eq!(count, 3199);
        vendor
            .write_rtcp(&[Box::new(PictureLossIndication {
                sender_ssrc: 7,
                media_ssrc: video_ssrc,
            })])
            .await
            .unwrap();
        keyframe(&camera, phone_ssrc, false).await;
        vendor
            .write_rtcp(&[Box::new(FullIntraRequest {
                sender_ssrc: 7,
                media_ssrc: 0,
                fir: vec![FirEntry {
                    ssrc: video_ssrc,
                    sequence_number: 3,
                }],
            })])
            .await
            .unwrap();
        keyframe(&camera, phone_ssrc, true).await;
        muted
            .send_text(json!({"videoEnabled":false}).to_string())
            .await
            .unwrap();
        let off = camera_event(&mut got, "camera is off").await;
        assert_ne!(start, off);
        frame(&cam, 0xdd).await;
        assert!(tokio::time::timeout(quiet, packets.recv()).await.is_err());
        muted.send_text(on).await.unwrap();
        assert_ne!(start, camera_event(&mut got, "camera is on").await);
        keyframe(&camera, phone_ssrc, false).await;
        let now = Instant::now();
        camera_event(&mut got, "not reaching").await;
        assert!(now.elapsed() >= Duration::from_millis(2800));
        frame(&cam, 0xee).await;
        assert_eq!(packets.recv().await.unwrap().0, RTPCodecType::Video);
        camera_event(&mut got, "camera is on").await;
        dc.send_text(r#"{"type":"session.usage.updated","usage":{"seconds":3}}"#)
            .await
            .unwrap();
        for id in ["private1", "private1", "private2"] {
            dc.send_text(completed(json!({
                "id":id, "model":"private", "output":[{"text":"private"}],
                "usage":{"input_tokens":100,"input_tokens_details":{"cached_tokens":75},
                         "output_tokens":13,"other":"private"}
            })))
            .await
            .unwrap();
        }
        dc.send_text(r#"{"type":"session.closed","reason":"expired","usage":{"seconds":8.75}}"#)
            .await
            .unwrap();
        assert!(matches!(
            call.said.recv().await,
            Some(vilago_core::Utterance::Ended(_))
        ));
        let bill = finish(&mut call).await;
        assert_eq!(bill.model, Some(vilago_core::calls::CallModel::Live));
        assert_eq!(
            bill.backend_model,
            Some(vilago_core::calls::CallModel::Luna)
        );
        assert_eq!(bill.voice_seconds, Some(8.75));
        assert!(!bill.unconfirmed && !bill.incomplete);
        assert!(bill.video_seconds >= 2.8);
        assert_eq!(
            (
                bill.responses,
                bill.input_tokens,
                bill.cached_tokens,
                bill.output_tokens
            ),
            (2, 200, 150, 26)
        );
        drop(call);
        let _ = vendor.close().await;
        let _ = caller.close().await;
    };
    tokio::time::timeout(DEADLINE, PHONE_READY.scope(Default::default(), test))
        .await
        .expect("camera sharing and feedback");
}

#[test]
fn a_missing_video_flag_is_reported_once_and_off_counts_as_a_report() {
    let camera = || video::Camera::new(&[MIME_TYPE_H264]).unwrap();
    let silent = camera();
    silent.muted(br#"{"audioEnabled":true}"#);
    silent.muted(br#"{"videoEnabled":"invalid"}"#);
    assert!(silent.take_missing_flag());
    assert!(!silent.take_missing_flag());
    for enabled in [false, true] {
        let reported = camera();
        reported.muted(json!({"videoEnabled":enabled}).to_string().as_bytes());
        assert!(!reported.take_missing_flag());
    }
}

#[test]
fn camera_frames_reset_after_loss_and_bad_aggregates() {
    use super::video::Frames;
    let mut frames = Frames::default();
    let mut push = |seq, ts, end, bytes: &[u8]| {
        let mut p = webrtc::rtp::packet::Packet::default();
        p.header.sequence_number = seq;
        p.header.timestamp = ts;
        p.header.marker = end;
        p.payload = bytes.to_vec().into();
        frames.push(&p)
    };
    assert_eq!(push(1, 1, false, &[0x7c, 0x85, 1]), None);
    assert_eq!(push(3, 1, true, &[0x7c, 0x45, 3]), None);
    assert_eq!(push(4, 2, true, &[0x78, 0, 2, 0x67, 1, 0]), None);
    assert_eq!(push(5, 3, false, &[0x7c, 0x85, 4]), None);
    assert_eq!(push(6, 4, true, &[0x7c, 0x45, 5]), None);
    assert_eq!(
        push(7, 5, false, &[0x78, 0, 2, 0x67, 6, 0, 2, 0x68, 7]),
        None
    );
    assert_eq!(
        push(8, 5, true, &[0x65, 8, 9]),
        Some(vec![
            0, 0, 0, 1, 0x67, 6, 0, 0, 0, 1, 0x68, 7, 0, 0, 0, 1, 0x65, 8, 9
        ])
    );
    assert_eq!(push(9, 6, false, &[0x7c, 0x85, 10]), None);
    assert_eq!(
        push(10, 6, true, &[0x7c, 0x45, 11]),
        Some(vec![0, 0, 0, 1, 0x65, 10, 11])
    );
}

#[test]
fn camera_diagnostics_reject_untrusted_codec_and_profile_text() {
    let sdp = "m=video 9 UDP/TLS/RTP/SAVPF 96 97\r\n\
               a=rtpmap:96 PRIVATE/90000\r\n\
               a=rtpmap:97 H264/90000\r\n\
               a=fmtp:97 profile-level-id=PRIVATE;packetization-mode=PRIVATE\r\n";
    let log = video_codecs(sdp);
    assert!(!log.contains("PRIVATE") && log.contains("H264"));
}

#[tokio::test(flavor = "multi_thread")]
async fn camera_on_a_placed_call_requests_a_keyframe_before_the_first_frame() {
    placed_camera(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn glow_declined_on_a_placed_call_preserves_the_camera() {
    placed_camera(true).await;
}

async fn placed_camera(decline_glow: bool) {
    let test = async {
        let icon = decline_glow.then(|| glow::pulse(false));
        let (url, vendor, mut got, channel) = stand_in(true, |_| {}).await;
        let b = crate::Realtime::new(url, "k", "gpt-live-1.2").backend;
        let dialled = dial(
            ringing(String::new()),
            Arc::new(vilago_core::NoTools),
            b,
            icon,
        )
        .await
        .unwrap();
        let caller = if decline_glow {
            assert!(video_line(&dialled.offer).contains("VP8/90000"));
            peer_with_engine(vec![], video::engine(&["42e01f".into()]).unwrap())
                .await
                .unwrap()
        } else {
            peer_connection(vec![]).await.unwrap()
        };
        let cam = track(Some(MIME_TYPE_H264));
        let camera = sender(&caller, &cam).await;
        let phone_ssrc = camera.get_parameters().await.encodings[0].ssrc;
        drain_rtcp(sender(&caller, &track(None)).await, "test");
        let (muted, initial) = camera_channel(&caller).await;
        caller
            .set_remote_description(RTCSessionDescription::offer(dialled.offer).unwrap())
            .await
            .unwrap();
        let answer = local(&caller, caller.create_answer(None).await.unwrap()).await;
        if decline_glow {
            let v = video_line(&answer);
            assert!(v.contains("H264/90000") && v.contains("a=sendrecv") && !v.contains("VP8"));
        }
        let call = (dialled.answered)(answer).await.unwrap();
        let dc = channel.await.unwrap();
        wait_for_channels(&dc, &muted, initial).await;
        muted
            .send_text(json!({"videoEnabled":true}).to_string())
            .await
            .unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(100), got.recv())
            .await
            .is_err());
        dc.send_text(r#"{"type":"session.started"}"#).await.unwrap();
        camera_event(&mut got, "camera is on").await;
        tokio::time::timeout(Duration::from_secs(2), keyframe(&camera, phone_ssrc, false))
            .await
            .expect("PLI as soon as sharing starts");
        let (tx, mut rx) = mpsc::unbounded_channel();
        vendor.on_track(Box::new(move |track, _, _| {
            let tx = tx.clone();
            Box::pin(async move {
                let _ = tx.send((track.kind(), track.codec().capability.sdp_fmtp_line));
            })
        }));
        frame(&cam, 0x44).await;
        let (kind, profile) = rx.recv().await.unwrap();
        assert_eq!(kind, RTPCodecType::Video);
        assert!(profile.contains("profile-level-id=42e01f"), "{profile}");
        drop(call);
        let _ = vendor.close().await;
        let _ = caller.close().await;
    };
    tokio::time::timeout(DEADLINE, PHONE_READY.scope(Default::default(), test))
        .await
        .expect("placed call camera");
}

#[cfg(test)]
mod glow;
