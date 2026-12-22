//! One local phone, the real bridge and a separate local Live endpoint.
use super::*;
use crate::Glow;
use vilago_core::Calls;
use webrtc::rtp::packet::Packet;
use webrtc::track::track_remote::TrackRemote;

pub(super) fn pulse(initial: bool) -> Arc<Glow> {
    // Distinct luminance makes all three keyframes distinguishable.
    let mut encoder = vilago_vp8::Encoder::new().unwrap();
    let mut pixels = vec![128; 384 * 384 * 3 / 2];
    let frames = std::array::from_fn(|tick| {
        for (i, p) in pixels[..384 * 384].iter_mut().enumerate() {
            *p = if (i / 12 + i / 384 / 12) % 2 == 0 {
                64
            } else {
                110 + 4 * tick as u8
            };
        }
        encoder.encode(&mut pixels).unwrap()
    });
    Arc::new(Glow::new(frames, initial))
}

#[test]
fn glow_requires_one_bidirectional_section_and_both_codecs() {
    let sdp = "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 9 UDP/TLS/RTP/SAVPF 99 101\r\na=sendrecv\r\na=rtpmap:99 VP8/90000\r\na=rtpmap:101 H264/90000\r\na=fmtp:101 packetization-mode=1;profile-level-id=42e01f\r\n";
    assert_eq!(crate::peer::glow::compatible(sdp, false), Ok(()));
    for (old, new) in [
        ("sendrecv", "recvonly"),
        ("sendrecv", "sendonly"),
        ("sendrecv", "inactive"),
        ("video 9", "video 0"),
        ("42e01f", "640c34"),
        ("mode=1", "mode=0"),
        ("VP8/90000", "VP8/8000"),
        ("99 101", "101"),
        (
            "a=rtpmap:101",
            "m=video 9 UDP/TLS/RTP/SAVPF 101\r\na=rtpmap:101",
        ),
    ] {
        assert!(
            crate::peer::glow::compatible(&sdp.replace(old, new), false).is_err(),
            "{new}"
        );
    }
    let h264 = sdp.replace("VP8", "VP9");
    assert_eq!(
        crate::peer::glow::compatible(&h264, false),
        Err("no VP8 in the offer")
    );
    assert_eq!(
        crate::peer::glow::compatible(&h264, true),
        Err("no VP8 in the answer")
    );
}

#[tokio::test(start_paused = true)]
async fn glow_blocked_writer_turns_off_and_restarts_on_a_keyframe() {
    let icon = pulse(true);
    let (state, mut changes) = tokio::sync::watch::channel(false);
    let restart = std::sync::atomic::AtomicBool::new(false);
    let mut writes = 0;
    let mut previous = tokio::time::Instant::now();
    let send = |data: bytes::Bytes| {
        writes += 1;
        let now = tokio::time::Instant::now();
        if writes == 6 {
            assert!(
                now - previous >= Duration::from_millis(250),
                "burst after slow write"
            );
        }
        previous = now;
        let key = icon.frames[0].clone();
        async move {
            match writes {
                2 => std::future::pending().await,
                4 => false,
                _ => {
                    assert!(data == key, "write {writes} did not restart at a keyframe");
                    if writes == 5 {
                        // One tick late but still below the timeout. Skip
                        // that slot instead of sending a burst of deltas.
                        tokio::time::sleep(Duration::from_millis(150)).await;
                    }
                    writes != 6
                }
            }
        }
    };
    let mut report = Default::default();
    let play = crate::peer::glow::play(&icon, &state, &restart, &mut report, send);
    tokio::time::timeout(Duration::from_secs(4), async {
        tokio::select! {
            _ = play => panic!("sender stopped"),
            _ = async {
                for expected in [true, false, true, false, true, false, true] {
                    changes.changed().await.unwrap();
                    assert_eq!(*changes.borrow_and_update(),expected);
                }
            } => {}
        }
    })
    .await
    .unwrap();
    let summary = report.summary();
    let late = summary
        .strip_prefix("  peer: icon video frames=4 failed=3 restarts=4 max_late_ms=")
        .expect("one numeric summary")
        .parse::<u128>()
        .unwrap();
    assert!((100..=103).contains(&late), "{summary}");
}

