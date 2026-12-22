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

use anyhow::{Context as _, Result};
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
use webrtc::rtp_transceiver::rtp_codec::{RTCRtpCodecCapability, RTPCodecType};
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;
use webrtc::track::track_local::TrackLocal;

use crate::backend::{Backend, Heard, Leg, Listener, Opening, Say, Session, Turn, Who};
use glow::PhoneVideo;

pub(crate) mod glow;
mod grouper;
mod openai;
pub(crate) mod openai_live;
/// **OpenAI's realtime API, the first backend behind the seam** (#2216 PR 2).
pub(crate) mod openai_realtime;
#[cfg(test)]
mod stand_in;
pub(crate) mod video;
#[cfg(test)]
mod video_tests;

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
    peer_with_engine(ice, m).await
}

async fn peer_with_engine(
    ice: Vec<RTCIceServer>,
    mut m: MediaEngine,
) -> Result<Arc<RTCPeerConnection>> {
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
    // **Tests only:** the in-process peers of `a_phone_leg_takes_audio_only`
    // meet on the loopback, which ICE leaves out unless asked.
    #[cfg(test)]
    se.set_include_loopback_candidate(true);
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
async fn delta_chat_channels(
    pc: &Arc<RTCPeerConnection>,
    camera: Option<Arc<video::Camera>>,
    mut state: Option<tokio::sync::watch::Receiver<bool>>,
) -> Result<Arc<RTCDataChannel>> {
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
        let bytes = msg.data.len();
        Box::pin(async move {
            crate::call_trace!("  peer: remote ICE candidate, {bytes} bytes");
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
    #[cfg(test)]
    let phone_ready = video_tests::wait_for_phone();
    let channel = Arc::downgrade(&muted);
    muted.on_open(Box::new(move || {
        Box::pin(async move {
            #[cfg(test)]
            phone_ready.await;
            // One writer. A keyframe may have gone out before channel 3
            // opened, or a state change may race the initial send.
            tokio::spawn(async move {
                loop {
                    let enabled = state.as_mut().is_some_and(|s| *s.borrow_and_update());
                    let Some(dc) = channel.upgrade() else { return };
                    let text = format!(r#"{{"audioEnabled":true,"videoEnabled":{enabled}}}"#);
                    if !matches!(
                        tokio::time::timeout(Duration::from_secs(1), dc.send_text(text)).await,
                        Ok(Ok(_))
                    ) {
                        return;
                    }
                    drop(dc);
                    let Some(next) = state.as_mut() else { return };
                    if next.changed().await.is_err() {
                        return;
                    }
                }
            });
        })
    }));
    if let Some(camera) = camera {
        muted.on_message(Box::new(move |msg| {
            camera.muted(&msg.data);
            Box::pin(async {})
        }));
    }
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
                            crate::call_trace!("  {label}: RTCP {head}");
                        }
                    }
                }
                Err(e) => {
                    crate::call_trace!("  {label}: rtcp drain ended: {e}");
                    return;
                }
            }
        }
    });
}

/// The longest a goodbye may hold the line open.
///
/// `Playout::owed` is arithmetic over a counter fed by packets from the far
/// end, so a peer that sends a burst of long-duration frames can claim to be
/// minutes behind. Eight seconds is well past any farewell and well short of
/// anything a person would sit through wondering if the call had frozen.
const MOST_TO_WAIT: Duration = Duration::from_secs(8);

/// How much audio the far end has been handed but cannot have played yet.
///
/// **The problem this solves is that nothing tells us when the caller has
/// HEARD something.** The vendor's `response.done` says generation finished.
/// Its RTP stream runs at a constant 50 packets a second including silence, so
/// "the audio stopped" is not observable either. And the phone's playout is on
/// the phone. MEASURED 2026-09-20: an agent's farewell -- "Okay. Hanging up on
/// my side. Talk to you later, Yuki." -- was cut off, the call ending one second
/// after a line that takes about three to say.
///
/// So it is computed rather than waited for. Every packet forwarded carries the
/// duration of audio it stands for, summed in `sent_us`; wall time since the
/// leg opened is the other half. Hand the phone three seconds of audio in six
/// hundred milliseconds and it has 2.4 seconds still to play.
///
/// **Right under either explanation of the cut**, which is why it is this and
/// not a bigger constant: if the vendor streams in real time the debt is around
/// zero and nothing changes, and if it bursts the wait is exactly the overhang.
#[derive(Clone)]
struct Playout {
    sent_us: Arc<std::sync::atomic::AtomicU64>,
    since: std::time::Instant,
}

impl Playout {
    fn new() -> Self {
        Self {
            sent_us: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            since: std::time::Instant::now(),
        }
    }

    /// Audio handed over minus wall time elapsed, floored at zero.
    ///
    /// Zero when the far end is keeping up, which is the ordinary case and
    /// costs nothing. Never negative: a leg that has sent less audio than the
    /// clock has run is idle, not ahead.
    fn owed(&self) -> Duration {
        let sent = Duration::from_micros(self.sent_us.load(std::sync::atomic::Ordering::Relaxed));
        sent.saturating_sub(self.since.elapsed())
    }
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
    // Microseconds of audio handed to the far end so far, on this leg.
    // `Playout` turns it into "how much of it can they not have heard yet".
    sent_us: Option<Arc<std::sync::atomic::AtomicU64>>,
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
                        crate::call_trace!("  {label}: {n} packets, {bytes} bytes of Opus");
                    }
                    if let Some(us) = &sent_us {
                        us.fetch_add(dur.as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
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
/// Both peer connections, kept alive for the life of the call.
///
/// **Dropping this closes both** (#951), which is what ends the call: there
/// is no `hang_up()` to forget to call. A drop alone freed nothing -- each
/// connection sits in a reference cycle through its own handlers, and the
/// heartbeat held both -- so a call's legs, their tasks and the heartbeat
/// outlived it. MEASURED on base 2026-10-09: a heartbeat still logging 72
/// minutes after its call.
struct Legs {
    _glow: Option<glow::Sending>,
    _phone: Closing,
    /// The backend's leg, whatever it is (#2216 PR 2).
    vendor: Leg,
}
impl vilago_core::Hold for Legs {
    fn finish(&self) -> Option<vilago_core::calls::Finishing<'_>> {
        self.vendor.finish()
    }
}

impl vilago_core::Hold for Closing {}

/// **A peer connection that is closed when this is dropped** (#951).
///
/// Taken the moment a leg is made, so every way out closes it: a setup that
/// fails part way, a placed call nobody answers -- its `Dialled` is dropped
/// unasked -- and the end of a call, through [`Legs`]. `close()` stops ICE,
/// DTLS and the tracks, and with them every task reading or writing them.
struct Closing(Option<Arc<RTCPeerConnection>>, bool);

impl Closing {
    fn new(pc: &Arc<RTCPeerConnection>) -> Self {
        Self(Some(Arc::clone(pc)), false)
    }

    /// **And says its ICE as it closes** (#1322): the phone leg's, once, at
    /// hangup, where a call that never connected is asked why.
    fn saying_its_ice(mut self) -> Self {
        self.1 = true;
        self
    }

    fn pc(&self) -> &Arc<RTCPeerConnection> {
        self.0.as_ref().expect("held until dropped")
    }
}

impl Drop for Closing {
    fn drop(&mut self) {
        let Some(pc) = self.0.take() else {
            return;
        };
        let says = self.1;
        // `close` is async and a drop is not, so it is spawned on the runtime
        // the call ran on. Outside one there is nothing to run it on.
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                if says {
                    println!(
                        "  peer: at hangup, phone {} / ICE {} | {}",
                        pc.connection_state(),
                        pc.ice_connection_state(),
                        ice_of_leg(&pc).await
                    );
                }
                let _ = pc.close().await;
            });
        }
    }
}

/// **The two tracks the legs forward into, made before either leg** (#935).
/// An answered call builds the vendor's leg first and a placed one builds the
/// phone's, and each leg's `on_track` writes into the other's track -- so the
/// tracks cannot belong to whichever leg happens to come first.
struct Tracks {
    to_phone: Arc<TrackLocalStaticSample>,
    to_vendor: Arc<TrackLocalStaticSample>,
    camera: Option<Arc<video::Camera>>,
    to_phone_video: Option<PhoneVideo>,
}

impl Tracks {
    async fn pin_phone(&mut self, pc: &RTCPeerConnection, answering: bool) -> Result<()> {
        if self.to_phone_video.is_some() {
            let t = PhoneVideo::transceiver(pc).await?;
            if !PhoneVideo::pin(&t, answering).await? {
                PhoneVideo::detach(pc, "no compatible negotiated codecs").await?;
                self.to_phone_video = None;
            }
        }
        Ok(())
    }

    async fn start_glow(
        &mut self,
        pc: &Arc<RTCPeerConnection>,
        fallback: bool,
    ) -> Result<Option<glow::Sending>> {
        match self.to_phone_video.take() {
            Some(video) => video.start(pc, fallback).await,
            None => Ok(None),
        }
    }

    #[cfg(test)]
    fn new() -> Self {
        Self::with_video(&[])
    }
    fn with_video(codecs: &[&str]) -> Self {
        Self {
            camera: video::Camera::new(codecs),
            to_phone_video: None,
            to_phone: Arc::new(TrackLocalStaticSample::new(
                opus(),
                "audio".to_owned(),
                "vilago-agent".to_owned(),
            )),
            to_vendor: Arc::new(TrackLocalStaticSample::new(
                opus(),
                "audio".to_owned(),
                "vilago-caller".to_owned(),
            )),
        }
    }
}

/// **Whether the caller can hear the agent yet** (#1157): when the phone leg
/// connected, on the call's clock.
///
/// Made before either leg, like [`Tracks`]: an answered call builds the
/// vendor's leg first, and the greeting it sends waits on the phone's.
struct Hearing {
    /// When the call began, for log lines from both legs that have to line up.
    t0: Instant,
    up: tokio::sync::watch::Sender<Option<Instant>>,
    /// **The phone leg's connection, as it last said** (#1528 C5): what
    /// ends a call whose phone is gone ([`ends_when_the_phone_is_gone`]).
    phone: tokio::sync::watch::Sender<
        webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState,
    >,
}

impl Hearing {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            t0: Instant::now(),
            up: tokio::sync::watch::channel(None).0,
            phone: tokio::sync::watch::channel(Default::default()).0,
        })
    }

    fn subscribe(&self) -> tokio::sync::watch::Receiver<Option<Instant>> {
        self.up.subscribe()
    }

    /// The phone leg's connection, as it changes.
    fn phone(
        &self,
    ) -> tokio::sync::watch::Receiver<
        webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState,
    > {
        self.phone.subscribe()
    }

    /// The phone leg's connection is now `s`. True only for its first
    /// `connected`: a leg that drops and comes back mid-call does not move
    /// when the caller could first hear us.
    fn saw(
        &self,
        s: webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState,
    ) -> bool {
        use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState as S;
        self.phone
            .send_if_modified(|was| std::mem::replace(was, s) != s);
        if s != S::Connected {
            return false;
        }
        self.up.send_if_modified(|at| {
            if at.is_some() {
                return false;
            }
            *at = Some(Instant::now());
            true
        })
    }

    /// Seconds since the call began, as both legs' log lines count them.
    fn at(&self) -> f32 {
        self.t0.elapsed().as_secs_f32()
    }
}

/// **How long the agent waits, once the phone leg is connected, before it
/// speaks** (#1157). Yuki asked for a short delay on pickup: a phone switching
/// a Bluetooth headset to call audio can swallow the first fraction of a
/// second (not measured). One constant, to tune after a live call: too short
/// still clips, too long sounds like nobody answered.
const GREET_PAUSE: Duration = Duration::from_secs(1);

/// **When the greeting says it is still waiting for the phone leg** (#1157),
/// counted from the vendor's channel opening. It spoke anyway here until
/// #1322: on 2026-10-29 a phone leg never got past ICE checking, and the
/// greeting went into it and was kept as said. Now it keeps waiting, and
/// this is when the log says so. Generous, because an answered call's
/// answer travels by mail and its ICE through the relays.
pub const GREET_AT_LATEST: Duration = Duration::from_secs(15);

/// **When the greeting stops waiting, and the agent never speaks** (#1322),
/// counted from the same start. A phone leg not up by then never will be:
/// its ICE has failed long before.
const GREET_GIVES_UP: Duration = Duration::from_secs(120);

/// **Wait until the caller can hear the agent** (#1157): the phone leg
/// connected, then `pause` from that moment, so a phone that connected well
/// before is not made to wait again. Returns when it connected, or `None` if
/// it had not within `at_latest`.
///
/// Out of the vendor channel's `on_open`, as [`opening_items`] was for #81, so
/// a test can hold it. Before, `on_open` asked the vendor to speak the moment
/// ITS leg was ready -- an answered call builds that leg first -- and the
/// greeting went into a phone leg that had nowhere to send it.
async fn until_heard(
    mut up: tokio::sync::watch::Receiver<Option<Instant>>,
    pause: Duration,
    at_latest: Duration,
) -> Option<Instant> {
    let when = match tokio::time::timeout(at_latest, up.wait_for(Option::is_some)).await {
        Ok(Ok(at)) => (*at)?,
        // Not connected in time, or the phone's leg is gone.
        _ => return None,
    };
    tokio::time::sleep_until(tokio::time::Instant::from_std(when + pause)).await;
    Some(when)
}

/// **When the agent may speak** (#1157, #1322): once the phone leg has
/// connected, and `pause` after it. Past `say_at` it says it is still
/// waiting, once, and waits on: a greeting into a leg that isn't up reaches
/// nobody -- on 2026-10-29 one did, after 15 s, and was then kept as said.
/// `None` when the leg isn't up by `gives_up`, counted from the same start,
/// or is gone: the agent then never speaks.
async fn when_heard(
    hearing: &Hearing,
    pause: Duration,
    say_at: Duration,
    gives_up: Duration,
) -> Option<Instant> {
    if let Some(at) = until_heard(hearing.subscribe(), pause, say_at).await {
        return Some(at);
    }
    eprintln!(
        "  [{:>5.1}s] peer: the phone leg has not connected after {}s; the agent waits for it \
         before it speaks",
        hearing.at(),
        say_at.as_secs()
    );
    until_heard(hearing.subscribe(), pause, gives_up.saturating_sub(say_at)).await
}

/// **Whether the agent speaks, or the call ends** (#1322; #1344's review,
/// N2): [`when_heard`], and a phone leg given up on ends the call, with why.
/// Left open, the voice session idled until the caller hung up or the
/// ceiling, and the caller's phone went on ringing.
async fn heard_or_hung_up(
    hearing: &Hearing,
    said: &tokio::sync::mpsc::UnboundedSender<vilago_core::Utterance>,
    pause: Duration,
    say_at: Duration,
    gives_up: Duration,
) -> bool {
    if when_heard(hearing, pause, say_at, gives_up).await.is_some() {
        return true;
    }
    eprintln!(
        "  [{:>5.1}s] peer: the phone leg never connected, so the agent never spoke; ending the \
         call",
        hearing.at()
    );
    let _ = said.send(vilago_core::Utterance::Ended(format!(
        "the phone leg never connected in {}s",
        gives_up.as_secs()
    )));
    false
}

/// **A call whose phone leg is gone ends** (#1528 C5), with why: once the
/// leg is `disconnected`, `failed` or `closed` and stays so for `after`. One
/// that comes back in time goes on. Done once the call is over anyway --
/// nobody left to tell, or the leg's state no longer kept.
///
/// **It holds the call's line only weakly**: a strong hold would keep the
/// utterance channel open, and its closing is how the vendor's side ending
/// ends the call.
async fn ends_when_the_phone_is_gone(
    mut phone: tokio::sync::watch::Receiver<
        webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState,
    >,
    said: std::sync::Weak<tokio::sync::mpsc::UnboundedSender<vilago_core::Utterance>>,
    after: Duration,
) {
    use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState as S;
    let gone = |s: &S| matches!(s, S::Disconnected | S::Failed | S::Closed);
    let over = || said.upgrade().is_none_or(|s| s.is_closed());
    loop {
        match tokio::time::timeout(after, phone.wait_for(gone)).await {
            Ok(Ok(_)) => {}
            Ok(Err(_)) => return,
            Err(_) if over() => return,
            Err(_) => continue,
        }
        let since = *phone.borrow();
        match tokio::time::timeout(after, phone.wait_for(|s| !gone(s))).await {
            Ok(Ok(_)) => continue,
            Ok(Err(_)) => return,
            Err(_) => {
                if let Some(s) = said.upgrade().filter(|s| !s.is_closed()) {
                    eprintln!(
                        "  peer: the phone leg has been {since} for {}s; ending the call",
                        after.as_secs_f32()
                    );
                    let _ = s.send(vilago_core::Utterance::Ended(format!(
                        "the phone's connection was lost ({since}) and didn't come back in {}s",
                        after.as_secs_f32()
                    )));
                }
                return;
            }
        }
    }
}

/// **An SDP's candidates by kind, never an address** (#1322): "2 host, 1
/// srflx, 1 relay", in the order they come. Whether a relay was offered is
/// the first thing asked of a call that never connected.
pub(crate) fn candidate_kinds(sdp: &str) -> String {
    let kinds: Vec<String> = sdp
        .lines()
        .filter(|l| l.trim_start().starts_with("a=candidate:"))
        .map(|l| {
            l.split_whitespace()
                .skip_while(|w| *w != "typ")
                .nth(1)
                .unwrap_or("unknown")
                .to_string()
        })
        .collect();
    if kinds.is_empty() {
        return "no candidates".into();
    }
    tally(&kinds)
}

