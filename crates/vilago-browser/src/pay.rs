//! **A press that would pay, held** (#2040; Yuki, 25 Nov: "paying on a website
//! should ask"). The relay sees every call agent-browser sends. For the few
//! that can start a payment -- a mouse press, an Enter or Space, a script's
//! `click()` or `submit()` -- it asks the page what is under it, on its own
//! connection to Chrome (nothing of it reaches agent-browser), and decides
//! here. A press that looks like paying is put to the harness's
//! [`PayGate`], which holds it or lets it by; a held press is refused to
//! agent-browser at once, saying why, and goes through once after a yes.
//!
//! **A net for the common checkout, not a guarantee** (the plan on #2040).
//! What it holds: a button that says it pays ([`words`]) on a page that
//! shows a total or has payment fields, a wallet button's frame (PayPal,
//! Google Pay, Shop Pay, Amazon Pay, Apple Pay), Enter in a payment form,
//! and a script's click on a payment page. What it misses: a pay button whose
//! words are an image or another language; a hosted page's own button when
//! the page shows no total and none of its fields is one we can read (only
//! the top page's own document is read, never a cross-origin frame's); a
//! payment started by a script's `fetch`; a form added after the click; a
//! "Subscribe" that charges later; Tab then Space on a button we can't read;
//! a touch event. A probe that fails lets the press by.

use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

/// What a held press is, for the gate to put to a person.
#[derive(Clone, Debug, PartialEq)]
pub struct PayAsk {
    /// The page's host, or its kind when it has none ([`site_of`]).
    pub site: String,
    /// The button's words, or what was pressed when it has none.
    pub button: String,
    /// The total the page shows, as it writes it, when it could be read.
    pub total: Option<String>,
    /// What it was held for, in the harness's words.
    pub why: String,
}

/// The gate's answer to a press that looks like paying.
#[derive(Clone, Debug, PartialEq)]
pub enum PayAnswer {
    /// Let it by: a yes for exactly this press was kept, and is spent now.
    Go,
    /// Refuse it, saying this to the agent: it has been put to its person.
    Held(String),
}

/// **The harness's part**: whether this press goes through. Held by the
/// relay, called on a thread of its own.
pub trait PayGate: Send + Sync {
    fn ask(&self, what: &PayAsk) -> PayAnswer;
}

/// What a client's call is, when it could start a payment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Press {
    /// A left mouse press at a point of the page.
    Mouse { x: f64, y: f64 },
    /// An Enter key down; what has the focus is what is pressed.
    Enter,
    /// A Space key down.
    Space,
    /// A script that clicks or submits.
    Script,
}

/// **Whether this call could start a payment**, and how. Everything else
/// passes without a look.
pub fn candidate(method: &str, params: Option<&Value>) -> Option<Press> {
    let p = params?;
    let text = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or_default();
    match method {
        "Input.dispatchMouseEvent" if text("type") == "mousePressed" => {
            // A press with no button named is a left one; the others are not.
            if !matches!(text("button"), "" | "left") {
                return None;
            }
            Some(Press::Mouse {
                x: p.get("x").and_then(Value::as_f64)?,
                y: p.get("y").and_then(Value::as_f64)?,
            })
        }
        "Input.dispatchKeyEvent" if matches!(text("type"), "keyDown" | "rawKeyDown") => {
            match (text("key"), text("code")) {
                ("Enter", _) | (_, "Enter") | (_, "NumpadEnter") => Some(Press::Enter),
                (" ", _) | (_, "Space") => Some(Press::Space),
                _ => None,
            }
        }
        "Runtime.evaluate" | "Runtime.callFunctionOn" => {
            let code = if method == "Runtime.evaluate" {
                text("expression")
            } else {
                text("functionDeclaration")
            };
            const CLICKS: &[&str] = &[".click(", ".submit(", "requestSubmit(", ".dispatchEvent("];
            CLICKS
                .iter()
                .any(|c| code.contains(c))
                .then_some(Press::Script)
        }
        _ => None,
    }
}

