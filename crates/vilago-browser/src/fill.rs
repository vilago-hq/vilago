//! **The password fill** (agent-driven logins, LLD 2026-10-24): the agent
//! drives the login in its own browser, clicks into the password box, and
//! asks; the harness types the login's password into that box. Nothing else
//! of the login is the harness's.
//!
//! **Its guard is the whole of its security** (deploy's review of the
//! LLD): a page can talk the agent into asking anywhere. So the password
//! goes only into the one focused password box of the turn's pages, in a
//! frame whose origin is https on the login's own site, as Chrome's own
//! frame tree says it -- never as a page or the agent says it.
//! - **The focused element**, by the page's own chain of focus: the top
//!   frame's `activeElement`, and while that is a frame's element, the
//!   frame it holds (`DOM.describeNode`). `document.hasFocus()` can't tell
//!   it: agent-browser's headless Chrome says every tab has focus
//!   (MEASURED, 2026-10-25). Another site's frame runs in another process
//!   and isn't in the page's frame tree: focus inside one is refused.
//! - **Check and fill in one call** on that element, in an isolated world
//!   no page script sees: still focused, a visible, enabled, writable
//!   password box, on the origin the frame tree gave; then its value set
//!   through the native setter, and `input` and `change` dispatched, as a
//!   password manager does. No page script runs between the check and the
//!   set, so focus can't move between them, and the value goes to the
//!   element checked. GameChanger's form takes a value set so (MEASURED on
//!   its real page, 2026-10-25, never submitted).
//! - **The password is only that call's argument**: never in the code, an
//!   answer, an error, or a log line. Every error here is the harness's own
//!   words, never Chrome's.
//! - **The frame tree read again after**: its `loaderId` or origin changed,
//!   the page moved on during the fill, and it is said so. Never retried.

use serde_json::{json, Value};

/// **What the fill asks of a Chrome**: the relay's `Harness` in the
/// harness, a made-up Chrome in tests.
pub trait Calls {
    /// One call, in `session` or the browser's own.
    fn call(&self, session: Option<&str>, method: &str, params: Value) -> anyhow::Result<Value>;
    /// A page session of the caller's own on `target`.
    fn attach(&self, target: &str) -> anyhow::Result<String>;
    /// That session, ended.
    fn detach(&self, session: &str);
    /// **`secret` hidden from the client** from now till this Chrome closes
    /// (deploy's review of #1239, H1).
    fn hide(&self, secret: &str);
}

/// **Where a login's password may go**: the login page's host, and the
/// hosts it is known to land on.
pub struct Site<'a> {
    pub hosts: &'a [String],
}

impl Site<'_> {
    /// **Whether a frame is on the site**: its host is one of the login's,
    /// or under the frame's registrable domain as Chrome reckons it with
    /// the public suffix list (`domainAndRegistry`), and so is one of the
    /// login's. `evil.github.io`'s registrable domain is itself, so it
    /// isn't `you.github.io`'s site; `auth.example.com` is
    /// `www.example.com`'s. With no registrable domain (an address, or
    /// `localhost`), only the very host. **So any host under the registrable
    /// domain is the site** (#1239's review, F3): a shared host on the list
    /// (`github.io`) is many sites, but one not on it counts as one site, and
    /// another customer's subdomain there is the login's site too.
    pub fn holds(&self, host: &str, registrable: &str) -> bool {
        let host = host.to_ascii_lowercase();
        let reg = registrable.to_ascii_lowercase();
        self.hosts.iter().any(|h| {
            let h = h.to_ascii_lowercase();
            h == host
                || (!reg.is_empty()
                    && (host == reg || host.ends_with(&format!(".{reg}")))
                    && (h == reg || h.ends_with(&format!(".{reg}"))))
        })
    }
}

impl Calls for crate::relay::Harness {
    fn call(&self, session: Option<&str>, method: &str, params: Value) -> anyhow::Result<Value> {
        self.call_in(session, method, params, crate::relay::HARNESS_WAIT)
    }

    fn attach(&self, target: &str) -> anyhow::Result<String> {
        crate::relay::Harness::attach(self, target)
    }

    fn detach(&self, session: &str) {
        crate::relay::Harness::detach(self, session)
    }

    fn hide(&self, secret: &str) {
        crate::relay::Harness::hide(self, secret)
    }
}