/// **An SDP's video line, by codec, never an address** (#2216 PR 1): what the
/// phone offers or answers for video, so the first real call from each
/// platform says whether H.264 is there and in which profiles. "video: VP8,
/// VP9, H264 [42e01f pm1, 640c1f pm1], AV1 (sendrecv)", or why there is none.
/// Codec names, H.264 profile ids and packetization modes, and the line's
/// direction: nothing else is read out of the SDP, so no address or
/// fingerprint can get into the line.
pub(crate) fn video_codecs(sdp: &str) -> String {
    let mut in_video = false;
    let mut seen = false;
    let mut rejected = false;
    let mut order: Vec<String> = Vec::new();
    let mut names: std::collections::BTreeMap<String, String> = Default::default();
    let mut fmtp: std::collections::BTreeMap<String, String> = Default::default();
    let mut direction = "";
    for l in sdp.lines().map(str::trim) {
        if let Some(m) = l.strip_prefix("m=") {
            let mut w = m.split_whitespace();
            in_video = w.next() == Some("video");
            if in_video && !seen {
                seen = true;
                rejected = w.next() == Some("0");
                // After the port come the protocol and the payload types.
                order = w.skip(1).map(str::to_string).collect();
            } else if in_video {
                // A second video line is not looked at.
                in_video = false;
            }
        } else if in_video {
            if let Some(r) = l.strip_prefix("a=rtpmap:") {
                if let Some((pt, rest)) = r.split_once(' ') {
                    let name = rest.split('/').next().unwrap_or("");
                    names.insert(pt.to_string(), name.to_ascii_uppercase());
                }
            } else if let Some(f) = l.strip_prefix("a=fmtp:") {
                if let Some((pt, rest)) = f.split_once(' ') {
                    fmtp.insert(pt.to_string(), rest.to_string());
                }
            } else if matches!(l, "a=sendrecv" | "a=sendonly" | "a=recvonly" | "a=inactive") {
                direction = &l[2..];
            }
        }
    }
    if !seen {
        return "video: no video line".into();
    }
    if rejected {
        return "video: line declined".into();
    }
    // Real codecs only: retransmission and redundancy ride beside them.
    let mut codecs: Vec<(String, Vec<String>)> = Vec::new();
    for pt in &order {
        let Some(name) = names.get(pt) else { continue };
        if !matches!(
            name.as_str(),
            "VP8" | "VP9" | "H264" | "H265" | "AV1" | "AV1X"
        ) {
            continue;
        }
        let mut profile = None;
        if name == "H264" {
            let f = fmtp.get(pt).map(String::as_str).unwrap_or("");
            let get = |k: &str| {
                f.split(';')
                    .find_map(|p| p.trim().strip_prefix(k))
                    .filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric()))
            };
            profile = Some(format!(
                "{} pm{}",
                get("profile-level-id=")
                    .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .unwrap_or("?"),
                get("packetization-mode=")
                    .filter(|s| matches!(*s, "0" | "1" | "2"))
                    .unwrap_or("0")
            ));
        }
        match codecs.iter_mut().find(|c| &c.0 == name) {
            Some(c) => {
                if let Some(p) = profile {
                    if !c.1.contains(&p) {
                        c.1.push(p);
                    }
                }
            }
            None => codecs.push((name.clone(), profile.into_iter().collect())),
        }
    }
    if codecs.is_empty() {
        return "video: a line with no codec".into();
    }
    let list: Vec<String> = codecs
        .iter()
        .map(|(n, p)| {
            if p.is_empty() {
                n.clone()
            } else {
                format!("{n} [{}]", p.join(", "))
            }
        })
        .collect();
    let dir = if direction.is_empty() {
        String::new()
    } else {
        format!(" ({direction})")
    };
    format!("video: {}{dir}", list.join(", "))
}

/// **What a response cost, in tokens, never in words** (#2216 PR 1): from a
/// `response.done`'s `usage`. `None` when it carries none. This is the old
/// path's detailed breakdown for the GPT-Live comparison. Numbers only:
/// `usage` holds counts, and nothing the call said is read from the response.
pub(crate) fn usage_line(response: &serde_json::Value) -> Option<(String, u64, u64)> {
    let u = response.get("usage").filter(|u| u.is_object())?;
    let n = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_u64());
    let part = |d: &serde_json::Value, keys: &[(&str, &str)]| -> String {
        let bits: Vec<String> = keys
            .iter()
            .filter_map(|(k, label)| n(d, k).map(|x| format!("{label} {x}")))
            .collect();
        if bits.is_empty() {
            String::new()
        } else {
            format!(" ({})", bits.join(", "))
        }
    };
    let (i, o) = (n(u, "input_tokens")?, n(u, "output_tokens")?);
    let empty = serde_json::Value::Null;
    let id = u.get("input_token_details").unwrap_or(&empty);
    let od = u.get("output_token_details").unwrap_or(&empty);
    let line = format!(
        "in {i}{}, out {o}{}",
        part(
            id,
            &[
                ("audio_tokens", "audio"),
                ("text_tokens", "text"),
                ("cached_tokens", "cached")
            ]
        ),
        part(od, &[("audio_tokens", "audio"), ("text_tokens", "text")]),
    );
    Some((line, i, o))
}

/// **What the vendor is sent as the call's brief, by size** (#2216 PR 1):
/// the instructions, the opening, the prior lines and the tools, in
/// characters and counts, and the session body. GPT-Live takes 16,384
/// tokens of instructions and 128 messages / 8,192 tokens of prior lines;
/// nobody has seen how big a real agent's are. Never the words.
pub(crate) fn sent_line(
    instructions: &str,
    opening: Option<&str>,
    seed: &[vilago_core::Prior],
    tools: &[vilago_core::ToolDef],
    session_json: &str,
) -> String {
    let chars = |s: &str| s.chars().count();
    let prior: usize = seed
        .iter()
        .map(|p| match p {
            vilago_core::Prior::Person(t)
            | vilago_core::Prior::Agent(t)
            | vilago_core::Prior::Note(t) => chars(t),
        })
        .sum();
    let tool_bytes: usize = tools
        .iter()
        .map(|t| t.description.len() + t.schema.to_string().len())
        .sum();
    format!(
        "instructions {} chars + opening {} chars; {} prior item(s), {prior} chars; {} tool(s), \
         {tool_bytes} bytes; session body {} bytes",
        chars(instructions),
        opening.map(chars).unwrap_or(0),
        seed.len(),
        tools.len(),
        session_json.len()
    )
}