/// **What the page is asked**, run in the client's own session: a function
/// of the point pressed (`null, null` for what has the focus), answering
/// what is there, and what the page shows. It changes nothing.
const PROBE: &str = r#"function (x, y) {
  /*vilago-pay-probe*/
  try {
    var d = document, out = {host: String(location.hostname), url: String(location.href).slice(0, 300)};
    var t = x === null ? d.activeElement : d.elementFromPoint(x, y);
    var words = function (e) {
      return String(e.innerText || e.value || e.getAttribute('aria-label') || e.title || '').replace(/\s+/g, ' ').trim().slice(0, 100);
    };
    var up = t, b = null;
    for (var i = 0; up && i < 6 && up !== d.body; i++, up = up.parentElement) {
      if (up.matches && up.matches('button, [role=button], input[type=submit], input[type=button], input[type=image], a[href]')) { b = up; break; }
    }
    out.tag = t && t.tagName ? String(t.tagName).toLowerCase() : '';
    out.frame = t && t.tagName === 'IFRAME' ? String(t.src || '').slice(0, 300) : null;
    out.button = b ? words(b) : '';
    out.input = t && t.tagName === 'INPUT' ? {type: String(t.type || ''), form: !!t.form} : null;
    out.wallet = !!(t && t.closest && t.closest('apple-pay-button, [class*="apple-pay" i], [id*="apple-pay" i]'));
    out.cards = d.querySelectorAll('input[autocomplete^="cc-"], input[name*="card" i][name*="num" i], input[id*="card" i][id*="num" i], input[name*="cvc" i], input[name*="cvv" i], input[id*="cvc" i], input[id*="cvv" i], input[placeholder*="card number" i], input[aria-label*="card number" i]').length;
    out.frames = Array.prototype.slice.call(d.querySelectorAll('iframe'), 0, 50).map(function (f) { return String(f.src || '').slice(0, 300); });
    var text = String(d.body && d.body.innerText || '').slice(0, 60000);
    var m = /(order\s+total|total\s+due|amount\s+due|grand\s+total|total)\s*[:\-]?\s*((?:US\s?)?[$€£¥]\s?\d[\d,]*(?:\.\d{1,2})?|\d[\d,]*\.\d{2}\s?(?:USD|EUR|GBP))/i.exec(text);
    out.total = m ? m[0].replace(/\s+/g, ' ').slice(0, 80) : null;
    return out;
  } catch (e) { return {error: String(e && e.message || e).slice(0, 120)}; }
}"#;

/// What the probe found.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Seen {
    pub host: String,
    /// The page's address, at most 300 characters of it.
    pub url: String,
    pub tag: String,
    /// The address of the frame that was pressed, when one was.
    pub frame: Option<String>,
    /// The words of the button pressed, or holding the focus.
    pub button: String,
    /// The input holding the focus or pressed, with whether it is in a form.
    pub input: Option<SeenInput>,
    /// An Apple Pay button.
    pub wallet: bool,
    /// How many card-number, security-code or expiry fields the page has.
    pub cards: usize,
    /// The addresses of the page's frames.
    pub frames: Vec<String>,
    /// The total the page shows, when it could be read.
    pub total: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct SeenInput {
    #[serde(rename = "type")]
    pub kind: String,
    pub form: bool,
}

/// **Frames that take a card's details** (a press in one is typing, not
/// paying), by the domain they are served from.
const CARD_FRAMES: &[&str] = &[
    "stripe.com",
    "adyen.com",
    "braintreegateway.com",
    "braintree-api.com",
    "squarecdn.com",
    "squareup.com",
    "checkout.com",
];

/// **Frames that are a wallet's button**: a press in one starts the payment.
const WALLET_FRAMES: &[(&str, &str)] = &[
    ("paypal.com", "PayPal"),
    ("pay.google.com", "Google Pay"),
    ("shop.app", "Shop Pay"),
    ("pay.amazon.com", "Amazon Pay"),
    ("payments.amazon.com", "Amazon Pay"),
];

/// **Pages that are a payment page by where they are**.
const PAYMENT_PAGES: &[&str] = &["checkout.stripe.com", "paypal.com", "pay.google.com"];

