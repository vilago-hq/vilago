//! **A kept session** (#1110 LLD §4.6, §4.10): the cookies a login left on
//! its sites, put into an agent's Chrome with `Storage.setCookies`. While
//! it lasts, a cookie's value is as good as the password, so nothing here
//! ever prints one.

use serde::{Deserialize, Serialize};

/// **One cookie, as `Storage.setCookies` takes it** (DevTools'
/// `Network.CookieParam`). Its `Debug` names it, and never shows its value.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    #[serde(default)]
    pub secure: bool,
    #[serde(default)]
    pub http_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_site: Option<String>,
    /// Seconds since the epoch; `None` for a cookie that lasts the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<f64>,
}

impl std::fmt::Debug for Cookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cookie({} for {}{})", self.name, self.domain, self.path)
    }
}

impl Cookie {
    /// **As `Storage.setCookies` takes it** (DevTools' `Network.CookieParam`).
    /// A host-only cookie (its domain has no leading dot) is given by its
    /// address and not its domain: given a domain, Chrome makes a domain
    /// cookie, which widens it to subdomains and refuses a `__Host-` one (the
    /// final review of 2b-2, I3).
    pub fn param(&self) -> serde_json::Value {
        let mut v = serde_json::to_value(self).expect("a cookie is JSON");
        if !self.domain.starts_with('.') {
            if let Some(m) = v.as_object_mut() {
                m.remove("domain");
                m.insert(
                    "url".into(),
                    serde_json::Value::String(format!("https://{}{}", self.domain, self.path)),
                );
            }
        }
        v
    }

    /// The same cookie with the same value: its expiry aside, which sites
    /// renew on every answer (the final review of 2b-2, I4).
    pub fn same(&self, other: &Cookie) -> bool {
        self.name == other.name
            && self.domain == other.domain
            && self.path == other.path
            && self.value == other.value
    }
}

/// **A cookie as `Storage.getCookies` gives it** (`Network.Cookie`), as
/// `Storage.setCookies` takes it. A session cookie (`session`, or an
/// `expires` of -1) has no expiry. A partitioned cookie gives `None`: it
/// belongs to a site embedded in another, not to the login.
pub fn from_network(v: &serde_json::Value) -> Option<Cookie> {
    use serde_json::Value;
    if v.get("partitionKey").is_some_and(|p| !p.is_null()) {
        return None;
    }
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let b = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    let expires = v
        .get("expires")
        .and_then(Value::as_f64)
        .filter(|e| !b("session") && *e > 0.0);
    Some(Cookie {
        name: s("name")?,
        value: s("value")?,
        domain: s("domain")?,
        path: s("path").unwrap_or_else(|| "/".into()),
        secure: b("secure"),
        http_only: b("httpOnly"),
        same_site: s("sameSite"),
        expires,
    })
}

/// **The host an origin or an address names**, as Chrome reads it (the
/// WHATWG URL standard; deploy's review of #1159, 6): lower-cased, with no
/// scheme, user, port or path. A bare domain is its own host, and an IPv6
/// one keeps its brackets. One that can't be read is "".
pub fn host_of(origin_or_url: &str) -> String {
    let url = if origin_or_url.contains("://") {
        url::Url::parse(origin_or_url)
    } else {
        url::Url::parse(&format!("https://{origin_or_url}"))
    };
    url.ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default()
}

/// **An address's origin**, as `location.origin` gives it, read as Chrome
/// reads it (deploy's review of #1159, 6): scheme, host and any port but the
/// default, with no user (deploy's review of #1153, M3). One that can't be
/// read, or has no origin (`data:`), is "null".
pub fn origin_of(url: &str) -> String {
    url::Url::parse(url).map_or_else(|_| "null".to_string(), |u| u.origin().ascii_serialization())
}

/// **Whether `url` carries a username or a password**, as
/// `https://alice:pw@host/` does (#1176's review, m1). Its origin drops them,
/// so a login's address must be refused for them on its own. Any `@` before
/// the host's end counts, as written or as parsed; `\` ends it as `/` does,
/// as the url crate reads it (#1176's review, its follow-ups).
pub fn has_userinfo(url: &str) -> bool {
    let written = url
        .trim()
        .split_once("://")
        .map_or("", |(_, rest)| rest)
        .split(['/', '?', '#', '\\'])
        .next()
        .unwrap_or("")
        .contains('@');
    written
        || url::Url::parse(url.trim())
            .is_ok_and(|u| !u.username().is_empty() || u.password().is_some())
}

