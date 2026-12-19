//! **What passes the relay** (#1110 LLD §4.4). agent-browser's calls go to
//! Chrome only if agent-browser makes them (0.39.1's, 0.43.0's and
//! 0.44.0's) and they read no cookie.
//! What Chrome sends back loses every cookie on the way. The relay is the
//! only way to an agent's Chrome, so this is where the session the harness
//! keeps (PR 2) stays out of the agent's reach.

use serde_json::{json, Value};

/// What the relay does with a call.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    /// To Chrome, as the filter read it: written again from what was judged,
    /// so a key given twice can't mean one thing here and another to Chrome
    /// (deploy's review of PR 1).
    Pass(String),
    /// Not to Chrome: this answer goes back to the caller instead.
    Refuse(String),
    /// Not JSON, or not a call: nothing to answer.
    Drop,
}

/// **Refused, with why**, though some are agent-browser's own.
pub const REFUSED: &[(&str, &str)] = &[
    (
        "Browser.setDownloadBehavior",
        "Chrome can't write to your folders, so downloads aren't kept",
    ),
    (
        "DOM.setFileInputFiles",
        "Chrome can't read your folders, so it can't upload a file",
    ),
    ("Network.getAllCookies", "cookies stay with the harness"),
    ("Network.getCookies", "cookies stay with the harness"),
    ("Storage.getCookies", "cookies stay with the harness"),
    ("Tracing.end", "a trace can carry cookies"),
    ("Tracing.start", "a trace can carry cookies"),
];

/// **agent-browser 0.39.1's calls and events, less [`REFUSED`]**: 106
/// names from its `cli/src/native/*.rs`, less six. An event name here is
/// harmless, since Chrome answers a call to one with an error.
///
/// **And 0.43.0's and 0.44.0's** (#2007), each named in its test: read with
/// `git grep -ho '"[A-Z][A-Za-z]*\.[a-z][A-Za-z]*"' <tag> --
/// ':(glob)cli/src/native/*.rs'`, less its two test files, which gives 113
/// names for 0.43.0 and 119 for 0.44.0. 0.43.0's two new ones and 0.44.0's
/// seven are here; the two 0.44.0 dropped stay, for 0.43.0. Still not here:
/// WebMCP's six, which 0.39.1 made too, and `Test.emit`, its tests' own.
pub const ALLOWED: &[&str] = &[
    "Accessibility.enable",
    "Accessibility.getFullAXTree",
    "Browser.close",
    "Browser.downloadProgress",
    "Browser.downloadWillBegin",
    "Browser.getVersion",
    "Browser.getWindowForTarget",
    "Browser.grantPermissions",
    "Browser.setContentsSize",
    "DOM.describeNode",
    "DOM.enable",
    "DOM.getBoxModel",
    "DOM.getContentQuads",
    "DOM.getDocument",
    "DOM.getFrameOwner",
    "DOM.getNodeForLocation",
    "DOM.querySelectorAll",
    "DOM.resolveNode",
    "DOM.scrollIntoViewIfNeeded",
    "DOMStorage.setDOMStorageItem",
    "Emulation.setDeviceMetricsOverride",
    "Emulation.setEmulatedMedia",
    "Emulation.setFocusEmulationEnabled",
    "Emulation.setGeolocationOverride",
    "Emulation.setLocaleOverride",
    "Emulation.setTimezoneOverride",
    "Emulation.setTouchEmulationEnabled",
    "Emulation.setUserAgentOverride",
    "Fetch.authRequired",
    "Fetch.continueRequest",
    "Fetch.continueWithAuth",
    "Fetch.disable",
    "Fetch.enable",
    "Fetch.failRequest",
    "Fetch.fulfillRequest",
    "Fetch.requestPaused",
    "IO.close",
    "IO.read",
    "Input.dispatchKeyEvent",
    "Input.dispatchMouseEvent",
    "Input.dispatchTouchEvent",
    "Input.insertText",
    "Inspector.detached",
    "Network.clearBrowserCookies",
    "Network.dataReceived",
    "Network.emulateNetworkConditions",
    "Network.enable",
    "Network.getResponseBody",
    "Network.loadingFailed",
    "Network.loadingFinished",
    "Network.requestWillBeSent",
    "Network.responseReceived",
    "Network.setCookies",
    "Network.setExtraHTTPHeaders",
    "Page.addScriptToEvaluateOnNewDocument",
    "Page.bringToFront",
    "Page.captureScreenshot",
    "Page.createIsolatedWorld",
    "Page.domContentEventFired",
    "Page.downloadProgress",
    "Page.downloadWillBegin",
    "Page.enable",
    "Page.frameDetached",
    "Page.frameNavigated",
    "Page.getFrameTree",
    "Page.getLayoutMetrics",
    "Page.handleJavaScriptDialog",
    "Page.javascriptDialogClosed",
    "Page.javascriptDialogOpening",
    "Page.loadEventFired",
    "Page.navigate",
    "Page.navigatedWithinDocument",
    "Page.printToPDF",
    "Page.reload",
    "Page.removeScriptToEvaluateOnNewDocument",
    "Page.screencastFrame",
    "Page.screencastFrameAck",
    "Page.setDocumentContent",
    "Page.setWebLifecycleState",
    "Page.startScreencast",
    "Page.stopScreencast",
    "Runtime.addBinding",
    "Runtime.callFunctionOn",
    "Runtime.consoleAPICalled",
    "Runtime.enable",
    "Runtime.evaluate",
    "Runtime.exceptionThrown",
    "Runtime.getProperties",
    "Runtime.releaseObject",
    "Runtime.releaseObjectGroup",
    "Runtime.runIfWaitingForDebugger",
    "Security.setIgnoreCertificateErrors",
    "Target.activateTarget",
    "Target.attachToTarget",
    "Target.attachedToTarget",
    "Target.closeTarget",
    "Target.createBrowserContext",
    "Target.createTarget",
    "Target.detachFromTarget",
    "Target.detachedFromTarget",
    "Target.getTargetInfo",
    "Target.getTargets",
    "Target.setAutoAttach",
    "Target.setDiscoverTargets",
    "Target.targetCreated",
    "Target.targetDestroyed",
    "Target.targetInfoChanged",
    "Tracing.dataCollected",
    "Tracing.tracingComplete",
];