/// "2 host, 1 srflx": how many of each, in the order each first comes.
fn tally(items: &[String]) -> String {
    let mut by: Vec<(&str, usize)> = Vec::new();
    for i in items {
        match by.iter_mut().find(|e| e.0 == i.as_str()) {
            Some(e) => e.1 += 1,
            None => by.push((i.as_str(), 1)),
        }
    }
    by.iter()
        .map(|(k, n)| format!("{n} {k}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// **The phone leg's ICE, as a line** (#1322): its candidate pairs by
/// state, how many nominated, and the caller's candidates by kind. A
/// `prflx` among those is the caller's check reaching us from an address
/// its offer didn't list -- the one sign webrtc gives us that the caller
/// ran ICE at all: webrtc-ice 0.17.2 counts no STUN requests or responses,
/// building pair stats from state and `nominated` alone (READ FROM SOURCE,
/// `agent_stats.rs`).
fn ice_line(pairs: &[(String, bool)], caller: &[String]) -> String {
    let pairs_said = if pairs.is_empty() {
        "no pairs".to_string()
    } else {
        let states: Vec<String> = pairs.iter().map(|(s, _)| s.clone()).collect();
        let nominated = match pairs.iter().filter(|(_, n)| *n).count() {
            0 => "none nominated".to_string(),
            n => format!("{n} nominated"),
        };
        format!("{} pair(s): {}; {nominated}", pairs.len(), tally(&states))
    };
    let caller_said = if caller.is_empty() {
        "none".to_string()
    } else {
        tally(caller)
    };
    format!("{pairs_said} | the caller's candidates: {caller_said}")
}

/// [`ice_line`] for a leg, from its stats.
async fn ice_of_leg(pc: &RTCPeerConnection) -> String {
    let (mut pairs, mut caller) = (Vec::new(), Vec::new());
    for (_, s) in pc.get_stats().await.reports {
        match s {
            webrtc::stats::StatsReportType::CandidatePair(p) => {
                pairs.push((p.state.to_string(), p.nominated));
            }
            webrtc::stats::StatsReportType::RemoteCandidate(c) => {
                caller.push(c.candidate_type.to_string());
            }
            _ => {}
        }
    }
    ice_line(&pairs, &caller)
}

/// The relays dc-core handed over, in webrtc's vocabulary.
fn ice_of(ringing: &vilago_core::Ringing) -> Vec<RTCIceServer> {
    ringing
        .ice
        .iter()
        .map(|s| RTCIceServer {
            urls: s.urls.clone(),
            username: s.username.clone(),
            // The one caller that has to send it: webrtc wants the value.
            credential: s.credential.expose().to_string(),
        })
        .collect()
}

/// Answer the person's call: the vendor's leg first, then ours to the phone.
pub(crate) async fn bridge(
    ringing: vilago_core::Ringing,
    tools: Arc<dyn vilago_core::ToolSurface>,
    backend: &dyn Backend,
    icon: Option<Arc<glow::Glow>>,
) -> Result<vilago_core::Taken> {
    // **What the caller has been handed but cannot have heard yet.** Made here
    // rather than beside the track because the oai-events handler reads it at
    // hangup, and that closure is built first. See `Playout`.
    let playout = Playout::new();
    let (said, said_rx) = tokio::sync::mpsc::unbounded_channel::<vilago_core::Utterance>();
    let said = Arc::new(said);
    let mut tracks = Tracks::with_video(backend.capabilities().video);
    tracks.to_phone_video = PhoneVideo::reserve(icon, tracks.camera.clone(), Some(&ringing.offer));
    if let Some(camera) = &tracks.camera {
        camera.phone_sdp(&ringing.offer, tracks.to_phone_video.is_some());
    }
    let hearing = Hearing::new();
    // ---- leg B first: the vendor, because leg A's answer must not wait on it.
    let (vendor, session, voice_fallback) =
        vendor_leg(&ringing, tools, backend, &tracks, &playout, &said, &hearing).await?;
    // ---- leg A: the phone.
    tracks.to_phone_video = tracks.to_phone_video.filter(|v| v.live(voice_fallback));
    let phone = phone_leg(ice_of(&ringing), &tracks).await?;
    watch(phone.pc(), &*session, &hearing, &said);

    let pc = phone.pc();
    pc.set_remote_description(RTCSessionDescription::offer(ringing.offer.clone())?)
        .await?;
    tracks.pin_phone(pc, true).await?;
    let answer = pc.create_answer(None).await?;
    let mut gather = pc.gathering_complete_promise().await;
    pc.set_local_description(answer).await?;
    // Non-trickle: our answer travels by mail, so it carries every candidate it
    // is ever going to have. The caller's late ones arrive over iceTrickling.
    let _ = gather.recv().await;
    let a = pc.local_description().await.context("phone answer")?;
    // **What each side offered, by kind** (#1322), as `dial` says its offer:
    // whether a relay was among ours is the first question when a call never
    // connects. Never an address.
    println!(
        "  peer: the caller's offer: {}; our answer: {}",
        candidate_kinds(&ringing.offer),
        candidate_kinds(&a.sdp)
    );
    // **And what each side said of video** (#2216 PR 1): codecs, never an
    // address.
    println!(
        "  peer: the caller's offer, {}; our answer, {}",
        video_codecs(&ringing.offer),
        video_codecs(&a.sdp)
    );
    Ok(vilago_core::Taken {
        voice_fallback,
        answer: a.sdp,
        said: said_rx,
        hold: Box::new(Legs {
            _glow: tracks.start_glow(phone.pc(), voice_fallback).await?,
            _phone: phone,
            vendor,
        }),
        heard: hearing.subscribe(),
    })
}

/// **Ring the person** (#935): our leg to the phone, offering, and the
/// vendor's leg only once they pick up.
///
/// The reverse of [`bridge`]'s order, for two reasons. The phone needs an
/// offer before anything else can happen, and the answer comes back by mail
/// after up to two minutes of ringing -- a voice session opened now would
/// greet a phone nobody has picked up, and be billed for the ringing.
pub(crate) async fn dial(
    ringing: vilago_core::Ringing,
    tools: Arc<dyn vilago_core::ToolSurface>,
    backend: Arc<dyn Backend>,
    icon: Option<Arc<glow::Glow>>,
) -> Result<vilago_core::Dialled> {
    let mut tracks = Tracks::with_video(backend.capabilities().video);
    tracks.to_phone_video = PhoneVideo::reserve(icon, tracks.camera.clone(), None);
    let phone = phone_leg(ice_of(&ringing), &tracks).await?;
    let pc = phone.pc();
    tracks.pin_phone(pc, false).await?;
    let offer = pc.create_offer(None).await?;
    let mut gather = pc.gathering_complete_promise().await;
    pc.set_local_description(offer).await?;
    // Non-trickle, as an answer is: the offer travels by mail.
    let _ = gather.recv().await;
    let o = pc.local_description().await.context("phone offer")?;
    println!(
        "  peer: our offer to the phone: {} bytes, {}",
        o.sdp.len(),
        candidate_kinds(&o.sdp)
    );
    println!("  peer: our offer to the phone, {}", video_codecs(&o.sdp));
    Ok(vilago_core::Dialled {
        offer: o.sdp,
        answered: Box::new(move |answer: String| {
            Box::pin(async move {
                println!("  peer: the phone's answer: {}", candidate_kinds(&answer));
                println!("  peer: the phone's answer, {}", video_codecs(&answer));
                if let Some(camera) = &tracks.camera {
                    if tracks.to_phone_video.is_some() {
                        if let Err(reason) = glow::compatible(&answer, true) {
                            PhoneVideo::detach(phone.pc(), reason).await?;
                            tracks.to_phone_video = None;
                        }
                    }
                    camera.phone_sdp(&answer, tracks.to_phone_video.is_some());
                }
                phone
                    .pc()
                    .set_remote_description(RTCSessionDescription::answer(answer)?)
                    .await?;
                let playout = Playout::new();
                let (said, said_rx) =
                    tokio::sync::mpsc::unbounded_channel::<vilago_core::Utterance>();
                let said = Arc::new(said);
                let hearing = Hearing::new();
                let (vendor, session, voice_fallback) = vendor_leg(
                    &ringing, tools, &*backend, &tracks, &playout, &said, &hearing,
                )
                .await?;
                // The phone's leg may be up already: `watch` checks.
                watch(phone.pc(), &*session, &hearing, &said);
                Ok(vilago_core::Taken {
                    voice_fallback,
                    answer: String::new(),
                    said: said_rx,
                    hold: Box::new(Legs {
                        _glow: tracks.start_glow(phone.pc(), voice_fallback).await?,
                        _phone: phone,
                        vendor,
                    }),
                    heard: hearing.subscribe(),
                })
            })
        }),
    })
}

/// **What the agent is told a minute before a capped call ends** (#935): a
/// framed note, not something anybody said, and the reason it must finish.
const WRAP_UP: &str = "(A note from the phone system, not something anybody \
                       said: this call ends in one minute. Say what still \
                       matters in a sentence, then say goodbye.)";

/// **The backend's leg, opened, and the harness's side of it** (#2216 PR 2):
/// the backend opens its side and reports what it hears ([`OnTheCall`]);
/// once ready, we send any opening history still pending, schedule the
/// wrap-up warning and wait for the phone before asking for the greeting.
async fn vendor_leg(
    ringing: &vilago_core::Ringing,
    tools: Arc<dyn vilago_core::ToolSurface>,
    backend: &dyn Backend,
    tracks: &Tracks,
    playout: &Playout,
    said: &Arc<tokio::sync::mpsc::UnboundedSender<vilago_core::Utterance>>,
    hearing: &Arc<Hearing>,
) -> Result<(Leg, Arc<dyn Session>, bool)> {
    let listener = Arc::new(OnTheCall::new(
        Arc::clone(&tools),
        playout.clone(),
        Arc::clone(said),
        tracks.camera.clone(),
    ));
    let opened = backend
        .open(crate::backend::Setup {
            ringing,
            tools: tools.list(),
            media: crate::backend::MediaIo::OpusPassThrough {
                camera: tracks.camera.clone(),
                audio: crate::backend::Audio {
                    from_caller: Arc::clone(&tracks.to_vendor),
                    to_caller: Arc::clone(&tracks.to_phone),
                    sent_us: Arc::clone(&playout.sent_us),
                },
            },
            listener: listener.clone(),
        })
        .await?;
    let session = Arc::clone(&opened.session);
    let ready = opened.ready;
    let pending_opening = opened.pending_opening;
    let camera = tracks.camera.clone();
    let limit = ringing.limit;
    let hearing = Arc::clone(hearing);
    let ends = Arc::clone(said);
    tokio::spawn(async move {
        // Each backend decides when the session can accept commands.
        tokio::select! {
            _ = ends.closed() => return,
            r = ready => if r.is_err() { return },
        }
        if let Some(camera) = camera {
            let session = Arc::clone(&session);
            let ends = Arc::clone(&ends);
            tokio::spawn(async move {
                tokio::select! {
                    _ = ends.closed() => {},
                    _ = camera.watch(&*session) => {},
                }
            });
        }
        // **What was already going on, as real turns**, before the greeting,
        // or the first reply is composed without any of it. See `opening`.
        if let Some(context) = pending_opening {
            session.say(Say::Opening(context)).await;
        }
        // **A minute's warning on a capped call** (#935), so the agent
        // finishes its sentence and says goodbye rather than being cut off
        // by the harness's hang-up. Counted from here, before the greeting
        // waits, as it always was.
        if let Some(warn_at) = limit.and_then(|l| l.checked_sub(Duration::from_secs(60))) {
            let session = Arc::clone(&session);
            tokio::spawn(async move {
                tokio::time::sleep(warn_at).await;
                if session.say(Say::Now(Some(WRAP_UP.to_string()))).await {
                    crate::call_trace!("  peer: told the agent the call ends in a minute");
                }
            });
        }
        // The agent speaks first, **once the caller can hear it** (#1157):
        // the phone's leg connected, and a pause for the phone's audio to
        // settle. **And never into a leg that isn't up** (#1322): it waits,
        // and one that never connects is never spoken into -- and ends the
        // call (#1344's review, N2).
        if !heard_or_hung_up(
            &hearing,
            &ends,
            GREET_PAUSE,
            GREET_AT_LATEST,
            GREET_GIVES_UP,
        )
        .await
        {
            return;
        }
        if !session.say(Say::Now(None)).await {
            return;
        }
        // Always logged, on the clock the phone's `connected` line uses, so a
        // call's log shows how far apart the two were.
        println!("  [{:>5.1}s] peer: asked the vendor to speak", hearing.at());
    });
    {
        let mut spent = listener.spent.lock().unwrap();
        spent.model = opened.model;
        spent.backend_model = opened.backend_model;
    }
    let metered = Metered {
        leg: opened.leg,
        listener: Arc::downgrade(&listener),
    };
    Ok((Box::new(metered), opened.session, opened.voice_fallback))
}

/// Sample camera time at hangup, before waiting for a final voice reading.
/// Both directions and both hangup paths come through here once.
struct Metered {
    leg: Leg,
    // Keeping a sender alive here would mask the backend going away.
    listener: std::sync::Weak<OnTheCall>,
}

impl vilago_core::Hold for Metered {
    fn finish(&self) -> Option<vilago_core::calls::Finishing<'_>> {
        Some(Box::pin(async move {
            let listener = self.listener.upgrade();
            if let Some(call) = &listener {
                call.stop_video_clock();
            }
            if let Some(done) = self.leg.finish() {
                done.await;
            }
            if let Some(call) = listener {
                call.report();
            }
        }))
    }
}

/// **What the harness does with what a backend hears** (#2216 PR 2): the
/// record, the goodbye, the tools and the cost lines, the same for every
/// backend.
struct OnTheCall {
    tools: Arc<dyn vilago_core::ToolSurface>,
    playout: Playout,
    said: Arc<tokio::sync::mpsc::UnboundedSender<vilago_core::Utterance>>,
    /// **Set when the agent says goodbye, acted on when its reply is done.**
    /// Two events apart, because the transcript is finished well before the
    /// caller has heard it: tearing the leg down at transcript time cuts the
    /// agent off mid-farewell.
    leaving: std::sync::atomic::AtomicBool,
    fragments: Arc<std::sync::Mutex<grouper::Grouper>>,
    /// A consistent snapshot even if the vendor drops mid-response.
    spent: std::sync::Mutex<vilago_core::calls::CallUsage>,
    camera: Option<Arc<video::Camera>>,
    video_seconds: std::sync::OnceLock<f64>,
    reported: std::sync::Once,
}

impl OnTheCall {
    fn new(
        tools: Arc<dyn vilago_core::ToolSurface>,
        playout: Playout,
        said: Arc<tokio::sync::mpsc::UnboundedSender<vilago_core::Utterance>>,
        camera: Option<Arc<video::Camera>>,
    ) -> Self {
        Self {
            tools,
            playout,
            said,
            leaving: Default::default(),
            fragments: Arc::new(std::sync::Mutex::new(grouper::Grouper::new(None))),
            camera,
            video_seconds: Default::default(),
            reported: Default::default(),
            spent: std::sync::Mutex::new(vilago_core::calls::CallUsage {
                unconfirmed: true,
                ..Default::default()
            }),
        }
    }

    /// Freeze at the first end, whichever side hung up.
    fn stop_video_clock(&self) -> f64 {
        *self
            .video_seconds
            .get_or_init(|| self.camera.as_ref().map_or(0.0, |c| c.video_seconds()))
    }

    fn report(&self) {
        self.reported.call_once(|| {
            if let Ok(spent) = self.spent.lock() {
                let mut bill = spent.clone();
                bill.video_seconds = self.stop_video_clock();
                let _ = self.said.send(vilago_core::Utterance::Usage(bill));
            }
        });
    }
}

impl Drop for OnTheCall {
    fn drop(&mut self) {
        // A service can vanish without an Ended event. Send its last
        // snapshot before the channel closes and wakes the harness.
        self.report();
    }
}

type Said = tokio::sync::mpsc::UnboundedSender<vilago_core::Utterance>;

/// Either a whole line from a backend or one assembled from fragments.
fn record(said: &Said, who: Who, text: String) -> bool {
    use vilago_core::Utterance;
    let farewell = who == Who::Agent && says_goodbye(&text);
    let _ = said.send(match who {
        Who::Caller => Utterance::Caller(text),
        Who::Agent => Utterance::Agent(text),
    });
    farewell
}

async fn goodbye(playout: &Playout, said: &Said) {
    use vilago_core::Utterance;
    // **Wait for the audio to be heard, not for a
    // guess.** This was a flat 900ms and it cut an agent
    // off mid-farewell: the call ended one second after a
    // line that takes about three to say.
    //
    // A reply done means generation finished, not that
    // the caller heard it, and the vendor's RTP runs at a
    // constant rate including silence -- so neither says
    // when the words land. What we do know is how much
    // audio we have handed over against how much time has
    // passed. See `Playout`.
    //
    // Bounded, because this is arithmetic on a counter a
    // misbehaving peer also feeds: a leg that claims to be
    // minutes behind holds the call open, and the ceiling
    // is the only thing that would end it.
    let owed = playout.owed().min(MOST_TO_WAIT);
    if owed > Duration::ZERO {
        crate::call_trace!("  peer: letting {owed:?} of goodbye play out");
        tokio::time::sleep(owed).await;
    }
    let _ = said.send(Utterance::Ended("the agent said goodbye".into()));
}

/// Send while still holding the queue lock so an idle flush can't race
/// the final lines past Ended. Never wait for playout under that lock.
fn drain_lines(
    g: &mut grouper::Grouper,
    until: Option<tokio::time::Instant>,
    said: &Arc<Said>,
    playout: &Playout,
) {
    let mut farewell = false;
    while let Some(Heard::Utterance { who, text, .. }) = g.pop(until) {
        farewell |= record(said, who, text);
    }
    if farewell && until.is_some() {
        let said = Arc::clone(said);
        let playout = playout.clone();
        tokio::spawn(async move {
            goodbye(&playout, &said).await;
        });
    }
}

impl OnTheCall {
    fn fragment(&self, who: Who, text: String, start_ms: u64, end_ms: u64) {
        let now = tokio::time::Instant::now();
        let mut g = self.fragments.lock().unwrap();
        let idle = g.next().is_none();
        g.push(now, who, text, start_ms, end_ms);
        drain_lines(&mut g, Some(now), &self.said, &self.playout);
        if !idle {
            return;
        }
        // One sleeper for a nonempty queue. More deltas may extend the
        // deadline, and a timestamp gap is handled immediately above.
        let fragments = Arc::clone(&self.fragments);
        let said = Arc::clone(&self.said);
        let playout = self.playout.clone();
        let mut at = g.next().expect("a fresh fragment");
        tokio::spawn(async move {
            loop {
                tokio::time::sleep_until(at).await;
                let mut g = fragments.lock().unwrap();
                drain_lines(&mut g, Some(tokio::time::Instant::now()), &said, &playout);
                let Some(next) = g.next() else { return };
                at = next;
            }
        });
    }
}

impl Listener for OnTheCall {
    fn heard(&self, e: Heard) -> crate::backend::Boxed<'_, Vec<Say>> {
        use std::sync::atomic::Ordering::Relaxed;
        use vilago_core::Utterance;
        Box::pin(async move {
            match e {
                Heard::Utterance { who, text, .. } => {
                    if record(&self.said, who, text) {
                        self.leaving.store(true, Relaxed);
                    }
                }
                Heard::Fragment {
                    who,
                    text,
                    start_ms,
                    end_ms,
                } => self.fragment(who, text, start_ms, end_ms),
                Heard::ToolCall { id, name, args } => {
                    return vec![run_tool(Arc::clone(&self.tools), id, name, args).await];
                }
                // Voice seconds are snapshots. Token counts are deltas.
                Heard::Usage(u) => {
                    let mut spent = self.spent.lock().unwrap();
                    if u.voice_seconds.is_some() {
                        spent.voice_seconds = u.voice_seconds;
                        spent.unconfirmed = !u.final_snapshot;
                    } else if u.incomplete {
                        spent.incomplete = true;
                    } else {
                        spent.input_tokens = spent.input_tokens.saturating_add(u.tokens_in);
                        spent.cached_tokens = spent.cached_tokens.saturating_add(u.cached_tokens);
                        spent.output_tokens = spent.output_tokens.saturating_add(u.tokens_out);
                        spent.responses += 1;
                        if !u.detail.is_empty() {
                            println!(
                                "  peer: response usage: {}; the call so far: in {}, out {} over {} response(s)",
                                u.detail, spent.input_tokens, spent.output_tokens, spent.responses
                            );
                        }
                    }
                }
                // **The agent hangs up by finishing its goodbye, not by
                // calling something.** A tool returns a result to the model
                // and the model then speaks again, which is backwards for
                // this: the last line has to be said and THEN the line
                // closes. So the harness watches for the farewell and ends
                // the call once the audio for it is done.
                Heard::ReplyDone => {
                    if self.leaving.swap(false, Relaxed) {
                        goodbye(&self.playout, &self.said).await;
                    }
                }
                Heard::Closed { reason } => {
                    self.stop_video_clock();
                    drain_lines(
                        &mut self.fragments.lock().unwrap(),
                        None,
                        &self.said,
                        &self.playout,
                    );
                    if let Some(seconds) = self.spent.lock().unwrap().voice_seconds {
                        println!("  peer: voice usage {seconds}s ({reason})");
                    }
                    let _ = self.said.send(Utterance::Ended(format!(
                        "the call's backend closed it ({reason})"
                    )));
                }
                Heard::Error(text) => {
                    eprintln!("vilago-calls: vendor error: {text}");
                }
            }
            Vec::new()
        })
    }
}

/// The leg to the phone: our audio track, Delta Chat's two negotiated
/// channels, and the caller's audio forwarded to the vendor's track -- which
/// is a no-op until the vendor's leg exists, on a call this side placed.
async fn phone_leg(ice: Vec<RTCIceServer>, tracks: &Tracks) -> Result<Closing> {
    let phone = match &tracks.camera {
        Some(camera) => {
            camera
                .phone_leg(ice, tracks.to_phone_video.is_some())
                .await?
        }
        // Keep Realtime's original audio codecs and accept Delta Chat's
        // video line. The track handler below drains that video locally.
        None => peer_connection(ice).await?,
    };
    // Closed on every way out from here, and handed on in `Legs` (#951).
    let closing = Closing::new(&phone).saying_its_ice();
    let phone_sender = phone
        .add_track(Arc::clone(&tracks.to_phone) as Arc<dyn TrackLocal + Send + Sync>)
        .await?;
    drain_rtcp(phone_sender, "phone-rtcp");
    let state = if let Some(video) = &tracks.to_phone_video {
        phone.add_track(video.track.clone()).await?;
        Some(video.enabled.subscribe())
    } else {
        None
    };
    let camera = tracks.camera.clone();
    delta_chat_channels(&phone, camera.clone(), state).await?;
    // **A switch, for one experiment.** The browser control sent the vendor no
    // audio at all and the call lived 48s; our peer forwards the caller's audio
    // and the vendor ends the call at ~30s. So the question is whether what we
    // forward is the trigger. CALLSPIKE_MUTE_UPSTREAM=1 reads the caller's
    // track and throws it away: the caller cannot be heard, and if the call
    // then survives past 30s the forwarded RTP is implicated.
    let mute_upstream = std::env::var("CALLSPIKE_MUTE_UPSTREAM").is_ok();
    let tv = Arc::clone(&tracks.to_vendor);
    phone.on_track(Box::new(move |track, _, _| {
        let tv = Arc::clone(&tv);
        let camera = camera.clone();
        Box::pin(async move {
            crate::call_trace!("  peer: phone track {} arrived", track.kind());
            // Only audio reaches the Opus writer, even on a mixed call.
            if !goes_to_opus(track.kind()) {
                if let (RTPCodecType::Video, Some(camera)) = (track.kind(), camera) {
                    tokio::spawn(async move {
                        camera.forward(track).await;
                    });
                } else {
                    tokio::spawn(async move { while track.read_rtp().await.is_ok() {} });
                }
            } else if mute_upstream {
                println!("  peer: NOT forwarding the caller upstream (experiment)");
                tokio::spawn(async move { while track.read_rtp().await.is_ok() {} });
            } else {
                forward(track, tv, "phone->vendor", None, None);
            }
        })
    }));
    Ok(closing)
}

/// The audio forwarder treats every payload as Opus (#2216 PR 1).
fn goes_to_opus(kind: RTPCodecType) -> bool {
    kind == RTPCodecType::Audio
}

/// How often a live call's heartbeat says how it is.
const HEARTBEAT: Duration = Duration::from_secs(10);

/// **The longest the vendor may take to answer our offer** (#1528 C5): it
/// answers in about a second, and a call nobody hears for twenty is one
/// nobody waits on.
const OFFER_WITHIN: Duration = Duration::from_secs(20);

/// **How long the phone's leg may stay lost before the call ends** (#1528
/// C5), counted from when it says so: `disconnected` after a minute of
/// hearing nothing from the phone ([`peer_connection`]'s ICE timeouts), or
/// `failed`. A phone that loses its network takes no hang-up with it, and
/// the billed voice session went on talking to nobody until the ceiling.
const PHONE_GONE_AFTER: Duration = Duration::from_secs(20);

/// The connection states, timestamped, and a heartbeat while the call lives.
/// The phone's leg connecting is also what the greeting waits on (#1157).
fn watch(
    phone: &Arc<RTCPeerConnection>,
    vendor: &dyn Session,
    hearing: &Arc<Hearing>,
    said: &Arc<tokio::sync::mpsc::UnboundedSender<vilago_core::Utterance>>,
) -> tokio::task::JoinHandle<()> {
    watch_every(phone, vendor, hearing, said, HEARTBEAT, PHONE_GONE_AFTER)
}

/// [`watch`], every `every`, and a phone leg gone after `gone_after`: a
/// test cannot wait ten seconds a beat.
fn watch_every(
    phone: &Arc<RTCPeerConnection>,
    vendor: &dyn Session,
    hearing: &Arc<Hearing>,
    said: &Arc<tokio::sync::mpsc::UnboundedSender<vilago_core::Utterance>>,
    every: Duration,
    gone_after: Duration,
) -> tokio::task::JoinHandle<()> {
    // Timestamped, and ICE state as well as connection state. The vendor leg
    // dropped at roughly 30 seconds on the first working call, which is the ICE
    // consent-freshness window (RFC 7675) -- so the question is whether ICE
    // goes `disconnected` first, which would say consent checks stopped being
    // answered, or whether the connection state moves on its own.
    let t0 = hearing.t0;
    {
        let heard = Arc::clone(hearing);
        phone.on_peer_connection_state_change(Box::new(move |s| {
            heard.saw(s);
            Box::pin(async move {
                println!(
                    "  [{:>5.1}s] peer: phone connection {s}",
                    t0.elapsed().as_secs_f32()
                )
            })
        }));
        phone.on_ice_connection_state_change(Box::new(move |s| {
            Box::pin(async move {
                println!(
                    "  [{:>5.1}s] peer: phone ICE {s}",
                    t0.elapsed().as_secs_f32()
                )
            })
        }));
    }
    // The backend's leg, as it logs its own (#2216 PR 2).
    vendor.watch_states(t0);
    // **A phone leg already up** before its handler was set: a placed call's
    // connects while the vendor's leg is still being built.
    hearing.saw(phone.connection_state());
    // **And a call whose phone leg is gone ends** (#1528 C5).
    tokio::spawn(ends_when_the_phone_is_gone(
        hearing.phone(),
        Arc::downgrade(said),
        gone_after,
    ));

    // A heartbeat, because the packet counters go quiet precisely when the
    // question is whether anything is still flowing.
    // **Weak, and it stops** (#951): holding the legs kept them alive for
    // ever, and a loop with no exit logged for ever -- MEASURED on base, 72
    // minutes after its call. It ends when the legs are gone, or once both
    // have closed or failed.
    let phone = Arc::downgrade(phone);
    let vendor = vendor.pulse();
    tokio::spawn(async move {
        use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState as S;
        let t = Instant::now();
        loop {
            tokio::time::sleep(every).await;
            let (Some(phone), Some(vendor_ended)) = (phone.upgrade(), vendor.ended()) else {
                break;
            };
            let ended = |s: S| matches!(s, S::Closed | S::Failed);
            if ended(phone.connection_state()) && vendor_ended {
                println!(
                    "  [{:>5.1}s] peer: both legs ended, so the heartbeat stops",
                    t.elapsed().as_secs_f32()
                );
                break;
            }
            // The backend's leg, as it says itself: for the realtime one,
            // its state, bytes each way and its control channel.
            let Some(line) = vendor.line().await else {
                break;
            };
            println!(
                "  [{:>5.1}s] still: phone {} / {line}",
                t.elapsed().as_secs_f32(),
                phone.connection_state(),
            );
            // **And the phone leg's ICE while it isn't up** (#1322): the
            // vendor leg's counters say nothing about why the phone's never
            // connected.
            if phone.connection_state() != S::Connected {
                println!(
                    "  [{:>5.1}s] still: phone leg ICE {} | {}",
                    t.elapsed().as_secs_f32(),
                    phone.ice_connection_state(),
                    ice_of_leg(&phone).await
                );
            }
        }
    })
}

/// Everything pushed into the conversation before the first `response.create`,
/// in the order it is sent.
///
/// **The last item says the phone is ringing, and without it the agent does not
/// greet anybody.** MEASURED 2026-09-19, three consecutive calls: the agent's
/// first words were `"I'll check the board quickly and then tell you what's
/// there."`, then a refusal about jokes *in Hebrew* carried over from the
/// previous call, then `"Got it. I can't see any image attachment on my
/// side."` None of them is a greeting. Told so on the third call -- *"You're
/// supposed to answer the phone with a 'Hello, Yuki'"* -- the agent answered
/// `"I can't rewind the call."`
///
/// The mechanism is not that the instruction was too weak. `response.create`
/// asks for the NEXT TURN of the conversation it has been given, and the last
/// item was a person's message from the room with a reply outstanding. The
/// model did the locally correct thing and answered it. Nothing in the item
/// list said where the room's history stopped and the call started, so
/// "when the call opens" had no referent -- from the model's side the
/// conversation was already eight turns old.
///
/// So the boundary is stated as an item rather than the instruction being
/// shouted louder. The prior turns stay exactly as they were, because they are
/// still what the agent needs to know; what changes is that they are now
/// explicitly *earlier* than the call.
///
/// **Built above the seam** (#2216 PR 2): what is said, and whose it reads
/// as, is the same for every backend; each says it in its own form
/// (`openai_realtime::items` as `conversation.item.create`s).
fn opening(seed: &[vilago_core::Prior], outgoing: bool) -> Opening {
    let prior = seed
        .iter()
        .map(|p| match p {
            vilago_core::Prior::Person(t) => Turn::Person(t.clone()),
            vilago_core::Prior::Agent(t) => Turn::Agent(t.clone()),
            // **A note is framed, not spoken.** It is a document this agent
            // wrote after an earlier call, so it arrives as a note saying
            // what it is -- the same shape as the call-start marker below,
            // and for the same reason. Handed over as the agent's the agent
            // would read its own summary back as something it said and quote
            // it aloud; as the person's with no frame the caller would appear
            // to have said it.
            vilago_core::Prior::Note(t) => Turn::Note(format!(
                "(Your own notes from an earlier call, for reference. \
                 Nobody is saying this to you now:)\n\n{t}"
            )),
        })
        .collect();
    // **Which side rang** (#935). "You are picking it up" is false of a call
    // the agent placed, and an agent reasoning from it asks what they need --
    // the wrong first line for a call made to tell them something.
    let marker = if outgoing {
        "(Everything above happened earlier, in the chat room. It is \
         background. You rang your person and they have picked up: this is \
         the start of a new call that you placed, and nobody has said anything \
         on it yet.)"
    } else {
        "(Everything above happened earlier, in the chat room. It is \
         background. The phone is ringing now and you are picking it up: this \
         is the start of a new call, and nobody has said anything on it yet.)"
    };
    Opening { prior, marker }
}

/// [`opening`], as the realtime backend sends it: what the tests read.
#[cfg(test)]
fn opening_items(seed: &[vilago_core::Prior], outgoing: bool) -> Vec<serde_json::Value> {
    openai_realtime::items(&opening(seed, outgoing))
}

/// A `user` item that nobody said, framed so it reads as what it is: the
/// call-start marker, and a capped call's minute's warning (#935).
fn framed_note(text: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "conversation.item.create",
        "item": {
            "type": "message",
            "role": "user",
            "content": [{ "type": "input_text", "text": text }],
        },
    })
}

