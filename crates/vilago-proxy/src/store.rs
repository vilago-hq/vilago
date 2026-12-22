//! **A key stored in another service, without the agent holding it**
//! (#1947 PR 2; Yuki, 23 Nov: agents never hold a key). An agent deploying
//! something needs a key in another system's secret store: an OpenAI key as a
//! Fly secret, as a Cloudflare Worker's secret. It sends that service's own
//! "store a secret" call with the key's *placeholder* as the value. Here the
//! proxy sees it for what it is, the person says yes to that exact store, and
//! the request leaves carrying the real key in that one field.
//!
//! **Only where all of this holds** ([`detect`]):
//! - the request is on a route its connection lists as a store, sent as JSON;
//! - what is at a listed value place (and whose sibling says it is a secret)
//!   is exactly the placeholder of another connection of the grant whose key
//!   may be stored elsewhere, and of just one;
//! - that placeholder is nowhere else on the request: not in its path, query
//!   or elsewhere in its body.
//!
//! **Never** on a read, in another field, in a log (a line carries no body)
//! or in the answer, which is masked as any is ([`crate::mask`]).

use serde_json::Value;

use crate::protocol::StoreOffer;
use crate::{rules, Entry, Grant};

/// One key or index on the way down to a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    Key(String),
    Index(usize),
}

/// **A request that stores another connection's key**: whose, what as, and
/// exactly where, so it is put in those places and no others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Detected {
    /// The connection the call is made through.
    pub(crate) service: String,
    pub(crate) offer: StoreOffer,
    places: Vec<Vec<Step>>,
}

/// Whether `e` lists a store at `method` and `path`: a request there is
/// read for its body.
pub(crate) fn on_a_store(e: &Entry, method: &str, path: &str) -> bool {
    e.stores
        .iter()
        .any(|s| rules::route_matches(&s.route, method, path))
}

/// **What `service` is asked to store**, if it is asked to store another
/// connection's key at a place its list names ([`self`]). `in_headers` is
/// that a header of the request carries a storable placeholder: then it is
/// not one.
#[allow(clippy::too_many_arguments)]
pub(crate) fn detect(
    grant: &Grant,
    service: &Entry,
    method: &str,
    path: &str,
    query: Option<&str>,
    content_type: Option<&str>,
    in_headers: bool,
    body: &[u8],
) -> Option<Detected> {
    if in_headers || !rules::json_typed(content_type) {
        return None;
    }
    let value: Value = serde_json::from_slice(body).ok()?;
    let sources: Vec<&Entry> = grant
        .entries
        .iter()
        .filter(|e| e.storable && e.connection != service.connection)
        .collect();
    if sources.is_empty() {
        return None;
    }
    let mut found: Vec<(&Entry, Vec<Step>, Option<String>)> = Vec::new();
    let mut target: Option<String> = None;
    for store in service
        .stores
        .iter()
        .filter(|s| rules::route_matches(&s.route, method, path))
    {
        target = target.or_else(|| target_of(&store.route, path));
        for p in &store.paths {
            let pat: Vec<&str> = p.path.split('.').collect();
            let mut leaves = Vec::new();
            walk(&value, &pat, &mut Vec::new(), &mut leaves);
            for (steps, parent, text) in leaves {
                let secret = p.when.as_ref().is_none_or(|(k, v)| {
                    parent
                        .as_object()
                        .and_then(|m| m.get(k))
                        .and_then(Value::as_str)
                        == Some(v.as_str())
                });
                if !secret {
                    continue;
                }
                if let Some(e) = sources.iter().find(|e| e.placeholder == text) {
                    let name = p
                        .name
                        .as_deref()
                        .and_then(|n| name_of(n, parent, &steps, &store.route, path));
                    found.push((e, steps, name));
                }
            }
        }
    }
    let (first, ..) = found.first()?;
    // **One key per request.**
    if found.iter().any(|(e, ..)| e.connection != first.connection) {
        return None;
    }
    // **A name the card can show**: only `A-Za-z0-9_.-`. Anything else is not
    // a store, and nothing is swapped.
    let mut names: Vec<String> = Vec::new();
    for (_, _, name) in &found {
        if let Some(n) = name {
            if !n
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                || n.len() > 100
            {
                return None;
            }
            if !names.contains(n) {
                names.push(n.clone());
            }
        }
    }
    // **Nowhere else**, counted where it means something: in the decoded JSON
    // (a string or a key, however it was escaped), in the path and query as
    // percent-decoded, and in the headers (`in_headers`). Every appearance is
    // one of the places found.
    let ph = first.placeholder.as_str();
    let in_url = unescaped(path).contains(ph) || query.is_some_and(|q| unescaped(q).contains(ph));
    if in_url || appearances(&value, ph) != found.len() {
        return None;
    }
    Some(Detected {
        service: service.connection.clone(),
        offer: StoreOffer {
            source: first.connection.clone(),
            names,
            target,
        },
        places: found.into_iter().map(|(_, s, _)| s).collect(),
    })
}

/// **How many times `ph` appears in `v`**, in its strings and its keys,
/// decoded, so an escaped form counts as the form it is.
fn appearances(v: &Value, ph: &str) -> usize {
    match v {
        Value::String(s) => s.matches(ph).count(),
        Value::Array(a) => a.iter().map(|x| appearances(x, ph)).sum(),
        Value::Object(m) => m
            .iter()
            .map(|(k, x)| k.matches(ph).count() + appearances(x, ph))
            .sum(),
        _ => 0,
    }
}