/// The schemes `Page.navigate` and `Target.createTarget` may open. `file:`
/// would read Chrome's own profile, and `chrome:` its settings.
const OPENS: &[&str] = &["https:", "http:", "data:"];

/// **The one `about:` page opened.** Chrome opens `about:settings`,
/// `about:flags` and the like as `chrome://` pages (deploy's review of PR 1).
const BLANK: &str = "about:blank";

/// **An address as Chrome reads it** (the WHATWG URL rules): its tabs and
/// newlines dropped wherever they are, controls and spaces trimmed from its
/// ends, and lower-cased, since a scheme is case-blind.
fn as_chrome_reads(url: &str) -> String {
    let kept: String = url
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    kept.trim_matches(|c: char| c <= ' ').to_ascii_lowercase()
}

/// What Chrome sends that is dropped outright, wherever it is found.
const DROP_KEYS: &[&str] = &[
    "associatedCookies",
    "blockedCookies",
    "cookies",
    "exemptedCookies",
    "headersText",
    "requestHeadersText",
];

/// Header sets, which lose their cookie headers.
const HEADER_KEYS: &[&str] = &["headers", "requestHeaders", "responseHeaders"];

/// **The harness's own calls take ids from here up** (#1110 PR 2b). A
/// client's ids are below it, so an answer with one of these ids is the
/// harness's, and never reaches the client. Under `i32::MAX`: Chrome reads
/// an id as a 32-bit number.
pub const HARNESS_IDS: i64 = 1_000_000_000;

