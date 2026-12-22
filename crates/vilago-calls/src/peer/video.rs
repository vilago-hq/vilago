//! Caller video only. The two legs negotiate independently. Forward complete
//! H.264 access units so no RTP extension or payload type crosses the bridge.
use super::{opus, peer_connection, peer_with_engine, Say, Session};
use anyhow::Result;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    Arc, OnceLock, Weak,
};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use webrtc::{
    api::media_engine::{MediaEngine, MIME_TYPE_H264},
    ice_transport::ice_server::RTCIceServer,
    media::Sample,
    peer_connection::RTCPeerConnection,
    rtcp::payload_feedbacks::{
        full_intra_request::{FirEntry, FullIntraRequest},
        picture_loss_indication::PictureLossIndication,
    },
    rtp::packet::Packet,
    rtp_transceiver::{
        rtp_codec::{RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType},
        rtp_sender::RTCRtpSender,
        rtp_transceiver_direction::RTCRtpTransceiverDirection as Direction,
        RTCPFeedback, RTCRtpTransceiverInit,
    },
    sdp::description::session::SessionDescription,
    track::{
        track_local::track_local_static_sample::TrackLocalStaticSample, track_remote::TrackRemote,
    },
};

/// The sample writer can fragment a NAL or aggregate SPS and PPS, so
/// require non-interleaved mode. Never reflect arbitrary SDP parameters.
pub(super) fn profile(fmtp: &str) -> Option<String> {
    let param = |name: &str| {
        fmtp.split(';')
            .filter_map(|s| s.trim().split_once('='))
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    };
    let id = param("profile-level-id")?;
    (param("packetization-mode") == Some("1")
        && id.len() == 6
        && id.bytes().all(|b| b.is_ascii_hexdigit()))
    .then(|| id.to_ascii_lowercase())
}

fn profiles(sdp: &str, phone: bool) -> Vec<String> {
    let Ok(mut s) = SessionDescription::unmarshal(&mut std::io::Cursor::new(sdp.as_bytes())) else {
        return vec![];
    };
    s.media_descriptions
        .retain(|m| m.media_name.media == "video");
    let [m] = s.media_descriptions.as_slice() else {
        return vec![];
    };
    if m.media_name.port.value == 0
        || m.has_attribute("inactive")
        || m.has_attribute(if phone { "recvonly" } else { "sendonly" })
    {
        return vec![];
    }
    let mut ids = Vec::new();
    for pt in &m.media_name.formats {
        let Ok(pt) = pt.parse() else { continue };
        let Ok(codec) = s.get_codec_for_payload_type(pt) else {
            continue;
        };
        if codec.clock_rate == 90_000 && codec.name.eq_ignore_ascii_case("H264") {
            if let Some(id) = profile(&codec.fmtp) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        if ids.len() == 15 {
            break;
        }
    }
    ids
}

fn h264() -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: MIME_TYPE_H264.into(),
        clock_rate: 90_000,
        rtcp_feedback: vec![RTCPFeedback {
            typ: "ccm".into(),
            parameter: "fir".into(),
        }],
        ..Default::default()
    }
}

/// Live only. Without a compatible profile, answer with port zero
/// instead of accepting the stack's default video codecs.
pub(super) fn engine(ids: &[String]) -> Result<MediaEngine> {
    let mut media = MediaEngine::default();
    media.register_codec(
        RTCRtpCodecParameters {
            capability: opus(),
            payload_type: 111,
            ..Default::default()
        },
        RTPCodecType::Audio,
    )?;
    for (i, id) in ids.iter().enumerate() {
        let mut cap = h264();
        cap.sdp_fmtp_line =
            format!("level-asymmetry-allowed=1;packetization-mode=1;profile-level-id={id}");
        media.register_codec(
            RTCRtpCodecParameters {
                capability: cap,
                payload_type: 96 + i as u8,
                ..Default::default()
            },
            RTPCodecType::Video,
        )?;
    }
    Ok(media)
}

fn init(direction: Direction) -> Option<RTCRtpTransceiverInit> {
    Some(RTCRtpTransceiverInit {
        direction,
        send_encodings: vec![],
    })
}

#[derive(Default, Clone, Copy)]
struct VideoClock {
    since: Option<Instant>,
    total: Duration,
}