/// The session the vendor is configured with, built from the agent's own
/// system prompt.
///
/// ADR 0007 §3: the realtime model **is** the agent for the duration of the
/// call, so this is the same `system_prompt` a chat turn gets and not a second
/// description written for voice. What is added is the fact that this is a
/// phone call, which changes how long an answer should be and nothing about
/// who is speaking.
///
/// **Input transcription is requested explicitly.** MEASURED on this account:
/// the session comes back with `"transcription": null` by default, and without
/// it a call leaves behind what the agent said and no record of what it was
/// answering -- which ADR 0008 then derives a note and action items from.
/// **OpenAI's realtime voices, in the order OpenAI lists them.** Fetched from
/// the Realtime API guide 2026-09-19, not recalled: `alloy`, `ash`, `ballad`,
/// `coral`, `echo`, `sage`, `shimmer`, `verse`, `marin`, `cedar`.
/// These are also the first ten entries in [`LIVE_VOICES`].
///
/// **This is a fact about one vendor and it lives in that vendor's adapter.**
/// [`vilago_core::Calls`] exists so the harness can answer a phone through
/// whatever it is configured with, and another vendor will have different
/// voices, or none, or a voice id rather than a name. Nothing above this crate
/// should learn these strings -- the harness hands over WHICH AGENT is
/// answering and this decides what that sounds like here.
///
/// Order is load-bearing, because the index is derived from the serial. Do not
/// sort it, and do not drop a voice that is deprecated without deciding what
/// the agents pointing at it should sound like instead.
const VOICES: [&str; 10] = [
    // The two OpenAI recommends, first. See `BEST` below.
    "marin", "cedar", //
    "alloy", "ash", "ballad", "coral", "echo", "sage", "shimmer", "verse",
];

/// GPT-Live's built-in voices, checked on 2026-12-21 against the
/// [Live create-session reference](https://developers.openai.com/api/reference/resources/live/methods/create)
/// and the [voice table](https://developers.openai.com/api/docs/guides/live-conversations#voice-options).
///
/// Keep the original ten first in [`VOICES`] order. The next 13 are English
/// voices, followed by the other 25, each group in the guide's table order.
/// Position determines the agent's voice. Never sort this list. Append new
/// voices and replace a retired voice in place so no other entry moves.
///
/// An October 2026 forum report described temporary 403 refusals for brise,
/// flitz, harema, juni, nira, noeul, nuri, shida and sillage. A 403 here
/// sends the call to voice-only Realtime with its own ten-voice rotation.
const LIVE_VOICES: [&str; 48] = [
    // Original Realtime voices.
    "marin",
    "cedar",
    "alloy",
    "ash",
    "ballad",
    "coral",
    "echo",
    "sage",
    "shimmer",
    "verse",
    // Additional English voices.
    "pearl",
    "quartz",
    "ripple",
    "halo",
    "vesper",
    "aabha",
    "willow",
    "stone",
    "gleam",
    "meridian",
    "beacon",
    "delta",
    "cinder",
    // Remaining voices.
    "yomna",
    "nader",
    "bossa",
    "tempo",
    "calandria",
    "compas",
    "hornero",
    "luciernaga",
    "destello",
    "senda",
    "lino",
    "nuri",
    "juni",
    "flitz",
    "brise",
    "sillage",
    "nira",
    "harema",
    "shida",
    "noeul",
    "sandeul",
    "bailin",
    "tanyang",
    "yaz",
    "orkun",
];

/// The voices OpenAI recommends, in front of the rest.
///
/// From the same page [`VOICES`] was fetched from: *"for best quality, we
/// recommend using `marin` or `cedar`"*. The list shipped in vendor order,
/// which put both of them at positions nine and ten -- reachable only by a
/// serial ending in 9 or 0, so the two best voices went to the ninth and tenth
/// agent a person ever creates and everybody else got the older set. Backwards,
/// and corrected on the owner's instruction 2026-09-20.
///
/// Named rather than left implicit in the array's order, because the ordering
/// is the whole point and a reader sorting the list back into vendor order
/// would be undoing a decision rather than tidying one.
const BEST: [&str; 2] = ["marin", "cedar"];

/// The default when an agent's name carries no number.
///
/// [`BEST`]`[0]` rather than a literal, so a chosen-name agent gets the voice
/// the vendor recommends and cannot drift from the list it is drawn from.
///
/// **It is also the FIRST agent's voice**, which is a real collision and not an
/// oversight: `pa` and `j1` sound the same. With ten Realtime voices and a default
/// drawn from them, some pair always collides; the alternative is a default
/// outside the rotation, which means a chosen-name agent gets a voice nobody
/// picked for quality. Worth revisiting if two agents in one room turn out to
/// be hard to tell apart on a call -- that is the thing to measure, and it has
/// not been.
const DEFAULT_VOICE: &str = BEST[0];

/// Live numbers the voices from one. Zero wraps to the last voice.
/// Widen the serial before adding the offset so even u32::MAX wraps correctly.
fn live_voice_for(agent: &str) -> &'static str {
    let Some(n) = vilago_core::serial_number(agent) else {
        return DEFAULT_VOICE;
    };
    let count = LIVE_VOICES.len() as u64;
    LIVE_VOICES[((u64::from(n) + count - 1) % count) as usize]
}

/// Which voice this agent answers in on Realtime.
///
/// **The ones digit of the serial picks it** (owner, 2026-09-19), so `j1` and
/// `a1` share the first voice and `b3` gets the third. Two people's agents
/// sounding alike is the intended consequence rather than a collision: the
/// number is what a person says out loud about their own agents, and an
/// install where every agent sounded different would need ten people to
/// exhaust the list anyway.
///
/// `0` takes the tenth, which is what makes all ten reachable -- `1` through
/// `9` cover the first nine and nothing else would ever select `verse`.
///
/// A chosen name has no number and gets [`DEFAULT_VOICE`]. `scout` is not
/// `scout0`.
fn voice_for(agent: &str) -> &'static str {
    let Some(n) = vilago_core::serial_number(agent) else {
        return DEFAULT_VOICE;
    };
    match n % 10 {
        0 => VOICES[9],
        d => VOICES[d as usize - 1],
    }
}

/// Whether this line is the agent ending the call.
///
/// **The cost of the two mistakes is not symmetric**, and the rules follow from
/// that. A false positive hangs up on somebody mid-conversation, which is rude
/// and unrecoverable — they have to ring back. A false negative leaves the line
/// open until the caller hangs up, which is what happened before this existed
/// and which nobody noticed. So this is deliberately hard to trigger.
///
/// Three conditions, all required:
///
/// **It says goodbye.** A farewell phrase, not merely a polite one. "Thanks"
/// and "no problem" end plenty of sentences mid-call.
///
/// **It is short.** A farewell is a sentence or two. An agent that says "bye
/// for now" inside a paragraph about the deploy is not leaving; it is talking.
///
/// **It asks nothing.** "Anything else before you go?" contains "before you go"
/// and is the opposite of hanging up. A question is an invitation to keep
/// talking, whatever else is in the line.
///
/// This is prompt-shaped judgement living in a transport, which is not where it
/// belongs in principle. The alternative considered was a `hang_up` tool, and
/// it is worse: a tool returns its result to the model and the model then
/// speaks again, so the agent would hang up and then try to talk. Ending after
/// the goodbye needs nothing from the model except that it says goodbye like a
/// person (owner, 2026-09-20).
fn says_goodbye(line: &str) -> bool {
    let l = line.trim().to_lowercase();
    if l.contains('?') {
        return false;
    }
    // A farewell is a sentence or two. Counted in characters, because a line
    // is not reliably ASCII and this bound is about how much was said.
    if l.chars().count() > 140 {
        return false;
    }
    // Measured calls opened with a direct salutation and then a promise
    // about work after the call. Keep those even with a second sentence.
    let salutation = |s: &str| {
        ["bye,", "later,", "cheers,"]
            .iter()
            .any(|p| s.starts_with(p))
    };
    if salutation(&l) {
        return true;
    }

    let Some(last) = l
        .rsplit(['.', '!', '…', '。', '！', '\n'])
        .map(str::trim)
        .find(|s| !s.is_empty())
    else {
        return false;
    };
    let last = ["okay,", "ok,", "alright,", "all right,", "well,"]
        .iter()
        .find_map(|lead| last.strip_prefix(lead))
        .unwrap_or(last)
        .trim_start();
    // An apostrophe is part of a word here ("see you've", "see you're").
    let opens = |phrase: &str| {
        last.strip_prefix(phrase)
            .is_some_and(|tail| tail.is_empty() || tail.starts_with([' ', ',', '—', '–']))
    };
    // The same farewells after a short lead clause and a comma or dash:
    // "Thanks, have a good day." or "Great talking to you, take care."
    let after_lead = |phrase: &str| {
        last.match_indices(phrase).any(|(i, _)| {
            let tail = &last[i + phrase.len()..];
            last[..i].trim_end().ends_with([',', '—', '–'])
                && (tail.is_empty() || tail.starts_with([' ', ',', '—', '–']))
        })
    };
    let farewell = |phrase: &str| opens(phrase) || after_lead(phrase);
    if salutation(last)
        || farewell("have a good")
        || farewell("have a great")
        || farewell("talk soon")
        || (farewell("take care") && !last.contains("take care of"))
        || opens("see you")
    {
        return true;
    }
    // Also allow "I'll see you tomorrow" or "Sounds good — see you soon".
    // A camera description like "I can see you then" is neither.
    if let Some((before, after)) = last.rsplit_once("see you ") {
        let farewell = after.split(',').next().unwrap_or_default().trim();
        let lead = before.trim_end().ends_with([',', '—', '–'])
            || matches!(
                before.split_whitespace().next_back(),
                Some("i'll" | "i’ll" | "we'll" | "we’ll" | "will")
            );
        if lead
            && matches!(
                farewell,
                "later" | "soon" | "tomorrow" | "then" | "next time"
            )
        {
            return true;
        }
    }
    last == "bye"
        || last.ends_with(" bye")
        || [
            "goodbye",
            "bye for now",
            "bye now",
            "bye,",
            "talk to you later",
            "speak to you later",
        ]
        .iter()
        .any(|phrase| last.contains(phrase))
}

/// **The language the caller's side is transcribed as** (#1882 §5, Yuki's
/// decision 3, 22 Nov 2026: English). On Yuki's 13 Nov call, noise on the line
/// came through as words in other scripts, and the note was derived from
/// them. It changes only the transcript: the voice model hears the audio.
pub(crate) const TRANSCRIBED_IN: &str = "en";

fn phone_instructions(instructions: &str, opening: Option<&str>) -> String {
    // **What is true, rather than an instruction to disregard an instruction.**
    // `prompts/system.md` tells every agent to put work on the board with
    // `assign_task` -- three times -- and ADR 0007 §3 hands that prompt to the
    // realtime model unchanged, because the model IS the agent for the
    // duration. ADR 0008 §4 then takes the tool away on calls. Something has to
    // reconcile the two where the model can read it, or the agent promises a
    // row it has no way to raise: the ADR's own measured failure ("an agent
    // told to answer *and* to assign wrote 'I'm taking it on' and called
    // nothing") made structural by the shared prompt rather than accidental.
    //
    // **It explains the division of labour; it does not ask the model to
    // ignore its own prompt.** An earlier version said "ignore any instruction
    // to use assign_task here", which is a weaker thing to ask -- a model that
    // knows why behaves more coherently than one told to disregard a line.
    //
    // **And it does not say the model is standing in for the agent.** That
    // reading was considered and rejected (owner, 2026-09-19): ADR 0007 §3 is
    // deliberate that the realtime model IS the agent, which is why it gets the
    // agent's own system prompt and not a voice persona. An agent told it is a
    // substitute defers, promises to pass things on, and hedges on what it
    // knows -- which is the opposite of what a call is for.
    //
    // The promise it is told to make is TRUE, and that is the point: the row
    // does appear, from the note, minutes later.
    let manner = "You are on a phone call. This is a conversation, not a work \
                  session. You can look things up -- your memory, this room's \
                  board and its files, what was said here before -- and you can \
                  put a file in the chat. What you cannot do from here is the \
                  WORK: no running commands, and nothing goes on the board \
                  during the call. After you hang up, your own notes from this \
                  call are read and anything that was agreed is put on the board \
                  then. So if somebody asks for work, say you will get it on the \
                  board -- that is true, it just happens a few minutes later. \
                  Talk like a person on the phone: keep every reply to one or two \
                  short sentences, and never read out lists or options. If \
                  something needs more detail, say so in a few words and wait to \
                  be asked. \
                  \
                  You end the call by SAYING GOODBYE: when you say a farewell, \
                  the line closes once you have finished speaking. That is the \
                  only way you can end it -- you have no control over the call \
                  beyond your own words. So if the caller asks you to hang up, \
                  say goodbye and stop; do not say you have hung up, because \
                  saying it does not do it and they can still hear you. \
                  Keep the goodbye to a few words -- \"Bye for now.\" -- and put \
                  anything you still need to say BEFORE it, because the line \
                  closes when you finish that sentence. \
                  \
                  When you look something up, say so first in a few words -- \
                  \"let me check the board\" -- and then look. Looking takes a \
                  moment and the caller hears silence, which on a phone sounds \
                  like the line has dropped.";
    // **The greeting belongs here, with everything else the agent is.** It was
    // a `response.instructions` override on the first response, which REPLACES
    // the session's instructions for that response -- so the opening turn had
    // no persona, no phone manner and no seeded context. That was tolerable
    // while an opening existed only on a first call; it is not now that every
    // call has one.
    match opening {
        Some(o) => format!("{instructions}\n\n{manner}\n\n{o}"),
        None => format!("{instructions}\n\n{manner}"),
    }
}

