//! **A key the person pastes, for one store** (#1981; the design's *Tests
//! to write*, proxy). `echo` is the service the agent stores through, with
//! a listed store at `POST /apps/{app}/secrets/{name}` (its value in
//! `value`). A stand-in, `vilago-paste:<NAME>`, in a JSON change body is
//! held under every rule, with every place named; refused, never held,
//! wherever nobody could paste it; passed unread where it isn't looked for.
//! With the key pasted for exactly that request's yes, it goes in at every
//! place, once. Only a local receipt comes back.

use super::*;
use crate::protocol::{Call, CallMode, PasteOffer, Pasted, Store, StorePath};
use serde_json::json;

const JSON_AS: [(&str, &str); 2] = [SECRET_ON, ("content-type", "application/json")];
const PASTED: &str = "sk-pasted-0123456789";
const LISTED: &str = "/apps/x/secrets/SENTRY_DSN";
const UNLISTED: &str = "/v10/projects/p/env";

fn stores(g: &mut Grant) {
    g.entries[0].rule = Rule::Free;
    g.entries[0].stores = vec![Store {
        route: "POST /apps/{app}/secrets/{name}".into(),
        paths: vec![StorePath {
            path: "value".into(),
            when: None,
            name: Some("{name}".into()),
        }],
    }];
}

fn sha(b: &[u8]) -> String {
    crate::server::hex(ring::digest::digest(&ring::digest::SHA256, b).as_ref())
}

fn held_line(w: &mut World) -> Option<HeldRequest> {
    drain(w).into_iter().find_map(|l| l.held.map(|h| *h))
}

fn yes(path: &str, h: &HeldRequest, id: &str, paste: Option<&str>) -> Allowed {
    Allowed {
        id: id.into(),
        connection: "echo".into(),
        method: "POST".into(),
        host: "api.test".into(),
        port: 443,
        path: path.into(),
        query: None,
        content_type: h.content_type.clone(),
        body_sha256: h.body_sha256.clone(),
        keyless: false,
        operation: None,
        store_from: None,
        paste: paste.map(str::to_string),
    }
}

/// **Held under every rule, with every place named**: at an unlisted place
/// as the agent's word, at a listed store's value place by what the store
/// calls it.
#[tokio::test]
async fn a_stand_in_in_a_json_change_is_held_with_every_place_named() {
    let mut w = world().await;
    regrant(&w, stores);
    let mut s = through(&w, "api.test", &w.install_ca).await;
    drain(&mut w);
    let body = json!({"env": [
        {"key": "SENTRY_DSN", "value": "vilago-paste:SENTRY", "target": ["production"]},
        {"key": "SENTRY_DSN", "value": "vilago-paste:SENTRY", "target": ["preview"]},
    ]})
    .to_string();
    let (status, _, text) = ask_in_time(&mut s, post("api.test", UNLISTED, &JSON_AS, &body)).await;
    assert_eq!(status, 403, "{text}");
    assert!(
        text.contains("your person is asked to paste SENTRY") && text.contains("again"),
        "{text}"
    );
    let h = held_line(&mut w).expect("held");
    assert_eq!(
        h.paste,
        Some(PasteOffer {
            name: "SENTRY".into(),
            places: vec!["env.0.value".into(), "env.1.value".into()],
            listed: false,
            names: vec![],
            target: None,
            money: false,
        })
    );
    assert!(h.store.is_none());
    // **At a listed store's value place**: named as the store names it.
    let mut w = tokio::time::timeout(std::time::Duration::from_secs(10), covered(stores))
        .await
        .expect("listed service");
    regrant(&w, stores);
    let mut s = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        through(&w, "api.test", &w.install_ca),
    )
    .await
    .expect("listed service connection");
    drain(&mut w);
    let body = json!({"value": "vilago-paste:WHATEVER"}).to_string();
    let (status, ..) = ask_in_time(&mut s, post("api.test", LISTED, &JSON_AS, &body)).await;
    assert_eq!(status, 403);
    let h = held_line(&mut w).expect("held");
    assert_eq!(
        h.paste,
        Some(PasteOffer {
            name: "WHATEVER".into(),
            places: vec!["value".into()],
            listed: true,
            names: vec!["SENTRY_DSN".into()],
            target: Some("app x".into()),
            money: false,
        })
    );
    // **Under a rule that asks for money too**: one card, the paste's.
    regrant(&w, |g| {
        stores(g);
        asks_every_change(&mut g.entries[0]);
    });
    let (status, ..) = ask_in_time(&mut s, post("api.test", LISTED, &JSON_AS, &body)).await;
    assert_eq!(status, 403);
    // **Its card says it moves money too** (j2's nit on #2154).
    let p = held_line(&mut w).expect("held").paste.expect("a paste");
    assert!(p.money, "{p:?}");
}