impl VideoClock {
    fn set(&mut self, enabled: bool, at: Instant) {
        match (self.since, enabled) {
            (None, true) => self.since = Some(at),
            (Some(start), false) => {
                self.total += at.saturating_duration_since(start);
                self.since = None;
            }
            _ => {}
        }
    }

    fn elapsed(&self, at: Instant) -> Duration {
        self.total
            + self
                .since
                .map_or(Duration::ZERO, |start| at.saturating_duration_since(start))
    }
}

#[test]
fn video_clock_excludes_muted_gaps_and_includes_the_last_open_interval() {
    let start = std::time::Instant::now();
    let at = |s| start + Duration::from_secs(s);
    let mut clock = VideoClock::default();
    for (s, active) in [(1, true), (3, true), (5, false), (6, false), (9, true)] {
        clock.set(active, at(s));
    }
    assert_eq!(clock.elapsed(at(11)), Duration::from_secs(6));
}

#[derive(Default, Clone, Copy)]
struct Sharing {
    clock: VideoClock,
    generation: u64,
    enabled: bool,
    arrived: bool,
}

struct Accepted {
    profiles: Vec<String>,
    sender: Weak<RTCRtpSender>,
}

pub(crate) struct Camera {
    phone: OnceLock<Weak<RTCPeerConnection>>,
    offered: OnceLock<Vec<String>>,
    accepted: OnceLock<Accepted>,
    writer: tokio::sync::OnceCell<(String, Arc<TrackLocalStaticSample>)>,
    to_vendor: Arc<TrackLocalStaticSample>,
    sharing: watch::Sender<Sharing>,
    entered_video: watch::Sender<bool>,
    flag_pending: AtomicBool,
    ready: AtomicBool,
    ssrc: AtomicU32,
    frames: AtomicU64,
    ignored: AtomicU64,
    requests: AtomicU64,
}
impl Camera {
    pub(super) fn new(codecs: &[&str]) -> Option<Arc<Self>> {
        if !codecs.contains(&MIME_TYPE_H264) {
            return None;
        }
        Some(Arc::new(Self {
            phone: OnceLock::new(),
            offered: OnceLock::new(),
            accepted: OnceLock::new(),
            writer: tokio::sync::OnceCell::new(),
            to_vendor: Arc::new(TrackLocalStaticSample::new(
                h264(),
                "video".into(),
                "vilago-caller".into(),
            )),
            sharing: watch::Sender::new(Sharing::default()),
            entered_video: watch::Sender::new(false),
            flag_pending: AtomicBool::new(true),
            ready: AtomicBool::new(false),
            ssrc: AtomicU32::default(),
            frames: AtomicU64::default(),
            ignored: AtomicU64::default(),
            requests: AtomicU64::default(),
        }))
    }

    pub(super) fn phone_sdp(&self, sdp: &str, prefer_baseline: bool) {
        let mut ids = profiles(sdp, true);
        if prefer_baseline {
            ids.sort_by_key(|id| id != "42e01f");
        }
        if ids.is_empty() {
            println!("  peer: caller offered no compatible H.264");
        }
        let _ = self.offered.set(ids);
    }

    pub(super) fn baseline(&self) -> bool {
        self.accepted
            .get()
            .is_some_and(|a| a.profiles[0] == "42e01f")
    }

    pub(super) fn entered_video(&self) -> watch::Receiver<bool> {
        self.entered_video.subscribe()
    }

    pub(super) async fn phone_leg(
        &self,
        ice: Vec<RTCIceServer>,
        glow: bool,
    ) -> Result<Arc<RTCPeerConnection>> {
        let phone = if self.offered.get().is_some() {
            // Answering: the vendor has selected its profile already.
            let ids = self
                .accepted
                .get()
                .map(|a| &a.profiles[..1])
                .unwrap_or_default();
            let mut media = engine(ids)?;
            if glow {
                media.register_codec(super::glow::vp8(), RTPCodecType::Video)?;
            }
            peer_with_engine(ice, media).await?
        } else if glow {
            // The outgoing track supplies the single sendrecv transceiver.
            peer_connection(ice).await?
        } else {
            // Placing: the vendor does not exist until pickup. Offer the
            // stack's supported profiles, and intersect the two answers.
            let pc = peer_connection(ice).await?;
            let t = pc
                .add_transceiver_from_kind(RTPCodecType::Video, init(Direction::Recvonly))
                .await?;
            let mut codecs = t.receiver().await.get_parameters().await.codecs;
            codecs.retain(|c| {
                c.capability.mime_type == MIME_TYPE_H264
                    && profile(&c.capability.sdp_fmtp_line).is_some()
            });
            anyhow::ensure!(!codecs.is_empty(), "no H.264 codecs");
            t.set_codec_preferences(codecs).await?;
            pc
        };
        let _ = self.phone.set(Arc::downgrade(&phone));
        Ok(phone)
    }