/// **Whether a cookie for `domain` goes to `host`** (RFC 6265's
/// domain-match): a domain cookie (a leading dot) to its domain and every
/// host under it; a host-only cookie to its own host alone (deploy's review
/// of #1153, M4).
pub fn sent_to(domain: &str, host: &str) -> bool {
    match domain.strip_prefix('.') {
        Some(d) => {
            let d = d.to_ascii_lowercase();
            !d.is_empty() && (host == d || host.ends_with(&format!(".{d}")))
        }
        None => !domain.is_empty() && host == domain.to_ascii_lowercase(),
    }
}

/// **The cookies a login keeps**: those that go to one of its origins.
pub fn for_origins(cookies: &[Cookie], origins: &[String]) -> Vec<Cookie> {
    let hosts: Vec<String> = origins.iter().map(|o| host_of(o)).collect();
    cookies
        .iter()
        .filter(|c| hosts.iter().any(|h| sent_to(&c.domain, h)))
        .cloned()
        .collect()
}

/// Whether a kept session is spent: no cookies, or each has expired by
/// `now` (seconds since the epoch). A session cookie never has.
pub fn all_expired(cookies: &[Cookie], now: f64) -> bool {
    cookies.iter().all(|c| c.expires.is_some_and(|e| e <= now))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c() -> Cookie {
        Cookie {
            name: "sid".into(),
            value: "do-not-print-0123".into(),
            domain: ".example.com".into(),
            path: "/".into(),
            secure: true,
            http_only: true,
            same_site: Some("Lax".into()),
            expires: None,
        }
    }

    /// **A username or a password is only before the host's end** (#1176's
    /// review, m1, and its follow-ups): `\` ends the host as `/` does, as the
    /// url crate reads it, and an `@` in the path, the query or the fragment
    /// isn't one.
    #[test]
    fn userinfo_is_only_before_the_hosts_end() {
        for has in [
            "https://alice:pw@login.example.com/",
            "https://alice@login.example.com/",
            "https://:pw@login.example.com/",
        ] {
            assert!(has_userinfo(has), "{has}");
        }
        for hasnt in [
            "https://login.example.com/a@b",
            "https://login.example.com/?x=a@b",
            "https://login.example.com/#a@b",
            "https://a\\b@login.example.com/",
        ] {
            assert!(!has_userinfo(hasnt), "{hasnt}");
        }
    }

    #[test]
    fn a_cookies_debug_never_shows_its_value() {
        let d = format!("{:?} {:#?} {:?}", c(), c(), vec![c()]);
        assert!(!d.contains("do-not-print-0123"), "{d}");
        assert!(d.contains("sid") && d.contains(".example.com"), "{d}");
    }

    #[test]
    fn a_cookie_goes_to_chrome_as_devtools_names_it() {
        let v = serde_json::to_value(c()).unwrap();
        assert_eq!(v["httpOnly"], true);
        assert_eq!(v["sameSite"], "Lax");
        assert!(
            v.get("expires").is_none(),
            "a session cookie has no expiry: {v}"
        );
        let back: Cookie = serde_json::from_value(v).unwrap();
        assert!(back == c());
    }

    #[test]
    fn a_devtools_cookie_maps_and_a_session_cookie_has_no_expiry() {
        let session = serde_json::json!({"name": "sid", "value": "v", "domain": "a.example", "path": "/",
            "expires": -1, "size": 4, "httpOnly": true, "secure": true, "session": true, "sameSite": "Lax"});
        let c = from_network(&session).unwrap();
        assert_eq!(c.expires, None);
        assert!(c.http_only && c.secure);
        assert_eq!(c.same_site.as_deref(), Some("Lax"));
        let lasting = serde_json::json!({"name": "k", "value": "v", "domain": ".a.example", "path": "/x",
            "expires": 2000000000.5, "session": false});
        assert_eq!(from_network(&lasting).unwrap().expires, Some(2000000000.5));
        let partitioned = serde_json::json!({"name": "p", "value": "v", "domain": "a.example", "path": "/",
            "partitionKey": {"topLevelSite": "https://b.example", "hasCrossSiteAncestor": true}});
        assert_eq!(
            from_network(&partitioned),
            None,
            "a partitioned cookie isn't the login's"
        );
        assert_eq!(
            from_network(&serde_json::json!({"value": "v", "domain": "a.example"})),
            None
        );
    }

    #[test]
    fn a_hosts_and_an_origins_are_read_from_an_address() {
        assert_eq!(
            host_of("https://Login.Example.com:443/a?b"),
            "login.example.com"
        );
        assert_eq!(host_of("example.com/login"), "example.com");
        assert_eq!(host_of("https://user@example.com/"), "example.com");
        assert_eq!(
            origin_of("HTTPS://Login.Example.com/login?next=/"),
            "https://login.example.com"
        );
    }

    #[test]
    fn a_login_keeps_the_cookies_its_sites_get_and_no_others() {
        let mk = |name: &str, domain: &str| Cookie {
            domain: domain.into(),
            name: name.into(),
            ..c()
        };
        let all = vec![
            mk("host", "login.example.com"),
            mk("parent", ".example.com"),
            mk("other-sub", "ads.example.com"),
            mk("look-alike", "evil-example.com"),
            mk("tracker", ".tracker.net"),
        ];
        let kept = for_origins(&all, &["https://login.example.com".to_string()]);
        let names: Vec<&str> = kept.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["host", "parent"]);
    }

    #[test]
    fn a_session_is_spent_when_every_cookie_has_expired() {
        let at = |e: Option<f64>| Cookie { expires: e, ..c() };
        assert!(all_expired(&[], 100.0), "no cookies is no session");
        assert!(all_expired(&[at(Some(50.0)), at(Some(99.0))], 100.0));
        assert!(!all_expired(&[at(Some(50.0)), at(Some(150.0))], 100.0));
        assert!(
            !all_expired(&[at(None)], 100.0),
            "a session cookie lasts the browser"
        );
    }

    /// **A host-only cookie goes to Chrome by its address** (the final review
    /// of 2b-2, I3): given a domain, Chrome makes a domain cookie, which
    /// widens it to subdomains and refuses a `__Host-` one.
    #[test]
    fn a_host_only_cookie_goes_to_chrome_by_its_address() {
        let host = Cookie {
            name: "__Host-s".into(),
            domain: "login.example.com".into(),
            path: "/".into(),
            ..c()
        };
        let p = host.param();
        assert!(p.get("domain").is_none(), "{p}");
        assert_eq!(p["url"], "https://login.example.com/");
        assert_eq!(p["value"], host.value.as_str());
        let domain = Cookie {
            domain: ".example.com".into(),
            ..c()
        };
        let p = domain.param();
        assert_eq!(p["domain"], ".example.com");
        assert!(p.get("url").is_none(), "{p}");
    }

    /// **An origin drops its user and the default port** (deploy's review of
    /// #1153, M3).
    #[test]
    fn an_origin_drops_its_user_and_the_default_port() {
        assert_eq!(
            origin_of("https://u:p@Login.Example.com:443/x"),
            "https://login.example.com"
        );
        assert_eq!(
            origin_of("https://a.example:8443/x"),
            "https://a.example:8443"
        );
    }

    /// **An address is read as Chrome reads it** (deploy's review of #1159,
    /// 5 and 6): a user's password may hold an `@`, a host may be IPv6 or
    /// not ASCII, and a backslash ends the host as a slash does. Read any
    /// other way, `bank.example\@evil.example` would record evil.example as
    /// a site the login may type on.
    #[test]
    fn an_address_is_read_as_chrome_reads_it() {
        for (url, origin, host) in [
            (
                "https://u:p@ss@Login.Example.com/x",
                "https://login.example.com",
                "login.example.com",
            ),
            (
                "https://[2001:DB8::1]:8443/x",
                "https://[2001:db8::1]:8443",
                "[2001:db8::1]",
            ),
            (
                "https://bank.example\\@evil.example/login",
                "https://bank.example",
                "bank.example",
            ),
            (
                "https://Bücher.example/",
                "https://xn--bcher-kva.example",
                "xn--bcher-kva.example",
            ),
        ] {
            assert_eq!(origin_of(url), origin, "{url}");
            assert_eq!(host_of(url), host, "{url}");
        }
        assert_eq!(origin_of("data:text/html,login"), "null");
    }

    /// **A host-only cookie goes only to its own host** (deploy's review of
    /// #1153, M4): a parent's host-only cookie isn't the login's.
    #[test]
    fn a_host_only_cookie_goes_only_to_its_own_host() {
        assert!(!sent_to("herokuapp.com", "myapp.herokuapp.com"));
        assert!(sent_to("myapp.herokuapp.com", "myapp.herokuapp.com"));
        assert!(sent_to(".herokuapp.com", "myapp.herokuapp.com"));
        assert!(sent_to(".herokuapp.com", "herokuapp.com"));
    }
}