/// Why the password didn't go in, in words for the agent.
#[derive(Debug, PartialEq)]
pub enum NotFilled {
    /// No page's focused element is a password box.
    NoBox,
    /// More than one page's is.
    Several,
    /// The focused box is in a frame from another site, out of reach.
    OtherSitesFrame,
    /// The focused box is on a page or frame that isn't https.
    NotHttps(String),
    /// The focused box is on another site.
    OtherSite(String),
    /// The page moved on as the password went in.
    Changed,
    /// The browser didn't answer as it should, at this step.
    Browser(&'static str),
}

impl std::fmt::Display for NotFilled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotFilled::NoBox => f.write_str(
                "no password box has focus in this turn's browser: click into the password box, \
                 then ask again",
            ),
            NotFilled::Several => f.write_str(
                "more than one tab has a password box with focus: close the others, or click \
                 elsewhere in them, then ask again",
            ),
            NotFilled::OtherSitesFrame => f.write_str(
                "the password box with focus is inside a frame from another site, so the \
                 password doesn't go there",
            ),
            NotFilled::NotHttps(o) => write!(
                f,
                "the password box with focus is on {o}, which isn't https, so the password \
                 doesn't go there"
            ),
            NotFilled::OtherSite(o) => write!(
                f,
                "the password box with focus is on {o}, which isn't this login's site, so the \
                 password doesn't go there"
            ),
            NotFilled::Changed => f.write_str(
                "the page changed as the password went in: look at the page before going on",
            ),
            NotFilled::Browser(step) => write!(f, "the browser didn't answer {step}"),
        }
    }
}

/// The isolated world the fill's code runs in.
const WORLD: &str = "vilago-fill";

/// The element that has focus, on `this`, as the page's own predicate: a
/// visible, enabled, writable password box that is the active element.
const IS_BOX: &str = "function () {
  const el = this;
  if (!(el instanceof HTMLInputElement) || el !== document.activeElement) return false;
  if (el.type !== 'password' || el.disabled || el.readOnly) return false;
  const r = el.getBoundingClientRect();
  const s = getComputedStyle(el);
  return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none';
}";

/// **The check and the fill, in one call** on the element: the same
/// predicate, the origin, then the value set and announced.
const FILL: &str = "function (pw, origin) {
  const el = this;
  if (!(el instanceof HTMLInputElement) || el !== document.activeElement) return 'moved';
  if (el.type !== 'password' || el.disabled || el.readOnly) return 'moved';
  const r = el.getBoundingClientRect();
  const s = getComputedStyle(el);
  if (!(r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none')) return 'moved';
  if (location.origin !== origin) return 'origin';
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, pw);
  el.dispatchEvent(new InputEvent('input', { bubbles: true, composed: true, inputType: 'insertText' }));
  el.dispatchEvent(new Event('change', { bubbles: true }));
  return 'filled';
}";

/// A frame of a page, as its frame tree gives it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Frame {
    pub(crate) id: String,
    pub(crate) origin: String,
    pub(crate) registrable: String,
    pub(crate) loader: String,
}

/// Every frame in a `Page.getFrameTree` answer.
pub(crate) fn frames(tree: &Value) -> Vec<Frame> {
    fn walk(node: &Value, out: &mut Vec<Frame>) {
        let f = &node["frame"];
        let s = |k: &str| f[k].as_str().unwrap_or_default().to_string();
        if !s("id").is_empty() {
            out.push(Frame {
                id: s("id"),
                origin: s("securityOrigin"),
                registrable: s("domainAndRegistry"),
                loader: s("loaderId"),
            });
        }
        for c in node["childFrames"].as_array().into_iter().flatten() {
            walk(c, out);
        }
    }
    let mut out = Vec::new();
    walk(&tree["frameTree"], &mut out);
    out
}

/// **A page's focused element**, where its chain of focus ends: the frame
/// it's in, and the element in the fill's world there.
struct Focused {
    frame: Frame,
    element: String,
}

/// What one page's focus comes to.
enum Found {
    /// Its focused element is a password box.
    Box(Focused),
    /// Its focus is inside another site's frame.
    OtherSitesFrame,
    /// Its focused element isn't a password box.
    Nothing,
}