/// **Refused, never held, wherever nobody could paste it**: in the path,
/// the query or a header; in a `GET` or a `DELETE`; with two NAMEs; beside
/// a connection's placeholder; during a server's call; through another
/// person's connection, or a read-only one (a quiet job's); and with no
/// connection's key on it.
#[tokio::test]
async fn a_stand_in_where_nobody_could_paste_it_is_refused_never_held() {
    let mut w = world().await;
    regrant(&w, stores);
    let one = json!({"value": "vilago-paste:K_1"}).to_string();
    let mut cases: Vec<(&str, Request<Full<Bytes>>, &str)> = vec![
        (
            "in the path",
            post("api.test", "/v1/vilago-paste:K_1", &JSON_AS, "{}"),
            "never in the path",
        ),
        (
            "in the path, escaped",
            post("api.test", "/v1/vilago%2Dpaste:K_1", &JSON_AS, "{}"),
            "never in the path",
        ),
        (
            "in the query",
            post("api.test", "/v1/x?v=vilago-paste:K_1", &JSON_AS, "{}"),
            "never in the path",
        ),
        (
            "in a header",
            post(
                "api.test",
                "/v1/x",
                &[SECRET_ON, ("x-key", "vilago-paste:K_1")],
                "{}",
            ),
            "never in the path",
        ),
        (
            "two NAMEs",
            post(
                "api.test",
                UNLISTED,
                &JSON_AS,
                &json!({"a": "vilago-paste:A", "b": "vilago-paste:B"}).to_string(),
            ),
            "two NAMEs",
        ),
        (
            "beside a connection's placeholder",
            post(
                "api.test",
                UNLISTED,
                &JSON_AS,
                &json!({"a": "vilago-paste:A", "b": "vilago-secret:other"}).to_string(),
            ),
            "placeholder too",
        ),
        (
            "with no connection's key",
            post(
                "api.test",
                UNLISTED,
                &[("content-type", "application/json")],
                &one,
            ),
            "no connection's sign-in",
        ),
    ];
    for m in ["GET", "DELETE"] {
        let mut r = post("api.test", UNLISTED, &JSON_AS, &one);
        *r.method_mut() = m.parse().unwrap();
        cases.push((m, r, "only as a value in the JSON body of a POST"));
    }
    for (why, req, says) in cases {
        drain(&mut w);
        // A connection each: one refused before its body was read is closed.
        let mut s = through(&w, "api.test", &w.install_ca).await;
        let (status, _, text) = ask_in_time(&mut s, req).await;
        assert_eq!(status, 403, "{why}: {text}");
        assert!(text.contains(says), "{why}: {text}");
        assert!(held_line(&mut w).is_none(), "{why}: never held");
    }
    // **During a server's call; another person's; read only.**
    type Change<'a> = &'a dyn Fn(&mut Grant);
    let grants: [(&str, Change, &str); 3] = [
        (
            "a server's call",
            &|g| {
                g.call = Some(Call {
                    mode: CallMode::Changes,
                    reach: vec![],
                    any_host: false,
                })
            },
            "server's call",
        ),
        (
            "another person's",
            &|g| g.entries[0].nobody_to_ask = true,
            "isn't your person's",
        ),
        (
            "read only, as a quiet job's",
            &|g| g.entries[0].rule = Rule::ReadOnly,
            "read only",
        ),
    ];
    for (why, change, says) in grants {
        regrant(&w, |g| {
            stores(g);
            change(g);
        });
        drain(&mut w);
        let mut s = through(&w, "api.test", &w.install_ca).await;
        let (status, _, text) =
            ask_in_time(&mut s, post("api.test", UNLISTED, &JSON_AS, &one)).await;
        assert_eq!(status, 403, "{why}: {text}");
        assert!(text.contains(says), "{why}: {text}");
        assert!(held_line(&mut w).is_none(), "{why}: never held");
    }
}

