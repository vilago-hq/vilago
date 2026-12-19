//! **Fetched through the way out, or not at all** (Ponto step 10b4b): a
//! stand-in answers, so the rules the fetch holds to are what's seen.

use super::*;

const URL: &str = "https://github.com/o/demo/releases/download/v1/demo.mcpb";

fn sha(b: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    Sha256::digest(b)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

const BUNDLE_MAX: u64 = crate::mcp_local::mcpb::BUNDLE_MAX;

/// An answer whose body never ends.
struct Endless;

impl Get for Endless {
    fn get(&mut self, _: &str, _: &Host) -> Result<Got> {
        Ok(Got {
            status: 200,
            location: None,
            body: Box::new(std::io::repeat(0)),
        })
    }
}

/// **Fetched as it should be, or not at all**: at most five redirects,
/// each to an https:// address on a public host, on 443, with no user; a
/// relative one followed from where it was; an answer that isn't the
/// bundle; and no more than a bundle may be.
#[test]
fn a_bundle_is_fetched_from_public_https_hosts_only() {
    let dir = vilago_core::test_support::scratch("mcpb-fetch");
    let to = |n: &str| dir.join(n);
    let fetch = |answers: Answers, n: &str| {
        format!(
            "{:#}",
            fetched(&mut StandIn(answers), URL, &sha(b"z"), &to(n), BUNDLE_MAX).unwrap_err()
        )
    };
    let hop = |from: &str, to: &str| (from.to_string(), 301, Some(to.to_string()), vec![]);
    for (bad, says) in [
        (
            "http://example.com/x",
            "isn't an https:// address on a public host",
        ),
        (
            "https://10.0.0.1/x",
            "isn't an https:// address on a public host",
        ),
        (
            "https://nas.local/x",
            "isn't an https:// address on a public host",
        ),
        (
            "https://example.com:8443/x",
            "isn't an https:// address on a public host",
        ),
        (
            "https://u:p@example.com/x",
            "isn't an https:// address on a public host",
        ),
        (
            "https://u@example.com/x",
            "isn't an https:// address on a public host",
        ),
        (
            "http://example.com:443/x",
            "isn't an https:// address on a public host",
        ),
    ] {
        let said = fetch(vec![hop(URL, bad)], "a");
        assert!(said.contains(says), "{bad}: {said}");
    }
    // **`n` redirects**, then the bundle.
    let chain = |n: usize| -> Answers {
        let mut a = vec![hop(URL, "https://h1.example/x")];
        for i in 1..n {
            a.push(hop(
                &format!("https://h{i}.example/x"),
                &format!("https://h{}.example/x", i + 1),
            ));
        }
        a.push((format!("https://h{n}.example/x"), 200, None, b"z".to_vec()));
        a
    };
    let said = fetch(chain(HOPS + 1), "b");
    assert!(said.contains("redirected it more than 5 times"), "{said}");
    let said = fetch(vec![(URL.into(), 302, None, vec![])], "c");
    assert!(
        said.contains("github.com redirected it to nowhere"),
        "{said}"
    );
    let said = fetch(vec![(URL.into(), 404, None, vec![])], "d");
    assert!(
        said.contains("github.com answered 404 for its bundle"),
        "{said}"
    );
    // **A relative redirect**, from where it was.
    let next = "https://github.com/o/demo/releases/download/v2/demo.mcpb";
    fetched(
        &mut StandIn(vec![
            hop(URL, "../v2/demo.mcpb"),
            (next.into(), 200, None, b"z".to_vec()),
        ]),
        URL,
        &sha(b"z"),
        &to("e"),
        BUNDLE_MAX,
    )
    .unwrap();
    assert_eq!(std::fs::read(to("e")).unwrap(), b"z");
    // Five are allowed.
    fetched(
        &mut StandIn(chain(HOPS)),
        URL,
        &sha(b"z"),
        &to("f"),
        BUNDLE_MAX,
    )
    .unwrap();
    let said = format!(
        "{:#}",
        fetched(&mut Endless, URL, &sha(b"z"), &to("g"), 100_000).unwrap_err()
    );
    assert!(said.contains("bigger than the 100000 bytes"), "{said}");
    // Exactly the most is fine, its hash aside.
    let at_most = vec![7u8; 1000];
    fetched(
        &mut StandIn(vec![(URL.into(), 200, None, at_most.clone())]),
        URL,
        &sha(&at_most),
        &to("h"),
        1000,
    )
    .unwrap();
}

/// **A registry's JSON**: a 200's, at most as much as it may be, and JSON.
#[test]
fn a_registrys_answer_is_json_of_at_most_its_size() {
    let url = "https://registry.npmjs.org/demo";
    let answer =
        |status: u16, body: &[u8]| StandIn(vec![(url.into(), status, None, body.to_vec())]);
    assert_eq!(
        json(&mut answer(200, br#"{"a":1}"#), url, 100).unwrap()["a"],
        1
    );
    let said = |status: u16, body: &[u8], max: u64| {
        format!(
            "{:#}",
            json(&mut answer(status, body), url, max).unwrap_err()
        )
    };
    assert!(said(404, b"", 100).contains("registry.npmjs.org answered 404"));
    assert!(said(200, b"not json", 100).contains("isn't JSON"));
    assert!(said(200, &[b' '; 101], 100).contains("bigger than the 100 bytes"));
    // Exactly the most is read.
    let most = format!("{{\"a\":\"{}\"}}", "x".repeat(92));
    assert_eq!(most.len(), 100);
    assert_eq!(
        json(&mut answer(200, most.as_bytes()), url, 100).unwrap()["a"]
            .as_str()
            .map(str::len),
        Some(92)
    );
    assert!(format!(
        "{:#}",
        json(
            &mut answer(200, b"{}"),
            "http://registry.npmjs.org/demo",
            100
        )
        .unwrap_err()
    )
    .contains("isn't an https:// address"));
}