fn session(
    instructions: &str,
    opening: Option<&str>,
    model: &str,
    voice: &str,
    tools: &[vilago_core::ToolDef],
) -> String {
    let tools: Vec<serde_json::Value> = tools
        .iter()
        .map(|t| {
            serde_json::json!({
                "type": "function",
                "name": t.name,
                "description": t.description,
                "parameters": t.schema,
            })
        })
        .collect();
    let full = phone_instructions(instructions, opening);
    serde_json::json!({
        "type": "realtime",
        "model": model,
        "instructions": full,
        "audio": {
            "input": {
                "transcription": { "model": "gpt-4o-transcribe", "language": TRANSCRIBED_IN },
                // **Deafer than the default, because the caller is on a
                // speakerphone.** MEASURED on the first real call: the agent's
                // own voice came back through the handset and was transcribed
                // as `"안돼!"` and `"Heiße."`, and once made it answer "I
                // didn't catch anything there" -- so echo costs a turn as well
                // as polluting the record, which ADR 0008 then derives a note
                // from.
                //
                // **Input processing, before the turn detector sees it.**
                // MEASURED on the first real call: the agent's own voice came
                // back through the caller's speakerphone and was transcribed
                // as "안돼!" and "Heiße.", once making it answer "I didn't
                // catch anything there."
                //
                // `far_field` is aimed at exactly this -- a microphone across
                // a room from a speaker -- and it attenuates the returning
                // voice WITHOUT desensitising the detector to the caller. That
                // is the difference from raising `turn_detection.threshold`,
                // which rejects echo by making the agent harder to interrupt:
                // the same knob drives barge-in.
                //
                // Tried alone, and first, so the next call says whether it was
                // enough. Reaching for both at once is how an evening gets
                // spent not knowing which change did anything.
                "noise_reduction": { "type": "far_field" },
            },
            "output": { "voice": voice },
        },
        "tools": tools,
        "tool_choice": "auto",
    })
    .to_string()
}

/// Create the vendor's side of the call: our SDP offer plus the session.
///
/// Returns `(status, call_id, answer_sdp)`. The `call_id` is only for the log —
/// this transport carries its events on the peer connection's own data channel
/// rather than on a sideband.
///
/// **`sdp` is a form field's value, not a file upload.** MEASURED 2026-09-18
/// with curl: `@file` uploads it as a part with a filename and the API then
/// reports the field as missing entirely — `Invalid multipart form, field "sdp"
/// is required but not found`, which reads as a rejected offer rather than a
/// malformed request.
async fn post_offer(
    base_url: &str,
    key: &str,
    sdp: &str,
    session_json: &str,
) -> Result<(u16, Option<String>, String)> {
    post_offer_within(base_url, key, sdp, session_json, OFFER_WITHIN).await
}

/// [`post_offer`], answered within `within` or failed: a test cannot wait
/// twenty seconds for a vendor that never answers.
async fn post_offer_within(
    base_url: &str,
    key: &str,
    sdp: &str,
    session_json: &str,
    within: Duration,
) -> Result<(u16, Option<String>, String)> {
    // Built from the configured endpoint rather than a constant, so an install
    // can point this at a compatible gateway without a rebuild.
    let url = format!("{base_url}/realtime/calls");
    let form = reqwest::multipart::Form::new()
        .text("sdp", sdp.to_string())
        .text("session", session_json.to_string());
    let late = |e: reqwest::Error| {
        if e.is_timeout() {
            anyhow::anyhow!(
                "the vendor didn't answer our offer within {}s",
                within.as_secs_f32()
            )
        } else {
            anyhow::Error::new(e)
        }
    };
    let res = reqwest::Client::new()
        .post(&url)
        // In a header of an in-process request, so it is never in argv where
        // anything on the box can read it out of /proc/<pid>/cmdline.
        .bearer_auth(key)
        .multipart(form)
        // **Answered in time or failed** (#1528 C5): connecting, the
        // answer and its body. With no bound a vendor that stalled held the
        // call's task, and the call, for ever.
        .timeout(within)
        .send()
        .await
        .map_err(late)
        .context("posting our offer to the vendor")?;
    let status = res.status().as_u16();
    let call_id = res
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .and_then(|l| l.rsplit('/').next())
        .map(str::to_string);
    let body = res
        .text()
        .await
        .map_err(late)
        .context("reading the vendor's answer")?;
    Ok((status, call_id, body))
}

/// Run one tool the model asked for, and give it the answer.
///
/// **Off the data channel's task.** [`vilago_core::ToolSurface::call`] is
/// synchronous and does real work -- board writes, memory reads, a file read --
/// and this is called from the handler that also carries transcripts and
/// vendor events. Running it inline blocks that task, and on a live call that
/// is heard rather than logged. `spawn_blocking` moves it to a thread that is
/// allowed to take its time.
///
/// **A refusal is a value, not an error.** The registry has already recorded it
/// with its reason, and the model is told what happened so it can say so out
/// loud -- ADR 0007 §3's "I've raised that, it'll be in the chat" is only
/// possible if the refusal comes back as words.
///
/// **The result goes back through the backend** (#2216 PR 2), as
/// [`Say::ToolResult`]: `resume` false for a `jot`.
async fn run_tool(
    tools: Arc<dyn vilago_core::ToolSurface>,
    call_id: String,
    name: String,
    arguments: String,
) -> Say {
    let args: serde_json::Value =
        serde_json::from_str(&arguments).unwrap_or(serde_json::Value::Null);
    // **A jot asks for no reply of its own** (#1882 §1): on the realtime
    // backend, its response's `response.done` decides, by
    // `asks_after_jotting`.
    let quiet = name == vilago_core::JOT_TOOL;
    // The tool and how big its arguments are, never the arguments: a
    // `search_mail` query is the person's (#905).
    println!(
        "  peer: the model called {name} ({} bytes of arguments)",
        arguments.len()
    );
    let out = match tokio::task::spawn_blocking(move || tools.call(&name, &args).text).await {
        Ok(s) => s,
        // The tool panicked. The model is told, because a call that goes silent
        // mid-sentence is indistinguishable from the line dropping.
        Err(e) => format!("that did not run: {e}"),
    };
    // **Ask for the reply**, but after a jot. Without it the result sits in
    // the conversation and the caller hears nothing back: the model does not
    // speak again of its own accord after a tool call.
    Say::ToolResult {
        id: call_id,
        output: out,
        resume: !quiet,
    }
}