#[tokio::test(start_paused = true)]
async fn glow_wraps_and_feedback_uses_the_nearest_keyframe() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let icon = Glow::new(std::array::from_fn(|n| vec![n as u8]), true);
    let (state, _) = tokio::sync::watch::channel(false);
    let restart = AtomicBool::new(false);
    let mut report = Default::default();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let play = crate::peer::glow::play(&icon, &state, &restart, &mut report, |data| {
        tx.send(data[0]).unwrap();
        std::future::ready(true)
    });
    tokio::time::timeout(Duration::from_secs(6), async {
        tokio::select! {
            _ = play => panic!("sender stopped"),
            _ = async {
                for tick in (0..30).chain(0..8) {
                    assert_eq!(rx.recv().await, Some(tick));
                }
                // Frame 8 is nearest to 10. Frame 13 is also nearest to 10.
                for _ in 0..2 {
                    restart.store(true, Ordering::Relaxed);
                    for tick in 10..13 {
                        assert_eq!(rx.recv().await, Some(tick));
                    }
                }
            } => {}
        }
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn glow_a_late_wakeup_never_squeezes_two_frames_together() {
    use tokio::time::{advance, Instant};
    let icon = Glow::new(std::array::from_fn(|n| vec![n as u8]), true);
    let (state, _) = tokio::sync::watch::channel(false);
    let restart = std::sync::atomic::AtomicBool::new(false);
    let mut report = Default::default();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let play = crate::peer::glow::play(&icon, &state, &restart, &mut report, |_| {
        tx.send(Instant::now()).unwrap();
        std::future::ready(true)
    });
    tokio::time::timeout(Duration::from_secs(1), async {
        tokio::select! {
            _ = play => panic!("sender stopped"),
            _ = async {
                rx.recv().await.unwrap();
                advance(Duration::from_millis(190)).await;
                let late = rx.recv().await.unwrap();
                let next = rx.recv().await.unwrap();
                assert!(next - late >= crate::peer::glow::TICK, "burst after late wakeup");
            } => {}
        }
    })
    .await
    .unwrap();
}

fn assert_order(sdp: &str) -> u8 {
    assert_eq!(sdp.matches("m=video ").count(), 1);
    let v = video_line(sdp);
    assert!(v.contains("a=sendrecv"));
    assert!(sdp.contains("msid:vilago-agent audio"));
    assert!(v.contains("msid:vilago-agent glow"));
    let pts: Vec<_> = v
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .skip(3)
        .collect();
    let first = pts[0];
    assert!(v.contains(&format!("a=rtpmap:{first} H264/90000")));
    let fmtp = v
        .lines()
        .find(|l| l.starts_with(&format!("a=fmtp:{first} ")))
        .unwrap();
    assert!(fmtp.contains("42e01f") && fmtp.contains("packetization-mode=1"));
    let last = pts.last().unwrap();
    assert!(v.contains(&format!("a=rtpmap:{last} VP8/90000")));
    last.parse().unwrap()
}

fn packets(pc: &RTCPeerConnection) -> mpsc::UnboundedReceiver<Packet> {
    let (tx, rx) = mpsc::unbounded_channel();
    pc.on_track(Box::new(move |track: Arc<TrackRemote>, _, _| {
        let tx = tx.clone();
        Box::pin(async move {
            if track.kind() != RTPCodecType::Video {
                return;
            }
            tokio::spawn(async move {
                while let Ok((p, _)) = track.read_rtp().await {
                    if tx.send(p).is_err() {
                        break;
                    }
                }
            });
        })
    }));
    rx
}

#[derive(Default)]
struct Stream {
    next: Option<u16>,
    ssrc: Option<u32>,
    timestamp: Option<u32>,
    decoder: Option<vilago_vp8::Decoder>,
    since_key: usize,
    fragmented: bool,
}

impl Stream {
    async fn read(&mut self, rx: &mut mpsc::UnboundedReceiver<Packet>, pt: u8) -> Vec<u8> {
        let mut data = Vec::new();
        loop {
            let p = rx.recv().await.expect("glow ended");
            let h = p.header;
            assert_eq!(h.payload_type, pt);
            assert_eq!(*self.ssrc.get_or_insert(h.ssrc), h.ssrc);
            if let Some(seq) = self.next.replace(h.sequence_number.wrapping_add(1)) {
                assert_eq!(seq, h.sequence_number);
            }
            if data.is_empty() {
                if let Some(old) = self.timestamp.replace(h.timestamp) {
                    assert_eq!(h.timestamp.wrapping_sub(old), 9000);
                }
            } else {
                assert_eq!(self.timestamp, Some(h.timestamp));
                self.fragmented = true;
            }
            // RFC 7741, one partition, no extensions. Only its first packet has S.
            assert_eq!(p.payload[0], if data.is_empty() { 0x10 } else { 0 });
            data.extend_from_slice(&p.payload[1..]);
            if h.marker {
                break;
            }
        }
        if data[0] & 1 == 0 {
            assert_eq!(&data[3..10], &[0x9d, 1, 0x2a, 128, 1, 128, 1]);
            self.since_key = 0;
            self.decoder = Some(vilago_vp8::Decoder::new().unwrap());
        }
        self.since_key += 1;
        assert!(self.since_key <= 10);
        if let Some(decoder) = &mut self.decoder {
            decoder.decode(&data).unwrap();
        } else {
            assert!(self.since_key > 1, "first frame must be a keyframe");
        }
        data
    }
}

async fn phone(placed: bool) {
    let glow = pulse(!placed);
    let caller = peer_connection(vec![]).await.unwrap();
    let mut down = packets(&caller);
    drain_rtcp(sender(&caller, &track(None)).await, "mic");
    let cam = track(Some(MIME_TYPE_H264));
    let camera = sender(&caller, &cam).await;
    let t = caller
        .get_transceivers()
        .await
        .into_iter()
        .find(|t| t.kind() == RTPCodecType::Video)
        .unwrap();
    let mut codecs = camera.get_parameters().await.rtp_parameters.codecs;
    codecs.retain(|c| {
        c.capability.mime_type == MIME_TYPE_VP8
            || (c.capability.sdp_fmtp_line.contains("42e01f")
                && c.capability.sdp_fmtp_line.contains("packetization-mode=1"))
    });
    codecs.sort_by_key(|c| c.capability.mime_type != MIME_TYPE_VP8);
    t.set_codec_preferences(codecs).await.unwrap();
    let (muted, _) = camera_channel(&caller).await;
    let (tx, mut flags) = mpsc::unbounded_channel();
    muted.on_message(Box::new(move |m| {
        let _ = tx.send(serde_json::from_slice::<Value>(&m.data).unwrap());
        Box::pin(async {})
    }));
    let (url, vendor, mut got, channel) = stand_in(true, |_| {}).await;
    let mut up = packets(&vendor);
    let b = crate::Realtime::new(url, "k", "gpt-live-1.2").with_glow(glow.clone());
    let tools = Arc::new(vilago_core::NoTools);
    let (call, pt) = if placed {
        let d = b.dial(ringing(String::new()), tools).await.unwrap();
        let pt = assert_order(&d.offer);
        caller
            .set_remote_description(RTCSessionDescription::offer(d.offer).unwrap())
            .await
            .unwrap();
        let answer = local(&caller, caller.create_answer(None).await.unwrap()).await;
        ((d.answered)(answer).await.unwrap(), pt)
    } else {
        let offer = local(&caller, caller.create_offer(None).await.unwrap()).await;
        let video = video_line(&offer);
        let first = video.split_whitespace().nth(3).unwrap();
        assert!(video.contains(&format!("a=rtpmap:{first} VP8/90000")));
        let call = b.take(ringing(offer), tools).await.unwrap();
        let pt = assert_order(&call.answer);
        caller
            .set_remote_description(RTCSessionDescription::answer(call.answer.clone()).unwrap())
            .await
            .unwrap();
        (call, pt)
    };
    drop(b);
    let v = vendor.remote_description().await.unwrap();
    let v = video_line(&v.sdp);
    assert!(v.contains("a=sendonly") && v.contains("H264/90000") && !v.contains("VP8"));
    let dc = channel.await.unwrap();
    while dc.ready_state() != RTCDataChannelState::Open
        || muted.ready_state() != RTCDataChannelState::Open
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    dc.send_text(r#"{"type":"session.started"}"#).await.unwrap();
    if placed {
        PHONE_READY.with(|n| n.notify_one());
        assert_eq!(
            flags.recv().await.unwrap(),
            json!({"audioEnabled":true,"videoEnabled":false})
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(250), down.recv())
                .await
                .is_err()
        );
    }
    let mut stream = Stream::default();
    if !placed {
        let data = stream.read(&mut down, pt).await;
        assert_eq!(data, glow.frames[0]);
        // A late channel sees current state without a stale off following it.
        PHONE_READY.with(|n| n.notify_one());
    }
    muted.send_text(r#"{"videoEnabled":true}"#).await.unwrap();
    camera_event(&mut got, "camera is on").await;
    assert_eq!(
        flags.recv().await.unwrap(),
        json!({"audioEnabled":true,"videoEnabled":true})
    );
    frame(&cam, 0xcc).await;
    let mut bytes = 0;
    loop {
        let pkt = up.recv().await.unwrap();
        assert_eq!(pkt.payload[0] & 31, 28);
        assert!(pkt.payload[2..].iter().all(|b| *b == 0xcc));
        bytes += pkt.payload.len() - 2;
        if pkt.header.marker {
            break;
        }
    }
    assert_eq!(bytes, 3199);
    muted.send_text(r#"{"videoEnabled":false}"#).await.unwrap();
    camera_event(&mut got, "camera is off").await;
    // The vendor sends no audio or output events. Follow the stored pulse
    // past its first wrap, including when the caller turns the camera off.
    let first = if placed { 0 } else { 1 };
    for tick in first..32 {
        assert!(
            stream.read(&mut down, pt).await == glow.frames[tick % 30],
            "tick {tick}"
        );
    }
    assert!(stream.fragmented);
    let ssrc = stream.ssrc.unwrap();
    for fir in [false, true] {
        // Discard an interframe at the decoder. Both requests must
        // restart locally before the next periodic key.
        stream.decoder = None;
        assert_eq!(stream.read(&mut down, pt).await[0] & 1, 1);
        if fir {
            caller
                .write_rtcp(&[Box::new(FullIntraRequest {
                    sender_ssrc: 9,
                    media_ssrc: 0,
                    fir: vec![FirEntry {
                        ssrc,
                        sequence_number: 1,
                    }],
                })])
                .await
                .unwrap();
        } else {
            caller
                .write_rtcp(&[Box::new(PictureLossIndication {
                    sender_ssrc: 9,
                    media_ssrc: ssrc,
                })])
                .await
                .unwrap();
        }
        let mut recovered = false;
        for _ in 0..4 {
            if stream.read(&mut down, pt).await == glow.frames[0] {
                recovered = true;
                break;
            }
        }
        assert!(recovered, "missing local restart for FIR={fir}");
    }
    assert!(
        up.try_recv().is_err(),
        "unexpected agent video on vendor leg"
    );
    assert!(flags.try_recv().is_err());
    drop(call);
    while Arc::strong_count(&glow) > 1 {
        tokio::task::yield_now().await;
    }
    caller.close().await.unwrap();
    vendor.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn glow_answers_vp8_first_offer_without_changing_vendor_camera() {
    tokio::time::timeout(
        DEADLINE,
        PHONE_READY.scope(Default::default(), phone(false)),
    )
    .await
    .unwrap();
}
#[tokio::test(flavor = "multi_thread")]
async fn glow_on_a_placed_call_waits_for_camera_on() {
    tokio::time::timeout(DEADLINE, PHONE_READY.scope(Default::default(), phone(true)))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn glow_ios_and_cold_cache_keep_the_phone_recvonly_and_muted() {
    let test = async {
        for ios in [true, false] {
            let ids = if ios {
                vec!["640c34".into(), "42e034".into()]
            } else {
                vec!["42e01f".into()]
            };
            let caller = if ios {
                peer_with_engine(vec![], video::engine(&ids).unwrap())
                    .await
                    .unwrap()
            } else {
                peer_connection(vec![]).await.unwrap()
            };
            let vendor = peer_with_engine(vec![], video::engine(&ids).unwrap())
                .await
                .unwrap();
            let (url, vendor, _, _) =
                super::super::stand_in::stand_in_on(vendor, true, None, |_| {}).await;
            let (muted, initial) = camera_channel(&caller).await;
            drain_rtcp(sender(&caller, &track(None)).await, "mic");
            drain_rtcp(
                sender(&caller, &track(Some(MIME_TYPE_H264))).await,
                "camera",
            );
            let offer = local(&caller, caller.create_offer(None).await.unwrap()).await;
            let mut b = crate::Realtime::new(url, "k", "gpt-live-1.2");
            if ios {
                let v = video_line(&offer);
                assert!(v.contains("640c34") && v.contains("42e034") && !v.contains("VP8"));
                b = b.with_glow(pulse(true));
                assert_eq!(
                    crate::peer::glow::compatible(&offer, false),
                    Err("no VP8 in the offer")
                );
            } else {
                assert!(video_line(&offer).contains("VP8"));
            }
            let call = b
                .take(ringing(offer), Arc::new(vilago_core::NoTools))
                .await
                .unwrap();
            let v = video_line(&call.answer);
            assert!(!v.starts_with("video 0 ") && v.contains("a=recvonly") && !v.contains("VP8"));
            caller
                .set_remote_description(RTCSessionDescription::answer(call.answer.clone()).unwrap())
                .await
                .unwrap();
            while muted.ready_state() != RTCDataChannelState::Open {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            PHONE_READY.with(|n| n.notify_one());
            assert_eq!(
                initial.await.unwrap(),
                json!({"audioEnabled":true,"videoEnabled":false})
            );
            drop(muted);
            drop(call);
            caller.close().await.unwrap();
            vendor.close().await.unwrap();
        }
    };
    tokio::time::timeout(DEADLINE, PHONE_READY.scope(Default::default(), test))
        .await
        .unwrap();
}

#[tokio::test]
async fn glow_dial_missing_baseline_detaches_and_keeps_audio() {
    tokio::time::timeout(DEADLINE, async {
        let mut engine = video::engine(&["640c34".to_owned()]).unwrap();
        engine
            .register_codec(crate::peer::glow::vp8(), RTPCodecType::Video)
            .unwrap();
        let pc = peer_with_engine(vec![], engine).await.unwrap();
        let mut tracks = Tracks::with_video(&[MIME_TYPE_H264]);
        tracks.to_phone_video = PhoneVideo::reserve(Some(pulse(true)), tracks.camera.clone(), None);
        let video = tracks.to_phone_video.as_ref().unwrap();
        let _audio = sender(&pc, &tracks.to_phone).await;
        let _video = pc.add_track(video.track.clone()).await.unwrap();
        tracks
            .pin_phone(&pc, false)
            .await
            .expect("missing codec should skip only glow");
        assert!(tracks.to_phone_video.is_none());
        let offer = pc.create_offer(None).await.unwrap().sdp;
        assert!(offer.contains("msid:vilago-agent audio"));
        assert!(video_line(&offer).contains("a=recvonly"));
        assert!(!offer.contains("msid:vilago-agent glow"));
        pc.close().await.unwrap();
    })
    .await
    .unwrap();
}
