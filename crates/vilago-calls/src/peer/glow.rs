//! On Live video calls, send the agent's stored VP8 icon to the phone
//! (#2266). One three-second pulse repeats independently of audio and
//! vendor events. No camera packets or encoder pass through this sender.
use super::video;
use anyhow::{Context, Result};
use bytes::Bytes;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{sleep_until, timeout, Instant};
use webrtc::{
    api::media_engine::{MIME_TYPE_H264, MIME_TYPE_VP8},
    peer_connection::{peer_connection_state::RTCPeerConnectionState, RTCPeerConnection},
    rtcp::payload_feedbacks::{
        full_intra_request::FullIntraRequest, picture_loss_indication::PictureLossIndication,
    },
    rtp::{
        codecs::vp8::Vp8Payloader,
        packetizer::{new_packetizer, Packetizer},
        sequence::new_random_sequencer,
    },
    rtp_transceiver::{
        rtp_codec::{RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType},
        rtp_transceiver_direction::RTCRtpTransceiverDirection as Direction,
        RTCPFeedback, RTCRtpTransceiver,
    },
    sdp::description::session::SessionDescription,
    track::track_local::{track_local_static_rtp::TrackLocalStaticRTP, TrackLocalWriter},
};

/// One validated loop, pinned for one call. Every tenth frame is a keyframe.
pub struct Glow {
    pub(super) frames: [Bytes; 30],
    initial_video: bool,
}
impl Glow {
    pub fn new(frames: [Vec<u8>; 30], initial_video: bool) -> Self {
        Self {
            frames: frames.map(Bytes::from),
            initial_video,
        }
    }
}

pub(super) const TICK: Duration = Duration::from_millis(100);

pub(super) fn compatible(sdp: &str, answer: bool) -> Result<(), &'static str> {
    let mut s = SessionDescription::unmarshal(&mut std::io::Cursor::new(sdp.as_bytes()))
        .map_err(|_| "invalid SDP")?;
    s.media_descriptions
        .retain(|m| m.media_name.media == "video");
    let [m] = s.media_descriptions.as_slice() else {
        return Err("need one video section");
    };
    let one_way = ["sendonly", "recvonly", "inactive"];
    if m.media_name.port.value == 0
        || one_way.iter().any(|d| m.has_attribute(d))
        || (!m.has_attribute("sendrecv")
            && s.attributes
                .iter()
                .any(|a| one_way.contains(&a.key.as_str())))
    {
        return Err("video not bidirectional");
    }
    let mut vp8 = false;
    let mut baseline = false;
    for pt in &m.media_name.formats {
        let Ok(pt) = pt.parse() else { continue };
        let Ok(c) = s.get_codec_for_payload_type(pt) else {
            continue;
        };
        if c.clock_rate != 90_000 {
            continue;
        }
        vp8 |= c.name.eq_ignore_ascii_case("VP8");
        baseline |= c.name.eq_ignore_ascii_case("H264")
            && video::profile(&c.fmtp).as_deref() == Some("42e01f");
    }
    if !vp8 {
        return Err(if answer {
            "no VP8 in the answer"
        } else {
            "no VP8 in the offer"
        });
    }
    if !baseline {
        return Err("no H.264 42e01f mode 1");
    }
    Ok(())
}

pub(super) fn vp8() -> RTCRtpCodecParameters {
    RTCRtpCodecParameters {
        capability: RTCRtpCodecCapability {
            mime_type: MIME_TYPE_VP8.into(),
            clock_rate: 90_000,
            rtcp_feedback: vec![RTCPFeedback {
                typ: "ccm".into(),
                parameter: "fir".into(),
            }],
            ..Default::default()
        },
        payload_type: 112,
        ..Default::default()
    }
}

pub(super) struct PhoneVideo {
    glow: Arc<Glow>,
    camera: Arc<video::Camera>,
    pub track: Arc<TrackLocalStaticRTP>,
    pub enabled: watch::Sender<bool>,
}