/// **The end of a page's chain of focus**, in `session`.
fn focused(c: &dyn Calls, session: &str, all: &[Frame]) -> Result<Found, NotFilled> {
    let Some(mut frame) = all.first().cloned() else {
        return Ok(Found::Nothing);
    };
    // A frame in a frame in a frame: no page holds more than this deep.
    for depth in 0..32 {
        let world = match c.call(
            Some(session),
            "Page.createIsolatedWorld",
            json!({"frameId": frame.id, "worldName": WORLD}),
        ) {
            Ok(w) => w,
            // A frame the tree lists but this page's process doesn't run:
            // another site's.
            Err(_) if depth > 0 => return Ok(Found::OtherSitesFrame),
            Err(_) => return Err(NotFilled::Browser("for the page's frame")),
        };
        let context = world["executionContextId"].clone();
        let active = c
            .call(
                Some(session),
                "Runtime.evaluate",
                json!({"expression": "document.activeElement", "contextId": context}),
            )
            .map_err(|_| NotFilled::Browser("for the focused element"))?;
        let Some(element) = active["result"]["objectId"].as_str().map(str::to_string) else {
            return Ok(Found::Nothing);
        };
        let tag = active["result"]["className"].as_str().unwrap_or_default();
        if tag == "HTMLIFrameElement" || tag == "HTMLFrameElement" {
            let node = c
                .call(
                    Some(session),
                    "DOM.describeNode",
                    json!({"objectId": element}),
                )
                .map_err(|_| NotFilled::Browser("for the focused frame"))?;
            let inner = node["node"]["frameId"].as_str().unwrap_or_default();
            match all.iter().find(|f| f.id == inner) {
                Some(f) => {
                    frame = f.clone();
                    continue;
                }
                // Out of this page's process: another site's frame.
                None => return Ok(Found::OtherSitesFrame),
            }
        }
        let is_box = c
            .call(
                Some(session),
                "Runtime.callFunctionOn",
                json!({"functionDeclaration": IS_BOX, "objectId": element, "returnByValue": true}),
            )
            .map_err(|_| NotFilled::Browser("for the focused element"))?;
        return Ok(if is_box["result"]["value"] == json!(true) {
            Found::Box(Focused { frame, element })
        } else {
            Found::Nothing
        });
    }
    Ok(Found::Nothing)
}

/// **The page sessions the fill attached**, detached however it ends.
struct Attached<'a> {
    c: &'a dyn Calls,
    sessions: Vec<String>,
}

impl Drop for Attached<'_> {
    fn drop(&mut self) {
        for s in &self.sessions {
            self.c.detach(s);
        }
    }
}

/// **Type `password` into the one focused password box of `chromes`' pages
/// on `site`**: the origin it went in on, or why not.
pub fn password(
    chromes: &[&dyn Calls],
    site: &Site<'_>,
    password: &str,
) -> Result<String, NotFilled> {
    let mut held: Vec<Attached<'_>> = Vec::new();
    let mut boxes: Vec<(&dyn Calls, String, Focused)> = Vec::new();
    let mut other_sites_frame = false;
    for &c in chromes {
        let targets = c
            .call(None, "Target.getTargets", json!({}))
            .map_err(|_| NotFilled::Browser("with its pages"))?;
        let mut mine = Attached {
            c,
            sessions: Vec::new(),
        };
        for t in targets["targetInfos"].as_array().into_iter().flatten() {
            if t["type"] != "page" {
                continue;
            }
            let Some(target) = t["targetId"].as_str() else {
                continue;
            };
            // A page that closed meanwhile is no page to fill.
            let Ok(session) = c.attach(target) else {
                continue;
            };
            mine.sessions.push(session.clone());
            let Ok(tree) = c.call(Some(&session), "Page.getFrameTree", json!({})) else {
                continue;
            };
            match focused(c, &session, &frames(&tree))? {
                Found::Box(f) => boxes.push((c, session, f)),
                Found::OtherSitesFrame => other_sites_frame = true,
                Found::Nothing => {}
            }
        }
        held.push(mine);
    }
    let (c, session, f) = match boxes.len() {
        0 if other_sites_frame => return Err(NotFilled::OtherSitesFrame),
        0 => return Err(NotFilled::NoBox),
        1 => boxes.remove(0),
        _ => return Err(NotFilled::Several),
    };
    if !f.frame.origin.starts_with("https://") {
        return Err(NotFilled::NotHttps(f.frame.origin));
    }
    if !site.holds(
        &crate::cookies::host_of(&f.frame.origin),
        &f.frame.registrable,
    ) {
        return Err(NotFilled::OtherSite(f.frame.origin));
    }
    // Hidden from agent-browser before it goes in, so no message after the
    // fill shows it: a value read back, a console line (deploy's review of
    // #1239, H1).
    c.hide(password);
    let filled = c
        .call(
            Some(&session),
            "Runtime.callFunctionOn",
            json!({
                "functionDeclaration": FILL,
                "objectId": f.element,
                "arguments": [{"value": password}, {"value": f.frame.origin}],
                "returnByValue": true,
            }),
        )
        .map_err(|_| NotFilled::Browser("as the password went in"))?;
    match filled["result"]["value"].as_str() {
        Some("filled") => {}
        Some("moved") => return Err(NotFilled::NoBox),
        Some("origin") => return Err(NotFilled::Changed),
        _ => return Err(NotFilled::Browser("as the password went in")),
    }
    let after = c
        .call(Some(&session), "Page.getFrameTree", json!({}))
        .map(|t| frames(&t))
        .map_err(|_| NotFilled::Changed)?;
    match after.iter().find(|a| a.id == f.frame.id) {
        Some(a) if a.loader == f.frame.loader && a.origin == f.frame.origin => {}
        _ => return Err(NotFilled::Changed),
    }
    drop(held);
    Ok(f.frame.origin)
}