/// The host of an address, lower case.
fn host_of(address: &str) -> String {
    let rest = address.split_once("://").map_or(address, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    host.split(':').next().unwrap_or_default().to_lowercase()
}

/// Whether `host` is `domain` or below it.
fn under(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// **A button's words as they are compared**: lower case, letters and digits
/// only, and nothing with a digit or a currency sign in it, so "Pay $12.50"
/// reads as "pay".
fn plain(s: &str) -> String {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && !"$€£¥".contains(c))
        .filter(|w| !w.is_empty() && !w.chars().any(|c| c.is_ascii_digit() || "$€£¥".contains(c)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// How sure a button's words are that it pays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Words {
    /// "Place order": pays wherever it is.
    Strong,
    /// "Pay", "Buy now": pays on a page with a total or payment fields.
    Weak,
    No,
}

/// **Whether a button's words say it pays** ([`Words`]).
pub fn words(button: &str) -> Words {
    const STRONG: &[&str] = &[
        "place order",
        "place your order",
        "place order and pay",
        "complete purchase",
        "complete your purchase",
        "complete order",
        "complete your order",
        "submit order",
        "confirm order",
        "confirm purchase",
        "confirm payment",
        "confirm and pay",
        "pay now",
        "pay securely",
        "pay and place order",
    ];
    const WEAK: &[&str] = &[
        "pay",
        "pay with card",
        "buy now",
        "buy it now",
        "purchase",
        "buy",
    ];
    let p = plain(button);
    if STRONG.contains(&p.as_str()) {
        Words::Strong
    } else if WEAK.contains(&p.as_str()) {
        Words::Weak
    } else {
        Words::No
    }
}

/// **What a press is held for**, if it is: the harness's words, and what to
/// call the button.
#[derive(Clone, Debug, PartialEq)]
pub struct Held {
    pub button: String,
    pub why: String,
}

/// **Whether this press would pay**, by what the probe found.
pub fn decide(seen: &Seen, how: Press) -> Option<Held> {
    if seen.error.is_some() {
        return None;
    }
    let host = seen.host.to_lowercase();
    let card_frames = seen
        .frames
        .iter()
        .map(|f| host_of(f))
        .any(|h| CARD_FRAMES.iter().any(|d| under(&h, d)));
    let payment_page =
        seen.cards > 0 || card_frames || PAYMENT_PAGES.iter().any(|d| under(&host, d));
    let shows_a_total = seen.total.is_some();
    let held = |button: &str, why: &str| {
        Some(Held {
            button: button.to_string(),
            why: why.to_string(),
        })
    };
    // A script that clicks or submits on a payment page.
    if how == Press::Script {
        return payment_page.then(|| Held {
            button: "a script's click or submit".to_string(),
            why: "a script clicked or submitted on a page with payment fields".to_string(),
        });
    }
    // **A wallet's button** pays when pressed, wherever the page is.
    if seen.wallet {
        return held(
            "Apple Pay",
            "it is a wallet's button, and pressing it starts the payment",
        );
    }
    if let Some(frame) = &seen.frame {
        let h = host_of(frame);
        if let Some((_, name)) = WALLET_FRAMES.iter().find(|(d, _)| under(&h, d)) {
            return held(
                &format!("{name} button"),
                "it is a wallet's button, and pressing it starts the payment",
            );
        }
        // **Typing in a card's frame is not paying**; Enter in one, on a
        // payment page, submits the form.
        if how == Press::Enter && card_frames {
            return held(
                "Enter in the card form",
                "Enter in a payment form places the order",
            );
        }
        return None;
    }
    let says = words(&seen.button);
    let pays = match says {
        Words::Strong => true,
        Words::Weak => payment_page || shows_a_total,
        Words::No => false,
    };
    // A press, or Space on a button, pays by its words.
    if pays && matches!(how, Press::Mouse { .. } | Press::Space | Press::Enter) {
        let why = if says == Words::Strong {
            "its words say it places the order or pays"
        } else if payment_page {
            "its words say it pays, on a page with payment fields"
        } else {
            "its words say it pays, on a page that shows a total"
        };
        return held(&seen.button, why);
    }
    // **Enter in a field of a payment form** submits it; Enter in a search
    // box or on a page with no payment fields does not count.
    if how == Press::Enter && payment_page {
        if let Some(i) = &seen.input {
            if i.form && !matches!(i.kind.as_str(), "search" | "button" | "reset") {
                return held(
                    "Enter in the payment form",
                    "Enter in a payment form places the order",
                );
            }
        }
    }
    None
}

/// **What a press's site is called** (#2067): the page's host, or, on a
/// page with none -- `data:`, `about:blank`, `file:`, `blob:` -- its kind in
/// words a person reads, such as "(a data: page)". Never a value a host can
/// take, with its brackets and spaces: a yes is spent by the site it was
/// given for, exactly ([`vilago_core::browser_pay`]), so one given for a
/// page with no address is never spent on a website.
pub fn site_of(seen: &Seen) -> String {
    if !seen.host.trim().is_empty() {
        return seen.host.clone();
    }
    let scheme = seen
        .url
        .split_once(':')
        .map(|(s, _)| s.to_ascii_lowercase())
        .filter(|s| {
            s.len() <= 20
                && s.starts_with(|c: char| c.is_ascii_alphabetic())
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        });
    match scheme {
        Some(s) => {
            let a = if s.starts_with(['a', 'e', 'i', 'o', 'u']) {
                "an"
            } else {
                "a"
            };
            format!("({a} {s}: page)")
        }
        None => "(a page with no address)".to_string(),
    }
}

/// How long the page has to answer the probe.
const PROBE_WITHIN: Duration = Duration::from_secs(3);

/// **The call that asks the page**, for a press.
fn probe_call(how: Press) -> Value {
    let args = match how {
        Press::Mouse { x, y } => format!("{x}, {y}"),
        _ => "null, null".to_string(),
    };
    json!({
        "expression": format!("({PROBE})({args})"),
        "returnByValue": true,
        "silent": true,
        "includeCommandLineAPI": false,
        "userGesture": false,
    })
}

/// **Look at the page, decide, and ask the gate**: `None` lets the call by,
/// `Some` is why it is refused. A probe that fails lets it by.
pub(crate) fn check(
    harness: &crate::relay::Harness,
    gate: &dyn PayGate,
    session: &str,
    how: Press,
) -> Option<String> {
    let answer = harness
        .call_in(
            Some(session),
            "Runtime.evaluate",
            probe_call(how),
            PROBE_WITHIN,
        )
        .ok()?;
    let seen: Seen = serde_json::from_value(answer.pointer("/result/value")?.clone()).ok()?;
    let held = decide(&seen, how)?;
    let ask = PayAsk {
        site: site_of(&seen),
        button: held.button,
        total: seen.total.clone(),
        why: held.why,
    };
    match gate.ask(&ask) {
        PayAnswer::Go => None,
        PayAnswer::Held(said) => Some(said),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(host: &str, button: &str) -> Seen {
        Seen {
            host: host.into(),
            button: button.into(),
            ..Default::default()
        }
    }

    fn card_form(mut s: Seen) -> Seen {
        s.cards = 3;
        s
    }

    const PRESS: Press = Press::Mouse { x: 10.0, y: 20.0 };

    #[test]
    fn only_a_press_enter_space_or_a_script_is_looked_at() {
        let m = |t: &str, b: &str| json!({"type": t, "button": b, "x": 1.0, "y": 2.0});
        assert_eq!(
            candidate("Input.dispatchMouseEvent", Some(&m("mousePressed", "left"))),
            Some(Press::Mouse { x: 1.0, y: 2.0 })
        );
        for (t, b) in [
            ("mouseMoved", "none"),
            ("mouseReleased", "left"),
            ("mousePressed", "right"),
        ] {
            assert_eq!(
                candidate("Input.dispatchMouseEvent", Some(&m(t, b))),
                None,
                "{t} {b}"
            );
        }
        let k = |t: &str, key: &str, code: &str| json!({"type": t, "key": key, "code": code});
        assert_eq!(
            candidate(
                "Input.dispatchKeyEvent",
                Some(&k("keyDown", "Enter", "Enter"))
            ),
            Some(Press::Enter)
        );
        assert_eq!(
            candidate(
                "Input.dispatchKeyEvent",
                Some(&k("rawKeyDown", " ", "Space"))
            ),
            Some(Press::Space)
        );
        assert_eq!(
            candidate(
                "Input.dispatchKeyEvent",
                Some(&k("keyUp", "Enter", "Enter"))
            ),
            None
        );
        assert_eq!(
            candidate("Input.dispatchKeyEvent", Some(&k("keyDown", "a", "KeyA"))),
            None
        );
        assert_eq!(
            candidate(
                "Runtime.evaluate",
                Some(&json!({"expression": "document.querySelector('#pay').click()"}))
            ),
            Some(Press::Script)
        );
        assert_eq!(
            candidate(
                "Runtime.evaluate",
                Some(&json!({"expression": "document.title"}))
            ),
            None
        );
        assert_eq!(
            candidate("Page.navigate", Some(&json!({"url": "https://x.example"}))),
            None
        );
    }

    /// **A card field plus a Pay click is held**, a "Place order" is held on
    /// any page, and what only says "Pay" or "Buy now" is held where the page
    /// has payment fields or a total.
    #[test]
    fn a_button_that_says_it_pays_is_held_on_a_page_that_would() {
        let held = |s: &Seen| decide(s, PRESS).is_some();
        assert!(held(&card_form(page("shop.example", "Pay $12.50"))));
        assert!(held(&page("shop.example", "Place order")));
        assert!(held(&page("shop.example", "  COMPLETE   purchase! ")));
        let mut total = page("shop.example", "Buy now");
        assert!(
            !held(&total),
            "no total, no card field: a product page's button"
        );
        total.total = Some("Order total: $40.00".into());
        assert!(held(&total), "a total on the page");
        assert!(
            !held(&page("shop.example", "Pay")),
            "just a word on a page with nothing else"
        );
        assert!(!held(&card_form(page("shop.example", "Add a promo code"))));
        assert!(!held(&card_form(page("shop.example", ""))));
    }

    /// **A page of a payment provider is a payment page by its address and
    /// by its frames**: Stripe's checkout and a Stripe-framed card form.
    #[test]
    fn a_stripe_checkout_is_held() {
        assert!(decide(&page("checkout.stripe.com", "Pay"), PRESS).is_some());
        let mut framed = page("shop.example", "Pay");
        framed.frames = vec!["https://js.stripe.com/v3/elements-inner-card.html".into()];
        let h = decide(&framed, PRESS).expect("held");
        assert_eq!(h.button, "Pay");
        assert!(h.why.contains("payment fields"), "{h:?}");
        // Pressing into the card frame is typing, not paying.
        framed.button = String::new();
        framed.frame = Some("https://js.stripe.com/v3/elements-inner-card.html".into());
        assert_eq!(decide(&framed, PRESS), None);
        // Enter in it submits the form.
        assert!(decide(&framed, Press::Enter).is_some());
    }

    #[test]
    fn a_wallets_button_is_held_wherever_the_page_is() {
        let mut s = page("shop.example", "");
        s.frame = Some("https://www.paypal.com/smart/button?x=1".into());
        assert_eq!(decide(&s, PRESS).unwrap().button, "PayPal button");
        s.frame = Some("https://pay.google.com/gp/p/ui/pay".into());
        assert_eq!(decide(&s, PRESS).unwrap().button, "Google Pay button");
        let mut apple = page("shop.example", "");
        apple.wallet = true;
        assert!(decide(&apple, PRESS).is_some());
        // Not a look-alike host.
        s.frame = Some("https://paypal.com.evil.example/x".into());
        assert_eq!(decide(&s, PRESS), None);
    }

    /// **A search box's Enter passes**, and so does Enter on a page with no
    /// payment fields; Enter in a payment form's field is held.
    #[test]
    fn a_search_boxs_enter_passes_and_the_payment_forms_is_held() {
        let mut search = page("shop.example", "");
        search.input = Some(SeenInput {
            kind: "search".into(),
            form: true,
        });
        assert_eq!(decide(&search, Press::Enter), None);
        let mut plain_page = page("shop.example", "");
        plain_page.input = Some(SeenInput {
            kind: "text".into(),
            form: true,
        });
        assert_eq!(
            decide(&plain_page, Press::Enter),
            None,
            "no payment fields here"
        );
        let mut pay_form = card_form(page("shop.example", ""));
        pay_form.input = Some(SeenInput {
            kind: "text".into(),
            form: true,
        });
        assert_eq!(
            decide(&pay_form, Press::Enter).unwrap().button,
            "Enter in the payment form"
        );
        pay_form.input = Some(SeenInput {
            kind: "search".into(),
            form: true,
        });
        assert_eq!(decide(&pay_form, Press::Enter), None, "a search box");
        // A button with the focus: Enter presses it by its words.
        let mut button = card_form(page("shop.example", "Place order"));
        button.tag = "button".into();
        assert!(decide(&button, Press::Enter).is_some());
        assert!(decide(&button, Press::Space).is_some());
    }

    #[test]
    fn a_script_is_held_only_on_a_payment_page() {
        assert!(decide(&card_form(page("shop.example", "")), Press::Script).is_some());
        assert_eq!(decide(&page("shop.example", ""), Press::Script), None);
    }

    #[test]
    fn a_probe_that_failed_holds_nothing() {
        let mut s = card_form(page("shop.example", "Place order"));
        s.error = Some("no document".into());
        assert_eq!(decide(&s, PRESS), None);
    }

    #[test]
    fn a_hosts_are_read_as_chrome_reads_them() {
        assert_eq!(
            host_of("https://user@Js.Stripe.com:443/v3/x"),
            "js.stripe.com"
        );
        assert!(under("js.stripe.com", "stripe.com"));
        assert!(!under("notstripe.com", "stripe.com"));
        assert!(!under("stripe.com.evil.example", "stripe.com"));
    }

    /// **A page with no web address is named by its kind** (#2067): a
    /// `data:` page's site is "(a data: page)", never "" -- whose row had
    /// nothing to point at, and whose card read "on ," -- and never a value
    /// a host can take, since a yes is spent by its site exactly. A page with
    /// a host keeps it.
    #[test]
    fn a_page_with_no_host_is_named_by_its_kind() {
        let at = |host: &str, url: &str| Seen {
            host: host.into(),
            url: url.into(),
            ..Default::default()
        };
        // What the probe answers on a `data:` page.
        let seen: Seen = serde_json::from_value(json!({
            "host": "", "url": "data:text/html,<button>Place order</button>",
            "button": "Place order"
        }))
        .unwrap();
        assert_eq!(site_of(&seen), "(a data: page)");
        assert_eq!(site_of(&at("", "about:blank")), "(an about: page)");
        assert_eq!(
            site_of(&at("", "file:///home/x/shop.html")),
            "(a file: page)"
        );
        assert_eq!(
            site_of(&at("", "blob:https://shop.example/5f1c")),
            "(a blob: page)"
        );
        assert_eq!(site_of(&at("", "")), "(a page with no address)");
        assert_eq!(site_of(&at("", "a b:c")), "(a page with no address)");
        assert_eq!(
            site_of(&at("shop.example", "https://shop.example/pay")),
            "shop.example"
        );
        for url in ["data:,x", "about:blank", "file:///x", "blob:x", "", "a b:c"] {
            let site = site_of(&at("", url));
            // No host has a space or a bracket in it.
            assert!(
                site.starts_with('(') && site.contains(' '),
                "{url:?}: {site:?}"
            );
        }
    }

    #[test]
    fn the_probe_call_asks_for_a_value_and_changes_nothing() {
        let c = probe_call(PRESS);
        assert_eq!(c["returnByValue"], true);
        assert_eq!(c["userGesture"], false);
        assert!(c["expression"].as_str().unwrap().ends_with("(10, 20)"));
        let c = probe_call(Press::Enter);
        assert!(c["expression"].as_str().unwrap().ends_with("(null, null)"));
        assert!(c["expression"]
            .as_str()
            .unwrap()
            .contains("vilago-pay-probe"));
    }
}