    pub(super) fn vendor_profiles(&self) -> &[String] {
        self.offered.get().map(Vec::as_slice).unwrap_or_default()
    }

    pub(super) async fn offer(&self, pc: &Arc<RTCPeerConnection>) -> Result<Arc<RTCRtpSender>> {
        let t = pc
            .add_transceiver_from_track(self.to_vendor.clone(), init(Direction::Sendonly))
            .await?;
        Ok(t.sender().await)
    }

    pub(super) async fn answer(
        self: &Arc<Self>,
        sender: Arc<RTCRtpSender>,
        sdp: &str,
    ) -> Result<()> {
        // The unpinned H.264 track binds the first negotiated codec. Avoid
        // webrtc-rs's MIME-only fallback when profiles don't match.
        println!("  peer: vendor answer, {}", super::video_codecs(sdp));
        let profiles = profiles(sdp, false);
        if profiles.is_empty()
            || !profiles
                .iter()
                .all(|id| self.vendor_profiles().contains(id))
        {
            // The answer declined video. Remove the encoding before
            // set_remote_description attempts to bind an unsupported sender.
            sender.replace_track(None).await?;
            return Ok(());
        };
        let _ = self.accepted.set(Accepted {
            profiles,
            sender: Arc::downgrade(&sender),
        });
        let camera = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Ok((packets, _)) = sender.read_rtcp().await {
                let Some(camera) = camera.upgrade() else {
                    break;
                };
                for packet in packets {
                    if packet.as_any().is::<PictureLossIndication>() {
                        camera.keyframe(None).await;
                    } else if let Some(fir) = packet.as_any().downcast_ref::<FullIntraRequest>() {
                        if let Some(entry) = fir.fir.first() {
                            camera.keyframe(Some(entry.sequence_number)).await;
                        }
                    }
                }
            }
        });
        Ok(())
    }

    async fn keyframe(&self, fir: Option<u8>) {
        if !self.ready.load(Ordering::Acquire)
            || !self.sharing.borrow().enabled
            || self.accepted.get().is_none()
        {
            return;
        }
        let Some(phone) = self.phone.get().and_then(Weak::upgrade) else {
            return;
        };
        // A phone may be waiting for a PLI before sending its first
        // frame. Use the signalled stream until on_track identifies it.
        let mut ssrc = self.ssrc.load(Ordering::Relaxed);
        if ssrc == 0 {
            for receiver in phone.get_receivers().await {
                if receiver.kind() == RTPCodecType::Video {
                    if let Some(track) = receiver.tracks().await.first() {
                        ssrc = track.ssrc();
                        break;
                    }
                }
            }
            if ssrc == 0 {
                return;
            }
        }
        let request: Box<dyn webrtc::rtcp::packet::Packet + Send + Sync> = match fir {
            None => Box::new(PictureLossIndication {
                sender_ssrc: 0,
                media_ssrc: ssrc,
            }),
            Some(sequence_number) => Box::new(FullIntraRequest {
                sender_ssrc: 0,
                media_ssrc: 0,
                fir: vec![FirEntry {
                    ssrc,
                    sequence_number,
                }],
            }),
        };
        if phone.write_rtcp(&[request]).await.is_ok() {
            self.requests.fetch_add(1, Ordering::Relaxed);
        }
    }

    // A valid flag or the first warning consumes the check for the call.
    pub(super) fn take_missing_flag(&self) -> bool {
        self.flag_pending.swap(false, Ordering::Relaxed)
    }

    pub(super) fn muted(&self, data: &[u8]) {
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(data) else {
            return;
        };
        let Some(enabled) = v["videoEnabled"].as_bool() else {
            return;
        };
        // Once in video, muting the camera does not hide the agent.
        if enabled {
            self.entered_video.send_replace(true);
        }
        // An explicit off is a report even if it changes nothing.
        self.flag_pending.store(false, Ordering::Relaxed);
        self.sharing.send_if_modified(|s| {
            if s.enabled == enabled {
                return false;
            }
            s.generation = s.generation.wrapping_add(1);
            s.enabled = enabled;
            s.arrived = false;
            s.clock.set(
                enabled && self.ready.load(Ordering::Acquire) && self.accepted.get().is_some(),
                Instant::now(),
            );
            true
        });
    }

    /// Share time is the overlap of a negotiated Live track and the
    /// phone's camera flag. The flag stays authoritative across RTP gaps.
    pub(super) fn video_seconds(&self) -> f64 {
        self.sharing
            .borrow()
            .clock
            .elapsed(Instant::now())
            .as_secs_f64()
    }

    /// Only send instructions after session startup. Observe the latest
    /// phone state even if the channel opened before the backend did.
    pub(super) async fn watch(&self, session: &dyn Session) {
        let mut state = self.sharing.subscribe();
        // Serialize readiness with flag changes, including an early on.
        self.sharing.send_modify(|s| {
            self.ready.store(true, Ordering::Release);
            s.clock
                .set(s.enabled && self.accepted.get().is_some(), Instant::now());
        });
        let mut last = 0;
        let mut missing = false;
        loop {
            let s = *state.borrow_and_update();
            if last != s.generation {
                last = s.generation;
                missing = false;
                session.say(Say::Camera(s.enabled)).await;
                if s.enabled {
                    self.keyframe(None).await;
                }
            } else if missing && s.arrived {
                missing = false;
                session.say(Say::Camera(true)).await;
            }
            if s.enabled && !s.arrived && !missing {
                if tokio::time::timeout(Duration::from_secs(3), state.changed())
                    .await
                    .is_err()
                {
                    let current = *state.borrow();
                    if current.generation == last && !current.arrived {
                        println!("  peer: camera on, 0 video frames in 3 s");
                        session.say(Say::CameraMissing).await;
                        missing = true;
                    }
                }
            } else if state.changed().await.is_err() {
                return;
            }
        }
    }

    /// On a placed call the phone answered first. Its encoder may use
    /// any of the agreed profiles. Bind that profile once before writing
    /// the first sample, so the payload type on the Live leg matches.
    async fn writer(&self, codec: RTCRtpCodecCapability) -> Option<&TrackLocalStaticSample> {
        let accepted = self.accepted.get()?;
        if !codec.mime_type.eq_ignore_ascii_case(MIME_TYPE_H264) {
            return None;
        }
        let id = profile(&codec.sdp_fmtp_line)?;
        if !accepted.profiles.contains(&id) {
            return None;
        }
        let (bound, track) = self
            .writer
            .get_or_try_init(|| async {
                let track = if accepted.profiles[0] == id {
                    Arc::clone(&self.to_vendor)
                } else {
                    let sender = accepted.sender.upgrade().ok_or(())?;
                    let track = Arc::new(TrackLocalStaticSample::new(
                        codec,
                        "video".into(),
                        "vilago-caller".into(),
                    ));
                    sender
                        .replace_track(Some(track.clone()))
                        .await
                        .map_err(|_| ())?;
                    track
                };
                Ok::<_, ()>((id.clone(), track))
            })
            .await
            .ok()?;
        (bound == &id).then_some(track)
    }

    pub(super) async fn forward(&self, track: Arc<TrackRemote>) {
        // Start the clock at track arrival. Keep reading throughout the
        // check, even if the phone never sends a second packet.
        let frames = self.forward_frames(track);
        tokio::pin!(frames);
        if tokio::time::timeout(Duration::from_secs(5), &mut frames)
            .await
            .is_err()
        {
            if self.take_missing_flag() {
                println!("  peer: 1 video track, 0 camera state reports in 5 s");
            }
            frames.await;
        }
    }

    /// Keep the sender negotiated. In webrtc-rs 0.17 replace_track(None)
    /// drains its encodings and a later Some cannot reattach. Gate samples
    /// instead, and never carry a partial frame across a camera toggle.
    async fn forward_frames(&self, track: Arc<TrackRemote>) {
        self.ssrc.store(track.ssrc(), Ordering::Relaxed);
        self.keyframe(None).await;
        let mut frames = Frames::default();
        let mut generation = 0;
        let mut last: Option<u32> = None;
        let mut payload_type = None;
        let mut output = None;
        while let Ok((p, _)) = track.read_rtp().await {
            let state = *self.sharing.borrow();
            if !state.enabled || !self.ready.load(Ordering::Acquire) {
                if self.ignored.fetch_add(1, Ordering::Relaxed) == 0 {
                    println!("  peer: 1 video packet before sharing, discarded");
                }
                continue;
            }
            if generation != state.generation {
                frames = Frames::default();
                last = None;
                generation = state.generation;
            }
            if payload_type != Some(p.header.payload_type) {
                frames = Frames::default();
                payload_type = Some(p.header.payload_type);
                output = self.writer(track.codec().capability).await;
            }
            let Some(writer) = output else { continue };
            let Some(data) = frames.push(&p) else {
                continue;
            };
            let ts = p.header.timestamp;
            let step = last.replace(ts).map_or(3000, |prev| ts.wrapping_sub(prev));
            let duration = Duration::from_micros(step as u64 * 1_000_000 / 90_000)
                .clamp(Duration::from_millis(1), Duration::from_secs(1));
            if self.sharing.borrow().generation != generation {
                continue;
            }
            if writer
                .write_sample(&Sample {
                    data: data.into(),
                    duration,
                    ..Default::default()
                })
                .await
                .is_err()
            {
                break;
            }
            self.frames.fetch_add(1, Ordering::Relaxed);
            self.sharing.send_if_modified(|s| {
                if s.generation != generation || s.arrived {
                    return false;
                }
                s.arrived = true;
                true
            });
        }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        println!(
            "  peer: H.264 {} frames, {} gated packets, {} keyframe requests",
            self.frames.load(Ordering::Relaxed),
            self.ignored.load(Ordering::Relaxed),
            self.requests.load(Ordering::Relaxed)
        );
    }
}