/// **The cookies of `site`, from one Chrome** (`keep`): for each page whose
/// top frame is on the site, its browser context's cookies under that
/// frame's registrable domain, or sent to its very host when it has none.
/// The error is the harness's own words.
pub fn site_cookies(c: &dyn Calls, site: &Site<'_>) -> anyhow::Result<Vec<crate::cookies::Cookie>> {
    let targets = c
        .call(None, "Target.getTargets", json!({}))
        .map_err(|_| anyhow::anyhow!("the browser didn't list its pages"))?;
    let mut out = Vec::new();
    for t in targets["targetInfos"].as_array().into_iter().flatten() {
        if t["type"] != "page" {
            continue;
        }
        let Some(target) = t["targetId"].as_str() else {
            continue;
        };
        let Ok(session) = c.attach(target) else {
            continue;
        };
        let tree = c.call(Some(&session), "Page.getFrameTree", json!({}));
        c.detach(&session);
        let Some(top) = tree
            .ok()
            .map(|t| frames(&t))
            .and_then(|f| f.into_iter().next())
        else {
            continue;
        };
        let host = crate::cookies::host_of(&top.origin);
        if !top.origin.starts_with("https://") || !site.holds(&host, &top.registrable) {
            continue;
        }
        let mut params = json!({});
        if let Some(ctx) = t["browserContextId"].as_str() {
            params["browserContextId"] = json!(ctx);
        }
        let got = c
            .call(None, "Storage.getCookies", params)
            .map_err(|_| anyhow::anyhow!("the browser didn't give the site's cookies"))?;
        let reg = top.registrable.to_ascii_lowercase();
        for v in got["cookies"].as_array().into_iter().flatten() {
            let Some(cookie) = crate::cookies::from_network(v) else {
                continue;
            };
            let d = cookie.domain.trim_start_matches('.').to_ascii_lowercase();
            let ours = if reg.is_empty() {
                crate::cookies::sent_to(&cookie.domain, &host)
            } else {
                d == reg || d.ends_with(&format!(".{reg}"))
            };
            if ours {
                out.push(cookie);
            }
        }
    }
    Ok(out)
}