pub(super) fn skip(reason: &'static str) {
    println!("  peer: glow not sent, {reason}");
}

impl PhoneVideo {
    pub fn reserve(
        icon: Option<Arc<Glow>>,
        camera: Option<Arc<video::Camera>>,
        offer: Option<&str>,
    ) -> Option<Self> {
        let check = || {
            let camera = camera.ok_or("audio-only backend")?;
            let glow = icon.ok_or("no loop yet")?;
            if let Some(sdp) = offer {
                compatible(sdp, false)?;
            }
            Ok(Self {
                track: Arc::new(TrackLocalStaticRTP::new(
                    vp8().capability,
                    "glow".into(),
                    "vilago-agent".into(),
                )),
                glow,
                camera,
                enabled: watch::Sender::new(false),
            })
        };
        check().map_err(skip).ok()
    }

    // Take the negotiated payload numbers on an incoming offer. The media
    // engine follows remote order, commonly VP8 first on Android. Keep
    // H.264 first for the camera regardless of our own sending codec.
    pub async fn pin(t: &RTCRtpTransceiver, answering: bool) -> Result<bool> {
        let mut codecs = t.receiver().await.get_parameters().await.codecs;
        let rank = |c: &RTCRtpCodecParameters| {
            let cap = &c.capability;
            if cap.clock_rate == 90_000 {
                if cap.mime_type.eq_ignore_ascii_case(MIME_TYPE_VP8) {
                    return 2;
                }
                if cap.mime_type.eq_ignore_ascii_case(MIME_TYPE_H264) {
                    match video::profile(&cap.sdp_fmtp_line).as_deref() {
                        Some("42e01f") => return 0,
                        Some(_) if !answering => return 1,
                        _ => {}
                    }
                }
            }
            3
        };
        codecs.retain(|c| rank(c) < 3);
        codecs.sort_by_key(rank);
        if !codecs.iter().any(|c| rank(c) == 0) || !codecs.iter().any(|c| rank(c) == 2) {
            return Ok(false);
        }
        t.set_codec_preferences(codecs).await?;
        Ok(true)
    }

    pub async fn transceiver(pc: &RTCPeerConnection) -> Result<Arc<RTCRtpTransceiver>> {
        pc.get_transceivers()
            .await
            .into_iter()
            .find(|t| t.kind() == RTPCodecType::Video)
            .context("phone video transceiver")
    }

    pub async fn detach(pc: &RTCPeerConnection, reason: &'static str) -> Result<()> {
        let t = Self::transceiver(pc).await?;
        t.sender().await.replace_track(None).await?;
        t.set_direction(Direction::Recvonly).await;
        skip(reason);
        Ok(())
    }

    // On an incoming call we know this before making our answer.
    // On dial the Live connection only exists after the phone picks up.
    pub fn live(&self, fallback: bool) -> bool {
        if fallback {
            skip("voice fallback");
        } else if !self.camera.baseline() {
            skip("no matching Live camera profile");
        } else {
            return true;
        }
        false
    }