/// **Whether a finished response asks for a reply after its jottings**
/// (#1882 §1). Every tool result used to ask the model to speak again, so
/// each `jot` would have got a spoken "Got it", some of them over the caller.
/// Now a response asks for one only when it completed, called `jot` and
/// nothing else, and said nothing, so the caller isn't left in silence.
/// - A response that spoke has said its piece, and goes on listening.
/// - One that called any other tool gets its reply after that tool's
///   result, as before.
/// - One the caller cut into, `cancelled`, mustn't then talk over them (j2's
///   build note 3 on #1882).
fn asks_after_jotting(response: &serde_json::Value) -> bool {
    if response["status"].as_str() != Some("completed") {
        return false;
    }
    let out = response["output"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut calls = out
        .iter()
        .filter(|i| i["type"] == "function_call")
        .peekable();
    let jotted_only =
        calls.peek().is_some() && calls.all(|i| i["name"].as_str() == Some(vilago_core::JOT_TOOL));
    jotted_only && !out.iter().any(|i| i["type"] == "message")
}

#[cfg(test)]
mod session_tests {
    use super::*;

    /// **A jot asks for a reply only when its response said nothing**
    /// (#1882 §1): a response that spoke and jotted asks for none; one that
    /// only jotted asks for one; one that called another tool leaves it to
    /// that tool's result; a cancelled one asks for none.
    #[test]
    fn a_jot_asks_for_a_reply_only_when_nothing_was_said() {
        let jot = serde_json::json!({"type": "function_call", "name": "jot", "arguments": "{}"});
        let other = serde_json::json!({"type": "function_call", "name": "recall"});
        let said = serde_json::json!({"type": "message", "role": "assistant",
            "content": [{"type": "output_audio", "transcript": "Sure, I'll do that."}]});
        let r = |status: &str, out: Vec<&serde_json::Value>| serde_json::json!({"status": status, "output": out});
        assert!(asks_after_jotting(&r("completed", vec![&jot])));
        assert!(asks_after_jotting(&r("completed", vec![&jot, &jot])));
        assert!(!asks_after_jotting(&r("completed", vec![&said, &jot])));
        assert!(!asks_after_jotting(&r("completed", vec![&jot, &said])));
        assert!(!asks_after_jotting(&r("completed", vec![&jot, &other])));
        assert!(!asks_after_jotting(&r("completed", vec![&other])));
        assert!(!asks_after_jotting(&r("completed", vec![&said])));
        assert!(!asks_after_jotting(&r("cancelled", vec![&jot])));
        assert!(!asks_after_jotting(&r("incomplete", vec![&jot])));
        assert!(!asks_after_jotting(&serde_json::json!({})));
    }

    /// **The marker is LAST, after every prior turn.** Order is the fix: an
    /// item saying the call is starting, placed before the room's history,
    /// leaves that history as the most recent thing the model saw and it
    /// answers the last message again.
    #[test]
    fn the_call_starting_is_the_last_thing_the_model_is_told() {
        let items = opening_items(
            &[
                vilago_core::Prior::Person("Yuki: can you look at the board".into()),
                vilago_core::Prior::Agent("nothing on it yet".into()),
            ],
            false,
        );
        assert_eq!(items.len(), 3, "two priors and the marker");
        assert_eq!(items[0]["item"]["role"], "user");
        assert_eq!(items[1]["item"]["role"], "assistant");
        let marker = &items[2]["item"];
        assert_eq!(marker["role"], "user");
        let text = marker["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("phone is ringing"), "{text}");
        assert!(
            text.contains("nobody has said anything on it yet"),
            "the model must not treat the room's last message as awaiting a \
             reply on this call: {text}"
        );
    }

    /// A first call has no history, and still has to be told it is a call --
    /// otherwise the only difference between the two paths is the one that
    /// was broken.
    #[test]
    fn a_call_with_no_history_is_still_marked_as_a_call() {
        let items = opening_items(&[], false);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["item"]["role"], "user");
    }

    /// **A note is handed over as a reference, not as speech.** It is a
    /// document the agent wrote after an earlier call. As `assistant` it would
    /// read its own summary back as something it said, and quote it aloud; as a
    /// bare `user` item the caller would appear to have said it. Neither is
    /// true, so it arrives framed -- the same shape as the call-start marker.
    #[test]
    fn a_note_from_an_earlier_call_is_not_something_anybody_said() {
        let items = opening_items(
            &[vilago_core::Prior::Note(
                "14:03 — Yuki asked for the deploy checklist.".into(),
            )],
            false,
        );
        let note = &items[0]["item"];
        assert_eq!(note["role"], "user", "not the agent's own speech");
        let text = note["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("14:03"), "the note itself survives: {text}");
        assert!(
            text.contains("Nobody is saying this to you now"),
            "and it says what it is, or the caller appears to have said it: {text}"
        );
        // The marker still lands last, after the note.
        assert_eq!(items.len(), 2);
        assert!(items[1]["item"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("phone is ringing"));
    }

    /// **A call the agent placed is not one it is answering** (#935): the
    /// marker says it rang and they picked up, and still that nothing has
    /// been said, so the agent's first line is its own reason for calling.
    #[test]
    fn a_placed_call_is_marked_as_placed_not_as_ringing() {
        let items = opening_items(&[], true);
        let text = items[0]["item"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("You rang your person"), "{text}");
        assert!(
            text.contains("nobody has said anything on it yet"),
            "{text}"
        );
        assert!(!text.contains("phone is ringing"), "{text}");
    }

    /// **The minute's warning is framed, not spoken** (#935): a `user` item
    /// that says it is the phone system, so the person does not appear to
    /// have asked the agent to hang up.
    #[test]
    fn the_wrap_up_is_a_note_from_the_phone_system() {
        let item = framed_note(WRAP_UP);
        assert_eq!(item["item"]["role"], "user");
        let text = item["item"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("not something anybody said"), "{text}");
        assert!(text.contains("one minute"), "{text}");
        assert!(text.contains("goodbye"), "{text}");
    }

    /// **Our offer is one a phone can answer** (#935): an audio line, the
    /// application line Delta Chat's negotiated channels ride on, and
    /// candidates, since it travels by mail and gets no more. Made with no
    /// vendor reachable: dialling opens no voice session.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_placed_calls_offer_carries_audio_and_the_channels() {
        let ringing = vilago_core::Ringing {
            agent: "j1".into(),
            offer: String::new(),
            ice: vec![],
            instructions: String::new(),
            digest: None,
            seed: vec![],
            opening: None,
            outgoing: true,
            limit: None,
        };
        let d = dial(
            ringing,
            Arc::new(vilago_core::NoTools),
            Arc::new(openai_realtime::OpenAiRealtime::new(
                "http://127.0.0.1:9",
                "k",
                "m",
            )),
            None,
        )
        .await
        .expect("an offer");
        assert!(d.offer.starts_with("v=0"), "{}", d.offer);
        assert!(d.offer.contains("m=audio"), "{}", d.offer);
        assert!(d.offer.contains("m=application"), "{}", d.offer);
        assert!(d.offer.contains("a=candidate:"), "{}", d.offer);
        // An answer that is not SDP fails, rather than reaching for the
        // vendor or waiting.
        let r = tokio::time::timeout(Duration::from_secs(10), (d.answered)("not sdp".into()))
            .await
            .expect("it does not hang");
        assert!(r.is_err(), "a garbage answer is refused");
    }

    /// **Letting a call go closes its legs and ends its heartbeat** (#951):
    /// before, neither happened, and base logged a call's heartbeat 72
    /// minutes after it.
    #[tokio::test(flavor = "multi_thread")]
    async fn letting_a_call_go_closes_its_legs_and_ends_its_heartbeat() {
        use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState as S;
        let phone = peer_connection(vec![]).await.unwrap();
        let vendor = peer_connection(vec![]).await.unwrap();
        let events = vendor
            .create_data_channel("oai-events", None)
            .await
            .unwrap();
        let (said, _line) = tokio::sync::mpsc::unbounded_channel();
        let beat = watch_every(
            &phone,
            &openai::Events::new(&vendor, &events),
            &Hearing::new(),
            &Arc::new(said),
            Duration::from_millis(50),
            PHONE_GONE_AFTER,
        );
        let legs = Legs {
            _glow: None,
            _phone: Closing::new(&phone),
            vendor: Box::new(Closing::new(&vendor)),
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!beat.is_finished(), "a call held keeps its heartbeat");
        drop(legs);
        tokio::time::timeout(Duration::from_secs(10), beat)
            .await
            .expect("the heartbeat ended")
            .unwrap();
        assert_eq!(phone.connection_state(), S::Closed);
        assert_eq!(vendor.connection_state(), S::Closed);
    }

    /// **A leg made and let go closes** (#951): a placed call nobody answers
    /// drops its `Dialled`, and with it the phone's leg.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_leg_let_go_before_any_call_is_closed() {
        use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState as S;
        let leg = phone_leg(vec![], &Tracks::new()).await.unwrap();
        let pc = Arc::clone(leg.pc());
        drop(leg);
        let start = Instant::now();
        while pc.connection_state() != S::Closed && start.elapsed() < Duration::from_secs(10) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(pc.connection_state(), S::Closed);
    }

    /// Prior turns keep their roles. An agent's own previous words arriving as
    /// `user` would have it answering itself, which is the bug `history_for`
    /// exists to prevent, reintroduced at the vendor boundary.
    #[test]
    fn an_agents_prior_words_are_seeded_as_its_own() {
        let items = opening_items(
            &[vilago_core::Prior::Agent("I said this before".into())],
            false,
        );
        assert_eq!(items[0]["item"]["role"], "assistant");
        assert_eq!(items[0]["item"]["content"][0]["type"], "output_text");
    }

    /// **The lines that should end a call.** Taken from real calls on this box
    /// where the agent was plainly finishing and the line then stayed open
    /// until Yuki hung up.
    #[test]
    fn an_agent_finishing_the_call_is_heard_as_finishing() {
        for line in [
            "Bye, Yuki. I'll take care of it after the call.",
            "Later, Yuki. I'll put the Asteroids WebXDC app on the board after the call.",
            "You're welcome. Take care.",
            "Sounds good — talk to you later.",
            "Goodbye.",
            "Bye.",
            "Have a great rest of your day.",
            "See you later.",
            "Okay, see you tomorrow.",
            "See you.",
            "I'll see you next time.",
            "I will see you then.",
            "Sounds good, see you soon.",
            "We’ll see you tomorrow.",
            "All set. Take care!",
            "Okay, have a great evening.",
            "Have a good one.",
            "Okay, take care.",
            "Talk soon!",
            "Bye for now.",
            "All set. Cheers, friend.",
            "Thanks, have a good day.",
            "Thanks so much, have a great weekend!",
            "Great talking to you, take care.",
            "You too, have a good one.",
            "Thanks Yuki, talk soon.",
            "Thanks for calling, have a great rest of your day.",
        ] {
            assert!(says_goodbye(line), "should end the call: {line:?}");
        }
    }

    /// **The lines that must NOT end a call**, which is the half that matters:
    /// a false positive hangs up on somebody mid-conversation and they have to
    /// ring back, while a false negative only leaves the line open, which is
    /// where this started.
    #[test]
    fn a_line_that_is_still_talking_does_not_end_the_call() {
        for line in [
            // A question is an invitation to keep talking, whatever else is in
            // it -- and this one contains a farewell phrase.
            "Anything else before you go?",
            "Before I say goodbye, do you want the summary?",
            // Polite, not leaving.
            "Thanks for that.",
            "No problem at all.",
            "Got it, I'll get that on the board after the call.",
            // A plan, not a farewell. The word is the same; the position is
            // not, and that is the whole distinction.
            "I'll do it later.",
            "Let's pick that up later.",
            "I can send it later, once the build is green.",
            // The word inside a longer thought: talking, not leaving.
            "I said goodbye to the old approach because the deploy kept failing, \
             and the new one builds the artefact first, then runs the check against it.",
            "",
            "   ",
        ] {
            assert!(!says_goodbye(line), "should NOT end the call: {line:?}");
        }
    }

    #[test]
    fn a_camera_description_is_not_a_farewell() {
        let lines = [
            "Yes, I can see you, and the lamp behind you.",
            "I see you've got the notes open.",
            "You have a good view of the board from there.",
            "I can see you now.",
            "I see you.",
            "I see you later in the clip.",
            "I can see you then.",
            "See your screen there.",
            "See you're on mute.",
            "See you’ve got the notes open.",
            "You have a great view.",
            "I'll take care of that.",
            "We can talk soon about the board.",
            "See you later. The light is on now.",
            "Goodbye. One more thing.",
            "Is that all? See you tomorrow.",
            "Sure, take care of the invoice.",
            "Yes, I can see you, and you have a good view.",
            "Right, I can see you, have a look at this.",
        ];
        let hangups: Vec<_> = lines.into_iter().filter(|s| says_goodbye(s)).collect();
        assert!(hangups.is_empty(), "{hangups:?}");
    }

    /// **The length bound counts characters, not bytes.** A line is not
    /// reliably ASCII here: a call on this box transcribed the agent's own echo
    /// as `"안돼!"`, and a byte bound would push a short non-ASCII farewell out
    /// of range for no reason.
    #[test]
    fn a_short_farewell_is_short_in_characters() {
        let korean = "안녕히 계세요 ".repeat(3) + "bye";
        assert!(
            korean.len() > korean.chars().count() * 2,
            "genuinely multi-byte"
        );
        assert!(says_goodbye(&korean), "{korean:?}");
    }

    /// **A goodbye is a few words, and everything else comes before it.**
    /// The line closes when the farewell finishes, so an agent that puts its
    /// last piece of business inside the goodbye is racing its own hangup.
    /// MEASURED 2026-09-20: "Okay. Hanging up on my side. Talk to you later,
    /// Yuki." -- three sentences, of which only the last is the farewell.
    #[test]
    fn a_call_asks_for_a_short_goodbye_with_the_business_before_it() {
        let i = a_session(None);
        let i = i["instructions"].as_str().unwrap();
        assert!(i.contains("Keep the goodbye to a few words"), "{i}");
        assert!(
            i.to_uppercase().contains("BEFORE IT"),
            "and say where the rest goes, or it just gets shorter and still races: {i}"
        );
    }

    /// **What the preamble says a call can do has to match what it is given.**
    /// It said "the board and the tools are not reachable from here, and you do
    /// not need them" while the session carried seven tools including a write.
    /// That is #86 inverted -- there the agent was told it had none while MCP
    /// offered the full set -- and it is the same failure either way: a model
    /// reasoning correctly from a false premise.
    ///
    /// The line a model actually needs is which side of the split it is on:
    /// looking things up, yes; doing the work, no.
    #[test]
    fn a_call_says_it_can_look_things_up_and_cannot_do_the_work() {
        let s = a_session(None);
        let i = s["instructions"].as_str().unwrap();
        assert!(i.contains("You can look things up"), "{i}");
        assert!(
            !i.contains("the tools are not reachable"),
            "it has seven of them: {i}"
        );
        // And the half that is still true stays said.
        assert!(i.contains("no running commands"), "{i}");
        assert!(
            i.contains("nothing goes on the board during the call"),
            "rows come from the summary turn, and that has not changed: {i}"
        );
    }

    /// **A pause on a phone sounds like a dropped line.** MEASURED: a
    /// `room_tasks` call came back in a second and was invisible because the
    /// agent said "I'll check the board quickly" first; a `think_it_over` took
    /// nine and was tolerable for the same reason. The narration was doing the
    /// work and nothing asked for it, so it was luck -- and this change hands
    /// the agent five more tools to be silent during.
    #[test]
    fn a_call_asks_the_agent_to_say_it_is_looking_before_it_looks() {
        let i = a_session(None);
        let i = i["instructions"].as_str().unwrap();
        assert!(i.contains("say so first"), "{i}");
        assert!(
            i.contains("sounds like the line has dropped"),
            "and why, or it reads as a style note rather than a reason: {i}"
        );
    }

    /// **The agent has to know how it ends a call, or it asserts it has.**
    /// MEASURED 2026-09-20. Yuki: "can you hang up?" j2: "Yep. Ending the call
    /// now." -- which is not a farewell, so nothing fired. Eight seconds later,
    /// asked if it was still there: "I've hung up and I'm not on the call
    /// anymore. If you're hearing this, it's just a leftover message." It was
    /// still on the call. Yuki had to say goodbye himself to end it, and j2
    /// later spent a row investigating whether agent-side call control exists.
    ///
    /// The mechanism worked the whole time. What was missing was the agent
    /// knowing what the mechanism IS.
    #[test]
    fn a_call_tells_the_agent_how_it_ends_one() {
        let i = a_session(None);
        let i = i["instructions"].as_str().unwrap();
        assert!(i.contains("SAYING GOODBYE"), "{i}");
        assert!(
            i.contains("do not say you have hung up"),
            "the failure was asserting it had, not failing to: {i}"
        );
        assert!(
            i.to_lowercase().contains("only way"),
            "and that there is no other lever, or it looks for one: {i}"
        );
    }

    /// **The debt is audio handed over minus time elapsed.** Hand the phone
    /// three seconds of audio in a moment and it has three seconds still to
    /// play; that is how long a goodbye needs before the line can close.
    #[test]
    fn audio_handed_over_but_not_yet_played_is_what_is_owed() {
        let p = Playout::new();
        // Three seconds of audio, essentially instantly.
        p.sent_us
            .store(3_000_000, std::sync::atomic::Ordering::Relaxed);
        let owed = p.owed();
        assert!(
            owed > Duration::from_millis(2_800) && owed <= Duration::from_secs(3),
            "nearly all of it is still to play: {owed:?}"
        );
    }

    /// **A leg that is keeping up owes nothing**, which is the ordinary case
    /// and has to cost nothing. Never negative either: a quiet leg has sent
    /// less audio than the clock has run, and that is idle, not ahead.
    #[test]
    fn a_leg_keeping_up_owes_nothing() {
        let p = Playout::new();
        // Nothing sent at all: the clock has run, the audio has not.
        assert_eq!(p.owed(), Duration::ZERO);
        // And a trickle far behind the clock is still zero, not negative.
        //
        // **Far behind only once the clock has run past it.** One microsecond
        // of audio is behind the clock when more than a microsecond has
        // passed since `new`, and a fast machine gets here sooner: MEASURED
        // 2026-09-26 on base, run alone, this failed 17 of 20 times, owing
        // 33ns. It passed in full-suite runs, where load made it slower.
        std::thread::sleep(Duration::from_millis(1));
        p.sent_us.store(1, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(p.owed(), Duration::ZERO);
    }

    /// **Bounded, because the counter is fed by the far end.** A peer sending
    /// long-duration frames can claim to be minutes behind, and the only thing
    /// that would end that call is the thirty-minute ceiling.
    #[test]
    fn a_peer_claiming_to_be_minutes_behind_does_not_hold_the_line() {
        let p = Playout::new();
        p.sent_us
            .store(10 * 60 * 1_000_000, std::sync::atomic::Ordering::Relaxed);
        assert!(p.owed() > MOST_TO_WAIT, "the raw figure is absurd");
        assert_eq!(
            p.owed().min(MOST_TO_WAIT),
            MOST_TO_WAIT,
            "and the wait is capped at what a farewell could possibly need"
        );
    }

    fn a_session(opening: Option<&str>) -> serde_json::Value {
        serde_json::from_str(&session("you are j1", opening, "m", "marin", &[])).unwrap()
    }

    #[test]
    fn live_voices_start_with_realtime_and_match_the_reference() {
        use std::collections::BTreeSet;
        assert_eq!(&LIVE_VOICES[..VOICES.len()], &VOICES);
        let names = BTreeSet::from(LIVE_VOICES);
        assert_eq!(names.len(), LIVE_VOICES.len(), "duplicate Live voice");
        assert_eq!(
            names,
            BTreeSet::from([
                "aabha",
                "alloy",
                "ash",
                "bailin",
                "ballad",
                "beacon",
                "bossa",
                "brise",
                "calandria",
                "cedar",
                "cinder",
                "compas",
                "coral",
                "delta",
                "destello",
                "echo",
                "flitz",
                "gleam",
                "halo",
                "harema",
                "hornero",
                "juni",
                "lino",
                "luciernaga",
                "marin",
                "meridian",
                "nader",
                "nira",
                "noeul",
                "nuri",
                "orkun",
                "pearl",
                "quartz",
                "ripple",
                "sage",
                "sandeul",
                "senda",
                "shida",
                "shimmer",
                "sillage",
                "stone",
                "tanyang",
                "tempo",
                "verse",
                "vesper",
                "willow",
                "yaz",
                "yomna",
            ])
        );
    }

    #[test]
    fn live_voice_uses_the_whole_serial_and_keeps_the_named_default() {
        for (agent, expected) in [
            ("scout", "marin"),
            ("pa", "marin"),
            ("", "marin"),
            ("j1", "marin"),
            ("j2", "cedar"),
            ("j9", "shimmer"),
            ("j10", "verse"),
            ("j11", "pearl"),
            ("j12", "quartz"),
            ("j23", "cinder"),
            ("j24", "yomna"),
            ("j48", "orkun"),
            ("j49", "marin"),
            ("j0", "orkun"),
            ("ak4294967295", "vesper"),
        ] {
            assert_eq!(live_voice_for(agent), expected, "{agent}");
        }
    }

    #[test]
    fn live_voice_reaches_all_48_before_repeating() {
        let reached: std::collections::BTreeSet<_> =
            (1..=48).map(|n| live_voice_for(&format!("j{n}"))).collect();
        assert_eq!(reached.len(), 48);
        assert_eq!(reached, LIVE_VOICES.into_iter().collect());
    }

    /// **The ones digit picks the voice**, so two people's first agents sound
    /// alike and that is intended -- the number is what a person says out loud
    /// about their own agents.
    #[test]
    fn the_serials_last_digit_chooses_the_voice() {
        assert_eq!(voice_for("j1"), "marin");
        assert_eq!(voice_for("a1"), "marin", "j1 and a1 sound the same");
        assert_eq!(voice_for("b3"), VOICES[2], "the third voice");
        assert_eq!(
            voice_for("ak7"),
            VOICES[6],
            "a multi-letter prefix is ordinary"
        );
    }

    /// **`0` takes the tenth**, which is what makes every voice reachable: 1
    /// through 9 cover the first nine and nothing else would ever select the
    /// last one.
    #[test]
    fn every_voice_can_be_reached() {
        let reached: std::collections::BTreeSet<&str> =
            (1..=20).map(|n| voice_for(&format!("j{n}"))).collect();
        assert_eq!(
            reached.len(),
            VOICES.len(),
            "some voice is unreachable: {reached:?}"
        );
        assert_eq!(voice_for("j10"), VOICES[9], "the tenth, not the first");
        assert_eq!(voice_for("j20"), VOICES[9]);
    }

    /// A chosen name has no number, so it gets the default rather than an
    /// arbitrary one. `scout` is not `scout0`.
    #[test]
    fn a_name_without_a_number_keeps_the_default_voice() {
        assert_eq!(voice_for("scout"), DEFAULT_VOICE);
        assert_eq!(voice_for(""), DEFAULT_VOICE);
        assert_eq!(voice_for("pa"), DEFAULT_VOICE);
    }

    /// The voice reaches the vendor where the vendor looks for it. A wrong
    /// path here is silent: the session is accepted and the default is used.
    #[test]
    fn the_voice_is_where_the_vendor_looks_for_it() {
        let s: serde_json::Value =
            serde_json::from_str(&session("you are j1", None, "m", "ballad", &[])).unwrap();
        assert_eq!(s["audio"]["output"]["voice"], "ballad");
    }

    /// **Every name in the list is one OpenAI accepts.** Fetched from the
    /// Realtime API guide 2026-09-19. A typo here is not a compile error and
    /// not a loud failure -- it is one agent whose calls fall back to a default
    /// or fail to open, depending on the vendor's mood that day.
    #[test]
    fn the_voice_list_is_the_vendors() {
        let mut sorted = VOICES.to_vec();
        sorted.sort_unstable();
        assert_eq!(
            sorted,
            vec![
                "alloy", "ash", "ballad", "cedar", "coral", "echo", "marin", "sage", "shimmer",
                "verse"
            ],
            "every name here has to be one the vendor accepts"
        );
        assert!(VOICES.contains(&DEFAULT_VOICE));
    }

    /// **The recommended voices go to the first agents, not the ninth and
    /// tenth.** OpenAI: "for best quality, we recommend using `marin` or
    /// `cedar`". The list shipped in vendor order, which put both at the end --
    /// so the two best voices were reachable only by a serial ending in 9 or 0.
    ///
    /// Asserted as a PROPERTY rather than by re-listing the array, because a
    /// literal-vs-literal check passes whatever the order is and this is
    /// entirely about the order. Sorting the list back the vendor's way would
    /// be undoing a decision; this is what says so.
    #[test]
    fn the_best_voices_are_handed_out_first() {
        assert_eq!(&VOICES[..BEST.len()], &BEST[..]);
        for (n, want) in [(1u32, "marin"), (2, "cedar")] {
            assert_eq!(
                voice_for(&format!("j{n}")),
                want,
                "the {n}th agent a person makes should get one of the good ones"
            );
        }
        // And the older set still follows, in the vendor's own order.
        assert_eq!(voice_for("j3"), "alloy");
        assert_eq!(voice_for("j4"), "ash");
    }

    /// **Nesting is the whole bug class here.** `noise_reduction` and
    /// `turn_detection` live under `audio.input` in the GA shape; put either at
    /// the top level and the vendor ignores it silently, leaving the defaults
    /// running. The only symptom would be echo coming back and being
    /// diagnosed as "far_field was not enough".
    #[test]
    fn input_processing_is_where_the_vendor_looks_for_it() {
        let s = a_session(None);
        assert_eq!(s["audio"]["input"]["noise_reduction"]["type"], "far_field");
        assert_eq!(
            s["audio"]["input"]["transcription"]["model"],
            "gpt-4o-transcribe"
        );
        assert_eq!(s["audio"]["input"]["transcription"]["language"], "en");
        assert!(
            s["noise_reduction"].is_null() && s["turn_detection"].is_null(),
            "nothing may sit at the top level and be quietly ignored: {s}"
        );
    }

    /// **A call cannot reach the board, and the shared system prompt says it
    /// can.** `prompts/system.md` tells every agent to use `assign_task` three
    /// times over, and ADR 0007 §3 hands that prompt to the realtime model
    /// unchanged. ADR 0008 §4 then takes the tool away on calls. Something has
    /// to reconcile the two where the model can read it, or the agent promises
    /// a row it has no way to raise.
    #[test]
    fn a_call_explains_the_division_of_labour_without_demoting_the_agent() {
        let s = a_session(None);
        let i = s["instructions"].as_str().unwrap();
        assert!(
            i.contains("nothing goes on the board during the call"),
            "it has to say the board is out of reach: {i}"
        );
        assert!(
            i.to_lowercase().contains("after you hang up"),
            "and when the row DOES appear, so the agent can answer honestly: {i}"
        );
        // **Not a stand-in.** ADR 0007 §3 says the realtime model IS the agent;
        // an agent told it is a substitute defers and hedges on what it knows.
        for weaker in ["standing in", "stand in", "on behalf of", "the real agent"] {
            assert!(
                !i.to_lowercase().contains(weaker),
                "{weaker:?} makes the agent a receptionist for itself: {i}"
            );
        }
        // And it explains rather than asking the model to disregard its prompt.
        assert!(
            !i.to_lowercase().contains("ignore any instruction"),
            "say what is true instead: {i}"
        );
    }

    /// The opening carries the persona, not instead of it. A
    /// `response.instructions` override REPLACES the session instructions for
    /// that response, which is why the greeting lives here.
    #[test]
    fn the_opening_joins_the_persona_rather_than_replacing_it() {
        let with = a_session(Some("say hello"));
        let text = with["instructions"].as_str().unwrap();
        assert!(text.contains("you are j1"), "persona survives: {text}");
        assert!(text.contains("phone call"), "phone manner survives: {text}");
        assert!(
            text.contains("say hello"),
            "and the greeting is there: {text}"
        );

        let without = a_session(None);
        let text = without["instructions"].as_str().unwrap();
        assert!(text.contains("you are j1") && !text.contains("say hello"));
    }
}

#[cfg(test)]
mod the_greeting {
    use super::*;
    use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState as S;

    const PAUSE: Duration = Duration::from_millis(300);
    /// Far enough off that no test reaches it unless it means to.
    const LATEST: Duration = Duration::from_secs(20);
    /// Every wait in here ends.
    const DEADLINE: Duration = Duration::from_secs(10);

    /// **No greeting while the phone leg is still connecting** (#1157). Yuki
    /// rang j2 and heard no greeting: it was spoken into a phone leg that
    /// had nowhere to send it yet.
    #[tokio::test]
    async fn the_agent_does_not_speak_before_the_phone_connects() {
        let hearing = Hearing::new();
        let wait = tokio::spawn(until_heard(hearing.subscribe(), PAUSE, LATEST));
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            !wait.is_finished(),
            "greeted a phone that had not connected"
        );
        wait.abort();
    }

    /// **The phone connects, then the pause, then the greeting**: the
    /// answered call, whose vendor leg is ready first.
    #[tokio::test]
    async fn the_agent_speaks_a_pause_after_the_phone_connects() {
        let hearing = Hearing::new();
        let wait = tokio::spawn(until_heard(hearing.subscribe(), PAUSE, LATEST));
        tokio::time::sleep(Duration::from_millis(100)).await;
        let connected = Instant::now();
        assert!(hearing.saw(S::Connected));
        let heard = tokio::time::timeout(DEADLINE, wait)
            .await
            .expect("greeted in time")
            .unwrap();
        assert!(heard.is_some(), "the phone connected");
        assert!(
            connected.elapsed() >= PAUSE,
            "spoke {:?} after the phone connected, inside the pause",
            connected.elapsed()
        );
    }

    /// **A phone that connected well before is greeted at once**: a placed
    /// call's phone leg can be up while the vendor's is still being built,
    /// and the pause has already passed.
    #[tokio::test]
    async fn a_phone_connected_long_before_is_greeted_at_once() {
        let hearing = Hearing::new();
        assert!(hearing.saw(S::Connected));
        tokio::time::sleep(PAUSE).await;
        let start = Instant::now();
        let heard = tokio::time::timeout(DEADLINE, until_heard(hearing.subscribe(), PAUSE, LATEST))
            .await
            .expect("greeted in time");
        assert!(heard.is_some());
        assert!(
            start.elapsed() < PAUSE,
            "waited {:?} for a phone already connected",
            start.elapsed()
        );
    }

    /// **The wait for a phone leg that never reports `connected` ends** at
    /// its longest. Before #1322 the agent then spoke anyway; now
    /// `when_heard` says so and waits on, up to `GREET_GIVES_UP`.
    #[tokio::test]
    async fn the_wait_for_a_phone_that_never_connects_ends() {
        let hearing = Hearing::new();
        let latest = Duration::from_millis(400);
        let start = Instant::now();
        let heard = tokio::time::timeout(DEADLINE, until_heard(hearing.subscribe(), PAUSE, latest))
            .await
            .expect("the wait ended");
        assert_eq!(heard, None);
        assert!(
            start.elapsed() >= latest,
            "gave up after {:?}",
            start.elapsed()
        );
    }

    /// **Never into a phone leg that isn't up** (#1322). On 2026-10-29 Yuki
    /// rang j2, the phone leg never got past ICE checking, the agent greeted
    /// it after 15 s anyway, and the greeting was kept as said. Past `say_at`
    /// the agent keeps waiting; a leg that connects late is greeted when it
    /// does, and one that never does by `gives_up` is never spoken into.
    #[tokio::test]
    async fn the_agent_waits_for_a_late_phone_and_never_speaks_into_a_dead_one() {
        let (say_at, gives_up) = (Duration::from_millis(200), Duration::from_millis(600));
        let dead = Hearing::new();
        let start = Instant::now();
        let heard = tokio::time::timeout(DEADLINE, when_heard(&dead, PAUSE, say_at, gives_up))
            .await
            .expect("the wait ended");
        assert_eq!(heard, None, "spoke into a phone leg that never connected");
        assert!(
            start.elapsed() >= gives_up,
            "gave up after {:?}",
            start.elapsed()
        );
        let late = Hearing::new();
        let h = Arc::clone(&late);
        let connects = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(350)).await;
            h.saw(S::Connected);
            Instant::now()
        });
        let heard = tokio::time::timeout(DEADLINE, when_heard(&late, PAUSE, say_at, gives_up))
            .await
            .expect("the wait ended");
        let connected = connects.await.unwrap();
        assert!(heard.is_some(), "a late phone is greeted");
        assert!(
            connected.elapsed() >= PAUSE,
            "spoke {:?} after the late phone connected, inside the pause",
            connected.elapsed()
        );
    }

    /// **A phone leg given up on ends the call** (#1344's review, N2): the
    /// voice session stops, and so does the caller's phone ringing, with
    /// why. One that connects is spoken into, and the call goes on.
    #[tokio::test]
    async fn a_phone_leg_given_up_on_ends_the_call() {
        let (say_at, gives_up) = (Duration::from_millis(100), Duration::from_millis(300));
        let (said, mut ended) = tokio::sync::mpsc::unbounded_channel();
        let dead = Hearing::new();
        let speaks = tokio::time::timeout(
            DEADLINE,
            heard_or_hung_up(&dead, &said, PAUSE, say_at, gives_up),
        )
        .await
        .expect("the wait ended");
        assert!(!speaks, "spoke into a phone leg that never connected");
        match ended.try_recv() {
            Ok(vilago_core::Utterance::Ended(why)) => {
                assert!(why.contains("never connected"), "{why}")
            }
            other => panic!("the call was left open: {other:?}"),
        }
        let up = Hearing::new();
        assert!(up.saw(S::Connected));
        let speaks = tokio::time::timeout(
            DEADLINE,
            heard_or_hung_up(&up, &said, PAUSE, say_at, gives_up),
        )
        .await
        .expect("the wait ended");
        assert!(speaks);
        assert!(ended.try_recv().is_err(), "a heard call was ended");
    }

    /// **Only the phone connecting counts, and only the first time**: a
    /// leg that drops and comes back mid-call does not move when the call
    /// began to be heard.
    #[test]
    fn only_the_first_connected_counts() {
        let hearing = Hearing::new();
        for s in [S::New, S::Connecting, S::Disconnected, S::Failed, S::Closed] {
            assert!(!hearing.saw(s), "{s} is not connected");
        }
        assert_eq!(*hearing.subscribe().borrow(), None);
        assert!(hearing.saw(S::Connected), "the first connected counts");
        let first = *hearing.subscribe().borrow();
        assert!(first.is_some());
        assert!(!hearing.saw(S::Connected), "a second one does not");
        assert_eq!(*hearing.subscribe().borrow(), first);
    }

    /// About a second, as Yuki asked, and a wait that ends.
    #[test]
    fn the_pause_is_about_a_second_and_the_wait_ends() {
        assert!((Duration::from_millis(500)..=Duration::from_secs(2)).contains(&GREET_PAUSE));
        assert!(GREET_AT_LATEST > GREET_PAUSE && GREET_AT_LATEST <= Duration::from_secs(30));
        assert!(GREET_GIVES_UP > GREET_AT_LATEST && GREET_GIVES_UP <= Duration::from_secs(300));
    }
}

