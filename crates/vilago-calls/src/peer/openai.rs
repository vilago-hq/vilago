//! WebRTC shared by both OpenAI protocols. Install the event handlers
//! before posting the offer. Each backend owns the message format and
//! decides when the session is ready.

use super::{drain_rtcp, forward, peer_connection, Closing};
use crate::backend::{Audio, Boxed};
use anyhow::{Context as _, Result};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use webrtc::data_channel::RTCDataChannel;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::track::track_local::TrackLocal;

pub(super) struct Transport {
    pub leg: Closing,
    pub events: Arc<RTCDataChannel>,
}

impl Transport {
    pub async fn new(audio: &Audio, camera: Option<&super::video::Camera>) -> Result<Self> {
        let vendor = match camera {
            Some(cam) => {
                super::peer_with_engine(vec![], super::video::engine(cam.vendor_profiles())?)
                    .await?
            }
            None => peer_connection(vec![]).await?,
        };
        // Closed on every way out from here, and handed on in `Legs` (#951).
        let closing = Closing::new(&vendor);
        let vendor_sender = vendor
            .add_track(Arc::clone(&audio.from_caller) as Arc<dyn TrackLocal + Send + Sync>)
            .await?;
        drain_rtcp(vendor_sender, "vendor-rtcp");
        // The vendor's control channel, created BEFORE the offer so the m-line
        // exists. This replaces the sideband, which the vendor resets the moment a
        // peer connects -- measured every time, all day, on 2026-09-18.
        let events = vendor
            .create_data_channel("oai-events", None)
            .await
            .context("oai-events")?;
        // The vendor's audio, forwarded to the phone as it arrives. Registered
        // before the offer, so no track can arrive ahead of its handler.
        let playout_us = Arc::clone(&audio.sent_us);
        let tp = Arc::clone(&audio.to_caller);
        // The newest sequence number seen from the vendor, for the receiver reports
        // below. A report that claims to have received nothing is worse than none.
        let seq = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let seq_rr = Arc::clone(&seq);
        let vendor_rr = Arc::clone(&vendor);
        vendor.on_track(Box::new(move |track, _, _| {
            let tp = Arc::clone(&tp);
            let playout_us = Arc::clone(&playout_us);
            let seq = Arc::clone(&seq);
            let seq_rr = Arc::clone(&seq_rr);
            let pc = Arc::clone(&vendor_rr);
            Box::pin(async move {
                crate::call_trace!("  peer: vendor track {} arrived", track.kind());
                if !super::goes_to_opus(track.kind()) {
                    tokio::spawn(async move { while track.read_rtp().await.is_ok() {} });
                    return;
                }
                let their_ssrc = track.ssrc();
                forward(
                    track,
                    tp,
                    "vendor->phone",
                    Some(Arc::clone(&seq)),
                    Some(Arc::clone(&playout_us)),
                );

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
                                last_sequence_number: seq_rr
                                    .load(std::sync::atomic::Ordering::Relaxed),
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
                                    crate::call_trace!("  vendor-rr: {sent} receiver reports sent");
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

        Ok(Self {
            leg: closing,
            events,
        })
    }

    pub async fn offer(&self) -> Result<String> {
        let vendor = self.leg.pc();
        let v_offer = vendor.create_offer(None).await?;
        let mut gather = vendor.gathering_complete_promise().await;
        vendor.set_local_description(v_offer).await?;
        let _ = gather.recv().await;
        let v_local = vendor.local_description().await.context("vendor offer")?;
        crate::call_trace!(
            "  peer: our offer to the vendor: {} bytes, {} candidates",
            v_local.sdp.len(),
            v_local.sdp.matches("a=candidate:").count()
        );
        Ok(v_local.sdp)
    }

    pub async fn answer(&self, answer: String) -> Result<Events> {
        let vendor = self.leg.pc();
        vendor
            .set_remote_description(RTCSessionDescription::answer(answer)?)
            .await?;
        Ok(Events::new(vendor, &self.events))
    }
}

/// **An open session**: its control channel, and the vendor's leg
/// held only weakly -- the tasks that say things hold this for as long as a
/// call's wrap-up wait, and `Closing` is what owns the leg (#951).
pub(crate) struct Events {
    pc: Weak<RTCPeerConnection>,
    pub(super) channel: Arc<RTCDataChannel>,
}

impl Events {
    pub(crate) fn new(pc: &Arc<RTCPeerConnection>, channel: &Arc<RTCDataChannel>) -> Self {
        Self {
            pc: Arc::downgrade(pc),
            channel: Arc::clone(channel),
        }
    }

    pub(super) fn watch_states(&self, t0: Instant) {
        let Some(pc) = self.pc.upgrade() else {
            return;
        };
        pc.on_peer_connection_state_change(Box::new(move |s| {
            Box::pin(async move {
                println!(
                    "  [{:>5.1}s] peer: vendor connection {s}",
                    t0.elapsed().as_secs_f32()
                )
            })
        }));
        pc.on_ice_connection_state_change(Box::new(move |s| {
            Box::pin(async move {
                println!(
                    "  [{:>5.1}s] peer: vendor ICE {s}",
                    t0.elapsed().as_secs_f32()
                )
            })
        }));
    }

    pub(super) fn pulse(&self, report_bytes: bool) -> Box<dyn crate::backend::Pulse> {
        Box::new(Pulse {
            pc: Weak::clone(&self.pc),
            channel: Arc::downgrade(&self.channel),
            report_bytes,
        })
    }
}

/// The heartbeat's weak hold on the vendor's leg (#951).
struct Pulse {
    pc: Weak<RTCPeerConnection>,
    channel: Weak<RTCDataChannel>,
    report_bytes: bool,
}

impl crate::backend::Pulse for Pulse {
    fn ended(&self) -> Option<bool> {
        use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState as S;
        let (pc, _channel) = (self.pc.upgrade()?, self.channel.upgrade()?);
        Some(matches!(pc.connection_state(), S::Closed | S::Failed))
    }

    fn line(&self) -> Boxed<'_, Option<String>> {
        Box::pin(async move {
            let (pc, channel) = (self.pc.upgrade()?, self.channel.upgrade()?);
            // Live's ICE counters can stay zero even with audio flowing.
            if !self.report_bytes {
                return Some(format!(
                    "vendor {} | oai-events {:?}",
                    pc.connection_state(),
                    channel.ready_state()
                ));
            }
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
            for (_, s) in pc.get_stats().await.reports {
                if let webrtc::stats::StatsReportType::CandidatePair(p) = s {
                    if p.bytes_received + p.bytes_sent > rx + tx {
                        rx = p.bytes_received;
                        tx = p.bytes_sent;
                    }
                }
            }
            Some(format!(
                "vendor {} | vendor leg rx {rx} tx {tx} | oai-events {:?}",
                pc.connection_state(),
                channel.ready_state()
            ))
        })
    }
}