/// **A call that changes where a Chrome's traffic goes or which
/// certificates it trusts** (Yuki, 2026-10-20, gate 2), named. A Chrome
/// holding a website login refuses it, and one that took it can't take a
/// login.
pub fn moves_traffic(method: &str, params: Option<&Value>) -> Option<String> {
    let given = |k: &str| params.and_then(|p| p.get(k)).is_some_and(|v| !v.is_null());
    match method {
        "Security.setIgnoreCertificateErrors"
            if params
                .and_then(|p| p.get("ignore"))
                .and_then(Value::as_bool)
                == Some(true) =>
        {
            Some(method.to_string())
        }
        "Target.createBrowserContext" if given("proxyServer") || given("proxyBypassList") => {
            Some(format!("{method} with a proxy"))
        }
        _ => None,
    }
}

/// **A robot check a page can show** (#1836; Yuki, 2026-11-20, an idea from
/// opencode browse on #1730): it isn't an agent's to get past, so the relay
/// refuses input into it ([`CHALLENGES`]).
pub struct Challenge {
    /// What the agent is told it is.
    pub name: &'static str,
    /// Whether a frame's address is this check's.
    pub is: fn(&url::Url) -> bool,
    /// **Whether input into the page showing it is refused too**, not only
    /// input into its own frame: the page can't go on without a person.
    pub whole_page: bool,
    /// Why this entry is drawn as it is.
    pub why: &'static str,
}

/// **The robot checks the relay knows**, by their frames (#1836; the
/// website-logins LLD §4.6). **One whose address says `size=invisible` is
/// none** (the LLD): it asks nobody anything. MEASURED on each provider's
/// demo page with agent-browser, 2026-11-20.
pub const CHALLENGES: &[Challenge] = &[
    Challenge {
        name: "Cloudflare",
        is: cloudflare,
        whole_page: false,
        why: "Turnstile, and Cloudflare's \"Just a moment...\" page, draw their check in a frame \
              from challenges.cloudflare.com. Only that frame: a Turnstile on a form often passes \
              by itself, and its frame stays, showing \"Success!\" (MEASURED on \
              demo.turnstile.workers.dev), so the form must still take typing",
    },
    Challenge {
        name: "reCAPTCHA",
        is: recaptcha,
        whole_page: true,
        why: "Its checkbox is its anchor frame, /recaptcha/api2/anchor or /recaptcha/enterprise/\
              anchor, on www.google.com or www.recaptcha.net. Not its puzzle frame (bframe), which \
              loads hidden beside every anchor, an invisible one's too (MEASURED on Google's two \
              demos). The page can't be sent till a person ticks the box",
    },
    Challenge {
        name: "hCaptcha",
        is: hcaptcha,
        whole_page: true,
        why:
            "Its checkbox frame, from *.hcaptcha.com with frame=checkbox in its fragment. Not its \
              challenge frame (frame=challenge), which loads hidden beside every checkbox \
              (MEASURED on accounts.hcaptcha.com/demo). The page can't be sent till a person \
              ticks the box",
    },
];

fn host_is(u: &url::Url, host: &str) -> bool {
    u.host_str().is_some_and(|h| h.eq_ignore_ascii_case(host))
}

/// Whether `u`'s query or fragment holds `pair`, as one of its `&`-separated
/// parts.
fn says(u: &url::Url, pair: &str) -> bool {
    [u.query(), u.fragment()]
        .into_iter()
        .flatten()
        .any(|s| s.split('&').any(|p| p == pair))
}

fn cloudflare(u: &url::Url) -> bool {
    host_is(u, "challenges.cloudflare.com")
}

fn recaptcha(u: &url::Url) -> bool {
    (host_is(u, "www.google.com") || host_is(u, "www.recaptcha.net"))
        && u.path().starts_with("/recaptcha/")
        && u.path().ends_with("/anchor")
}

fn hcaptcha(u: &url::Url) -> bool {
    u.host_str()
        .is_some_and(|h| h.to_ascii_lowercase().ends_with(".hcaptcha.com"))
        && says(u, "frame=checkbox")
}