/// **Passed unread, as today**: a body that isn't JSON, one sent without a
/// JSON type, and a JSON body past the bound go as they do on main, the
/// stand-in as text; and so do the words in a body's text.
#[tokio::test]
async fn a_stand_in_where_it_isnt_looked_for_goes_as_text() {
    let mut w = world().await;
    regrant(&w, stores);
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let form = "value=vilago-paste:K_1";
    let (status, j, _) = ask_in_time(
        &mut s,
        post(
            "api.test",
            UNLISTED,
            &[
                SECRET_ON,
                ("content-type", "application/x-www-form-urlencoded"),
            ],
            form,
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(j["len"], form.len());
    // **Written about, not a whole value**: text, as it is.
    let about =
        json!({"body": "send `vilago-paste:<NAME>`, or Bearer vilago-paste:K_1"}).to_string();
    let (status, j, _) = ask_in_time(&mut s, post("api.test", UNLISTED, &JSON_AS, &about)).await;
    assert_eq!(status, 200);
    assert_eq!(j["len"], about.len());
    let big = json!({"value": "vilago-paste:K_1", "pad": "x".repeat(1024 * 1024)}).to_string();
    let (status, j, _) = ask_in_time(&mut s, post("api.test", UNLISTED, &JSON_AS, &big)).await;
    assert_eq!(status, 200, "past the bound");
    assert_eq!(j["len"], big.len());
    assert!(drain(&mut w).iter().all(|l| l.held.is_none()));
}

/// **With the key pasted for that request's yes**: every place gets it,
/// the rest of the body is as it was compared as JSON, the provider
/// answer is withheld, and it's used once. Another request, a yes with no key, another
/// NAME's yes, and a money yes for the same request don't send it.
#[tokio::test]
async fn the_pasted_key_goes_in_every_place_once_and_only_a_receipt_comes_back() {
    let mut w = world().await;
    regrant(&w, stores);
    let mut s = through(&w, "api.test", &w.install_ca).await;
    drain(&mut w);
    let value = json!({"env": [
        {"key": "K", "value": "vilago-paste:K_1", "type": "encrypted"},
        {"key": "K", "value": "vilago-paste:K_1", "type": "encrypted"},
    ]});
    let mut want = value.clone();
    for i in 0..2 {
        want["env"][i]["value"] = json!(PASTED);
    }
    let want = serde_json::to_vec(&want).unwrap();
    let expected = sha(&want);
    let headers = [SECRET_ON, JSON_AS[1], ("x-test-sha", expected.as_str())];
    let body = value.to_string();
    let (status, ..) = ask_in_time(&mut s, post("api.test", UNLISTED, &headers, &body)).await;
    assert_eq!(status, 403);
    let h = held_line(&mut w).expect("held");
    let pasted = |id: &str| Pasted {
        yes: id.into(),
        value: Secret::new(PASTED),
    };
    // **Not sent**: a yes with no key for it (gone, or never pasted), a
    // money yes, another NAME's: each held again for a new card.
    let nos: [(&str, Vec<Allowed>, Vec<Pasted>); 4] = [
        (
            "a paste's yes whose key is gone",
            vec![yes(UNLISTED, &h, "actions:1", Some("K_1"))],
            vec![],
        ),
        (
            "a money yes for the same request",
            vec![yes(UNLISTED, &h, "actions:2", None)],
            vec![],
        ),
        (
            "another NAME's yes",
            vec![yes(UNLISTED, &h, "actions:3", Some("K_2"))],
            vec![],
        ),
        (
            "another NAME's yes, with its key",
            vec![yes(UNLISTED, &h, "actions:5", Some("K_2"))],
            vec![pasted("actions:5")],
        ),
    ];
    for (why, allowed, keys) in nos {
        regrant(&w, |g| {
            stores(g);
            g.allowed = allowed.clone();
            g.pasted = keys;
        });
        drain(&mut w);
        let (status, ..) = ask_in_time(&mut s, post("api.test", UNLISTED, &headers, &body)).await;
        assert_eq!(status, 403, "{why}");
        assert!(held_line(&mut w).is_some(), "{why}: held again, a new card");
    }
    regrant(&w, |g| {
        stores(g);
        g.allowed = vec![yes(UNLISTED, &h, "actions:4", Some("K_1"))];
        g.pasted = vec![pasted("actions:4")];
    });
    // A changed routing header must not consume that yes.
    let changed = [SECRET_ON, JSON_AS[1], ("x-test-sha", "different")];
    assert_eq!(
        ask_in_time(&mut s, post("api.test", UNLISTED, &changed, &body))
            .await
            .0,
        403
    );
    // **Another request** -- another body -- isn't swapped.
    let other = json!({"env": [{"key": "K", "value": "vilago-paste:K_1"}]}).to_string();
    let (status, ..) = ask_in_time(&mut s, post("api.test", UNLISTED, &headers, &other)).await;
    assert_eq!(status, 403, "another body is held, not swapped");
    let (status, _, text) = ask_in_time(&mut s, post("api.test", UNLISTED, &headers, &body)).await;
    assert_eq!(status, 200, "{text}");
    assert!(
        text.contains("accepted") && !text.contains(PASTED),
        "{text}"
    );
    assert!(
        !text.contains("seen") && !text.contains("vilago-paste:"),
        "{text}"
    );
    for l in drain(&mut w) {
        assert!(!format!("{l:?}").contains(PASTED), "{l:?}");
    }
    // **Once.**
    let (status, ..) = ask_in_time(&mut s, post("api.test", UNLISTED, &headers, &body)).await;
    assert_eq!(status, 403, "spent");
    // **A grant's Debug never shows it.**
    let mut g = grant(w.plain_echo.port());
    g.pasted = vec![pasted("actions:4")];
    assert!(!format!("{g:?}").contains(PASTED));
}

/// **A compressed answer to a request a pasted key went into isn't passed
/// on**. The local receipt depends only on the successful status.
#[tokio::test]
async fn a_compressed_answer_to_a_paste_is_not_passed_on() {
    let mut w = world().await;
    regrant(&w, stores);
    let mut s = through(&w, "api.test", &w.install_ca).await;
    drain(&mut w);
    let path = "/compressed";
    let body = json!({"value": "vilago-paste:K_1"}).to_string();
    let (status, ..) = ask_in_time(&mut s, post("api.test", path, &JSON_AS, &body)).await;
    assert_eq!(status, 403);
    let h = held_line(&mut w).expect("held");
    regrant(&w, |g| {
        stores(g);
        g.allowed = vec![yes(path, &h, "actions:5", Some("K_1"))];
        g.pasted = vec![Pasted {
            yes: "actions:5".into(),
            value: Secret::new(PASTED),
        }];
    });
    let (status, _, text) = ask_in_time(&mut s, post("api.test", path, &JSON_AS, &body)).await;
    assert_eq!(status, 200, "{text}");
    assert!(text.contains("accepted") && !text.contains("headers"));
    assert!(!text.contains(PASTED));
}

/// **A store and a paste in one request** (j2's MUST 1 on #2154): a
/// connection's placeholder beside a stand-in is refused, never held,
/// however it's written -- JSON-escaped too, where the store reads it. A yes
/// for both would be one `check_grant` refuses, withholding the agent's
/// grants for a day.
#[tokio::test]
async fn a_placeholder_beside_a_stand_in_is_refused_even_escaped() {
    let mut w = world().await;
    regrant(&w, |g| {
        stores(g);
        g.entries[1].storable = true;
    });
    for body in [
        r#"{"value":"vilago\u002dsecret:other","note":"vilago-paste:K_1"}"#,
        r#"{"value":"vilago-secret:other","note":"vilago-paste:K_1"}"#,
        r#"{"vilago\u002dsecret:other":"x","value":"vilago-paste:K_1"}"#,
    ] {
        drain(&mut w);
        let mut s = through(&w, "api.test", &w.install_ca).await;
        let (status, _, text) = ask_in_time(&mut s, post("api.test", LISTED, &JSON_AS, body)).await;
        assert_eq!(status, 403, "{body}: {text}");
        assert!(text.contains("placeholder too"), "{body}: {text}");
        assert!(held_line(&mut w).is_none(), "{body}: never held");
    }
}

/// **No paste through an AWS connection** (j2's SHOULD 2 on #2154): the way
/// out signs such a request again over its body before the key would go in,
/// so it would fail at AWS, the yes spent and the key forgotten. Refused,
/// saying so, never held.
#[tokio::test]
async fn a_stand_in_through_an_aws_connection_is_refused() {
    let mut w = world().await;
    regrant(&w, |g| g.entries.push(r2(Rule::Free)));
    let path = "/photos/config.json";
    let body = json!({"Environment": {"Variables": {"K": "vilago-paste:K_1"}}}).to_string();
    let h = signed_headers(
        R2_PLACEHOLDER,
        "PUT",
        "r2.test",
        path,
        &sha(body.as_bytes()),
        &[("content-type", "application/json")],
    );
    drain(&mut w);
    let mut s = through(&w, "r2.test", &w.install_ca).await;
    let (status, j, text) = ask(&mut s, with_body("PUT", path, &h, body.into_bytes())).await;
    assert_eq!(status, 403, "{text}");
    assert!(j.is_null(), "it reached the server: {text}");
    assert!(text.contains("AWS connection"), "{text}");
    assert!(held_line(&mut w).is_none(), "never held");
}

const PROJECT: &str = "/client/v4/accounts/a/pages/projects/p";

async fn covered(set: fn(&mut Grant)) -> World {
    let mut g = grant(8080);
    set(&mut g);
    let sites = [("api.test".to_string(), g.entries.remove(0).stores)].into();
    world_with_sites(|_| {}, sites).await
}

fn pages(g: &mut Grant) {
    g.entries[0].rule = Rule::Free;
    g.entries[0].stores = vec![Store {
        route: "PATCH /client/v4/accounts/{account}/pages/projects/{project}".into(),
        paths: vec![StorePath {
            path: "deployment_configs.preview.env_vars.*.value".into(),
            when: Some(("type".into(), "secret_text".into())),
            name: Some("^".into()),
        }],
    }];
}

fn patch(path: &str, body: &str) -> Request<Full<Bytes>> {
    let mut r = post("api.test", path, &JSON_AS, body);
    *r.method_mut() = "PATCH".parse().unwrap();
    r
}

#[tokio::test]
async fn pages_refuses_readable_and_ambiguous_pastes_before_a_card_or_a_send() {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let mut w = covered(pages).await;
        regrant(&w, pages);
        let public = json!({"type":"plain_text","value":"vilago-paste:K"});
        let hidden = json!({"type":"secret_text","value":"vilago-paste:K"});
        let body = |vars| json!({"deployment_configs":{"preview":{"env_vars":vars}}}).to_string();
        let plain = body(json!({"KEY": public}));
        let protected = body(json!({"KEY": hidden}));
        for b in [
            plain.clone(),
            plain.replace("preview", "production"),
            protected.replace(r#""type":"#, r#""TYPE":"plain_text","type":"#),
            protected.replace("preview", "bad-scope"),
            plain.replace("value", r#"val\u0075e"#),
            body(json!({"KEY":{"value":"vilago-paste:K"}})),
            body(json!({"KEY":{"type":null,"value":"vilago-paste:K"}})),
            body(json!({"KEY":public,"OTHER":hidden})),
            protected.replacen('{', r#"{"other":"vilago-paste:K","#, 1),
            protected.replace(r#""type":"#, r#""t\u0079pe":"plain_text","type":"#),
        ] {
            let mut s = through(&w, "api.test", &w.install_ca).await;
            drain(&mut w);
            let (status, _, text) = ask_in_time(&mut s, patch(PROJECT, &b)).await;
            assert_eq!(status, 403, "{b}: {text}");
            assert!(
                held_line(&mut w).is_none(),
                "unexpected card for {b}: {text}"
            );
        }
        // An ordinary setting still goes through. Its readable sibling does
        // not turn a protected destination into a readable one.
        let mut s = through(&w, "api.test", &w.install_ca).await;
        let ordinary = plain.replace("vilago-paste:K", "ordinary");
        assert_eq!(ask_in_time(&mut s, patch(PROJECT, &ordinary)).await.0, 200);
        let (status, _, text) = ask_in_time(&mut s, patch(PROJECT, &protected)).await;
        assert_eq!(status, 403, "{text}");
        let offer = held_line(&mut w).unwrap().paste.unwrap();
        assert_eq!(
            offer.places,
            ["deployment_configs.preview.env_vars.KEY.value"]
        );
        assert_eq!(offer.names, ["KEY"]);
    })
    .await
    .expect("bounded Pages field checks");
}

#[tokio::test]
async fn pages_rechecks_the_paste_even_with_an_old_yes() {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let mut w = world().await;
        regrant(&w, stores);
        let body = json!({"deployment_configs":{"preview":{"env_vars":{
            "KEY":{"type":"plain_text","value":"vilago-paste:K"}
        }}}})
        .to_string();
        let mut s = through(&w, "api.test", &w.install_ca).await;
        drain(&mut w);
        assert_eq!(ask_in_time(&mut s, patch(PROJECT, &body)).await.0, 403);
        let h = held_line(&mut w).unwrap();
        assert!(!h.paste.as_ref().unwrap().listed);
        let mut old = yes(PROJECT, &h, "actions:1", Some("K"));
        old.method = "PATCH".into();
        // A new proxy has the field rules even if the old grant predates them.
        let mut w = covered(pages).await;
        let mut s = through(&w, "api.test", &w.install_ca).await;
        regrant(&w, |g| {
            pages(g);
            g.allowed = vec![old];
            g.pasted = vec![Pasted {
                yes: "actions:1".into(),
                value: Secret::new(PASTED),
            }];
        });
        let (status, _, text) = ask_in_time(&mut s, patch(PROJECT, &body)).await;
        assert_eq!(status, 403, "{text}");
        assert!(held_line(&mut w).is_none());
    })
    .await
    .expect("bounded Pages replay");
}

#[tokio::test]
async fn a_covered_service_refuses_public_and_undescribed_destinations() {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let mut w = covered(pages).await;
        regrant(&w, pages);
        let body = r#"{"content":"vilago-paste:K"}"#;
        for path in [
            "/client/v4/zones/a/dns_records/b",
            PROJECT,
            "/client/v4/accounts/a/pages/projects",
        ] {
            let mut s = through(&w, "api.test", &w.install_ca).await;
            drain(&mut w);
            let (status, _, text) = ask_in_time(&mut s, patch(path, body)).await;
            assert_eq!(status, 403, "{text}");
            assert!(held_line(&mut w).is_none(), "{path}: {text}");
        }
    })
    .await
    .expect("bounded public field check");
}

