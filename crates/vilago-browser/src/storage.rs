//! **A login's own local storage, kept with its cookies** (#1110; t71,
//! GameChanger, 2026-10-25). Some sites keep their sign-in in local storage,
//! not in cookies: GameChanger's is `eden-auth-tokens` on
//! `https://web.gc.com`. A fresh browser given only gc.com's cookies was
//! signed out, and one given only web.gc.com's local storage was signed in
//! (MEASURED, 2026-10-25). `keep` reads it, `open` puts it back, and the agent
//! reloads.
//! - **The login's own site, https only**: an origin whose host the login's
//!   [`Site`] holds, by the frame's registrable domain as Chrome reckons it
//!   (I3), as the fill and the cookies. Never an identity provider's.
//! - **Only origins a page has loaded**: DevTools reads and writes an
//!   origin's storage only through a frame on it ("Frame not found for the
//!   given storage id", MEASURED). One with no page on it at `open` is said.
//! - **All its keys**: the harness picks none, which would be judging the
//!   site.
//! - **Through a page session of the harness's own** ([`Calls::attach`]),
//!   with `DOMStorage`, which the relay never passes from agent-browser
//!   (`filter::ALLOWED`). No `DOMStorage.enable`, so no event is raised
//!   (MEASURED). At `open` the origin is cleared first, so it holds just what
//!   was kept.
//! - **Not an init script**: one would write the kept items over newer ones
//!   on every load, and hold their values in a script on a page agent-browser
//!   drives.
//! - **Nothing here prints a value**, nor puts one in an error.
//!
//! **What stays** (deploy's review; Yuki's OK, 2026-10-25): page script reads
//! local storage, and agent-browser's `eval` is page script, so the agent can
//! read what's put back, in every turn that puts it back.

use crate::fill::{Calls, Frame, Site};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// **One origin's local storage, as kept**: every key and its value. Its
/// `Debug` names the keys, and never shows a value.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    pub origin: String,
    pub items: Vec<(String, String)>,
}

impl std::fmt::Debug for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let keys: Vec<&str> = self.items.iter().map(|(k, _)| k.as_str()).collect();
        write!(f, "Origin({} {keys:?})", self.origin)
    }
}

impl Origin {
    /// Its size as a cap counts it: each key's and value's bytes.
    pub fn size(&self) -> usize {
        self.items.iter().map(|(k, v)| k.len() + v.len()).sum()
    }
}

/// **What putting a login's storage back came to** (deploy's review of
/// #1264, N1): the origins put back, and those a page was on that the
/// browser didn't take, which may be left cleared or part set.
#[derive(Debug, Default, PartialEq)]
pub struct Put {
    pub put: Vec<String>,
    pub refused: Vec<String>,
}

/// DevTools' name for an origin's local storage.
fn storage_id(origin: &str) -> Value {
    json!({"securityOrigin": origin, "isLocalStorage": true})
}

/// **Whether a frame is on the login's own site, over https.**
fn ours(site: &Site<'_>, f: &Frame) -> bool {
    f.origin.starts_with("https://")
        && site.holds(&crate::cookies::host_of(&f.origin), &f.registrable)
}

/// **Each page of one Chrome, with its frames**, in a session of the
/// caller's own, detached after `each`. The error is the harness's own words.
fn pages(c: &dyn Calls, mut each: impl FnMut(&str, &[Frame])) -> anyhow::Result<()> {
    let targets = c
        .call(None, "Target.getTargets", json!({}))
        .map_err(|_| anyhow::anyhow!("the browser didn't list its pages"))?;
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
        if let Ok(tree) = c.call(Some(&session), "Page.getFrameTree", json!({})) {
            each(&session, &crate::fill::frames(&tree));
        }
        c.detach(&session);
    }
    Ok(())
}