/// **The robot check a frame at `address` shows**, if it shows one
/// ([`CHALLENGES`]).
pub fn challenge(address: &str) -> Option<&'static Challenge> {
    let u = url::Url::parse(address).ok()?;
    if u.scheme() != "https" || says(&u, "size=invisible") {
        return None;
    }
    CHALLENGES.iter().find(|c| (c.is)(&u))
}

/// **Whether a call is input into a page**: a click, a key, typed text, a
/// touch. A wheel's scroll isn't: an agent may still read the page.
pub fn is_input(method: &str, params: Option<&Value>) -> bool {
    method.starts_with("Input.")
        && !(method == "Input.dispatchMouseEvent"
            && params.and_then(|p| p.get("type")).and_then(Value::as_str) == Some("mouseWheel"))
}

/// **Why input into a robot check is refused**, as agent-browser prints it
/// (#1836): `whole_page` when the page around it is refused too.
pub fn robot_check_refusal(c: &Challenge, whole_page: bool) -> String {
    format!(
        "{} a robot check ({}), and it isn't yours to get past, so {} takes no clicks or typing. \
         Tell your person the site stopped the browser, and offer another way, such as a \
         connection in Setup or doing this step themselves; if you were logging in, report it \
         with site_login as failed. Scrolling, screenshots and reading the page still work",
        if whole_page {
            "This page shows"
        } else {
            "This is"
        },
        c.name,
        if whole_page { "the page" } else { "it" },
    )
}

/// **A call from agent-browser**, judged by what passes any Chrome.
pub fn to_chrome(text: &str) -> Verdict {
    to_chrome_with(text, |_, _, _| None)
}

/// [`to_chrome`], and then by `this_chrome`: why this Chrome refuses a call
/// that passes the rest, if it does (gate 2, and the harness's own page
/// sessions, `relay::Harness`). It is given the call's method, parameters
/// and session.
pub fn to_chrome_with(
    text: &str,
    this_chrome: impl FnOnce(&str, Option<&Value>, Option<&str>) -> Option<String>,
) -> Verdict {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return Verdict::Drop;
    };
    let Some(method) = v.get("method").and_then(Value::as_str) else {
        return Verdict::Drop;
    };
    let why = refusal(method, v.get("params"))
        .or_else(|| not_a_clients_id(v.get("id")))
        .or_else(|| {
            this_chrome(
                method,
                v.get("params"),
                v.get("sessionId").and_then(Value::as_str),
            )
        });
    match why {
        None => Verdict::Pass(v.to_string()),
        Some(why) => {
            let mut r = json!({
                "id": v.get("id").cloned().unwrap_or(Value::Null),
                "error": {"code": -32000, "message": format!("vilago: {why} (#1110)")},
            });
            if let Some(s) = v.get("sessionId") {
                r["sessionId"] = s.clone();
            }
            Verdict::Refuse(r.to_string())
        }
    }
}