/// One bounded Annex B access unit at a time (RFC 6184, mode 1).
/// A missing fragment invalidates that timestamp. No decoding, no
/// concatenation across a timestamp change and no unbounded FU buffer.
#[derive(Default)]
pub(super) struct Frames {
    timestamp: Option<u32>,
    next: u16,
    nal: Option<u8>,
    invalid: bool,
    data: Vec<u8>,
}
impl Frames {
    const LIMIT: usize = 4 * 1024 * 1024;
    pub(super) fn push(&mut self, p: &Packet) -> Option<Vec<u8>> {
        let h = &p.header;
        if self.timestamp != Some(h.timestamp) {
            *self = Self {
                timestamp: Some(h.timestamp),
                next: h.sequence_number,
                ..Default::default()
            };
        }
        if self.invalid || self.next != h.sequence_number || self.append(&p.payload).is_none() {
            self.invalid = true;
            self.data.clear();
            return None;
        }
        self.next = h.sequence_number.wrapping_add(1);
        if !h.marker {
            return None;
        }
        self.invalid = true;
        if self.nal.is_some() || self.data.is_empty() {
            return None;
        }
        Some(std::mem::take(&mut self.data))
    }

    fn unit(&mut self, data: &[u8]) -> Option<()> {
        if !(1..=23).contains(&(data.first()? & 31))
            || self.data.len() + 4 + data.len() > Self::LIMIT
        {
            return None;
        }
        self.data.extend_from_slice(&[0, 0, 0, 1]);
        self.data.extend_from_slice(data);
        Some(())
    }

    fn append(&mut self, p: &[u8]) -> Option<()> {
        let (&head, body) = p.split_first()?;
        if head & 0x80 != 0 {
            return None;
        }
        match head & 31 {
            28 => {
                let (&flags, chunk) = body.split_first()?;
                let kind = (head & 0x60) | (flags & 31);
                let start = flags & 0x80 != 0;
                let end = flags & 0x40 != 0;
                if chunk.is_empty() || (start && end) {
                    return None;
                }
                if start && self.nal.is_none() {
                    self.unit(&[kind])?;
                    self.nal = Some(kind);
                } else if start || self.nal != Some(kind) {
                    return None;
                }
                if self.data.len() + chunk.len() > Self::LIMIT {
                    return None;
                }
                self.data.extend_from_slice(chunk);
                if end {
                    self.nal = None;
                }
                Some(())
            }
            _ if self.nal.is_some() => None,
            24 => {
                let mut rest = body;
                while !rest.is_empty() {
                    let n = u16::from_be_bytes([rest[0], *rest.get(1)?]) as usize;
                    self.unit(rest.get(2..2 + n)?)?;
                    rest = &rest[2 + n..];
                }
                Some(())
            }
            _ => self.unit(p),
        }
    }
}