/// `s` as a server reads it: percent-decoded, and as lossy text.
pub(crate) fn unescaped(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok();
            if let Some(h) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(h);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// **Where a store goes**, from the route's own parts: each `{part}` but
/// `{name}` and the path's value for it, `account a, script w`.
fn target_of(route: &str, path: &str) -> Option<String> {
    let template = route.split_once(' ').map_or(route, |(_, t)| t);
    let parts: Vec<String> = template
        .split('/')
        .zip(path.split('/'))
        .filter_map(|(t, v)| {
            let name = t.strip_prefix('{')?.strip_suffix('}')?;
            (name != "name" && !v.is_empty()).then(|| format!("{name} {v}"))
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// **The body with the real key in the places found, and nowhere else.**
pub(crate) fn swap(body: &[u8], d: &Detected, secret: &str) -> Option<Vec<u8>> {
    let mut value: Value = serde_json::from_slice(body).ok()?;
    put(&mut value, &d.places, secret)?;
    serde_json::to_vec(&value).ok()
}

/// **`secret` at each of `places`** under `value`; `None` where one isn't
/// there.
pub(crate) fn put(value: &mut Value, places: &[Vec<Step>], secret: &str) -> Option<()> {
    for place in places {
        let mut at = &mut *value;
        for step in place {
            at = match step {
                Step::Key(k) => at.get_mut(k.as_str())?,
                Step::Index(i) => at.get_mut(*i)?,
            };
        }
        *at = Value::String(secret.to_string());
    }
    Some(())
}

/// A covered service is closed except at a described secret field.
/// A failed sibling check is a refusal, never an unlisted destination.
/// Check every occurrence, including on the send with a previous yes.
pub(crate) fn paste_fields(
    stores: &[crate::Store],
    service: &Entry,
    method: &str,
    path: &str,
    body: &[u8],
    f: &crate::paste::Found,
) -> Result<(Vec<String>, Option<String>), &'static str> {
    const UNSAFE: &str = "this service could return the pasted key later. Use only a listed secret field with its explicit secret type. Never ask for a key in chat";
    let mut routes = stores
        .iter()
        .filter(|s| rules::route_matches(&s.route, method, path));
    let store = routes.next().ok_or(UNSAFE)?;
    if routes.next().is_some() || !service.stores.iter().any(|s| s.route == store.route) {
        return Err(UNSAFE);
    }
    let target = target_of(&store.route, path);
    if target.as_ref().is_some_and(|t| t.len() > 200) {
        return Err("the destination is too long to show on the card");
    }
    let value: Value = serde_json::from_slice(body).map_err(|_| UNSAFE)?;
    let mut names = Vec::new();
    for place in &f.places {
        let mut matches = store.paths.iter().filter(|p| {
            let mut steps = place.iter();
            p.path.split('.').all(|part| match steps.next() {
                Some(Step::Key(k)) => part == "*" || k == part,
                Some(Step::Index(_)) => part == "*",
                None => false,
            }) && steps.next().is_none()
        });
        let field = matches.next().ok_or(UNSAFE)?;
        if matches.next().is_some() {
            return Err(UNSAFE);
        }
        let (_, parents) = place.split_last().ok_or(UNSAFE)?;
        let mut parent = &value;
        for step in parents {
            parent = match step {
                Step::Key(k) => parent.get(k),
                Step::Index(i) => parent.get(*i),
            }
            .ok_or(UNSAFE)?;
        }
        if let Some((key, expected)) = &field.when {
            if parent.get(key).and_then(Value::as_str) != Some(expected) {
                return Err(UNSAFE);
            }
        }
        if let Some(how) = &field.name {
            let name = name_of(how, parent, place, &store.route, path)
                .filter(|n| crate::paste::name_ok(n))
                .ok_or(UNSAFE)?;
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    Ok((names, target))
}

/// The strings at `pat` under `v`, with their steps and what holds them.
fn walk<'a>(
    v: &'a Value,
    pat: &[&str],
    at: &mut Vec<Step>,
    out: &mut Vec<(Vec<Step>, &'a Value, &'a str)>,
) {
    let Some((seg, rest)) = pat.split_first() else {
        return;
    };
    match v {
        Value::Object(m) => {
            for (k, child) in m.iter().filter(|(k, _)| *seg == "*" || k.as_str() == *seg) {
                at.push(Step::Key(k.clone()));
                match (rest.is_empty(), child) {
                    (true, Value::String(s)) => out.push((at.clone(), v, s.as_str())),
                    (false, _) => walk(child, rest, at, out),
                    _ => {}
                }
                at.pop();
            }
        }
        Value::Array(a) if *seg == "*" => {
            for (i, child) in a.iter().enumerate() {
                at.push(Step::Index(i));
                if !rest.is_empty() {
                    walk(child, rest, at, out);
                }
                at.pop();
            }
        }
        _ => {}
    }
}

/// **What names the secret**, as a [`crate::StorePath::name`] says.
fn name_of(how: &str, parent: &Value, steps: &[Step], route: &str, path: &str) -> Option<String> {
    let name = if how == "^" {
        match steps.iter().rev().nth(1)? {
            Step::Key(k) => k.clone(),
            Step::Index(_) => return None,
        }
    } else if let Some(param) = how.strip_prefix('{').and_then(|h| h.strip_suffix('}')) {
        let template = route.split_once(' ').map_or(route, |(_, t)| t);
        let at = template
            .split('/')
            .position(|s| s.strip_prefix('{').and_then(|s| s.strip_suffix('}')) == Some(param))?;
        path.split('/').nth(at)?.to_string()
    } else {
        parent.as_object()?.get(how)?.as_str()?.to_string()
    };
    (!name.is_empty()).then_some(name)
}