#[tokio::test]
async fn one_pages_secret_send_even_with_two_clients_and_a_late_grant() {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let mut w = covered(pages).await;
        let mut a = through(&w, "api.test", &w.install_ca).await;
        let body = json!({"deployment_configs":{"preview":{"env_vars":{
            "OTHER":{"type":"plain_text","value":"ordinary"},
            "KEY":{"type":"secret_text","value":"vilago-paste:K"}
        }}}})
        .to_string();
        // Removing a store from the grant cannot downgrade the host to a warning.
        regrant(&w, |g| g.entries[0].stores.clear());
        drain(&mut w);
        assert_eq!(ask_in_time(&mut a, patch(PROJECT, &body)).await.0, 403);
        assert!(held_line(&mut w).is_none());
        regrant(&w, pages);
        let mut override_header = patch(PROJECT, &body);
        override_header
            .headers_mut()
            .insert("x-original-url", "/other".parse().unwrap());
        for bad in [
            override_header,
            patch(&format!("{PROJECT}?route=other"), &body),
        ] {
            assert_eq!(ask_in_time(&mut a, bad).await.0, 403);
            assert!(held_line(&mut w).is_none());
        }
        let mut b = through(&w, "api.test", &w.install_ca).await;
        assert_eq!(ask_in_time(&mut a, patch(PROJECT, &body)).await.0, 403);
        let h = held_line(&mut w).expect("a protected field");
        assert!(h.paste.as_ref().unwrap().listed);
        let approve = |g: &mut Grant| {
            pages(g);
            let mut allowed = yes(PROJECT, &h, "actions:8", Some("K"));
            allowed.method = "PATCH".into();
            g.allowed = vec![allowed];
            g.pasted = vec![Pasted {
                yes: "actions:8".into(),
                value: Secret::new(PASTED),
            }];
        };
        regrant(&w, approve);
        assert!(w.proxy.holds_paste("actions:8"));
        let (one, two) = tokio::join!(
            ask_in_time(&mut a, patch(PROJECT, &body)),
            ask_in_time(&mut b, patch(PROJECT, &body))
        );
        let mut results = [one.0, two.0];
        results.sort();
        assert_eq!(results, [200, 403]);
        assert!(!one.2.contains(PASTED) && !two.2.contains(PASTED));
        assert!(!w.proxy.holds_paste("actions:8"), "discard it at spend");
        regrant(&w, approve);
        assert!(
            !w.proxy.holds_paste("actions:8"),
            "discard it on a late grant"
        );
        drain(&mut w);
        assert_eq!(ask_in_time(&mut a, patch(PROJECT, &body)).await.0, 403);
        assert!(held_line(&mut w).is_some());
    })
    .await
    .expect("bounded concurrent send");
}