#[cfg(test)]
mod what_a_call_logs {
    use super::*;

    /// **An SDP's candidates by kind, never an address** (#1322): whether a
    /// relay was offered is the first thing asked of a call that never
    /// connected, and `bridge` didn't say.
    #[test]
    fn an_sdp_is_summed_up_by_its_candidates_kinds() {
        let sdp = "v=0\r\n\
            a=candidate:1 1 udp 2130706431 172.17.0.5 50001 typ host\r\n\
            a=candidate:2 1 udp 2130706431 172.17.0.5 50002 typ host\r\n\
            a=candidate:3 1 udp 1694498815 203.0.113.7 50001 typ srflx raddr 0.0.0.0 rport 50001\r\n\
            a=candidate:4 1 udp 16777215 198.51.100.9 3478 typ relay raddr 203.0.113.7 rport 50001\r\n\
            a=end-of-candidates\r\n";
        let said = candidate_kinds(sdp);
        assert_eq!(said, "2 host, 1 srflx, 1 relay");
        for addr in ["172.17.0.5", "203.0.113.7", "198.51.100.9"] {
            assert!(!said.contains(addr), "{said}");
        }
        assert_eq!(candidate_kinds("v=0\r\n"), "no candidates");
    }

    /// **The phone leg's ICE, as a line** (#1322): its pairs by state, how
    /// many nominated, and the caller's candidates by kind. A `prflx` among
    /// them is the caller's check reaching us from an address its offer
    /// didn't list: webrtc-ice 0.17.2 counts no STUN requests, so it is the
    /// one sign we get that the caller ran ICE at all.
    #[test]
    fn the_phone_legs_ice_is_one_line_of_counts() {
        let pairs = |v: &[(&str, bool)]| {
            v.iter()
                .map(|(s, n)| (s.to_string(), *n))
                .collect::<Vec<_>>()
        };
        let kinds = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            ice_line(
                &pairs(&[("in-progress", false), ("in-progress", false), ("failed", false), ("waiting", false)]),
                &kinds(&["host", "host", "srflx", "relay"]),
            ),
            "4 pair(s): 2 in-progress, 1 failed, 1 waiting; none nominated | the caller's candidates: 2 host, 1 srflx, 1 relay"
        );
        assert_eq!(
            ice_line(&pairs(&[("succeeded", true)]), &kinds(&["relay", "prflx"])),
            "1 pair(s): 1 succeeded; 1 nominated | the caller's candidates: 1 relay, 1 prflx"
        );
        assert_eq!(
            ice_line(&[], &[]),
            "no pairs | the caller's candidates: none"
        );
    }

    /// The shape of Delta Chat's offer (the 18 Sep spike): audio, video with
    /// VP8, VP9, two H.264 profiles, AV1 and H.265 and their retransmission
    /// entries, and the data line. A made-up address and fingerprint ride in
    /// it so a test can see they don't come out.
    const OFFER: &str = "v=0\r\n\
        o=- 4611 2 IN IP4 198.51.100.77\r\n\
        c=IN IP4 198.51.100.77\r\n\
        a=fingerprint:sha-256 AB:CD:EF:01\r\n\
        m=audio 42148 UDP/TLS/RTP/SAVPF 111 63\r\n\
        a=rtpmap:111 opus/48000/2\r\n\
        a=sendrecv\r\n\
        m=video 9 UDP/TLS/RTP/SAVPF 96 97 98 99 102 103 104 105\r\n\
        a=candidate:1 1 udp 2130706431 198.51.100.77 50001 typ host\r\n\
        a=rtpmap:96 VP8/90000\r\n\
        a=rtpmap:97 rtx/90000\r\n\
        a=fmtp:97 apt=96\r\n\
        a=rtpmap:98 VP9/90000\r\n\
        a=rtpmap:99 rtx/90000\r\n\
        a=rtpmap:102 H264/90000\r\n\
        a=fmtp:102 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f\r\n\
        a=rtpmap:103 rtx/90000\r\n\
        a=rtpmap:104 H264/90000\r\n\
        a=fmtp:104 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=640c1f\r\n\
        a=rtpmap:105 AV1/90000\r\n\
        a=sendrecv\r\n\
        m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n";

    /// **A video line is summed up by its codecs, never an address** (#2216
    /// PR 1): the first thing asked of a phone that sends no video is
    /// whether it offered H.264 at all, and in which profiles. Retransmission
    /// entries are left out, a repeated codec is listed once, and neither the
    /// connection address nor the fingerprint nor a candidate comes through.
    #[test]
    fn a_video_line_is_summed_up_by_its_codecs_never_an_address() {
        let said = video_codecs(OFFER);
        assert_eq!(
            said,
            "video: VP8, VP9, H264 [42001f pm1, 640c1f pm1], AV1 (sendrecv)"
        );
        for secret in ["198.51.100.77", "AB:CD:EF", "50001", "42148"] {
            assert!(!said.contains(secret), "{said}");
        }
    }

    /// No video line, a declined one, and one with nothing a decoder could
    /// use each say so, rather than saying nothing.
    #[test]
    fn a_missing_or_declined_video_line_says_so() {
        assert_eq!(
            video_codecs("v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n"),
            "video: no video line"
        );
        assert_eq!(
            video_codecs("v=0\r\nm=video 0 UDP/TLS/RTP/SAVPF 96\r\na=rtpmap:96 VP8/90000\r\n"),
            "video: line declined"
        );
        assert_eq!(
            video_codecs("v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 97\r\na=rtpmap:97 rtx/90000\r\n"),
            "video: a line with no codec"
        );
        assert_eq!(video_codecs(""), "video: no video line");
    }

    /// An H.264 entry with no profile says `?`; one with no packetization
    /// mode is mode 0, as RFC 6184 has it.
    #[test]
    fn an_h264_entry_without_its_parameters_is_still_listed() {
        let sdp = "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 102\r\na=rtpmap:102 H264/90000\r\n";
        assert_eq!(video_codecs(sdp), "video: H264 [? pm0]");
    }

    /// **A call's cost is counted in tokens, and never in words** (#2216 PR
    /// 1): the old path's record of what a call spends, for a "before" beside
    /// GPT-Live's seconds. A response's transcript, instructions or tool
    /// arguments are not read.
    #[test]
    fn a_response_is_counted_in_tokens_and_never_in_words() {
        let r = serde_json::json!({
            "status": "completed",
            "output": [{"type": "message", "content": [{"transcript": "TRANSCRIPTMARKER card 4111"}]}],
            "usage": {
                "total_tokens": 1800, "input_tokens": 1500, "output_tokens": 300,
                "input_token_details": {"audio_tokens": 1100, "text_tokens": 400, "cached_tokens": 900},
                "output_token_details": {"audio_tokens": 250, "text_tokens": 50},
            },
        });
        let (line, i, o) = usage_line(&r).expect("a response with usage");
        assert_eq!(
            line,
            "in 1500 (audio 1100, text 400, cached 900), out 300 (audio 250, text 50)"
        );
        assert_eq!((i, o), (1500, 300));
        assert!(
            !line.contains("TRANSCRIPTMARKER") && !line.contains("4111"),
            "{line}"
        );
        // Counts without a breakdown, and no usage at all.
        let bare = serde_json::json!({"usage": {"input_tokens": 7, "output_tokens": 2}});
        assert_eq!(usage_line(&bare).unwrap().0, "in 7, out 2");
        assert!(usage_line(&serde_json::json!({"status": "cancelled"})).is_none());
        assert!(usage_line(&serde_json::json!({"usage": null})).is_none());
    }

    /// **The brief is sized, never read out** (#2216 PR 1): characters and
    /// counts for the instructions, opening, prior lines and tools.
    #[test]
    fn the_brief_is_sized_and_never_read_out() {
        let seed = vec![
            vilago_core::Prior::Person("TRANSCRIPTMARKER hello".into()),
            vilago_core::Prior::Agent("hi".into()),
            vilago_core::Prior::Note("a note".into()),
        ];
        let tools = vec![vilago_core::ToolDef {
            name: "recall".into(),
            description: "Look something up".into(),
            schema: serde_json::json!({"type": "object"}),
        }];
        let line = sent_line("be Wren", Some("open"), &seed, &tools, "{}");
        assert_eq!(
            line,
            "instructions 7 chars + opening 4 chars; 3 prior item(s), 30 chars; 1 tool(s), \
             34 bytes; session body 2 bytes"
        );
        assert!(
            !line.contains("TRANSCRIPTMARKER") && !line.contains("Wren"),
            "{line}"
        );
        assert_eq!(
            sent_line("", None, &[], &[], ""),
            "instructions 0 chars + opening 0 chars; 0 prior item(s), 0 chars; 0 tool(s), \
             0 bytes; session body 0 bytes"
        );
    }
}

/// **A phone leg takes audio only from the caller** (#2216 PR 1). Three
/// peers in this process on the loopback: a caller sending an audio and a
/// video track, the phone leg under test, and a stand-in for the vendor
/// counting what arrives on the track the phone leg feeds.
#[cfg(test)]
mod a_phone_leg_takes_audio_only {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use webrtc::api::media_engine::MIME_TYPE_VP8;
    use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState as S;

    const DEADLINE: Duration = Duration::from_secs(15);

    fn states(pc: &RTCPeerConnection) -> tokio::sync::watch::Receiver<S> {
        let (tx, rx) = tokio::sync::watch::channel(S::New);
        pc.on_peer_connection_state_change(Box::new(move |s| {
            let _ = tx.send(s);
            Box::pin(async {})
        }));
        rx
    }

    async fn connected(mut rx: tokio::sync::watch::Receiver<S>, who: &str) {
        tokio::time::timeout(DEADLINE, rx.wait_for(|s| *s == S::Connected))
            .await
            .unwrap_or_else(|_| panic!("{who} never connected"))
            .unwrap();
    }

    /// `offerer`'s offer to `answerer`, and the answer back, non-trickle.
    async fn negotiate(offerer: &RTCPeerConnection, answerer: &RTCPeerConnection) {
        let o = offerer.create_offer(None).await.unwrap();
        let mut g = offerer.gathering_complete_promise().await;
        offerer.set_local_description(o).await.unwrap();
        let _ = g.recv().await;
        let offer = offerer.local_description().await.unwrap();
        answerer.set_remote_description(offer).await.unwrap();
        let a = answerer.create_answer(None).await.unwrap();
        let mut g = answerer.gathering_complete_promise().await;
        answerer.set_local_description(a).await.unwrap();
        let _ = g.recv().await;
        let answer = answerer.local_description().await.unwrap();
        offerer.set_remote_description(answer).await.unwrap();
    }

