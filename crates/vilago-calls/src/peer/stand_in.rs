//! Both OpenAI backends against an HTTP endpoint and a real local WebRTC peer.
use super::{peer_connection, Tracks};
use crate::backend::{Audio, Boxed, Heard, Listener, MediaIo, Say, Setup};
use std::sync::Arc;
use std::time::Duration;
use webrtc::data_channel::RTCDataChannel;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
pub(super) const DEADLINE: Duration = Duration::from_secs(15);

/// **A stand-in vendor**: an endpoint that takes either POST and
/// answers it with a local peer's SDP, that peer, what arrives on its
/// `oai-events` channel, and the channel once it is there.
pub(super) async fn stand_in(
    live: bool,
    check: impl FnOnce(&serde_json::Value) + Send + 'static,
) -> (
    String,
    Arc<RTCPeerConnection>,
    tokio::sync::mpsc::UnboundedReceiver<String>,
    tokio::sync::oneshot::Receiver<Arc<RTCDataChannel>>,
) {
    stand_in_on(peer_connection(vec![]).await.unwrap(), live, None, check).await
}

/// Check the Live session even when we refuse it. A refusal specifies
/// the HTTP status and the voice expected on the Realtime offer.
pub(super) async fn stand_in_on(
    pc: Arc<RTCPeerConnection>,
    live: bool,
    refuse_live: Option<(u16, &'static str)>,
    check: impl FnOnce(&serde_json::Value) + Send + 'static,
) -> (
    String,
    Arc<RTCPeerConnection>,
    tokio::sync::mpsc::UnboundedReceiver<String>,
    tokio::sync::oneshot::Receiver<Arc<RTCDataChannel>>,
) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let (got_tx, got) = tokio::sync::mpsc::unbounded_channel();
    let (chan_tx, chan) = tokio::sync::oneshot::channel();
    let mut chan_tx = Some(chan_tx);
    pc.on_data_channel(Box::new(move |dc| {
        let got_tx = got_tx.clone();
        let tx = chan_tx.take();
        Box::pin(async move {
            dc.on_message(Box::new(move |m| {
                let _ = got_tx.send(String::from_utf8_lossy(&m.data).to_string());
                Box::pin(async {})
            }));
            if let Some(tx) = tx {
                let _ = tx.send(dc);
            }
        })
    }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    let answering = Arc::clone(&pc);
    tokio::spawn(tokio::time::timeout(DEADLINE, async move {
        async fn request(l: &tokio::net::TcpListener) -> (tokio::net::TcpStream, String, String) {
            let (mut s, _) = l.accept().await.unwrap();
            // The request: its head, then as many bytes as it says.
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let body_at = loop {
                let n = s.read(&mut chunk).await.unwrap();
                assert!(n > 0, "the request ended early");
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i + 4;
                }
            };
            let head = String::from_utf8_lossy(&buf[..body_at]).to_lowercase();
            let len: usize = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .expect("a content-length")
                .trim()
                .parse()
                .unwrap();
            while buf.len() < body_at + len {
                let n = s.read(&mut chunk).await.unwrap();
                assert!(n > 0, "the body ended early");
                buf.extend_from_slice(&chunk[..n]);
            }
            let body = String::from_utf8_lossy(&buf[body_at..]).to_string();
            (s, head, body)
        }
        let refused = if let Some((code, expected_voice)) = refuse_live {
            let (mut s, head, body) = request(&l).await;
            assert!(head.starts_with("post /v1/live/sessions http/"));
            s.write_all(
                format!(
                    "HTTP/1.1 {code} Refused\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
            let req: serde_json::Value = serde_json::from_str(&body).unwrap();
            Some((req, expected_voice))
        } else {
            None
        };
        let (mut s, head, body) = request(&l).await;
        let offer = if live {
            assert!(
                head.starts_with("post /v1/live/sessions http/"),
                "wrong endpoint"
            );
            assert!(head.contains("authorization: bearer k"));
            assert!(head.contains("content-type: application/json"));
            let req: serde_json::Value = serde_json::from_str(&body).unwrap();
            check(&req["session"]);
            assert_eq!(req["transport"]["type"], "webrtc");
            req["transport"]["sdp"].as_str().unwrap().to_owned()
        } else {
            let field = |name: &str| {
                let part = &body[body
                    .find(&format!("name=\"{name}\""))
                    .expect("multipart field")..];
                let part = &part[part.find("\r\n\r\n").unwrap() + 4..];
                &part[..part.find("\r\n--").unwrap()]
            };
            if let Some((req, expected_voice)) = refused {
                assert!(head.starts_with("post /v1/realtime/calls http/"));
                assert!(head.contains("authorization: bearer k"));
                let realtime: serde_json::Value = serde_json::from_str(field("session")).unwrap();
                assert_eq!(realtime["model"], "gpt-realtime-2.1");
                assert_eq!(realtime["audio"]["output"]["voice"], expected_voice);
                check(&req["session"]);
            }
            field("sdp").to_owned()
        };
        answering
            .set_remote_description(RTCSessionDescription::offer(offer).unwrap())
            .await
            .unwrap();
        let a = answering.create_answer(None).await.unwrap();
        let mut g = answering.gathering_complete_promise().await;
        answering.set_local_description(a).await.unwrap();
        let _ = g.recv().await;
        let answer = answering.local_description().await.unwrap().sdp;
        let reply = if live {
            let body = serde_json::json!({"session":{"id":"test"}, "transport":{"type":"webrtc", "sdp":answer}}).to_string();
            format!("HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len())
        } else {
            format!(
                "HTTP/1.1 201 Created\r\nLocation: /v1/realtime/calls/rtc_test\r\n\
                 Content-Type: application/sdp\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{answer}",
                answer.len()
            )
        };
        s.write_all(reply.as_bytes()).await.unwrap();
        let _ = s.flush().await;
    }));
    (format!("http://{at}/v1"), pc, got, chan)
}

/// The next thing the stand-in vendor was sent.
pub(super) async fn next(got: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> String {
    tokio::time::timeout(DEADLINE, got.recv())
        .await
        .expect("the vendor heard back in time")
        .unwrap()
}

/// What the backend heard, in order. Tool calls take their time.
/// The listener requests a continuation only for lookups.
#[derive(Default)]
pub(super) struct Heards(pub(super) std::sync::Mutex<Vec<Heard>>);

impl Listener for Heards {
    fn heard(&self, e: Heard) -> Boxed<'_, Vec<Say>> {
        Box::pin(async move {
            let answer = match &e {
                Heard::Fragment { .. } => {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    vec![]
                }
                Heard::ToolCall { id, name, .. } => {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    vec![Say::ToolResult {
                        id: id.clone(),
                        output: if name == "search_mail" {
                            "One invite."
                        } else {
                            "noted"
                        }
                        .into(),
                        resume: name != vilago_core::JOT_TOOL,
                    }]
                }
                _ => vec![],
            };
            self.0.lock().unwrap().push(e);
            answer
        })
    }
}

pub(super) struct StandIn {
    pub vendor: Arc<RTCPeerConnection>,
    pub dc: Arc<RTCDataChannel>,
    pub got: tokio::sync::mpsc::UnboundedReceiver<String>,
    pub heards: Arc<Heards>,
    pub leg: crate::backend::Leg,
}

pub(super) async fn connect(live: bool) -> StandIn {
    connect_with(live, None).await
}

pub(super) async fn connect_with(live: bool, backend_model: Option<&'static str>) -> StandIn {
    tokio::time::timeout(DEADLINE, open(live, backend_model))
        .await
        .expect("stand-in connected")
}

async fn open(live: bool, backend_model: Option<&'static str>) -> StandIn {
    use webrtc::data_channel::data_channel_state::RTCDataChannelState;
    let (url, vendor, mut got, chan) = stand_in(live, move |session| {
        let voice = session["instructions"].as_str().unwrap();
        assert!(voice.starts_with("test persona") && voice.contains("phone call"));
        assert_eq!(
            *session,
            serde_json::json!({
                "model":"gpt-live-1.2", "store":false, "instructions":voice,
                "audio":{"output":{"voice":"marin"}},
                "input":[{"type":"message","role":"developer","content":[{
                    "type":"input_text","text":super::opening(&[], false).marker
                }]}],
                "delegation":{"type":"responses", "responses":{
                    "model":backend_model.unwrap_or("gpt-6-luna"),
                    "instructions":"test persona", "parallel_tool_calls":false,
                    "tool_choice":"auto",
                    "tools":(["jot","recall","search_mail"]).map(|name| serde_json::json!({
                        "type":"function","name":name,"description":format!("test {name}"),
                        "parameters":{"type":"object","properties":{"text":{"type":"string"}}},
                        "strict":false
                    }))
                }}
            })
        );
    })
    .await;
    let model = if live {
        "gpt-live-1.2"
    } else {
        "gpt-realtime-2.1"
    };
    let backend = match backend_model {
        None => crate::Realtime::new(format!("{url}/"), "k", model),
        Some(tool_model) => crate::Realtime::with_backend_model(
            url,
            "k",
            model.into(),
            vilago_core::calls::CallBackend::OpenaiLive,
            Some(tool_model),
        ),
    }
    .backend;
    let tracks = Tracks::new();
    let heards = Arc::new(Heards::default());
    let ringing = vilago_core::Ringing {
        agent: "j1".into(),
        offer: String::new(),
        ice: vec![],
        instructions: "test persona".into(),
        digest: None,
        seed: vec![],
        opening: None,
        outgoing: false,
        limit: None,
    };
    let mut opened = tokio::time::timeout(
        DEADLINE,
        backend.open(Setup {
            ringing: &ringing,
            tools: &["jot", "recall", "search_mail"].map(|name| vilago_core::ToolDef {
                name: name.into(),
                description: format!("test {name}"),
                schema: serde_json::json!({"type":"object","properties":{"text":{"type":"string"}}}),
            }),
            media: MediaIo::OpusPassThrough {
                camera: None,
                audio: Audio {
                    from_caller: Arc::clone(&tracks.to_vendor),
                    to_caller: Arc::clone(&tracks.to_phone),
                    sent_us: Arc::new(std::sync::atomic::AtomicU64::new(0)),
                },
            },
            listener: Arc::clone(&heards) as Arc<dyn Listener>,
        }),
    )
    .await
    .expect("the vendor answered in time")
    .expect("the backend opened");
    let dc = chan.await.unwrap();
    while dc.ready_state() != RTCDataChannelState::Open {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(dc.label(), "oai-events");
    if live {
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut opened.ready)
                .await
                .is_err()
        );
        dc.send_text(r#"{"type":"session.started"}"#).await.unwrap();
    }
    opened.ready.await.unwrap();
    assert!(got.try_recv().is_err());

    StandIn {
        vendor,
        dc,
        got,
        heards,
        leg: opened.leg,
    }
}
