//! **Writes a connection refuses, and where they go instead** (#2078 PR 2,
//! [`Entry::refuses`]): the install's issue repo, through its person's
//! GitHub. Its issues and comments, made or edited by REST, and GraphQL's
//! `createIssue` with its node id, are refused with the words the harness
//! gave; another repo's, a read of it, and another mutation go as before.

use super::*;
use serde_json::json;

const WHY: &str = "acme/tracker is vilago's own issue tracker. Bugs in vilago are filed with \
                   report_bug, which shows your person the text first.";
const NODE: &str = "R_kgDOtracker";

fn refusing(g: &mut Grant) {
    let e = &mut g.entries[0];
    e.graphql = Some("/graphql".into());
    e.refuses = Some(Refuses {
        routes: [
            "POST /repos/acme/tracker/issues",
            "POST /repos/acme/tracker/issues/*/comments",
            "PATCH /repos/acme/tracker/issues/*",
            "PATCH /repos/acme/tracker/issues/comments/*",
        ]
        .map(String::from)
        .to_vec(),
        graphql: vec!["GRAPHQL createIssue".into()],
        ids: vec![NODE.into()],
        why: WHY.into(),
    });
}

fn with(method: &str, host: &str, path: &str, headers: &[(&str, &str)]) -> Request<Full<Bytes>> {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("host", host);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    b.body(Full::new(Bytes::from_static(b"{}"))).unwrap()
}

/// **REST**: each of the four routes is refused, in any case, with a last
/// `/`, an escaped letter, or a method-override that makes it one, with or
/// without the key on it; another repo's issue, a read of this one's, and
/// a pull request on it go.
#[tokio::test]
async fn the_issue_repos_issues_and_comments_are_refused_with_where_they_go() {
    let mut w = world().await;
    regrant(&w, refusing);
    let mut s = through(&w, "api.test", &w.install_ca).await;
    let refused = [
        ("POST", "/repos/acme/tracker/issues", vec![SECRET_ON]),
        (
            "POST",
            "/repos/acme/tracker/issues/7/comments",
            vec![SECRET_ON],
        ),
        ("PATCH", "/repos/acme/tracker/issues/7", vec![SECRET_ON]),
        (
            "PATCH",
            "/repos/acme/tracker/issues/comments/99",
            vec![SECRET_ON],
        ),
        ("POST", "/repos/ACME/Tracker/issues/", vec![SECRET_ON]),
        ("POST", "/repos/acme/tracker/issue%73", vec![SECRET_ON]),
        (
            "POST",
            "/repos/acme/tracker/issues/7",
            vec![SECRET_ON, ("x-http-method-override", "PATCH")],
        ),
        // With no key on it, it's ruled as its host's.
        ("POST", "/repos/acme/tracker/issues", vec![]),
    ];
    for (method, path, headers) in refused {
        drain(&mut w);
        let (status, j, text) = ask_in_time(&mut s, with(method, "api.test", path, &headers)).await;
        assert_eq!(status, 403, "{method} {path}: {text}");
        assert!(j.is_null(), "{method} {path} reached the server: {text}");
        assert!(
            text.contains("report_bug, which shows your person the text first")
                && text.contains(&format!("{method} api.test{path} isn't made")),
            "{text}"
        );
        let logs = drain(&mut w);
        assert!(
            logs.iter().any(|l| l.what == What::Refused
                && l.connections == ["echo"]
                && l.reason
                    .as_deref()
                    .is_some_and(|r| r.contains("report_bug"))),
            "{logs:?}"
        );
    }
    let passed = [
        ("POST", "/repos/acme/other/issues"),
        ("POST", "/repos/acme/tracker-two/issues"),
        ("PATCH", "/repos/other/tracker/issues/7"),
        ("GET", "/repos/acme/tracker/issues"),
        ("POST", "/repos/acme/tracker/pulls"),
        ("PUT", "/repos/acme/tracker/issues/7/lock"),
    ];
    for (method, path) in passed {
        let (status, j, text) =
            ask_in_time(&mut s, with(method, "api.test", path, &[SECRET_ON])).await;
        assert_eq!(status, 200, "{method} {path}: {text}");
        assert_eq!(j["method"], method, "{text}");
    }
}

/// **GraphQL's `createIssue` with the repo's node id** is refused, the id
/// in its variables, in its document, or escaped in its JSON; with another
/// repo's id, or another mutation naming this one's, it goes.
#[tokio::test]
async fn graphqls_create_issue_with_the_repos_node_id_is_refused() {
    let mut w = world().await;
    regrant(&w, refusing);
    let mut s = through(&w, "api.test", &w.install_ca).await;
    const JSON_AS: [(&str, &str); 2] = [SECRET_ON, ("content-type", "application/json")];
    let create = "mutation($id: ID!) { createIssue(input: {repositoryId: $id, title: \"t\"}) \
                  { issue { url } } }";
    let refused = [
        json!({"query": create, "variables": {"id": NODE}}).to_string(),
        json!({"query": format!(
            "mutation {{ createIssue(input: {{repositoryId: \"{NODE}\", title: \"t\"}}) \
             {{ issue {{ url }} }} }}"
        )})
        .to_string(),
        json!({"query": create, "variables": {"id": "R_ID"}})
            .to_string()
            .replace("R_ID", "R\\u005fkgDOtracker"),
        // Its fields can't be read, and it names the id.
        json!({"query": "mutation { ...F }", "variables": {"id": NODE}}).to_string(),
    ];
    for body in refused {
        drain(&mut w);
        let (status, j, text) =
            ask_in_time(&mut s, post("api.test", "/graphql", &JSON_AS, &body)).await;
        assert_eq!(status, 403, "{body}: {text}");
        assert!(j.is_null(), "it reached the server: {text}");
        assert!(text.contains("report_bug"), "{text}");
    }
    let passed = [
        json!({"query": create, "variables": {"id": "R_kgDOelsewhere"}}).to_string(),
        json!({"query": "mutation($id: ID!) { createLabel(input: {repositoryId: $id, \
                         name: \"x\"}) { label { id } } }", "variables": {"id": NODE}})
        .to_string(),
        json!({"query": "query($id: ID!) { node(id: $id) { id } }", "variables": {"id": NODE}})
            .to_string(),
    ];
    for body in passed {
        let (status, _, text) =
            ask_in_time(&mut s, post("api.test", "/graphql", &JSON_AS, &body)).await;
        assert_eq!(status, 200, "{body}: {text}");
    }
}

/// **A grant's refusals are checked**: routes and GraphQL fields as written
/// elsewhere, a field only with ids and a GraphQL path, and words on one
/// line.
#[test]
fn a_grants_refusals_are_checked() {
    let ok = || {
        let mut g = grant(8123);
        refusing(&mut g);
        g
    };
    check_grant(&ok()).unwrap();
    type Break = fn(&mut Refuses, &mut Option<String>);
    let broken: [(&str, Break); 6] = [
        ("nothing", |r, _| {
            r.routes.clear();
            r.graphql.clear();
            r.ids.clear();
        }),
        ("a route", |r, _| r.routes.push("POST repos".into())),
        ("no path", |_, g| *g = None),
        ("no ids", |r, _| r.ids.clear()),
        ("an empty id", |r, _| r.ids.push(String::new())),
        ("two lines", |r, _| r.why.push_str("\nand more")),
    ];
    for (what, f) in broken {
        let mut g = ok();
        let e = &mut g.entries[0];
        f(e.refuses.as_mut().unwrap(), &mut e.graphql);
        assert!(check_grant(&g).is_err(), "{what}");
    }
}