    /// **A caller's video is not written onto the vendor's audio**: the
    /// caller sends 40 Opus-shaped audio samples and 40 video frames, each
    /// larger than a packet, and the vendor's audio track carries no more
    /// packets than the 40 audio samples. Before the guard the video was
    /// forwarded as Opus samples too, and the count doubled. (And audio
    /// does arrive, so a count of none could not pass for a broken rig.)
    #[tokio::test(flavor = "multi_thread")]
    async fn a_callers_video_never_reaches_the_vendors_audio() {
        let tracks = Tracks::new();
        let phone = phone_leg(vec![], &tracks).await.unwrap();

        // The caller: audio and video, and Delta Chat's channels.
        let caller = peer_connection(vec![]).await.unwrap();
        let audio = Arc::new(TrackLocalStaticSample::new(
            opus(),
            "audio".into(),
            "caller".into(),
        ));
        let video = Arc::new(TrackLocalStaticSample::new(
            RTCRtpCodecCapability {
                mime_type: MIME_TYPE_VP8.to_owned(),
                clock_rate: 90000,
                channels: 0,
                sdp_fmtp_line: String::new(),
                rtcp_feedback: vec![],
            },
            "video".into(),
            "caller".into(),
        ));
        for t in [&audio, &video] {
            let s = caller
                .add_track(Arc::clone(t) as Arc<dyn TrackLocal + Send + Sync>)
                .await
                .unwrap();
            drain_rtcp(s, "caller-rtcp");
        }
        let _channels = delta_chat_channels(&caller, None, None).await.unwrap();
        let caller_up = states(&caller);
        let phone_up = states(phone.pc());
        negotiate(&caller, phone.pc()).await;

        // The stand-in vendor: it takes the track the phone leg feeds.
        let vendor = peer_connection(vec![]).await.unwrap();
        let listener = peer_connection(vec![]).await.unwrap();
        let s = vendor
            .add_track(Arc::clone(&tracks.to_vendor) as Arc<dyn TrackLocal + Send + Sync>)
            .await
            .unwrap();
        drain_rtcp(s, "vendor-rtcp");
        let _events = vendor
            .create_data_channel("oai-events", None)
            .await
            .unwrap();
        let got = Arc::new(AtomicU64::new(0));
        let got2 = Arc::clone(&got);
        listener.on_track(Box::new(move |track, _, _| {
            let got = Arc::clone(&got2);
            Box::pin(async move {
                tokio::spawn(async move {
                    while track.read_rtp().await.is_ok() {
                        got.fetch_add(1, Ordering::Relaxed);
                    }
                });
            })
        }));
        let vendor_up = states(&vendor);
        negotiate(&vendor, &listener).await;

        connected(caller_up, "the caller").await;
        connected(phone_up, "the phone leg").await;
        connected(vendor_up, "the vendor").await;

        const SAMPLES: u64 = 40;
        for _ in 0..SAMPLES {
            audio
                .write_sample(&webrtc::media::Sample {
                    data: vec![0xAB; 80].into(),
                    duration: Duration::from_millis(20),
                    ..Default::default()
                })
                .await
                .unwrap();
            video
                .write_sample(&webrtc::media::Sample {
                    data: vec![0xCD; 3000].into(),
                    duration: Duration::from_millis(33),
                    ..Default::default()
                })
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(800)).await;

        let n = got.load(Ordering::Relaxed);
        assert!(
            n >= SAMPLES / 4,
            "the caller's audio didn't reach the vendor ({n} of {SAMPLES} packets), so a count \
             of none proves nothing"
        );
        assert!(
            n <= SAMPLES,
            "{n} packets reached the vendor's audio for {SAMPLES} audio samples: the caller's \
             video was forwarded as Opus"
        );
        let _legs = Legs {
            _glow: None,
            _phone: phone,
            vendor: Box::new(Closing::new(&vendor)),
        };
    }

    /// Only audio goes to the vendor's Opus writer.
    #[test]
    fn only_audio_is_forwarded() {
        assert!(goes_to_opus(RTPCodecType::Audio));
        assert!(!goes_to_opus(RTPCodecType::Video));
        assert!(!goes_to_opus(RTPCodecType::Unspecified));
    }
}

#[cfg(test)]
mod a_stalled_vendor {
    use super::*;

    /// A vendor that takes the connection and never answers: every
    /// connection it accepts is held open, unread.
    async fn stalled() -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((s, _)) = l.accept().await {
                held.push(s);
            }
        });
        format!("http://{at}")
    }

    /// **A vendor that never answers our offer fails it** (#1528 C5): the
    /// call task waited on it for ever, and the call with it. Twenty seconds
    /// as the call has it, shorter here.
    #[tokio::test]
    async fn a_vendor_that_never_answers_fails_the_offer() {
        let url = stalled().await;
        let within = Duration::from_millis(300);
        let start = Instant::now();
        let r = tokio::time::timeout(
            Duration::from_secs(10),
            post_offer_within(&url, "k", "v=0", "{}", within),
        )
        .await
        .expect("the offer waited on a vendor that never answers");
        let e = format!("{:#}", r.expect_err("no answer is a failure"));
        assert!(
            e.contains("the vendor didn't answer our offer within 0.3s"),
            "{e}"
        );
        assert!(start.elapsed() >= within);
        assert_eq!(OFFER_WITHIN, Duration::from_secs(20));
    }
}

#[cfg(test)]
mod a_phone_gone {
    use super::*;
    use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState as S;

    const AFTER: Duration = Duration::from_millis(300);
    /// Every wait in here ends.
    const DEADLINE: Duration = Duration::from_secs(10);

    fn line() -> (
        Arc<tokio::sync::mpsc::UnboundedSender<vilago_core::Utterance>>,
        tokio::sync::mpsc::UnboundedReceiver<vilago_core::Utterance>,
    ) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        (Arc::new(tx), rx)
    }

    /// **A call whose phone leg is gone ends** (#1528 C5): a phone that lost
    /// its network took no hang-up with it, and the billed voice session
    /// talked to nobody for half an hour. A leg that drops and comes back in
    /// time goes on; one that stays lost ends the call, with why.
    #[tokio::test]
    async fn a_call_whose_phone_leg_stays_lost_ends() {
        let hearing = Hearing::new();
        let (said, mut ended) = line();
        assert!(hearing.saw(S::Connected));
        let watcher = tokio::spawn(ends_when_the_phone_is_gone(
            hearing.phone(),
            Arc::downgrade(&said),
            AFTER,
        ));
        hearing.saw(S::Disconnected);
        tokio::time::sleep(AFTER / 3).await;
        hearing.saw(S::Connected);
        tokio::time::sleep(AFTER * 2).await;
        assert!(ended.try_recv().is_err(), "a leg that came back was ended");
        let lost = Instant::now();
        hearing.saw(S::Disconnected);
        hearing.saw(S::Failed);
        let why = match tokio::time::timeout(DEADLINE, ended.recv()).await {
            Ok(Some(vilago_core::Utterance::Ended(why))) => why,
            other => panic!("the call was left open: {other:?}"),
        };
        assert!(lost.elapsed() >= AFTER, "ended after {:?}", lost.elapsed());
        assert_eq!(
            why,
            "the phone's connection was lost (failed) and didn't come back in 0.3s"
        );
        tokio::time::timeout(DEADLINE, watcher)
            .await
            .expect("the watcher ended")
            .unwrap();
    }

    /// **A call already over is left alone**: its line closed, the watcher
    /// ends without a word, and never holds the line open itself.
    #[tokio::test]
    async fn a_call_already_over_is_left_alone() {
        let hearing = Hearing::new();
        let (said, ended) = line();
        let watcher = tokio::spawn(ends_when_the_phone_is_gone(
            hearing.phone(),
            Arc::downgrade(&said),
            AFTER,
        ));
        drop(ended);
        hearing.saw(S::Closed);
        tokio::time::timeout(DEADLINE, watcher)
            .await
            .expect("the watcher ended")
            .unwrap();
        // Its own hold is weak: the line closes with its last sender.
        let (said, mut ended) = line();
        let hearing = Hearing::new();
        let watcher = tokio::spawn(ends_when_the_phone_is_gone(
            hearing.phone(),
            Arc::downgrade(&said),
            AFTER,
        ));
        drop(said);
        assert!(tokio::time::timeout(DEADLINE, ended.recv())
            .await
            .expect("the line closed")
            .is_none());
        tokio::time::timeout(DEADLINE, watcher)
            .await
            .expect("the watcher ended")
            .unwrap();
    }

    /// **Every call's legs are watched so** (#1528 C5): [`watch`] starts it,
    /// on the phone leg's state as its handler reports it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_watched_call_ends_when_its_phone_leg_is_lost() {
        let phone = peer_connection(vec![]).await.unwrap();
        let vendor = peer_connection(vec![]).await.unwrap();
        let events = vendor
            .create_data_channel("oai-events", None)
            .await
            .unwrap();
        let hearing = Hearing::new();
        let (said, mut ended) = line();
        let _beat = watch_every(
            &phone,
            &openai::Events::new(&vendor, &events),
            &hearing,
            &said,
            Duration::from_millis(50),
            AFTER,
        );
        let _legs = Legs {
            _glow: None,
            _phone: Closing::new(&phone),
            vendor: Box::new(Closing::new(&vendor)),
        };
        hearing.saw(S::Connected);
        hearing.saw(S::Failed);
        match tokio::time::timeout(DEADLINE, ended.recv()).await {
            Ok(Some(vilago_core::Utterance::Ended(why))) => {
                assert!(why.contains("(failed)"), "{why}")
            }
            other => panic!("the call was left open: {other:?}"),
        }
    }

    /// Long enough for a phone to come back, short beside the ceiling.
    #[test]
    fn a_lost_phone_is_given_about_twenty_seconds() {
        assert_eq!(PHONE_GONE_AFTER, Duration::from_secs(20));
    }
}

#[cfg(test)]
mod what_the_harness_hears {
    //! **Above the seam** (#2216 PR 2): what the harness does with what any
    //! backend hears, as the realtime handler did it inline.
    use super::*;
    use vilago_core::Utterance;

    fn on_the_call() -> (OnTheCall, tokio::sync::mpsc::UnboundedReceiver<Utterance>) {
        let (said, line) = tokio::sync::mpsc::unbounded_channel();
        let h = OnTheCall::new(
            Arc::new(vilago_core::NoTools),
            Playout::new(),
            Arc::new(said),
            None,
        );
        (h, line)
    }

    #[tokio::test]
    async fn usage_does_not_keep_a_disconnected_voice_service_alive() {
        let (listener, mut line) = on_the_call();
        let listener = Arc::new(listener);
        let _held = Metered {
            leg: Box::new(Closing(None, false)),
            listener: Arc::downgrade(&listener),
        };
        listener
            .heard(Heard::Usage(crate::backend::Usage {
                tokens_in: 3,
                tokens_out: 2,
                ..Default::default()
            }))
            .await;
        drop(listener);
        assert!(
            matches!(line.try_recv(), Ok(Utterance::Usage(u)) if u.input_tokens==3 && u.unconfirmed)
        );
        assert!(line.is_closed());
    }

    fn fragment(who: Who, text: &str, start_ms: u64, end_ms: u64) -> Heard {
        Heard::Fragment {
            who,
            text: text.into(),
            start_ms,
            end_ms,
        }
    }

    #[tokio::test]
    async fn live_final_fragments_precede_the_close_code_in_arrival_order() {
        let (h, mut line) = on_the_call();
        h.heard(fragment(Who::Caller, "no", 5000, 5100)).await;
        h.heard(fragment(Who::Agent, "yes", 10, 20)).await;
        h.heard(fragment(Who::Caller, " no", 6299, 6500)).await;
        h.heard(fragment(Who::Caller, "later", 7700, 7900)).await;
        assert_eq!(line.try_recv().unwrap(), Utterance::Caller("no no".into()));
        h.heard(Heard::Closed {
            reason: "expired".into(),
        })
        .await;
        assert_eq!(line.try_recv().unwrap(), Utterance::Agent("yes".into()));
        assert_eq!(line.try_recv().unwrap(), Utterance::Caller("later".into()));
        assert!(matches!(line.try_recv(), Ok(Utterance::Ended(s)) if s.contains("expired")));
    }

    #[tokio::test]
    async fn live_goodbye_waits_for_silence_without_a_done_event() {
        let (h, mut line) = on_the_call();
        h.heard(fragment(Who::Agent, "Bye", 10, 210)).await;
        h.heard(fragment(Who::Agent, " for now.", 240, 600)).await;
        assert!(line.try_recv().is_err());
        tokio::time::timeout(Duration::from_secs(5), async {
            assert_eq!(
                line.recv().await.unwrap(),
                Utterance::Agent("Bye for now.".into())
            );
            assert_eq!(
                line.recv().await.unwrap(),
                Utterance::Ended("the agent said goodbye".into())
            );
        })
        .await
        .expect("idle flush and playout");
    }

    #[tokio::test]
    async fn live_usage_snapshots_are_not_token_responses() {
        let (h, _line) = on_the_call();
        for seconds in [2.5, 5.0] {
            h.heard(Heard::Usage(crate::backend::Usage {
                voice_seconds: Some(seconds),
                ..Default::default()
            }))
            .await;
        }
        let spent = h.spent.lock().unwrap();
        assert_eq!(spent.responses, 0);
        assert_eq!(spent.voice_seconds, Some(5.0));
        assert!(spent.unconfirmed);
    }

    fn line_of(who: Who, text: &str) -> Heard {
        Heard::Utterance {
            who,
            text: text.into(),
            item: None,
        }
    }

    /// **Lines go to the record as they come**, the caller's and the
    /// agent's; a reply done after one that isn't a goodbye ends nothing.
    #[tokio::test]
    async fn lines_go_to_the_record_as_they_come() {
        let (h, mut line) = on_the_call();
        assert!(h.heard(line_of(Who::Caller, "what's on")).await.is_empty());
        assert!(h.heard(line_of(Who::Agent, "Two rows.")).await.is_empty());
        assert!(matches!(line.try_recv(), Ok(Utterance::Caller(t)) if t == "what's on"));
        assert!(matches!(line.try_recv(), Ok(Utterance::Agent(t)) if t == "Two rows."));
        assert!(h.heard(Heard::ReplyDone).await.is_empty());
        assert!(line.try_recv().is_err(), "nothing ended");
    }

    /// **A goodbye ends the call once its reply is done**, not at its
    /// transcript, and once.
    #[tokio::test]
    async fn a_goodbye_ends_the_call_when_its_reply_is_done() {
        let (h, mut line) = on_the_call();
        h.heard(line_of(Who::Agent, "Bye for now.")).await;
        assert!(matches!(line.try_recv(), Ok(Utterance::Agent(_))));
        assert!(line.try_recv().is_err(), "not at the transcript");
        h.heard(Heard::ReplyDone).await;
        assert!(
            matches!(line.try_recv(), Ok(Utterance::Ended(w)) if w == "the agent said goodbye")
        );
        h.heard(Heard::ReplyDone).await;
        assert!(line.try_recv().is_err(), "once");
    }

    /// **A tool runs and its result goes back to the backend** to say; a
    /// jot's asks for no reply of its own (#1882 §1).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_tools_result_goes_back_and_a_jot_asks_for_no_reply() {
        let (h, _line) = on_the_call();
        for (name, resume) in [(vilago_core::JOT_TOOL, false), ("room_tasks", true)] {
            let said = h
                .heard(Heard::ToolCall {
                    id: "c1".into(),
                    name: name.into(),
                    args: "{}".into(),
                })
                .await;
            match said.as_slice() {
                [Say::ToolResult {
                    id, resume: asks, ..
                }] => {
                    assert_eq!(id, "c1");
                    assert_eq!(*asks, resume, "{name}");
                }
                other => panic!("{name}: {other:?}"),
            }
        }
    }

    /// **A backend that closes the session ends the call**, with its reason.
    #[tokio::test]
    async fn a_backend_closing_the_session_ends_the_call() {
        let (h, mut line) = on_the_call();
        h.heard(Heard::Closed {
            reason: "expired".into(),
        })
        .await;
        assert!(matches!(line.try_recv(), Ok(Utterance::Ended(w)) if w.contains("expired")));
    }

    /// **What a call spent adds up** over its replies (#2216 PR 1).
    #[tokio::test]
    async fn a_calls_spending_adds_up() {
        let (h, _line) = on_the_call();
        for (i, o) in [(100, 20), (50, 5)] {
            h.heard(Heard::Usage(crate::backend::Usage {
                tokens_in: i,
                tokens_out: o,
                ..Default::default()
            }))
            .await;
        }
        let spent = h.spent.lock().unwrap();
        assert_eq!(
            (spent.input_tokens, spent.output_tokens, spent.responses),
            (150, 25, 2)
        );
    }

    /// **The opening is built above the seam**: the same lines, a note
    /// framed as one, and the marker last, whichever backend says it.
    #[test]
    fn the_opening_is_built_above_the_seam() {
        use vilago_core::Prior;
        let o = opening(
            &[
                Prior::Person("hi".into()),
                Prior::Agent("hello".into()),
                Prior::Note("buy milk".into()),
            ],
            true,
        );
        assert_eq!(o.prior[0], Turn::Person("hi".into()));
        assert_eq!(o.prior[1], Turn::Agent("hello".into()));
        assert!(
            matches!(&o.prior[2], Turn::Note(t) if t.contains("Nobody is saying this to you now") && t.ends_with("buy milk")),
            "{:?}",
            o.prior[2]
        );
        assert!(
            o.marker.contains("a new call that you placed"),
            "{}",
            o.marker
        );
        assert!(opening(&[], false).marker.contains("you are picking it up"));
    }
}