#[test]
fn the_same_paste_check_covers_workers_and_component_arrays() {
    let mut g = grant(8080);
    let service = &mut g.entries[0];
    for (route, url, field, kind, name, value) in [
        (
            "PUT /client/v4/accounts/{account}/workers/scripts/{script}/secrets",
            "/client/v4/accounts/a/workers/scripts/app/secrets",
            "text",
            "secret_text",
            "name",
            json!({"name":"TOKEN","type":"secret_text","text":"vilago-paste:K"}),
        ),
        (
            "PUT /v2/apps/{app}",
            "/v2/apps/a",
            "spec.services.*.envs.*.value",
            "SECRET",
            "key",
            json!({"spec":{"services":[{"envs":[
               {"type":"GENERAL","key":"PUBLIC","value":"ordinary"},
               {"type":"SECRET","key":"TOKEN","value":"vilago-paste:K"}
            ]}]}}),
        ),
    ] {
        service.stores = vec![Store {
            route: route.into(),
            paths: vec![StorePath {
                path: field.into(),
                when: Some(("type".into(), kind.into())),
                name: Some(name.into()),
            }],
        }];
        let check = |body: &str| {
            let crate::paste::Look::Found(f) = crate::paste::look(body.as_bytes()) else {
                panic!("missing paste")
            };
            crate::store::paste_fields(&service.stores, service, "PUT", url, body.as_bytes(), &f)
        };
        let body = value.to_string();
        assert_eq!(check(&body).unwrap().0, ["TOKEN"]);
        assert!(check(&body.replace(kind, "GENERAL")).is_err());
        if body.contains("ordinary") {
            assert!(check(&body.replace("ordinary", "vilago-paste:K")).is_err());
        }
    }
}
