//! Spike — Delta Chat's call signaling, relayed to a realtime vendor.
//!
//! [ADR 0007](../../../docs/adr/0007-calls.md), steps 1 and 2. Three modes,
//! because they need very different things of the person running them:
//!
//! | mode | needs | answers |
//! |---|---|---|
//! | `capture` | a phone, the harness stopped | step 1: what is in `place_call_info` |
//! | `offer <file>` | a key, nothing else | does the vendor accept Delta Chat's SDP? |
//! | `answer` | a phone, a key, the harness stopped | step 2: does audio flow? |
//! | `solo` | a phone, a key, **nothing stopped** | the same, on its own account |
//!
//! **`solo` is the one to reach for.** It provisions its own chatmail account in
//! its own directory and prints an invite QR, so the live install keeps running
//! and keeps its accounts lock. `answer` uses the install's own accounts and
//! therefore needs the harness stopped, which is five minutes of an install
//! being down to measure one call.
//!
//! **`offer` is the cheap half of step 2 and comes first.** It posts an offer
//! captured earlier, so it costs no downtime, no ringing phone and no 120-second
//! clock — and if the vendor rejects Delta Chat's SDP, that is the whole answer
//! and the live run is not worth setting up.
//!
//! Step 1 is [answered](../../../docs/spikes/2026-09-18-call-offer.md): the
//! string is a complete SDP offer, and `capture` is kept because it is how a
//! fresh one is taken. Note that capturing does NOT need this program at all —
//! the offer is stored in the message's `param` and can be read out of `dc.db`
//! with no process and no downtime. What needs the live event is `answer`,
//! which has to reply inside the ring window.
//!
//! ```text
//! cargo run -p callspike -- offer /tmp/callspike-offer.sdp
//! systemctl --user stop vilago
//! cargo run -p callspike -- answer ~/.vilago 300
//! systemctl --user start vilago
//! ```
//!
//! The key is read the way the harness reads one: `$VILAGO_HOME/secrets/openai`,
//! trimmed, or `OPENAI_API_KEY`. It is passed to curl **on stdin**, never in
//! argv, because anything on this box can read `/proc/<pid>/cmdline` — the same
//! exposure `run` has without a PID namespace (`docs/feature-map.md` §1c).

mod downstream;
mod peer;
mod peer_rtc;
mod upstream;
mod vendor_ws;

use anyhow::{bail, Context as _, Result};
use deltachat::accounts::Accounts;
use deltachat::config::Config;
use deltachat::message::Message;
use deltachat::EventType;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// `RINGING_SECONDS` in dc-core (`src/calls.rs:38`), copied because it is
/// private. If the two ever disagree, this one is the wrong one.
const RINGING_SECONDS: i64 = 120;

const CAPTURE: &str = "/tmp/callspike-offer.sdp";
const ANSWER_OUT: &str = "/tmp/callspike-answer.sdp";