fn refusal(method: &str, params: Option<&Value>) -> Option<String> {
    if let Some((_, why)) = REFUSED.iter().find(|(m, _)| *m == method) {
        return Some(format!("{method} isn't passed to Chrome: {why}"));
    }
    if !ALLOWED.contains(&method) {
        return Some(format!(
            "{method} isn't one agent-browser uses, so it isn't passed to Chrome"
        ));
    }
    if method == "Page.navigate" || method == "Target.createTarget" {
        let url = params
            .and_then(|p| p.get("url"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let read = as_chrome_reads(url);
        if !(OPENS.iter().any(|s| read.starts_with(s)) || read == BLANK) {
            return Some(format!(
                "only https, http, data: and about:blank addresses are opened, not {url:?}"
            ));
        }
    }
    None
}

/// Why a call's id isn't a client's: a client's ids are whole numbers
/// below [`HARNESS_IDS`]. Negative ones too: agent-browser's inspector counts
/// down from -1000 (`inspect_server.rs`; deploy's review of #1150, M1).
fn not_a_clients_id(id: Option<&Value>) -> Option<String> {
    let ok = id.and_then(Value::as_i64).is_some_and(|i| i < HARNESS_IDS);
    (!ok).then(|| {
        format!(
            "a call's id is a number below {HARNESS_IDS}: the ones from there up are the harness's"
        )
    })
}

/// **What Chrome sends**, without its cookies. `None` for what isn't JSON.
pub fn from_chrome(text: &str) -> Option<String> {
    Some(scrubbed(serde_json::from_str(text).ok()?))
}

/// What Chrome sent, parsed, without its cookies.
pub fn scrubbed(mut v: Value) -> String {
    scrub(&mut v);
    v.to_string()
}

fn is_cookie(name: &str) -> bool {
    name.eq_ignore_ascii_case("cookie") || name.eq_ignore_ascii_case("set-cookie")
}

fn scrub(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for k in DROP_KEYS {
                m.remove(*k);
            }
            for k in HEADER_KEYS {
                match m.get_mut(*k) {
                    Some(Value::Object(h)) => h.retain(|name, _| !is_cookie(name)),
                    Some(Value::Array(h)) => {
                        h.retain(|e| !e.get("name").and_then(Value::as_str).is_some_and(is_cookie))
                    }
                    _ => {}
                }
            }
            for x in m.values_mut() {
                scrub(x);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(scrub),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn reply(v: &Verdict) -> Value {
        match v {
            Verdict::Refuse(r) => serde_json::from_str(r).unwrap(),
            other => panic!("not refused: {other:?}"),
        }
    }

    #[test]
    fn a_call_agent_browser_makes_passes_unchanged() {
        let m =
            json!({"id": 7, "method": "Page.captureScreenshot", "params": {}, "sessionId": "S"});
        match to_chrome(&m.to_string()) {
            Verdict::Pass(p) => assert_eq!(serde_json::from_str::<Value>(&p).unwrap(), m),
            other => panic!("not passed: {other:?}"),
        }
    }

    #[test]
    fn a_cookie_read_is_refused_with_its_id_and_session() {
        for method in [
            "Network.getCookies",
            "Network.getAllCookies",
            "Storage.getCookies",
        ] {
            let m = json!({"id": 3, "method": method, "sessionId": "S"});
            let r = reply(&to_chrome(&m.to_string()));
            assert_eq!(r["id"], 3);
            assert_eq!(r["sessionId"], "S");
            assert!(
                r["error"]["message"].as_str().unwrap().contains(method),
                "{r}"
            );
        }
    }

    #[test]
    fn a_call_agent_browser_never_makes_is_refused() {
        let r = reply(&to_chrome(
            &json!({"id": 1, "method": "Browser.getHistograms"}).to_string(),
        ));
        assert!(
            r["error"]["message"]
                .as_str()
                .unwrap()
                .contains("isn't one agent-browser uses"),
            "{r}"
        );
        assert!(r.get("sessionId").is_none());
    }

    #[test]
    fn downloads_uploads_and_traces_are_refused() {
        for method in [
            "Browser.setDownloadBehavior",
            "DOM.setFileInputFiles",
            "Tracing.start",
            "Tracing.end",
        ] {
            reply(&to_chrome(&json!({"id": 1, "method": method}).to_string()));
        }
    }

    #[test]
    fn only_web_addresses_are_opened() {
        for (method, url, ok) in [
            ("Page.navigate", "https://example.com/", true),
            ("Page.navigate", "http://example.com/", true),
            ("Page.navigate", "about:blank", true),
            ("Page.navigate", "data:text/html,hi", true),
            ("Page.navigate", "file:///etc/passwd", false),
            ("Page.navigate", "FILE:///etc/passwd", false),
            ("Page.navigate", "chrome://settings", false),
            ("Page.navigate", "view-source:https://example.com", false),
            ("Target.createTarget", "file:///proc/self/environ", false),
            ("Target.createTarget", "about:blank", true),
            // Chrome rewrites `about:<page>` to `chrome://<page>` (deploy's
            // review of PR 1), and reads a URL without its tabs and newlines.
            ("Page.navigate", "about:settings", false),
            ("Page.navigate", "ABOUT:flags", false),
            ("Page.navigate", "about:\nsettings", false),
            ("Target.createTarget", "about:net-export", false),
            ("Page.navigate", " ABOUT:BLANK\n", true),
        ] {
            let m = json!({"id": 1, "method": method, "params": {"url": url}});
            assert_eq!(
                matches!(to_chrome(&m.to_string()), Verdict::Pass(_)),
                ok,
                "{method} {url}"
            );
        }
    }

    #[test]
    fn what_isnt_json_or_has_no_method_is_dropped() {
        assert_eq!(to_chrome("not json"), Verdict::Drop);
        assert_eq!(to_chrome(&json!({"id": 1}).to_string()), Verdict::Drop);
        assert_eq!(from_chrome("not json"), None);
    }

    #[test]
    fn cookies_are_scrubbed_from_what_chrome_sends() {
        let event = json!({
            "method": "Network.responseReceivedExtraInfo",
            "params": {
                "headers": {"Set-Cookie": "sid=1", "COOKIE": "a=b", "x-ok": "1"},
                "headersText": "HTTP/1.1 200\r\nSet-Cookie: sid=1\r\n",
                "blockedCookies": [{"cookie": {"value": "sid=1"}}],
                "response": {"requestHeaders": {"cookie": "a=b", "accept": "*/*"}}
            }
        });
        let out: Value = serde_json::from_str(&from_chrome(&event.to_string()).unwrap()).unwrap();
        let p = &out["params"];
        assert_eq!(p["headers"], json!({"x-ok": "1"}));
        assert!(p.get("headersText").is_none() && p.get("blockedCookies").is_none());
        assert_eq!(p["response"]["requestHeaders"], json!({"accept": "*/*"}));
        let fetch = json!({"method": "Fetch.requestPaused", "params": {"responseHeaders": [
            {"name": "set-cookie", "value": "s=1"}, {"name": "content-type", "value": "text/html"}]}});
        let out: Value = serde_json::from_str(&from_chrome(&fetch.to_string()).unwrap()).unwrap();
        assert_eq!(
            out["params"]["responseHeaders"],
            json!([{"name": "content-type", "value": "text/html"}])
        );
        assert!(!from_chrome(&event.to_string()).unwrap().contains("sid=1"));
    }

    /// **The allowlist is agent-browser 0.39.1's own calls, less the
    /// refused** (LLD §4.4). Derived by grepping `"Domain.method"` strings
    /// in its `cli/src/native/*.rs`, which gives 106 names. Upgrading
    /// agent-browser means deriving it again.
    /// **What agent-browser 0.44.0 calls, and 0.43.0 did, beyond 0.39.1**
    /// (#2007): 0.43.0's two, 0.44.0's seven, and the two 0.44.0 no longer
    /// calls, kept for 0.43.0, which runs until its pin is lifted.
    #[test]
    fn agent_browser_0_44s_new_calls_pass_and_0_43s_still_do() {
        for method in [
            // New in 0.43.0: `state load`'s storage, and a HAR's event.
            "DOMStorage.setDOMStorageItem",
            "Network.dataReceived",
            // New in 0.44.0: a click's point, focus and touch emulation, a
            // tab kept live or frozen, and a snapshot's properties.
            "DOM.getContentQuads",
            "DOM.getNodeForLocation",
            "Emulation.setFocusEmulationEnabled",
            "Emulation.setTouchEmulationEnabled",
            "Page.setWebLifecycleState",
            "Runtime.getProperties",
            "Runtime.releaseObjectGroup",
            // 0.43.0's, which 0.44.0 no longer calls.
            "DOM.querySelectorAll",
            "DOM.scrollIntoViewIfNeeded",
        ] {
            let m = json!({"id": 1, "method": method, "params": {}});
            assert!(
                matches!(to_chrome(&m.to_string()), Verdict::Pass(_)),
                "{method}"
            );
        }
        // **WebMCP's are refused, as they were** (0.39.1 had them too), and
        // agent-browser's `Test.emit` is its tests' own.
        for method in ["WebMCP.enable", "WebMCP.invokeTool", "Test.emit"] {
            let m = json!({"id": 1, "method": method});
            reply(&to_chrome(&m.to_string()));
        }
    }

    #[test]
    fn the_allowlist_is_agent_browsers_less_the_refused() {
        assert_eq!(ALLOWED.len(), 109);
        assert!(ALLOWED.windows(2).all(|w| w[0] < w[1]), "sorted and unique");
        for (name, _) in REFUSED {
            assert!(!ALLOWED.contains(name), "{name}");
        }
        assert!(ALLOWED.iter().all(|m| m.split('.').count() == 2));
    }

    #[test]
    fn a_call_without_a_clients_id_is_refused() {
        for id in [
            json!(1_000_000_000i64),
            json!(2_000_000_000i64),
            json!(u64::MAX),
            json!(7.5),
            json!("7"),
            Value::Null,
        ] {
            let m = json!({"id": id, "method": "Page.enable"});
            let r = reply(&to_chrome(&m.to_string()));
            assert!(
                r["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("the harness's"),
                "{m}: {r}"
            );
        }
        // agent-browser's inspector counts down from -1000 (deploy's review
        // of #1150, M1).
        for id in [
            json!(999_999_999i64),
            json!(0),
            json!(-1),
            json!(-1000),
            json!(i64::MIN),
        ] {
            let m = json!({"id": id, "method": "Page.enable"});
            assert!(matches!(to_chrome(&m.to_string()), Verdict::Pass(_)), "{m}");
        }
    }

    #[test]
    fn a_certificate_override_or_a_proxied_context_moves_traffic() {
        let cert = "Security.setIgnoreCertificateErrors";
        assert!(moves_traffic(cert, Some(&json!({"ignore": true}))).is_some());
        assert_eq!(moves_traffic(cert, Some(&json!({"ignore": false}))), None);
        for k in ["proxyServer", "proxyBypassList"] {
            let mut params = json!({});
            params[k] = json!("http://10.0.0.1:443");
            assert!(
                moves_traffic("Target.createBrowserContext", Some(&params)).is_some(),
                "{k}"
            );
        }
        assert_eq!(
            moves_traffic(
                "Target.createBrowserContext",
                Some(&json!({"proxyServer": null}))
            ),
            None
        );
        assert_eq!(
            moves_traffic("Target.createBrowserContext", Some(&json!({}))),
            None
        );
        assert_eq!(
            moves_traffic("Page.navigate", Some(&json!({"url": "https://a.example"}))),
            None
        );
    }

    #[test]
    fn this_chromes_own_refusal_comes_after_the_rest() {
        let m = json!({"id": 3, "method": "Page.enable", "sessionId": "S"});
        let r = reply(&to_chrome_with(&m.to_string(), |method, _, session| {
            assert_eq!(
                session,
                Some("S"),
                "this Chrome's check is given the session"
            );
            Some(format!("{method} isn't for this one"))
        }));
        assert!(
            r["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Page.enable isn't for this one"),
            "{r}"
        );
        assert_eq!(r["id"], 3);
        assert_eq!(r["sessionId"], "S");
        let mut asked = false;
        let cookies = json!({"id": 4, "method": "Network.getAllCookies"});
        let _ = to_chrome_with(&cookies.to_string(), |_, _, _| {
            asked = true;
            None
        });
        assert!(
            !asked,
            "a call the filter refuses never reaches this Chrome's check"
        );
    }

    /// **The robot checks are told by their frames' addresses** (#1836).
    /// reCAPTCHA's and hCaptcha's were MEASURED on each provider's demo page
    /// with agent-browser, 2026-11-20: a visible reCAPTCHA's anchor and an
    /// hCaptcha's checkbox are checks; the puzzle frames that load hidden
    /// beside them, and an invisible reCAPTCHA's anchor, are not.
    /// Turnstile's frame is in a closed shadow root, so its address wasn't
    /// read: its entry goes by the host alone, and the path here is only an
    /// example.
    #[test]
    fn robot_checks_are_told_by_their_frames() {
        let named = |a: &str| challenge(a).map(|c| (c.name, c.whole_page));
        for (address, is) in [
            ("https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/b/turnstile/if/ov2/av0/rcv/x/0x4AAA/light/fbE/new/normal/auto/",
                Some(("Cloudflare", false))),
            ("https://www.google.com/recaptcha/api2/anchor?ar=1&k=6Le-wvkSAAAAAPBMRTvw0Q4Muexq9bi0DJwx_mJ-&co=aHR0cHM6Ly93d3cuZ29vZ2xlLmNvbTo0NDM.&hl=en&v=4i3aN5wAweL7i3ADI7BSX4B-&size=normal&sa=action&anchor-ms=20",
                Some(("reCAPTCHA", true))),
            ("https://www.recaptcha.net/recaptcha/enterprise/anchor?ar=1&k=x&size=compact",
                Some(("reCAPTCHA", true))),
            ("https://newassets.hcaptcha.com/captcha/v1/7b6de2b378178a05e8aa25e42494ec5883aa37f6/static/hcaptcha.html#frame=checkbox&id=0bglheiozce&host=accounts.hcaptcha.com&sentry=true&recaptchacompat=true",
                Some(("hCaptcha", true))),
            // Invisible: asks nobody anything.
            ("https://www.google.com/recaptcha/api2/anchor?ar=1&k=6LcmDCcUAAAAAL5QmnMvDFnfPTP4iCUYRk2MwC0-&hl=en&size=invisible&anchor-ms=20", None),
            ("https://newassets.hcaptcha.com/captcha/v1/x/static/hcaptcha.html#frame=checkbox-invisible&id=a", None),
            // Puzzle frames, loaded hidden beside every one.
            ("https://www.google.com/recaptcha/api2/bframe?hl=en&v=4i3aN5wAweL7i3ADI7BSX4B-&k=6Le-wvkSAAAAAPBMRTvw0Q4Muexq9bi0DJwx_mJ-", None),
            ("https://newassets.hcaptcha.com/captcha/v1/7b6de2b378178a05e8aa25e42494ec5883aa37f6/static/hcaptcha.html#frame=challenge&id=0bglheiozce&host=accounts.hcaptcha.com", None),
            // Other pages of theirs, and lookalikes.
            ("https://www.google.com/recaptcha/api2/demo", None),
            ("https://accounts.hcaptcha.com/demo", None),
            ("https://challenges.cloudflare.com.example.com/x", None),
            ("https://hcaptcha.com.example.com/x#frame=checkbox", None),
            ("http://challenges.cloudflare.com/x", None),
            ("about:blank", None),
            ("", None),
        ] {
            assert_eq!(named(address), is, "{address}");
        }
    }

    /// **Input is what a person does to a page**; a wheel's scroll, and
    /// every read, isn't (#1836).
    #[test]
    fn input_is_clicks_keys_text_and_touches_but_not_scrolling() {
        for (method, params, is) in [
            (
                "Input.dispatchMouseEvent",
                json!({"type": "mousePressed", "x": 1, "y": 1}),
                true,
            ),
            (
                "Input.dispatchMouseEvent",
                json!({"type": "mouseMoved", "x": 1, "y": 1}),
                true,
            ),
            (
                "Input.dispatchMouseEvent",
                json!({"type": "mouseWheel", "x": 1, "y": 1, "deltaX": 0, "deltaY": 100}),
                false,
            ),
            (
                "Input.dispatchKeyEvent",
                json!({"type": "keyDown", "key": "a"}),
                true,
            ),
            ("Input.insertText", json!({"text": "a"}), true),
            (
                "Input.dispatchTouchEvent",
                json!({"type": "touchStart", "touchPoints": []}),
                true,
            ),
            ("Page.captureScreenshot", json!({}), false),
            ("Accessibility.getFullAXTree", json!({}), false),
            ("Runtime.evaluate", json!({"expression": "1"}), false),
        ] {
            assert_eq!(is_input(method, Some(&params)), is, "{method} {params}");
        }
    }
}