/// **The local storage of `site`'s own origins, from one Chrome** (`keep`):
/// each https origin on the site that a frame of a page has loaded, with
/// every key. One with nothing in it is there, empty, so `keep` can tell it
/// from one no page is on (deploy's review of #1264, H1); one it can't read
/// is left out.
pub fn site_storage(c: &dyn Calls, site: &Site<'_>) -> anyhow::Result<Vec<Origin>> {
    let (mut out, mut seen) = (Vec::new(), Vec::<String>::new());
    pages(c, |session, frames| {
        for f in frames {
            if !ours(site, f) || seen.contains(&f.origin) {
                continue;
            }
            seen.push(f.origin.clone());
            let Ok(got) = c.call(
                Some(session),
                "DOMStorage.getDOMStorageItems",
                json!({"storageId": storage_id(&f.origin)}),
            ) else {
                continue;
            };
            let items: Vec<(String, String)> = got["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| Some((e[0].as_str()?.to_string(), e[1].as_str()?.to_string())))
                .collect();
            out.push(Origin {
                origin: f.origin.clone(),
                items,
            });
        }
    })?;
    Ok(out)
}

/// **`kept` put back into one Chrome's pages** (`open`): in a page with a
/// frame on a kept origin, through a session of the harness's own, the
/// origin cleared, then each item set. Never an origin the login's site
/// doesn't hold, whatever was kept. Answers what it put back, and what it
/// couldn't.
pub fn put_storage(c: &dyn Calls, site: &Site<'_>, kept: &[Origin]) -> anyhow::Result<Put> {
    let (mut put, mut refused): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    pages(c, |session, frames| {
        for o in kept {
            if put.contains(&o.origin)
                || !frames.iter().any(|f| f.origin == o.origin && ours(site, f))
            {
                continue;
            }
            let id = storage_id(&o.origin);
            let done = c
                .call(Some(session), "DOMStorage.clear", json!({"storageId": id}))
                .is_ok()
                && o.items.iter().all(|(k, v)| {
                    c.call(
                        Some(session),
                        "DOMStorage.setDOMStorageItem",
                        json!({"storageId": id, "key": k, "value": v}),
                    )
                    .is_ok()
                });
            if done {
                put.push(o.origin.clone());
                refused.retain(|r| *r != o.origin);
            } else if !refused.contains(&o.origin) {
                refused.push(o.origin.clone());
            }
        }
    })?;
    Ok(Put { put, refused })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A kept token: no answer, error or `Debug` may hold it.
    const TOKEN: &str = "eden-token-do-not-print";

    type Frames = Vec<(&'static str, &'static str)>;

    /// Each origin's local storage, as the made-up Chrome holds it.
    type Stored = Vec<(String, Vec<(String, String)>)>;

    /// **A made-up Chrome**: pages with their frames' origins (the top
    /// first), each origin's local storage, and every call recorded. As
    /// Chrome does, `DOMStorage` refuses an origin no frame of the page has.
    #[derive(Default)]
    struct Fake {
        pages: Vec<(&'static str, Frames)>,
        stored: RefCell<Stored>,
        calls: RefCell<Vec<(Option<String>, String, Value)>>,
        detached: RefCell<Vec<String>>,
        /// A key whose set the made-up Chrome refuses.
        refuse_key: Option<&'static str>,
    }

    impl Fake {
        fn items(&self, origin: &str) -> Vec<(String, String)> {
            self.stored
                .borrow()
                .iter()
                .find(|(o, _)| o == origin)
                .map(|(_, i)| i.clone())
                .unwrap_or_default()
        }

        fn frames_of(&self, session: &str) -> &Frames {
            let t = session.trim_start_matches("S-");
            &self.pages.iter().find(|p| p.0 == t).unwrap().1
        }

        fn store(&self, origin: &str, items: &[(&str, &str)]) {
            self.stored.borrow_mut().push((
                origin.to_string(),
                items
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            ));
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
            let origin = params["storageId"]["securityOrigin"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let on_page = || !s.is_empty() && self.frames_of(s).iter().any(|f| f.0 == origin);
            Ok(match method {
                "Target.getTargets" => json!({"targetInfos": self.pages.iter().map(|p|
                    json!({"type": "page", "targetId": p.0})).collect::<Vec<_>>()}),
                "Page.getFrameTree" => {
                    let fr = self.frames_of(s);
                    let node = |f: &(&str, &str)| {
                        json!({"frame": {"id": format!("F-{}", f.0), "securityOrigin": f.0,
                            "domainAndRegistry": f.1, "loaderId": "L"}})
                    };
                    let mut top = node(&fr[0]);
                    top["childFrames"] = Value::Array(fr[1..].iter().map(node).collect());
                    json!({ "frameTree": top })
                }
                "DOMStorage.getDOMStorageItems" if on_page() => {
                    json!({"entries": self.items(&origin).iter().map(|(k, v)| json!([k, v]))
                        .collect::<Vec<_>>()})
                }
                "DOMStorage.clear" if on_page() => {
                    self.stored.borrow_mut().retain(|(o, _)| *o != origin);
                    json!({})
                }
                "DOMStorage.setDOMStorageItem"
                    if on_page() && self.refuse_key == params["key"].as_str() =>
                {
                    anyhow::bail!("refused")
                }
                "DOMStorage.setDOMStorageItem" if on_page() => {
                    let kv = (
                        params["key"].as_str().unwrap().to_string(),
                        params["value"].as_str().unwrap().to_string(),
                    );
                    let mut st = self.stored.borrow_mut();
                    match st.iter_mut().find(|(o, _)| *o == origin) {
                        Some((_, i)) => i.push(kv),
                        None => st.push((origin.clone(), vec![kv])),
                    }
                    json!({})
                }
                m if m.starts_with("DOMStorage.") => {
                    anyhow::bail!("Frame not found for the given storage id")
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

        fn hide(&self, _: &str) {}
    }

    fn gc() -> Vec<String> {
        vec!["web.gc.com".to_string()]
    }

    /// **`keep` reads only the site's own https origins**, every key of each,
    /// in each page's own session, then detaches it: never an identity
    /// provider's, another site's, or an http page's. An empty one is there,
    /// with nothing in it.
    #[test]
    fn keep_reads_only_the_sites_own_https_origins() {
        let f = Fake {
            pages: vec![
                (
                    "T1",
                    vec![
                        ("https://web.gc.com", "gc.com"),
                        ("https://accounts.google.com", "google.com"),
                        ("https://auth.gc.com", "gc.com"),
                        ("https://empty.gc.com", "gc.com"),
                    ],
                ),
                ("T2", vec![("http://www.gc.com", "gc.com")]),
                ("T3", vec![("https://gc.com.evil.example", "evil.example")]),
            ],
            ..Fake::default()
        };
        for o in [
            "https://web.gc.com",
            "https://accounts.google.com",
            "https://auth.gc.com",
            "http://www.gc.com",
            "https://gc.com.evil.example",
        ] {
            f.store(o, &[("eden-auth-tokens", TOKEN), ("persist:root", "{}")]);
        }
        let hosts = gc();
        let got = site_storage(&f, &Site { hosts: &hosts }).unwrap();
        let origins: Vec<&str> = got.iter().map(|o| o.origin.as_str()).collect();
        assert_eq!(
            origins,
            [
                "https://web.gc.com",
                "https://auth.gc.com",
                "https://empty.gc.com"
            ]
        );
        assert!(got[2].items.is_empty());
        assert_eq!(got[0].items.len(), 2, "every key");
        assert_eq!(got[0].size(), "eden-auth-tokens".len() + TOKEN.len() + 14);
        let read: Vec<String> = f
            .calls
            .borrow()
            .iter()
            .filter(|c| c.1 == "DOMStorage.getDOMStorageItems")
            .map(|c| {
                c.2["storageId"]["securityOrigin"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(
            read,
            [
                "https://web.gc.com",
                "https://auth.gc.com",
                "https://empty.gc.com"
            ],
            "nothing of another site's, nor an http page's, is read"
        );
        assert_eq!(*f.detached.borrow(), ["S-T1", "S-T2", "S-T3"]);
        assert!(
            !format!("{got:?}").contains(TOKEN),
            "its Debug shows no value"
        );
    }

    /// **`open` puts each kept origin back into a page on it**: cleared first,
    /// then every item, in that page's session. One no page is on isn't put
    /// back, and one the login's site doesn't hold is never written.
    #[test]
    fn open_puts_each_kept_origin_back_where_a_page_is_on_it() {
        let f = Fake {
            pages: vec![
                ("T1", vec![("https://web.gc.com", "gc.com")]),
                ("T2", vec![("https://ads.example", "ads.example")]),
            ],
            ..Fake::default()
        };
        f.store("https://web.gc.com", &[("an-anonymous-visit", "1")]);
        let kept = vec![
            Origin {
                origin: "https://web.gc.com".into(),
                items: vec![("eden-auth-tokens".into(), TOKEN.into())],
            },
            Origin {
                origin: "https://auth.gc.com".into(),
                items: vec![("k".into(), "v".into())],
            },
            Origin {
                origin: "https://ads.example".into(),
                items: vec![("k".into(), "v".into())],
            },
        ];
        let hosts = gc();
        let put = put_storage(&f, &Site { hosts: &hosts }, &kept).unwrap();
        assert_eq!(put.put, ["https://web.gc.com"]);
        assert!(put.refused.is_empty());
        assert_eq!(
            f.items("https://web.gc.com"),
            [("eden-auth-tokens".to_string(), TOKEN.to_string())],
            "just what was kept"
        );
        assert!(
            f.items("https://ads.example").is_empty(),
            "another site's is never written"
        );
        let writes: Vec<(Option<String>, String)> = f
            .calls
            .borrow()
            .iter()
            .filter(|c| c.1.starts_with("DOMStorage."))
            .map(|c| (c.0.clone(), c.1.clone()))
            .collect();
        assert_eq!(
            writes,
            [
                (Some("S-T1".to_string()), "DOMStorage.clear".to_string()),
                (
                    Some("S-T1".to_string()),
                    "DOMStorage.setDOMStorageItem".to_string()
                )
            ]
        );
        assert_eq!(*f.detached.borrow(), ["S-T1", "S-T2"]);
    }

    /// **An origin the browser didn't take is said so** (deploy's review of
    /// #1264, N1), and not as one no page is on: it may be left cleared.
    #[test]
    fn an_origin_the_browser_didnt_take_is_refused_not_missing() {
        let f = Fake {
            pages: vec![("T1", vec![("https://web.gc.com", "gc.com")])],
            refuse_key: Some("eden-auth-tokens"),
            ..Fake::default()
        };
        let kept = vec![Origin {
            origin: "https://web.gc.com".into(),
            items: vec![("eden-auth-tokens".into(), TOKEN.into())],
        }];
        let hosts = gc();
        let p = put_storage(&f, &Site { hosts: &hosts }, &kept).unwrap();
        assert_eq!(
            p,
            Put {
                put: Vec::new(),
                refused: vec!["https://web.gc.com".into()]
            }
        );
    }
}