/// **A picture of where a login got to** (Yuki, 2026-11-24: "show a screen
/// shot after login as a progress indicator. Or a failed state if it
/// failed"): the first page on `site`, else the browser's first page, as
/// Chrome's JPEG, base64 as Chrome gives it; `None` with no page. Only for
/// the person's own eyes: the harness sends it them, and no agent sees it.
pub fn site_screenshot(c: &dyn Calls, site: &Site<'_>) -> anyhow::Result<Option<String>> {
    let targets = c
        .call(None, "Target.getTargets", json!({}))
        .map_err(|_| anyhow::anyhow!("the browser didn't list its pages"))?;
    let pages: Vec<&str> = targets["targetInfos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["type"] == "page")
        .filter_map(|t| t["targetId"].as_str())
        .collect();
    let on_site = pages.iter().copied().find(|target| {
        let Ok(session) = c.attach(target) else {
            return false;
        };
        let tree = c.call(Some(&session), "Page.getFrameTree", json!({}));
        c.detach(&session);
        tree.ok()
            .map(|t| frames(&t))
            .and_then(|f| f.into_iter().next())
            .is_some_and(|top| {
                top.origin.starts_with("https://")
                    && site.holds(&crate::cookies::host_of(&top.origin), &top.registrable)
            })
    });
    let Some(target) = on_site.or(pages.first().copied()) else {
        return Ok(None);
    };
    let session = c.attach(target)?;
    let shot = c.call(
        Some(&session),
        "Page.captureScreenshot",
        json!({"format": "jpeg", "quality": 70}),
    );
    c.detach(&session);
    let shot =
        shot.map_err(|_| anyhow::anyhow!("the browser didn't take a picture of the page"))?;
    Ok(shot["data"].as_str().map(str::to_string))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// The password every test fills: no answer, error or call but the
    /// fill's own may hold it.
    const PW: &str = "hunter2-correct-horse";

    /// **A made-up Chrome**: pages, each with its frames and where its
    /// focus is, answering the fill's calls as Chrome does, and recording
    /// them.
    #[derive(Default)]
    struct Fake {
        pages: Vec<Page>,
        calls: RefCell<Vec<(Option<String>, String, Value)>>,
        detached: RefCell<Vec<String>>,
        hidden: RefCell<Vec<String>>,
        /// What the fill's one call answers.
        fill_says: &'static str,
        /// The loader the frame tree gives after the fill.
        loader_after: Option<&'static str>,
    }

    #[derive(Clone)]
    struct Page {
        target: &'static str,
        /// (id, origin, registrable, loader), the top first.
        frames: Vec<(&'static str, &'static str, &'static str, &'static str)>,
        /// The focused element's class in each frame, by frame id; an
        /// iframe's names the frame it holds.
        active: Vec<(&'static str, &'static str, Option<&'static str>)>,
        /// Whether the focused element at the end is a password box.
        is_box: bool,
    }

    fn page(target: &'static str, origin: &'static str, reg: &'static str, is_box: bool) -> Page {
        Page {
            target,
            frames: vec![("F-top", origin, reg, "L1")],
            active: vec![("F-top", "HTMLInputElement", None)],
            is_box,
        }
    }

    impl Fake {
        fn with(pages: Vec<Page>) -> Fake {
            Fake {
                pages,
                fill_says: "filled",
                ..Fake::default()
            }
        }

        fn page_of(&self, session: &str) -> &Page {
            let t = session.trim_start_matches("S-");
            self.pages.iter().find(|p| p.target == t).unwrap()
        }

        fn tree(&self, p: &Page, after: bool) -> Value {
            let node = |f: &(&str, &str, &str, &str)| {
                let loader = if after {
                    self.loader_after.unwrap_or(f.3)
                } else {
                    f.3
                };
                json!({"frame": {"id": f.0, "securityOrigin": f.1, "domainAndRegistry": f.2, "loaderId": loader}})
            };
            let mut top = node(&p.frames[0]);
            top["childFrames"] = Value::Array(p.frames[1..].iter().map(node).collect());
            json!({ "frameTree": top })
        }
    }

    impl Calls for Fake {
        fn call(
            &self,
            session: Option<&str>,
            method: &str,
            params: Value,
        ) -> anyhow::Result<Value> {
            self.calls.borrow_mut().push((
                session.map(str::to_string),
                method.to_string(),
                params.clone(),
            ));
            let s = session.unwrap_or_default();
            Ok(match method {
                "Target.getTargets" => json!({"targetInfos": self.pages.iter().map(|p|
                    json!({"type": "page", "targetId": p.target})).collect::<Vec<_>>()}),
                "Page.getFrameTree" => {
                    let fills = self
                        .calls
                        .borrow()
                        .iter()
                        .filter(|c| c.1 == "Runtime.callFunctionOn" && c.2["arguments"].is_array())
                        .count();
                    self.tree(self.page_of(s), fills > 0)
                }
                "Page.createIsolatedWorld" => {
                    json!({"executionContextId": format!("W-{}", params["frameId"].as_str().unwrap())})
                }
                "Runtime.evaluate" => {
                    let frame = params["contextId"]
                        .as_str()
                        .unwrap()
                        .trim_start_matches("W-");
                    let (_, class, _) = self
                        .page_of(s)
                        .active
                        .iter()
                        .find(|a| a.0 == frame)
                        .unwrap();
                    json!({"result": {"type": "object", "className": class, "objectId": format!("O-{frame}")}})
                }
                "DOM.describeNode" => {
                    let frame = params["objectId"]
                        .as_str()
                        .unwrap()
                        .trim_start_matches("O-");
                    let (_, _, inner) = self
                        .page_of(s)
                        .active
                        .iter()
                        .find(|a| a.0 == frame)
                        .unwrap();
                    json!({"node": {"frameId": inner.unwrap()}})
                }
                "Runtime.callFunctionOn" if params["arguments"].is_array() => {
                    json!({"result": {"type": "string", "value": self.fill_says}})
                }
                "Runtime.callFunctionOn" => {
                    json!({"result": {"type": "boolean", "value": self.page_of(s).is_box}})
                }
                "Page.captureScreenshot" => {
                    json!({"data": format!("jpeg-of-{}", self.page_of(s).target)})
                }
                m => anyhow::bail!("not made up: {m}"),
            })
        }

        fn attach(&self, target: &str) -> anyhow::Result<String> {
            Ok(format!("S-{target}"))
        }

        fn detach(&self, session: &str) {
            self.detached.borrow_mut().push(session.to_string());
        }

        fn hide(&self, secret: &str) {
            // Hidden before each fill's own call: as many hides as fills so far.
            let fills = self
                .calls
                .borrow()
                .iter()
                .filter(|c| c.2["arguments"].is_array())
                .count();
            assert_eq!(fills, self.hidden.borrow().len(), "hidden after the fill");
            self.hidden.borrow_mut().push(secret.to_string());
        }
    }

    fn gc() -> Vec<String> {
        vec!["web.gc.com".to_string()]
    }

    fn fill(f: &Fake) -> Result<String, NotFilled> {
        let hosts = gc();
        password(&[f as &dyn Calls], &Site { hosts: &hosts }, PW)
    }

    /// **The password goes only as the fill's argument**: no other call,
    /// and no answer or error, holds it.
    fn only_an_argument(f: &Fake, r: &Result<String, NotFilled>) {
        for (_, m, p) in f.calls.borrow().iter() {
            let s = p.to_string();
            if p["arguments"].is_array() {
                assert_eq!(p["arguments"][0]["value"], PW);
                assert!(!p["functionDeclaration"].as_str().unwrap().contains(PW));
            } else {
                assert!(!s.contains(PW), "{m}: {s}");
            }
        }
        let said = match r {
            Ok(o) => o.clone(),
            Err(e) => format!("{e} {e:?}"),
        };
        assert!(!said.contains(PW), "{said}");
    }

    /// **The focused password box on the login's site is filled**, in its
    /// frame's isolated world, and every session is detached.
    #[test]
    fn the_focused_box_on_the_site_is_filled() {
        let f = Fake::with(vec![page("T1", "https://web.gc.com", "gc.com", true)]);
        let r = fill(&f);
        assert_eq!(r, Ok("https://web.gc.com".to_string()));
        only_an_argument(&f, &r);
        let calls = f.calls.borrow();
        let filled = calls.iter().find(|c| c.2["arguments"].is_array()).unwrap();
        assert_eq!(filled.2["objectId"], "O-F-top");
        assert_eq!(filled.2["arguments"][1]["value"], "https://web.gc.com");
        assert_eq!(*f.detached.borrow(), vec!["S-T1".to_string()]);
        assert_eq!(
            *f.hidden.borrow(),
            vec![PW.to_string()],
            "hidden from the client first"
        );
    }

    /// **A subdomain of the same registrable domain is the site**, as
    /// Chrome reckons it: `auth.gc.com` for a login at `web.gc.com`.
    #[test]
    fn a_host_under_the_same_registrable_domain_is_the_site() {
        let f = Fake::with(vec![page("T1", "https://auth.gc.com", "gc.com", true)]);
        assert_eq!(fill(&f), Ok("https://auth.gc.com".to_string()));
    }

    /// **Each refusal, and the password in none of them**: a text box
    /// focused, nothing focused, two tabs with a focused box, another site,
    /// a site sharing only a public suffix (`github.io`), not https, and
    /// focus inside another site's frame.
    #[test]
    fn every_refusal_holds_the_password_back() {
        let one = |p: Page| Fake::with(vec![p]);
        let cases: Vec<(Fake, NotFilled)> = vec![
            (
                one(page("T1", "https://web.gc.com", "gc.com", false)),
                NotFilled::NoBox,
            ),
            (
                one(Page {
                    active: vec![("F-top", "HTMLBodyElement", None)],
                    ..page("T1", "https://web.gc.com", "gc.com", false)
                }),
                NotFilled::NoBox,
            ),
            (
                Fake::with(vec![
                    page("T1", "https://web.gc.com", "gc.com", true),
                    page("T2", "https://web.gc.com", "gc.com", true),
                ]),
                NotFilled::Several,
            ),
            (
                one(page("T1", "https://evil.example", "evil.example", true)),
                NotFilled::OtherSite("https://evil.example".into()),
            ),
            (
                one(page("T1", "http://web.gc.com", "gc.com", true)),
                NotFilled::NotHttps("http://web.gc.com".into()),
            ),
            (
                one(Page {
                    frames: vec![("F-top", "https://web.gc.com", "gc.com", "L1")],
                    active: vec![("F-top", "HTMLIFrameElement", Some("F-oopif"))],
                    ..page("T1", "https://web.gc.com", "gc.com", true)
                }),
                NotFilled::OtherSitesFrame,
            ),
        ];
        for (f, want) in cases {
            let r = fill(&f);
            assert_eq!(r, Err(want));
            only_an_argument(&f, &r);
            assert!(
                !f.calls.borrow().iter().any(|c| c.2["arguments"].is_array()),
                "nothing filled"
            );
        }
        // A public suffix shared is no site shared.
        let hosts = vec!["you.github.io".to_string()];
        let f = Fake::with(vec![page(
            "T1",
            "https://evil.github.io",
            "evil.github.io",
            true,
        )]);
        assert_eq!(
            password(&[&f as &dyn Calls], &Site { hosts: &hosts }, PW),
            Err(NotFilled::OtherSite("https://evil.github.io".into()))
        );
    }

    /// **Focus followed into a same-site frame**: the box there is filled,
    /// on that frame's origin; one in a frame of another site's origin in
    /// the same process is refused.
    #[test]
    fn focus_is_followed_into_a_frame() {
        let framed = |origin: &'static str, reg: &'static str| Page {
            frames: vec![
                ("F-top", "https://web.gc.com", "gc.com", "L1"),
                ("F-in", origin, reg, "L2"),
            ],
            active: vec![
                ("F-top", "HTMLIFrameElement", Some("F-in")),
                ("F-in", "HTMLInputElement", None),
            ],
            ..page("T1", "https://web.gc.com", "gc.com", true)
        };
        let f = Fake::with(vec![framed("https://login.gc.com", "gc.com")]);
        assert_eq!(fill(&f), Ok("https://login.gc.com".to_string()));
        let filled = f
            .calls
            .borrow()
            .iter()
            .find(|c| c.2["arguments"].is_array())
            .cloned()
            .unwrap();
        assert_eq!(filled.2["objectId"], "O-F-in");
        let f = Fake::with(vec![framed("https://ads.example", "ads.example")]);
        assert_eq!(
            fill(&f),
            Err(NotFilled::OtherSite("https://ads.example".into()))
        );
    }

    /// **A page that moved focus or navigated in the fill's own call is
    /// said so**, and one whose frame loaded anew during it is "changed".
    #[test]
    fn a_page_that_moved_on_is_said_so() {
        let mut f = Fake::with(vec![page("T1", "https://web.gc.com", "gc.com", true)]);
        f.fill_says = "moved";
        assert_eq!(fill(&f), Err(NotFilled::NoBox));
        f.fill_says = "origin";
        assert_eq!(fill(&f), Err(NotFilled::Changed));
        let mut f = Fake::with(vec![page("T1", "https://web.gc.com", "gc.com", true)]);
        f.loader_after = Some("L-new");
        let r = fill(&f);
        assert_eq!(r, Err(NotFilled::Changed));
        only_an_argument(&f, &r);
    }

    /// **`keep` takes only the site's own cookies** (I3): those under the
    /// registrable domain of a page on the site, from that page's own
    /// browser context; never a third party's, nor one of a page elsewhere.
    #[test]
    fn keep_takes_only_the_sites_own_cookies() {
        struct Keep(RefCell<Vec<Value>>);
        impl Calls for Keep {
            fn call(
                &self,
                session: Option<&str>,
                method: &str,
                params: Value,
            ) -> anyhow::Result<Value> {
                self.0.borrow_mut().push(json!({"m": method, "p": params}));
                let c = |name: &str, domain: &str| {
                    json!({"name": name, "value": "v", "domain": domain, "path": "/",
                        "secure": true, "httpOnly": true, "session": true})
                };
                Ok(match (method, session) {
                    ("Target.getTargets", _) => json!({"targetInfos": [
                        {"type": "page", "targetId": "T1", "browserContextId": "C1"},
                        {"type": "page", "targetId": "T2", "browserContextId": "C2"},
                        {"type": "service_worker", "targetId": "T3", "browserContextId": "C1"}]}),
                    ("Page.getFrameTree", Some("S-T1")) => {
                        json!({"frameTree": {"frame": {"id": "F",
                        "securityOrigin": "https://web.gc.com", "domainAndRegistry": "gc.com", "loaderId": "L"}}})
                    }
                    ("Page.getFrameTree", Some(_)) => json!({"frameTree": {"frame": {"id": "F",
                        "securityOrigin": "https://ads.example", "domainAndRegistry": "ads.example", "loaderId": "L"}}}),
                    ("Storage.getCookies", None) => json!({"cookies": [
                        c("sid", ".gc.com"), c("pref", "web.gc.com"), c("trk", ".ads.example"),
                        c("evil", "gc.com.evil.example"), c("near", "notgc.com")]}),
                    (m, _) => anyhow::bail!("not made up: {m}"),
                })
            }
            fn attach(&self, target: &str) -> anyhow::Result<String> {
                Ok(format!("S-{target}"))
            }
            fn detach(&self, _: &str) {}
            fn hide(&self, _: &str) {}
        }
        let k = Keep(RefCell::new(Vec::new()));
        let hosts = gc();
        let kept: Vec<String> = site_cookies(&k, &Site { hosts: &hosts })
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(kept, ["sid", "pref"]);
        let asked: Vec<Value> =
            k.0.borrow()
                .iter()
                .filter(|c| c["m"] == "Storage.getCookies")
                .map(|c| c["p"].clone())
                .collect();
        assert_eq!(
            asked,
            [json!({"browserContextId": "C1"})],
            "only the site's page's context"
        );
    }

    /// **The site's hosts**: the very host, or both under the frame's
    /// registrable domain; never a host that shares only a suffix.
    #[test]
    fn a_site_holds_its_hosts_by_registrable_domain() {
        let hosts = vec!["web.gc.com".to_string()];
        let s = Site { hosts: &hosts };
        assert!(s.holds("web.gc.com", ""));
        assert!(s.holds("auth.gc.com", "gc.com"));
        assert!(s.holds("gc.com", "gc.com"));
        assert!(!s.holds("gc.com.evil.example", "evil.example"));
        assert!(!s.holds("notgc.com", "notgc.com"));
        assert!(!s.holds("127.0.0.1", ""));
        let hosts = vec!["a.b.co.uk".to_string()];
        let s = Site { hosts: &hosts };
        assert!(s.holds("c.b.co.uk", "b.co.uk"));
        assert!(!s.holds("x.co.uk", "x.co.uk"));
    }

    /// **A picture of the login's own page, else the first page** (Yuki,
    /// 2026-11-24), as Chrome's JPEG; every session detached; none with no
    /// page. Another site's page is pictured only when none is on the site.
    #[test]
    fn the_picture_is_of_the_logins_own_page_else_the_first() {
        let hosts = gc();
        let site = Site { hosts: &hosts };
        let f = Fake::with(vec![
            page(
                "T-idp",
                "https://accounts.example.com",
                "example.com",
                false,
            ),
            page("T-gc", "https://web.gc.com", "gc.com", false),
        ]);
        assert_eq!(
            site_screenshot(&f, &site).unwrap().as_deref(),
            Some("jpeg-of-T-gc")
        );
        let shots: Vec<_> = f
            .calls
            .borrow()
            .iter()
            .filter(|c| c.1 == "Page.captureScreenshot")
            .map(|c| (c.0.clone(), c.2.clone()))
            .collect();
        assert_eq!(
            shots,
            [(
                Some("S-T-gc".to_string()),
                json!({"format": "jpeg", "quality": 70})
            )]
        );
        let attached = f
            .calls
            .borrow()
            .iter()
            .filter_map(|c| c.0.clone())
            .collect::<std::collections::BTreeSet<_>>();
        let detached = f
            .detached
            .borrow()
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(attached, detached, "a session left attached");
        let elsewhere = Fake::with(vec![page(
            "T-idp",
            "https://accounts.example.com",
            "example.com",
            false,
        )]);
        assert_eq!(
            site_screenshot(&elsewhere, &site).unwrap().as_deref(),
            Some("jpeg-of-T-idp")
        );
        assert_eq!(site_screenshot(&Fake::with(vec![]), &site).unwrap(), None);
    }
}