    pub async fn start(
        self,
        pc: &Arc<RTCPeerConnection>,
        fallback: bool,
    ) -> Result<Option<Sending>> {
        let sender = Self::transceiver(pc).await?.sender().await;
        if !self.live(fallback) {
            super::drain_rtcp(sender, "phone-video-rtcp");
            return Ok(None);
        }
        let pc = Arc::downgrade(pc);
        let mut video = self.camera.entered_video();
        let mut report = Report {
            reason: Some("no video requested"),
            ..Default::default()
        };
        let task = tokio::spawn(async move {
            let restart = AtomicBool::new(false);
            let feedback = async {
                while let Ok((packets, _)) = sender.read_rtcp().await {
                    if packets.iter().any(|p| {
                        p.as_any().is::<PictureLossIndication>()
                            || p.as_any().is::<FullIntraRequest>()
                    }) {
                        restart.store(true, Ordering::Relaxed);
                    }
                }
            };
            let send = async {
                if !self.glow.initial_video && video.wait_for(|on| *on).await.is_err() {
                    return;
                }
                // StaticSample returns Ok even before bind. Check actual
                // bytes written before advertising video on channel 3.
                let mut packetizer = new_packetizer(
                    1200,
                    0,
                    0,
                    Box::<Vp8Payloader>::default(),
                    Box::new(new_random_sequencer()),
                    90_000,
                );
                let track = &self.track;
                play(
                    &self.glow,
                    &self.enabled,
                    &restart,
                    &mut report,
                    |data: Bytes| {
                        let connected = pc.upgrade().is_some_and(|p| {
                            p.connection_state() == RTCPeerConnectionState::Connected
                        });
                        let packets = connected.then(|| packetizer.packetize(&data, 9000));
                        async move {
                            let Some(Ok(packets)) = packets else {
                                return false;
                            };
                            if packets.is_empty() {
                                return false;
                            }
                            for p in packets {
                                if !matches!(track.write_rtp(&p).await, Ok(n) if n > 0) {
                                    return false;
                                }
                            }
                            true
                        }
                    },
                )
                .await;
            };
            tokio::select! { _=feedback=>{}, _=send=>{} }
            self.enabled.send_replace(false);
        });
        Ok(Some(Sending(task)))
    }
}

// The task can be aborted while waiting for video or mid-write. Keep
// the outcome and totals together so teardown reports them exactly once.
#[derive(Default)]
pub(super) struct Report {
    reason: Option<&'static str>,
    frames: u64,
    failed: u64,
    restarts: u64,
    // Worst wakeup delay or write overrun past the next frame's deadline.
    max_late_ms: u128,
}

impl Report {
    pub(super) fn summary(&self) -> String {
        format!(
            "  peer: icon video frames={} failed={} restarts={} max_late_ms={}",
            self.frames, self.failed, self.restarts, self.max_late_ms
        )
    }
}

impl Drop for Report {
    fn drop(&mut self) {
        if let Some(reason) = self.reason {
            skip(reason);
        }
        if self.frames > 0 || self.failed > 0 {
            println!("{}", self.summary());
        }
    }
}

pub(super) struct Sending(tokio::task::JoinHandle<()>);
impl Drop for Sending {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) async fn play<F: std::future::Future<Output = bool>>(
    glow: &Glow,
    enabled: &watch::Sender<bool>,
    restart: &AtomicBool,
    report: &mut Report,
    mut send: impl FnMut(Bytes) -> F,
) {
    report.reason = Some("no complete keyframe sent");
    let mut next = Instant::now();
    let mut tick = 0;
    let mut retry = false;
    loop {
        sleep_until(next).await;
        let now = Instant::now();
        let late = now.saturating_duration_since(next);
        report.max_late_ms = report.max_late_ms.max(late.as_millis());
        if restart.swap(false, Ordering::Relaxed) || retry || late >= TICK {
            // Round to the nearest keyframe, including across the seam.
            const KEY_INTERVAL: usize = 10;
            tick = ((tick + KEY_INTERVAL / 2) / KEY_INTERVAL * KEY_INTERVAL) % glow.frames.len();
            report.restarts += 1;
        }
        // Pace from this wakeup even when we missed less than a tick.
        next = now + TICK;
        let ok = timeout(TICK * 2, send(glow.frames[tick].clone()))
            .await
            .unwrap_or(false);
        if ok {
            if report.reason.take().is_some() {
                println!("  peer: glow sent, VP8");
            }
            report.frames += 1;
            tick = (tick + 1) % glow.frames.len();
        } else {
            report.failed += 1;
        }
        enabled.send_if_modified(|old| std::mem::replace(old, ok) != ok);
        // Never catch up after a slow write. On error also give channel 3
        // a tick to publish "off" before retrying on a keyframe.
        let done = Instant::now();
        retry = !ok || done >= next;
        if retry {
            report.max_late_ms = report
                .max_late_ms
                .max(done.saturating_duration_since(next).as_millis());
            next = done + TICK;
        }
    }
}