fn main() -> Result<()> {
    // Off unless RUST_LOG says otherwise, so the stack can be asked what it saw
    // instead of being reasoned about. `RUST_LOG=webrtc_sctp=debug,\
    // webrtc_dtls=debug,webrtc_srtp=debug,webrtc_ice=debug` is the one that
    // matters for a call that ends without saying why.
    env_logger::init();
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_else(|| "capture".into());
    match mode.as_str() {
        // Is the WEBSOCKET transport free of the ~30s death? It is not a
        // "call": no ICE, no consent verification, no call_id, nothing for a
        // strict RFC 7675 client to disagree with a lenient server about. If
        // this holds for minutes where every WebRTC call dies at 30s, leg B
        // belongs here and the price is decoding Opus on that leg.
        "ws" => {
            let vilago = std::env::var("VILAGO_HOME").unwrap_or_else(|_| {
                format!("{}/.vilago", std::env::var("HOME").unwrap_or_default())
            });
            let key = api_key(&vilago)?;
            let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(180);
            let model =
                std::env::var("CALLSPIKE_MODEL").unwrap_or_else(|_| "gpt-realtime-2.1".into());
            let url = format!("wss://api.openai.com/v1/realtime?model={model}");
            tokio::runtime::Runtime::new()?.block_on(async move {
                println!("ws: {url}");
                let h = tokio::task::spawn_blocking(move || -> Result<()> {
                    use tungstenite::{client::IntoClientRequest, connect, Message};
                    let mut req = url.into_client_request()?;
                    req.headers_mut()
                        .insert("Authorization", format!("Bearer {key}").parse()?);
                    let (mut ws, resp) = connect(req).context("ws connect")?;
                    println!("ws: HTTP {}", resp.status());
                    ws.send(Message::Text(r#"{"type":"response.create"}"#.into()))?;
                    let t0 = Instant::now();
                    let mut last = Instant::now();
                    while t0.elapsed() < Duration::from_secs(secs) {
                        match ws.read() {
                            Ok(Message::Text(t)) => {
                                let v: serde_json::Value =
                                    serde_json::from_str(&t).unwrap_or_default();
                                let kind = v["type"].as_str().unwrap_or("?");
                                if !kind.ends_with(".delta") {
                                    println!("  [{:>6.1}s] {kind}", t0.elapsed().as_secs_f32());
                                }
                                if last.elapsed() > Duration::from_secs(20) {
                                    last = Instant::now();
                                    println!("  [{:>6.1}s] still open", t0.elapsed().as_secs_f32());
                                }
                            }
                            Ok(Message::Close(c)) => {
                                println!(
                                    "  [{:>6.1}s] CLOSED by the vendor: {c:?}",
                                    t0.elapsed().as_secs_f32()
                                );
                                return Ok(());
                            }
                            Ok(_) => {}
                            Err(e) => {
                                println!("  [{:>6.1}s] ended: {e}", t0.elapsed().as_secs_f32());
                                return Ok(());
                            }
                        }
                    }
                    println!(
                        "  [{:>6.1}s] STILL OPEN at the ceiling",
                        t0.elapsed().as_secs_f32()
                    );
                    Ok(())
                });
                match tokio::time::timeout(Duration::from_secs(secs + 30), h).await {
                    Ok(Ok(r)) => r,
                    Ok(Err(e)) => bail!("ws task: {e}"),
                    Err(_) => Ok(()),
                }
            })
        }
        "sideband" => {
            let vilago = std::env::var("VILAGO_HOME").unwrap_or_else(|_| {
                format!("{}/.vilago", std::env::var("HOME").unwrap_or_default())
            });
            let key = api_key(&vilago)?;
            // An empty argument is absent, not a call id: `sideband "" 25` is
            // how a shell passes "make one for me".
            let id = args.next().filter(|s| !s.trim().is_empty());
            let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(30);
            tokio::runtime::Runtime::new()?.block_on(async move {
                let id = match id {
                    Some(id) => id,
                    None => {
                        // No live call to attach to, so make one from the last
                        // captured offer. Its candidates are dead, which does
                        // not matter: this is asking whether the CONTROL
                        // connection works at all.
                        let (_s, id, _b) = post_offer(&key, Path::new(CAPTURE))?;
                        id.context("no call id in Location")?
                    }
                };
                watch(key, id, secs, true).await
            })
        }
        "offer" => {
            let f = args.next().unwrap_or_else(|| CAPTURE.into());
            dry_run(Path::new(&f))
        }
        "peer" => {
            let dir = args.next().unwrap_or_else(|| {
                format!("{}/.callspike", std::env::var("HOME").unwrap_or_default())
            });
            let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(600);
            let vilago = std::env::var("VILAGO_HOME").unwrap_or_else(|_| {
                format!("{}/.vilago", std::env::var("HOME").unwrap_or_default())
            });
            let key = api_key(&vilago)?;
            tokio::runtime::Runtime::new()?.block_on(live(&dir, secs, Some(key), true, true))
        }
        // The vendor leg alone over WebRTC, fed a tone: no phone, no Delta Chat.
        "rtcsolo" => {
            let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(120);
            let vilago = std::env::var("VILAGO_HOME").unwrap_or_else(|_| {
                format!("{}/.vilago", std::env::var("HOME").unwrap_or_default())
            });
            let key = api_key(&vilago)?;
            tokio::runtime::Runtime::new()?.block_on(peer_rtc::solo(
                move |sdp| {
                    let f = std::env::temp_dir().join("callspike-solo-offer.sdp");
                    std::fs::write(&f, sdp)?;
                    post_offer(&key, &f)
                },
                secs,
            ))
        }
        "solo" => {
            let dir = args.next().unwrap_or_else(|| {
                format!("{}/.callspike", std::env::var("HOME").unwrap_or_default())
            });
            let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(600);
            let vilago = std::env::var("VILAGO_HOME").unwrap_or_else(|_| {
                format!("{}/.vilago", std::env::var("HOME").unwrap_or_default())
            });
            let key = api_key(&vilago)?;
            tokio::runtime::Runtime::new()?.block_on(live(&dir, secs, Some(key), true, false))
        }
        "capture" | "answer" => {
            let home = args.next().unwrap_or_else(|| {
                format!("{}/.vilago", std::env::var("HOME").unwrap_or_default())
            });
            let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(300);
            let key = if mode == "answer" {
                Some(api_key(&home)?)
            } else {
                None
            };
            tokio::runtime::Runtime::new()?.block_on(live(&home, secs, key, false, false))
        }
        other => {
            bail!("unknown mode {other:?}; expected capture, offer, sideband, answer or solo")
        }
    }
}

// ---------------------------------------------------------------- the vendor

/// The key, resolved the way `vilago_core::secrets` resolves one: the install's
/// shared directory, trimmed, then the environment. Never printed.
fn api_key(home: &str) -> Result<String> {
    let p = PathBuf::from(home).join("secrets").join("openai");
    if let Ok(raw) = std::fs::read_to_string(&p) {
        let v = raw.trim().to_string();
        if !v.is_empty() {
            println!("key: {} ({} chars)", p.display(), v.len());
            return Ok(v);
        }
    }
    if let Ok(v) = std::env::var("OPENAI_API_KEY") {
        if !v.trim().is_empty() {
            println!("key: $OPENAI_API_KEY ({} chars)", v.trim().len());
            return Ok(v.trim().to_string());
        }
    }
    bail!(
        "no key. Write one to {} or set OPENAI_API_KEY. This endpoint is \
         api.openai.com and an OpenRouter key cannot reach it: OpenRouter has \
         HTTP speech endpoints and no /v1/realtime at all",
        p.display()
    )
}

/// POST an SDP offer, return `(status, call_id, body)`.
///
/// Shells out to curl, like the dc-core spike and for its reason: an HTTP
/// client with multipart support re-resolves a dependency graph that only
/// builds because the workspace carries dc-core's own `Cargo.lock`. The harness
/// will use `reqwest`'s `multipart`; this is a spike, and curl is the shortest
/// path to an answer about somebody else's server.
/// The session the call is created with, in one place because two creation
/// paths now need it.
///
/// **Input transcription is OFF by default** — MEASURED on this account, the
/// session comes back with `"transcription": null`. Without it we get the
/// agent's half of the call as text and not the caller's, which is worse than
/// no record: ADR 0008 derives its note and its action items from this.
///
/// The voice is the vendor's list, not ours: alloy, ash, ballad, coral, echo,
/// sage, shimmer, verse, marin (the default) and cedar. They are not labelled by
/// gender anywhere in the API.
fn session_json() -> String {
    let model = std::env::var("CALLSPIKE_MODEL").unwrap_or_else(|_| "gpt-realtime-2.1".into());
    let voice = std::env::var("CALLSPIKE_VOICE").unwrap_or_else(|_| "marin".into());
    let transcribe =
        std::env::var("CALLSPIKE_TRANSCRIBE").unwrap_or_else(|_| "gpt-4o-transcribe".into());
    // **Brevity is the fix, not the queues.** MEASURED 2026-09-18: a 40-second
    // call in which the vendor generated 63.9 SECONDS of speech. Generation
    // runs far faster than real time, so a talkative model puts the caller
    // permanently behind and everything they say is answered while they are
    // still hearing an older answer. Capping and flushing manage that
    // downstream; saying less removes it.
    //
    // A placeholder for the agent's real persona, which ADR 0007 §3 says comes
    // from the definition via `system_prompt`.
    let instructions = std::env::var("CALLSPIKE_INSTRUCTIONS").unwrap_or_else(|_| {
        "You are on a phone call, so talk like a person on the phone. \
         Keep every reply to one or two short sentences. Never read out lists \
         or options. If something needs more detail, say so in a few words and \
         wait to be asked."
            .into()
    });
    std::env::var("CALLSPIKE_SESSION").unwrap_or_else(|_| {
        format!(
            r#"{{"type":"realtime","model":"{model}","instructions":"{instructions}","audio":{{"input":{{"transcription":{{"model":"{transcribe}"}}}},"output":{{"voice":"{voice}"}}}}}}"#
        )
    })
}

/// dc-core hands out ICE servers as JSON; webrtc-rs wants them typed, and is
/// stricter about them than dc-core is.
///
/// **A `turn:` URL with no credentials fails the whole peer connection**, not
/// just that server: webrtc-rs validates the list and returns `invalid turn
/// server credentials`, which arrives as a bridge that would not build.
/// MEASURED 2026-09-18, on the first live call this code ever took. So an entry
/// that cannot be used is dropped here, loudly, rather than being handed on.
///
/// Dropping all of them is survivable: host and server-reflexive candidates
/// still work, and the chatmail relay was measured handing out a private
/// `10.48.0.5` that no peer outside its network could use anyway.
fn ice_servers(json: &str) -> Vec<webrtc::ice_transport::ice_server::RTCIceServer> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        println!("  peer: ICE servers from dc-core did not parse as JSON");
        return vec![];
    };
    let mut out = vec![];
    for s in v.as_array().map(|a| a.as_slice()).unwrap_or_default() {
        let urls: Vec<String> = s["urls"]
            .as_array()
            .map(|u| {
                u.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let username = s["username"].as_str().unwrap_or("").to_string();
        let credential = s["credential"].as_str().unwrap_or("").to_string();
        let needs_auth = urls
            .iter()
            .any(|u| u.starts_with("turn:") || u.starts_with("turns:"));
        if urls.is_empty() {
            continue;
        }
        if needs_auth && (username.is_empty() || credential.is_empty()) {
            println!(
                "  peer: dropping {:?} — a turn URL with no credentials fails the \
                 whole connection",
                urls.first().map(String::as_str).unwrap_or("")
            );
            continue;
        }
        println!(
            "  peer: ICE {:?}{}",
            urls,
            if needs_auth {
                " (with credentials)"
            } else {
                ""
            }
        );
        out.push(webrtc::ice_transport::ice_server::RTCIceServer {
            urls,
            username,
            credential,
            // `credential_type` used to belong here and had to be set to
            // `Password` by hand: it derived Default as `Unspecified`, which
            // webrtc-rs matched with `_ => Err(ErrTurnCredentials)`, so every
            // `turn:` URL failed with "invalid turn server credentials" while
            // the credentials were perfectly good. That cost two live calls on
            // 2026-09-18. `webrtc 0.17` removed the field, so the trap is gone
            // and `RTCIceServer` is urls/username/credential and nothing else.
        });
    }
    out
}

fn post_offer(key: &str, sdp: &Path) -> Result<(u32, Option<String>, String)> {
    let url = std::env::var("CALLSPIKE_URL")
        .unwrap_or_else(|_| "https://api.openai.com/v1/realtime/calls".into());
    // Overridable whole, because the session schema is the vendor's and a wrong
    // guess should cost an environment variable rather than a rebuild.
    // **Input transcription is OFF by default** — MEASURED on this account, the
    // session comes back with `"transcription": null`. Without it we get the
    // agent's half of the call as text and not the caller's, which is worse
    // than no record: ADR 0008 derives its note and its action items from this.
    //
    // The voice is the vendor's list, not ours: alloy, ash, ballad, coral, echo,
    // sage, shimmer, verse, marin (the default) and cedar. They are not labelled
    // by gender anywhere in the API.
    let session = session_json();
    let head = std::env::temp_dir().join("callspike-head.txt");
    let body = std::env::temp_dir().join("callspike-body.txt");

    println!(
        "POST {url}\n  session: {session}\n  sdp: {} ({} bytes)",
        sdp.display(),
        std::fs::metadata(sdp).map(|m| m.len()).unwrap_or(0)
    );

    let mut child = Command::new("curl")
        .args([
            "-sS",
            "-K",
            "-", // the Authorization header arrives on stdin, not in argv
            "-X",
            "POST",
            &url,
            "-D",
            &head.to_string_lossy(),
            "-o",
            &body.to_string_lossy(),
            "-w",
            "%{http_code}",
            // `<file` reads the file as the field's VALUE. `@file` would
            // upload it as a file part, with a filename, and the API then
            // reports the field as missing entirely -- MEASURED 2026-09-18:
            // `Invalid multipart form, field "sdp" is required but not found`,
            // which reads as a rejected offer and is a malformed request.
            "-F",
            &format!("sdp=<{}", sdp.display()),
            "-F",
            &format!("session={session}"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .context("curl: is it installed?")?;
    child
        .stdin
        .take()
        .context("curl stdin")?
        .write_all(format!("header = \"Authorization: Bearer {key}\"\n").as_bytes())?;
    let out = child.wait_with_output()?;
    let status: u32 = String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .unwrap_or(0);
    let headers = std::fs::read_to_string(&head).unwrap_or_default();
    let answer = std::fs::read_to_string(&body).unwrap_or_default();

    // The call id is the last segment of Location (vendor-documented).
    let call_id = headers
        .lines()
        .find(|l| l.to_ascii_lowercase().starts_with("location:"))
        .and_then(|l| l.rsplit('/').next())
        .map(|s| s.trim().to_string());

    println!(
        "HTTP {status}{}",
        match &call_id {
            Some(id) => format!("   call_id={id}"),
            None => "   (no Location header)".into(),
        }
    );
    Ok((status, call_id, answer))
}

/// What the vendor accepted, which is the actual result of step 2.
fn compare(offer: &str, answer: &str) {
    let ml = |s: &str| -> Vec<String> {
        s.lines()
            .filter(|l| l.starts_with("m="))
            .map(|l| l.trim().to_string())
            .collect()
    };
    println!("\n--- what was offered ---");
    for l in ml(offer) {
        println!("  {l}");
    }
    println!("--- what came back ---");
    if !answer.starts_with("v=0") {
        println!(
            "  NOT AN SDP ANSWER. Body:\n{}",
            &answer[..answer.len().min(1200)]
        );
        return;
    }
    for l in ml(answer) {
        // A port of 0 is an m-line the answerer REJECTED. That is how "no
        // video" arrives, and it is not an error anywhere.
        let rejected = l.split_whitespace().nth(1) == Some("0");
        println!(
            "  {l}{}",
            if rejected {
                "   <-- REJECTED (port 0)"
            } else {
                ""
            }
        );
    }
    let has = |p: &str| answer.lines().any(|l| l.starts_with(p));
    println!(
        "  setup: {}   ice-lite: {}   candidates: {}",
        answer
            .lines()
            .find(|l| l.starts_with("a=setup:"))
            .unwrap_or("none"),
        has("a=ice-lite"),
        answer
            .lines()
            .filter(|l| l.starts_with("a=candidate:"))
            .count()
    );
}

/// Attach to a call's control connection and print what the vendor says.
///
/// **This is the only window onto the media leg.** The harness carries no
/// audio by design, and there is no retrospective API — a GET on a call is 404
/// — so whether the vendor ever saw a peer is knowable only from here, while
/// the call is up.
///
/// Synchronous tungstenite on a blocking task rather than the async stream:
/// the stream needs `futures-util`, and adding it bumped the whole futures
/// family 0.3.33 -> 0.3.34 in a lock that has to stay exactly as dc-core
/// resolved it (`AGENTS.md`).
async fn watch(key: String, call_id: String, secs: u64, speak: bool) -> Result<()> {
    println!("sideband: attaching to {call_id} for {secs}s");
    let h = tokio::task::spawn_blocking(move || -> Result<()> {
        use tokio_tungstenite::tungstenite::{client::IntoClientRequest, connect, Message};
        let url = format!("wss://api.openai.com/v1/realtime?call_id={call_id}");
        let mut req = url.into_client_request()?;
        req.headers_mut()
            .insert("Authorization", format!("Bearer {key}").parse()?);
        let (mut ws, resp) = connect(req).context("sideband connect")?;
        println!("sideband: HTTP {}", resp.status());
        let mut speak_at: Option<Instant> = None;
        // A read timeout, so the loop notices a close WHEN it happens instead
        // of when we next write. The previous run slept six seconds without
        // reading and then discovered the reset on the write, which put the
        // death anywhere in a six-second window.
        if let tokio_tungstenite::tungstenite::stream::MaybeTlsStream::Rustls(s) = ws.get_mut() {
            let _ = s
                .get_ref()
                .set_read_timeout(Some(Duration::from_millis(400)));
        }
        if speak {
            // **Not immediately.** `accept_incoming_call` sends the answer by
            // EMAIL, so the phone is still a mail hop away from having it, let
            // alone from finishing ICE and DTLS. MEASURED 2026-09-18: asking
            // for a response at once had the model speaking at 0.5s and
            // `output_audio_buffer.started` at 1.2s, into a peer connection
            // that did not exist yet; the caller heard a fragment as DTLS
            // finally came up and the session was reset just after.
            let wait: u64 = std::env::var("CALLSPIKE_SPEAK_AFTER")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(6);
            println!("sideband: will ask it to speak {wait}s in, once the peer exists");
            speak_at = Some(Instant::now() + Duration::from_secs(wait));
        }
        let t0 = Instant::now();
        let mut said = String::new();
        let mut audio = 0usize;
        while t0.elapsed() < Duration::from_secs(secs) {
            if let Some(at) = speak_at {
                if Instant::now() >= at {
                    speak_at = None;
                    ws.send(Message::Text(r#"{"type":"response.create"}"#.into()))?;
                    println!(
                        "  [{:>5.1}s] -> response.create",
                        t0.elapsed().as_secs_f32()
                    );
                }
            }
            match ws.read() {
                Ok(Message::Text(t)) => {
                    let v: serde_json::Value = serde_json::from_str(&t).unwrap_or_default();
                    let kind = v["type"].as_str().unwrap_or("?");
                    match kind {
                        // Accumulated rather than printed: one line per
                        // fragment buries every other event, and the sentence
                        // is what a person can check against what they heard.
                        "response.output_audio_transcript.delta" => {
                            said.push_str(v["delta"].as_str().unwrap_or(""))
                        }
                        "response.output_audio_transcript.done" => {
                            println!("  [{:>5.1}s] IT SAID: {said:?}", t0.elapsed().as_secs_f32());
                            said.clear();
                        }
                        // Audio deltas are base64 and enormous. Their SIZE is
                        // the measurement: bytes generated is what should have
                        // reached the phone.
                        "response.output_audio.delta" => {
                            audio += v["delta"].as_str().unwrap_or("").len();
                        }
                        "error" => println!("  [{:>5.1}s] ERROR {t}", t0.elapsed().as_secs_f32()),
                        _ => println!("  [{:>5.1}s] {kind}", t0.elapsed().as_secs_f32()),
                    }
                }
                Ok(Message::Close(c)) => {
                    println!("  sideband closed by the vendor: {c:?}");
                    break;
                }
                Ok(_) => {}
                Err(tokio_tungstenite::tungstenite::Error::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => {
                    println!(
                        "  [{:>5.1}s] sideband ended: {e}",
                        t0.elapsed().as_secs_f32()
                    );
                    break;
                }
            }
        }
        // NOT a measure of what reached the phone. On a WebRTC call the audio
        // travels over the peer connection and never appears here; this counts
        // only the `response.output_audio.delta` events a WEBSOCKET-transport
        // session would carry, and is 0 on every call by construction. Kept,
        // with this said, because the first version printed it beside a line
        // claiming it proved the media leg had failed -- which it cannot.
        // The partial transcript matters as much as the complete one: a
        // session that is reset mid-sentence never sends the `.done` event, so
        // printing only on `.done` throws away the only record of what the
        // caller should have heard.
        if !said.is_empty() {
            println!("  IT WAS SAYING: {said:?}");
        }
        println!(
            "sideband: {audio} audio bytes over the CONTROL connection (0 is expected \
             on a WebRTC call, where audio goes over the peer connection)"
        );
        Ok(())
    });
    match tokio::time::timeout(Duration::from_secs(secs + 10), h).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => bail!("sideband task: {e}"),
        Err(_) => {
            println!("sideband: still blocked on a read at the ceiling");
            Ok(())
        }
    }
}

fn dry_run(sdp: &Path) -> Result<()> {
    if !sdp.exists() {
        bail!(
            "no offer at {}. Take one first: `capture`, or read it out of dc.db",
            sdp.display()
        );
    }
    let home = std::env::var("VILAGO_HOME")
        .unwrap_or_else(|_| format!("{}/.vilago", std::env::var("HOME").unwrap_or_default()));
    let key = api_key(&home)?;
    let offer = std::fs::read_to_string(sdp)?;
    let (status, _id, answer) = post_offer(&key, sdp)?;
    compare(&offer, &answer);
    if (200..300).contains(&status) {
        std::fs::write(ANSWER_OUT, &answer)?;
        println!("\nanswer written to {ANSWER_OUT}");
        println!(
            "\nNOTE: this offer's candidates are from a call that has ENDED, so no \
             media can flow from it. What it proves is that the vendor parses and \
             answers Delta Chat's SDP. Audio is the `answer` mode."
        );
    } else if answer.contains("invalid_request_error") || answer.contains("invalid_form_data") {
        println!(
            "\nthe REQUEST was refused, not the offer. Nothing is settled about \
             Delta Chat's SDP until a well-formed post gets a verdict on it"
        );
    } else {
        println!("\nthe vendor refused the OFFER — that is step 2's answer, and it is R1");
    }
    Ok(())
}

// ------------------------------------------------------------------ dc-core

async fn live(home: &str, secs: u64, key: Option<String>, solo: bool, bridge: bool) -> Result<()> {
    let dir = PathBuf::from(home).join("accounts");
    println!("accounts dir: {}", dir.display());
    let mut accounts = Accounts::new(dir, true).await.context(
        "cannot open the accounts directory. dc-core allows ONE process per \
         accounts dir, so the harness has to be stopped first: \
         systemctl --user stop vilago",
    )?;

    // Reuse before provisioning: a chatmail account lingers for months, and a
    // spike that mints one per run bills the droplet for its own iteration
    // count. Which of the two happened is REPORTED, because "was this a new
    // account" is the first question asked of any live result here.
    let mut ids = accounts.get_all();
    if solo && ids.is_empty() {
        let id = accounts.add_account().await?;
        provision(accounts.get_account(id).context("new account")?).await?;
        ids = accounts.get_all();
        println!("provisioned 1 NEW chatmail account (0 reused)");
    } else if solo {
        println!(
            "reusing {} existing account(s) (0 newly provisioned)",
            ids.len()
        );
    } else {
        println!("REUSED the install's accounts; this spike provisions none of them");
    }
    if ids.is_empty() {
        bail!("no accounts under {home}");
    }
    let mut callable = 0;
    for id in &ids {
        let Some(ctx) = accounts.get_account(*id) else {
            continue;
        };
        let addr = ctx
            .get_config(Config::ConfiguredAddr)
            .await?
            .unwrap_or_default();
        let name = ctx
            .get_config(Config::Displayname)
            .await?
            .unwrap_or_default();
        let who = ctx.get_config_int(Config::WhoCanCallMe).await?;
        if who != 2 {
            callable += 1;
        }
        println!(
            "  account {id}: {name} <{addr}>  who_can_call_me={who} ({})",
            who_label(who)
        );
        // What dc-core will hand the peer, seen BEFORE a call rather than
        // during one: digits blanked, because the credential is in there.
        if let Ok(j) = deltachat::calls::ice_servers(&ctx).await {
            let shape: String = j.replace(|c: char| c.is_ascii_digit(), "#");
            println!(
                "      ice json: {} chars, shape {}",
                j.len(),
                &shape[..shape.len().min(140)]
            );
        }
    }
    if callable == 0 {
        bail!(
            "every account is who_can_call_me=Nobody, so no IncomingCall can fire \
             and a silent run would read as 'the call never arrived'"
        );
    }

    accounts.start_io().await;

    // **Wait for IMAP before asking anybody to call.** `start_io` returns long
    // before a connection exists, and a call that arrives during the cold start
    // is fetched whenever the first full cycle happens to run. MEASURED
    // 2026-09-18: an offer sent while this was still connecting was seen 110s
    // later, with 10s left of the ring window, against ~2s to a harness whose
    // IDLE was already up. The window is not generous enough to absorb a cold
    // start, and this is the harness's problem too, not just the spike's.
    let t0 = Instant::now();
    let mut ready = false;
    while t0.elapsed() < Duration::from_secs(180) {
        let states: Vec<String> = ids
            .iter()
            .filter_map(|id| accounts.get_account(*id))
            // The type is not exported; Debug is, and this only needs to know
            // whether every account has stopped connecting.
            .map(|c| format!("{:?}", c.get_connectivity()))
            .collect();
        if states.iter().all(|s| s == "Connected" || s == "Working") {
            println!(
                "\nIMAP up on all {} accounts after {:.1}s",
                states.len(),
                t0.elapsed().as_secs_f32()
            );
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    if !ready {
        println!(
            "\nstill not connected after {:.0}s — going ahead anyway, but treat any \
             latency from this run as the cold start rather than the transport",
            t0.elapsed().as_secs_f32()
        );
    }

    if solo {
        for id in &ids {
            let Some(ctx) = accounts.get_account(*id) else {
                continue;
            };
            let qr = deltachat::securejoin::get_securejoin_qr(&ctx, None)
                .await
                .context("mint the invite")?;
            println!("\n{}", render_qr(&qr));
            println!("Scan with Delta Chat if this is not already a contact:\n\n  {qr}\n");
        }
    }

    println!("\nREADY — listening for {secs}s. Call one of the agents above from your phone.");
    if key.is_some() {
        println!("It will be ANSWERED, so keep the phone at your ear and say something.");
    } else {
        println!("It will be captured and declined.");
    }

    let emitter = accounts.get_event_emitter();
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut msgs = 0u32;
    while Instant::now() < deadline {
        let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), emitter.recv()).await
        else {
            continue;
        };
        let Some(ctx) = accounts.get_account(ev.id) else {
            continue;
        };
        match ev.typ {
            EventType::IncomingMsg { msg_id, .. } => {
                msgs += 1;
                let msg = Message::load_from_db(&ctx, msg_id).await?;
                println!(
                    "\nordinary message, account {}: {}",
                    ev.id,
                    lag(msg.get_timestamp(), msg.get_received_timestamp())
                );
            }
            EventType::IncomingCall {
                msg_id,
                chat_id,
                place_call_info,
                has_video,
            } => {
                println!(
                    "\n=== IncomingCall — account {} chat {chat_id} msg {msg_id} ===",
                    ev.id
                );
                println!("has_video: {has_video}");
                let msg = Message::load_from_db(&ctx, msg_id).await?;
                println!("{}", lag(msg.get_timestamp(), msg.get_received_timestamp()));
                report(&place_call_info);
                std::fs::write(CAPTURE, &place_call_info).ok();
                println!("\nwritten verbatim to {CAPTURE}");

                let Some(key) = key.as_deref() else {
                    ctx.end_call(msg_id).await.context("end_call")?;
                    println!("declined, so the caller's phone stops ringing");
                    accounts.stop_io().await;
                    return Ok(());
                };

                if bridge {
                    // ADR 0007 §1: be the peer, rather than handing the caller
                    // to somebody who cannot speak its protocol.
                    let ice_json = deltachat::calls::ice_servers(&ctx)
                        .await
                        .unwrap_or_default();
                    let ice = ice_servers(&ice_json);
                    println!("  peer: {} ICE server(s) from dc-core", ice.len());
                    // CALLSPIKE_RTC=1 puts leg B back on WebRTC, generating our
                    // own RTP rather than relaying the caller's packets: the
                    // one difference from the Chromium page that held two
                    // minutes, and the one never tested. See `peer_rtc`.
                    let (answer, _keep): (String, Box<dyn std::any::Any + Send>) =
                        if std::env::var("CALLSPIKE_RTC").is_ok() {
                            let k = key.to_string();
                            let (a, _id, phone, vendor) = peer_rtc::bridge(
                                &place_call_info,
                                ice,
                                move |sdp| {
                                    let f = std::env::temp_dir().join("callspike-rtc-offer.sdp");
                                    std::fs::write(&f, sdp)?;
                                    post_offer(&k, &f)
                                },
                                "",
                            )
                            .await
                            .context("bridge")?;
                            (a, Box::new((phone, vendor)))
                        } else {
                            let (a, phone) =
                                peer::bridge_ws(&place_call_info, ice, key, &session_json())
                                    .await
                                    .context("bridge")?;
                            (a, Box::new(phone))
                        };
                    println!(
                        "  peer: our answer is {} bytes, {} candidates",
                        answer.len(),
                        answer.matches("a=candidate:").count()
                    );
                    ctx.accept_incoming_call(msg_id, answer)
                        .await
                        .context("accept_incoming_call")?;
                    println!(
                        "\nACCEPTED AS A PEER, {}s left of the window. Listening 300s.",
                        msg.get_timestamp() + RINGING_SECONDS - now()
                    );
                    let started = Instant::now();
                    let until = Instant::now() + Duration::from_secs(300);
                    while Instant::now() < until {
                        let Ok(Some(e)) =
                            tokio::time::timeout(Duration::from_secs(5), emitter.recv()).await
                        else {
                            continue;
                        };
                        if let EventType::CallEnded { msg_id, .. } = e.typ {
                            // Who ended it is the question. We never call
                            // end_call here, so a CallEnded means the CALLER
                            // hung up or its client gave up -- and the elapsed
                            // time says which is plausible.
                            println!(
                                "CallEnded (msg {msg_id}) after {:.1}s of call",
                                started.elapsed().as_secs_f32()
                            );
                            break;
                        }
                    }
                    accounts.stop_io().await;
                    return Ok(());
                }

                // The clock that matters: everything from here has to happen
                // inside what is left of the ring window.
                let left = msg.get_timestamp() + RINGING_SECONDS - now();
                println!("\n{left}s left of the ring window; posting to the vendor");
                let (status, call_id, answer) = post_offer(key, Path::new(CAPTURE))?;
                compare(&place_call_info, &answer);
                if !(200..300).contains(&status) || !answer.starts_with("v=0") {
                    ctx.end_call(msg_id).await.ok();
                    bail!("no usable answer (HTTP {status}); call ended. This is step 2's result");
                }
                std::fs::write(ANSWER_OUT, &answer).ok();
                ctx.accept_incoming_call(msg_id, answer)
                    .await
                    .context("accept_incoming_call")?;
                println!(
                    "\nACCEPTED with the vendor's answer, {}s left of the window. call_id={}",
                    msg.get_timestamp() + RINGING_SECONDS - now(),
                    call_id.clone().unwrap_or_else(|| "none".into())
                );
                // Attach and make it speak FIRST. Then the person answering
                // only has to listen, and what we see here can be compared
                // against what they heard: transcript but no audio at the
                // phone isolates the media leg from the session.
                if let Some(id) = call_id.clone() {
                    let k = key.to_string();
                    tokio::spawn(async move {
                        if let Err(e) = watch(k, id, 110, true).await {
                            println!("sideband failed: {e:#}");
                        }
                    });
                }
                println!("Listening for events for 120s. You should HEAR it speak first.");

                let until = Instant::now() + Duration::from_secs(120);
                while Instant::now() < until {
                    let Ok(Some(e)) =
                        tokio::time::timeout(Duration::from_secs(5), emitter.recv()).await
                    else {
                        continue;
                    };
                    match e.typ {
                        EventType::CallEnded { msg_id, .. } => {
                            println!("CallEnded (msg {msg_id})");
                            accounts.stop_io().await;
                            return Ok(());
                        }
                        EventType::IncomingCallAccepted { .. } => println!("IncomingCallAccepted"),
                        EventType::OutgoingCallAccepted { .. } => println!("OutgoingCallAccepted"),
                        _ => {}
                    }
                }
                println!("120s up, still connected as far as dc-core knows");
                accounts.stop_io().await;
                return Ok(());
            }
            _ => {}
        }
    }
    accounts.stop_io().await;
    bail!(
        "no IncomingCall within {secs}s. Ordinary messages seen: {msgs} — {}. \
         The ceiling firing is a result, not a hang",
        if msgs > 0 {
            "so the instrument works and the CALL specifically did not arrive"
        } else {
            "so nothing arrived at all and this run says nothing about calls"
        }
    )
}

/// A fresh chatmail account in the spike's own directory.
///
/// Shells out to curl for the reason the dc-core spike gives, but parses the
/// reply with `serde_json` rather than by hand: that spike records its own
/// hand-rolled parser being WRONG for a password containing a quote, and the
/// symptom was an authentication failure naming nothing.
///
/// `who_can_call_me` is set to Everybody, because the default excludes contact
/// requests (`src/calls.rs:363`) and a freshly scanned invite is exactly that
/// until the chat is accepted — the call would ring on the phone and emit
/// nothing here, which is the false negative this spike exists to avoid.
async fn provision(ctx: deltachat::context::Context) -> Result<()> {
    let host = std::env::var("CALLSPIKE_CHATMAIL").unwrap_or_else(|_| "blazemarks.org".into());
    println!("provisioning a new account on {host}…");
    let out = Command::new("curl")
        .args(["-sS", "-X", "POST", &format!("https://{host}/new")])
        .output()
        .context("curl")?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).context("chatmail /new")?;
    let email = v["email"].as_str().context("no email in /new")?;
    let pw = v["password"].as_str().context("no password in /new")?;
    ctx.set_config(Config::Addr, Some(email)).await?;
    ctx.set_config(Config::MailPw, Some(pw)).await?;
    ctx.set_config(Config::Displayname, Some("callspike"))
        .await?;
    ctx.set_config(Config::Bot, Some("0")).await?;
    ctx.set_config(Config::WhoCanCallMe, Some("0")).await?;
    ctx.configure().await.context("configure")?;
    println!("configured {email}");
    Ok(())
}

/// A QR a terminal can show, copied from the harness's own `render_qr`.
fn render_qr(data: &str) -> String {
    use qrcodegen::{QrCode, QrCodeEcc};
    let Ok(code) = QrCode::encode_text(data, QrCodeEcc::Low) else {
        return String::new();
    };
    let n = code.size();
    let mut out = String::new();
    // Two rows per line via half-blocks, or the QR is twice as tall as it is
    // wide and will not fit a terminal.
    for y in (-2..n + 2).step_by(2) {
        for x in -2..n + 2 {
            out.push(match (code.get_module(x, y), code.get_module(x, y + 1)) {
                (false, false) => '█',
                (false, true) => '▀',
                (true, false) => '▄',
                (true, true) => ' ',
            });
        }
        out.push('\n');
    }
    out
}

/// The values of dc-core's `WhoCanCallMe` (`src/calls.rs:796`).
fn who_label(n: i32) -> &'static str {
    match n {
        0 => "Everybody",
        1 => "Contacts — the default; excludes contact requests",
        2 => "Nobody — no IncomingCall is emitted at all",
        _ => "unknown to this spike",
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

/// The lag dc-core itself would compute. `is_stale()` reads `timestamp_sent`,
/// which is what `Message::get_timestamp()` returns when it is set.
fn lag(sent: i64, received: i64) -> String {
    let now = now();
    format!(
        "sent {sent}, received {received}, seen {now} — \
         sent→seen {}s, received→seen {}s, {}s left of the {RINGING_SECONDS}s ring window",
        now - sent,
        now - received,
        sent + RINGING_SECONDS - now
    )
}

/// What the string is, before what it says.
fn report(info: &str) {
    let lines: Vec<&str> = info.lines().collect();
    println!(
        "\nplace_call_info: {} bytes, {} lines",
        info.len(),
        lines.len()
    );
    println!("begins \"v=0\": {}", info.starts_with("v=0"));
    let count = |p: &str| lines.iter().filter(|l| l.starts_with(p)).count();
    println!("  m= lines:            {}", count("m="));
    println!("  a=candidate:         {}", count("a=candidate:"));
    println!("  a=end-of-candidates: {}", count("a=end-of-candidates"));
    println!(
        "  a=fingerprint:       {}   (DTLS-SRTP)",
        count("a=fingerprint:")
    );
    for l in lines.iter().filter(|l| l.starts_with("m=")) {
        println!("      {l}");
    }
}
