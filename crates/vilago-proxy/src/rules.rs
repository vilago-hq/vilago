//! **What counts as a change, and what a connection's rule does with one**
//! (Ponto step 4; design, "Rules and approvals").
//!
//! The layers, the first that knows wins:
//! 1. **What moves money**, whatever the rule (#1950; #2039): the entry's
//!    `money` list, by route, AWS operation or GraphQL field -- for a money
//!    service, every change. Since #2039 it is the only change that asks:
//!    the person, 25 Nov: "Stop asking for all of them".
//! 2. **The entry's per-path lists**: `POST /search` is a read, `GET /logout`
//!    a change.
//! 3. **GraphQL, on the entry's GraphQL path**: a `mutation` is a change.
//! 4. **The method**: `GET`, `HEAD` and `OPTIONS` read; anything else changes.
//!
//! **Then an AWS operation's name** (step 18c, part 2;
//! [`with_operation`]): where AWS reads one, the entry's `OP service:Name`
//! lists rule it instead -- never below what its route always asks -- and
//! anywhere else a name only tightens.
//!
//! Then the rule: read only refuses every change; free lets changes
//! through, but not what moves money, which is held for a yes once.
//! **A request it can't read** -- a path that could hide a route, an
//! address by an OData key, a GraphQL document it can't take apart, an AWS
//! request whose operation it can't name -- is held only where the entry
//! lists money, so money can't hide that way; anywhere else it passes
//! (#2039, D4).
//!
//! **Where a connection's secret went on the request, its rule decides.**
//! **With none on it, the strictest rule on its host does** (Yuki's answer
//! on t3844). A change to a host one of the grant's connections serves,
//! with a credential that isn't a connection's key or with none, is ruled
//! as that connection's: a token a read handed back is still that
//! connection. A request that carries a connection's key keeps that
//! connection's rule alone, so the install's own token stays free where a
//! catalog entry on the same host asks. A host no connection serves is
//! never ruled.
//!
//! **What this can't see:** a token minted on a connection's host and spent
//! on a host no connection serves, such as a presigned upload address
//! elsewhere, goes as a tunnel. Where a catalog entry lists the read that
//! mints it as a change, the mint itself asks. A connection added by hand
//! has no such list.

use crate::protocol::{Entry, Rule};

/// What a request is, to one connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Read,
    Change,
    /// **What moves money** (#2039): on the entry's `money` list, or a
    /// request it can't read on an entry that lists any.
    Money,
}

/// What its rule does with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Pass,
    /// A change through a read-only connection: refused, and nobody asked.
    ReadOnly,
    /// Held for the person's yes, and not sent.
    Hold(Kind),
}

pub(crate) fn verdict(rule: Rule, kind: Kind) -> Verdict {
    match (rule, kind) {
        (_, Kind::Read) => Verdict::Pass,
        (Rule::ReadOnly, _) => Verdict::ReadOnly,
        (Rule::Free, Kind::Change) => Verdict::Pass,
        (Rule::Free, k) => Verdict::Hold(k),
    }
}

/// **What `k` is to `e`, a money service's every change money** (#2039,
/// D7): after its reads are read, so a money service's search still reads.
pub(crate) fn as_money(e: &Entry, k: Kind) -> Kind {
    if e.all_money && k == Kind::Change {
        Kind::Money
    } else {
        k
    }
}

/// **What a request it can't read is to `e`** (#2039, D4): money where `e`
/// lists any, since it could be one; a change anywhere else, which passes.
fn unread(e: &Entry) -> Kind {
    if e.money.is_empty() && !e.all_money {
        Kind::Change
    } else {
        Kind::Money
    }
}

/// **Which of the entries on a request's host rule it, and what each does
/// with it** (Yuki's answer on t3844):
/// - each whose secret went on it (`used`), by its own rule;
/// - with none on it, the strictest alone.
///
/// Strictest means money, then read only, then free. Among equals, it's one somebody here can say yes on.
/// `kind_of` is what the request is to an entry.
pub(crate) fn ruling<'e>(
    entries: &[&'e Entry],
    used: &[String],
    kind_of: impl Fn(&Entry) -> Kind,
) -> Vec<(Verdict, &'e Entry)> {
    let all = entries.iter().map(|e| (verdict(e.rule, kind_of(e)), *e));
    if !used.is_empty() {
        return all.filter(|(_, e)| used.contains(&e.connection)).collect();
    }
    all.min_by_key(|(v, e)| (strictness(*v), e.nobody_to_ask))
        .into_iter()
        .collect()
}

/// How strict a verdict is: the least, the strictest.
fn strictness(v: Verdict) -> u8 {
    match v {
        Verdict::Hold(Kind::Money) => 0,
        Verdict::Hold(_) => 1,
        Verdict::ReadOnly => 2,
        Verdict::Pass => 3,
    }
}

/// **A route**: `METHOD /path`, where `{name}` and `*` stand for one
/// segment and a last `**` for the rest, `*` as the method for any. **A
/// last `?name`** is a query parameter it needs, whatever its value (step
/// 18c): S3 names a bucket's policy `PUT /{bucket}?policy`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Route {
    method: Option<String>,
    segs: Vec<Seg>,
    query: Option<String>,
}

/// **A query parameter's name a route may need**: letters, digits, `-`,
/// `_` and `.`, at most 64.
fn query_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// **The names of a query's parameters**, decoded, for a route's `?name`.
pub(crate) fn query_names(query: Option<&str>) -> Vec<String> {
    query
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let k = p.split_once('=').map_or(p, |(k, _)| k);
            String::from_utf8_lossy(&crate::swap::decode(k)).into_owned()
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Seg {
    Lit(String),
    Any,
    Rest,
}

pub(crate) fn route(s: &str) -> Result<Route, String> {
    let bad = || format!("{s:?} isn't a route, such as POST /repos/{{owner}}/{{repo}}/keys");
    let (method, path) = s.trim().split_once(' ').ok_or_else(bad)?;
    let method = match method {
        "*" => None,
        m if !m.is_empty() && m.bytes().all(|b| b.is_ascii_uppercase()) => Some(m.to_string()),
        _ => return Err(bad()),
    };
    let (path, query) = match path.trim().split_once('?') {
        Some((p, q)) if query_name(q) => (p, Some(q.to_string())),
        Some(_) => return Err(bad()),
        None => (path.trim(), None),
    };
    if !path.starts_with('/') || path.contains(['?', '#', ' ']) {
        return Err(bad());
    }
    let parts: Vec<&str> = path[1..].split('/').filter(|p| !p.is_empty()).collect();
    let mut segs = Vec::with_capacity(parts.len());
    for (i, p) in parts.iter().enumerate() {
        segs.push(match *p {
            "**" if i + 1 == parts.len() => Seg::Rest,
            "**" => return Err(bad()),
            "*" => Seg::Any,
            p if p.starts_with('{') && p.ends_with('}') && p.len() > 2 => Seg::Any,
            p if p
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b)) =>
            {
                Seg::Lit(p.to_ascii_lowercase())
            }
            _ => return Err(bad()),
        });
    }
    Ok(Route {
        method,
        segs,
        query,
    })
}

impl Route {
    /// `ext`: a literal also matches `literal.<ext>`, an OData action's
    /// `<namespace>.literal` ([`qualified`]), and a segment with a byte it
    /// keeps escaped ([`segments`]), which might be any (#2148), for the
    /// layers that only ever tighten (always-ask and changes), never for a
    /// read.
    /// `query` is the request's parameters' names ([`query_names`]): one
    /// it needs is matched in any case, as a tightening errs.
    fn matches(&self, method: &str, path: &[String], query: &[String], ext: bool) -> bool {
        if self.method.as_deref().is_some_and(|m| m != method) {
            return false;
        }
        if let Some(q) = &self.query {
            if !query.iter().any(|n| n.eq_ignore_ascii_case(q)) {
                return false;
            }
        }
        let mut i = 0;
        for s in &self.segs {
            match s {
                Seg::Rest => return true,
                Seg::Any if i < path.len() => i += 1,
                Seg::Lit(l)
                    if path.get(i).is_some_and(|p| {
                        p.eq_ignore_ascii_case(l)
                            || (ext && (with_ext(l, p) || qualified(l, p) || p.contains('%')))
                    }) =>
                {
                    i += 1
                }
                _ => return false,
            }
        }
        i == path.len()
    }
}

/// **One of `e`'s routes read by its body's keys is this request's**
/// (Ponto 10d), on every view of its path: its body is read for the rules.
pub(crate) fn keyed_route(e: &Entry, method: &str, path: &str) -> bool {
    e.reads_with_keys
        .iter()
        .any(|r| route_matches(&r.route, method, path))
}

/// **Whether a path is an entry's GraphQL path**, and how (#1527 S12).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OnGraphql {
    No,
    /// As a route's read matches it: in any case, on every view of an
    /// escaped `/`. A query there is a read.
    Exactly,
    /// Only as a tightening layer matches it: on some view, or with an
    /// extension or a namespace (`graphql.json`, as Rails and Spring route
    /// it). A mutation there is ruled as one, and a query is what its
    /// method says.
    Loosely,
}

/// **`path` against GraphQL path `graphql`, as a route is matched** (#1527
/// S12): not by its segments alone, which `/GRAPHQL` or `/graphql.json`
/// would pass by as a plain change.
pub(crate) fn graphql_path(graphql: Option<&str>, path: &str) -> OnGraphql {
    let (Some(g), Some(segs)) = (graphql.and_then(segments), segments(path)) else {
        return OnGraphql::No;
    };
    let route = Route {
        method: None,
        segs: g.iter().map(|s| Seg::Lit(s.to_ascii_lowercase())).collect(),
        query: None,
    };
    let ways = views(segs);
    if ways.iter().all(|v| route.matches("POST", v, &[], false)) {
        OnGraphql::Exactly
    } else if ways.iter().any(|v| {
        route.matches("POST", v, &[], true) || route.matches("POST", &without_casts(v), &[], true)
    }) {
        OnGraphql::Loosely
    } else {
        OnGraphql::No
    }
}

/// **Sent as JSON, and as nothing else** (j2's condition 1 on #1507):
/// `application/json`, with a `charset=utf-8` at most. A form, no type, or
/// any other parameter may be read otherwise by its server's body parser.
pub(crate) fn json_typed(content_type: Option<&str>) -> bool {
    let Some(c) = content_type else {
        return false;
    };
    let mut parts = c.split(';').map(str::trim);
    parts
        .next()
        .is_some_and(|t| t.eq_ignore_ascii_case("application/json"))
        && parts.all(|p| {
            p.split_once('=').is_some_and(|(n, v)| {
                n.trim().eq_ignore_ascii_case("charset")
                    && v.trim().trim_matches('"').eq_ignore_ascii_case("utf-8")
            })
        })
}

/// **One JSON object, every top-level key of it in `keys`** (Ponto 10d),
/// as a server's JSON parser reads it: its escapes decoded, a key given
/// twice one name. Anything that isn't one object isn't.
pub(crate) fn only_keys(body: &[u8], keys: &[String]) -> bool {
    match serde_json::from_slice::<serde_json::Value>(body) {
        Ok(serde_json::Value::Object(m)) => m.keys().all(|k| keys.iter().any(|n| n == k)),
        _ => false,
    }
}

/// [`crate::route_matches`]: `route`, read, matching `method` and `path`;
/// never a path that could hide a route ([`segments`]). **On every view of
/// an escaped `/`** (j2's N1 on #1421), as a read route must: an "always"
/// is a loosening, so it holds only where the path is that route however
/// a server reads it.
pub(crate) fn route_matches(route_: &str, method: &str, path: &str) -> bool {
    match (route(route_), segments(path)) {
        (Ok(r), Some(segs)) => views(segs).iter().all(|v| r.matches(method, v, &[], false)),
        _ => false,
    }
}

/// **The ways a path's segments are read** (GitLab's `group%2Fproject`):
/// as they are, an escaped `/` inside its segment, as a server that keeps
/// it routes them; and, where there is one, split at each, as a server
/// that decodes it might.
fn views(segs: Vec<String>) -> Vec<Vec<String>> {
    if segs.iter().any(|s| s.contains('/')) {
        let split = split_escaped(&segs);
        vec![segs, split]
    } else {
        vec![segs]
    }
}

/// A literal segment with a `.<ext>` after it (deploy's N2 on #1364): Rails
/// and Spring route `keys.json` to `keys`.
fn with_ext(lit: &str, seg: &str) -> bool {
    seg.len() > lit.len()
        && seg.as_bytes()[lit.len()] == b'.'
        && seg.is_char_boundary(lit.len())
        && seg[..lit.len()].eq_ignore_ascii_case(lit)
}

/// **An OData action named with its namespace** (deploy's note on #1414):
/// Graph takes `POST /me/microsoft.graph.sendMail` for `POST /me/sendMail`,
/// so a literal also matches `<namespace>.<literal>`, the namespace one or
/// more dotted names.
fn qualified(lit: &str, seg: &str) -> bool {
    let Some(ns) = seg
        .len()
        .checked_sub(lit.len() + 1)
        .filter(|&n| n > 0 && seg.is_char_boundary(n))
        .map(|n| &seg[..n])
    else {
        return false;
    };
    seg.as_bytes()[ns.len()] == b'.'
        && seg[ns.len() + 1..].eq_ignore_ascii_case(lit)
        && ns
            .split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

/// **A path's segments with each escaped `/` taken as a separator**, as a
/// server that decodes it before routing would.
fn split_escaped(segs: &[String]) -> Vec<String> {
    segs.iter()
        .flat_map(|s| s.split('/'))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// **A path's segments with its OData type casts left out**, but its last.
fn without_casts(segs: &[String]) -> Vec<String> {
    match segs.split_last() {
        Some((last, rest)) => rest
            .iter()
            .filter(|s| !cast(s))
            .chain(std::iter::once(last))
            .cloned()
            .collect(),
        None => Vec::new(),
    }
}

/// **An OData type cast**, a segment such as `microsoft.graph.user` that
/// Graph lets a path put before the rest of it: two or more dotted names.
fn cast(seg: &str) -> bool {
    let parts: Vec<&str> = seg.split('.').collect();
    parts.len() >= 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

/// **A GraphQL mutation field that always asks**, written `GRAPHQL
/// updateRepository` in an entry's `money` (deploy's G1 on #1364): its
/// name, if `s` is one. `Some(Err)` for one written wrong.
pub(crate) fn graphql_ask(s: &str) -> Option<Result<&str, String>> {
    let rest = s.trim().strip_prefix("GRAPHQL")?;
    if !(rest.is_empty() || rest.starts_with(char::is_whitespace)) {
        return None;
    }
    let name = rest.trim();
    let ok = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    Some(if ok {
        Ok(name)
    } else {
        Err(format!(
            "{s:?} isn't a GraphQL field, such as GRAPHQL updateRepository"
        ))
    })
}

/// **An AWS operation an entry's list names** (step 18c, part 2), written
/// `OP iam:CreateAccessKey`: the service its requests are signed for, or
/// `*` for any, and the operation's name, which may start or end with `*`
/// (`OP *:Describe*`, `OP *:*Policy*`, `OP iam:*`). Matched in any case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpPattern {
    service: Option<String>,
    /// Lower case, its `*`s off.
    name: String,
    /// A `*` before it: any name ending so.
    before: bool,
    /// A `*` after it: any name starting so.
    after: bool,
}

impl OpPattern {
    /// **A whole name**, with no `*`: one operation, which beats any read
    /// ([`by_operation`]).
    pub(crate) fn whole(&self) -> bool {
        !self.before && !self.after
    }

    fn matches(&self, service: &str, op: &str) -> bool {
        if self
            .service
            .as_deref()
            .is_some_and(|s| !s.eq_ignore_ascii_case(service))
        {
            return false;
        }
        let op = op.to_ascii_lowercase();
        match (self.before, self.after) {
            (false, false) => op == self.name,
            (false, true) => op.starts_with(&self.name),
            (true, false) => op.ends_with(&self.name),
            (true, true) => op.contains(&self.name),
        }
    }
}

/// **An AWS operation in an entry's list**, if `s` is one: `None` if it
/// isn't, `Some(Err)` for one written wrong.
pub(crate) fn op_pattern(s: &str) -> Option<Result<OpPattern, String>> {
    let rest = s.trim().strip_prefix("OP")?;
    if !(rest.is_empty() || rest.starts_with(char::is_whitespace)) {
        return None;
    }
    let bad = || {
        format!("{s:?} isn't an AWS operation, such as OP iam:CreateAccessKey or OP *:Describe*")
    };
    let Some((svc, name)) = rest.trim().split_once(':') else {
        return Some(Err(bad()));
    };
    let service = match svc {
        "*" => None,
        s if (1..=64).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') =>
        {
            Some(s.to_string())
        }
        _ => return Some(Err(bad())),
    };
    let before = name.starts_with('*');
    let after = name.len() > usize::from(before) && name.ends_with('*');
    let core = &name[usize::from(before)..name.len() - usize::from(after)];
    if core.len() > 128
        || !core.bytes().all(|b| b.is_ascii_alphanumeric())
        || (core.is_empty() && !before)
    {
        return Some(Err(bad()));
    }
    Some(Ok(OpPattern {
        service,
        name: core.to_ascii_lowercase(),
        before,
        after,
    }))
}

/// **What operation `op` of `service` is to `e`**, by its `OP` lists:
/// 1. **one it names whole** -- always asks, then a change -- whatever its
///    reads say: `OP sts:GetSessionToken` mints a key, though `Get*` reads;
/// 2. then **its reads**;
/// 3. then **a family that always asks** -- `OP iam:*`, `OP *:*Policy*` --
///    where no read names it: IAM's `ListUsers` reads, its `CreateUser`
///    asks;
/// 4. and anything else is a change.
pub(crate) fn by_operation(e: &Entry, service: &str, op: &str) -> Kind {
    let on = |list: &[String], whole: Option<bool>| {
        list.iter()
            .filter_map(|r| op_pattern(r)?.ok())
            .any(|p| whole.is_none_or(|w| p.whole() == w) && p.matches(service, op))
    };
    if on(&e.money, Some(true)) {
        Kind::Money
    } else if on(&e.changes, Some(true)) {
        Kind::Change
    } else if on(&e.reads, None) {
        Kind::Read
    } else if on(&e.money, Some(false)) {
        Kind::Money
    } else {
        Kind::Change
    }
}

/// How strict a kind is: what always asks the most.
fn strictness_of(k: Kind) -> u8 {
    match k {
        Kind::Read => 0,
        Kind::Change => 1,
        Kind::Money => 2,
    }
}

/// **What a request is to a SigV4 entry, by the AWS operation it names**
/// (step 18c, part 2), given `k`, what it is by its route and method:
/// - **where AWS reads the name** ([`crate::aws::Named::by_name`]), the
///   entry's `OP` lists rule it ([`by_operation`]), never below what always
///   asks by its route. Two names always ask, and so does none (j2's N1
///   on #1468): AWS refuses a request there that names none, so one the
///   way out finds no name in names one it can't see;
/// - **anywhere else** a name only tightens `k`: S3 and Lambda ignore
///   one, but a query API this doesn't list may not, and `GET
///   /?Action=TerminateInstances` is no read.
pub(crate) fn with_operation(e: &Entry, k: Kind, n: Option<&crate::aws::Named>) -> Kind {
    let Some(n) = n.filter(|_| e.sigv4.is_some()) else {
        return k;
    };
    let service = n.service.as_deref().unwrap_or("");
    let by_op = match &n.op {
        crate::aws::Op::Unnamed => None,
        crate::aws::Op::One(o) => Some(by_operation(e, service, o)),
        crate::aws::Op::Several(_) => Some(unread(e)),
    };
    match (n.by_name, by_op) {
        (true, _) if k == Kind::Money => Kind::Money,
        (true, b) => b.unwrap_or_else(|| unread(e)),
        (false, Some(b)) if strictness_of(b) > strictness_of(k) => b,
        (false, _) => k,
    }
}

/// **Whether an AWS operation reads what other people wrote** (step 18c,
/// part 2): one of `e`'s `OP` others' writing, where AWS reads its name,
/// or two names there, which might be one.
pub(crate) fn reads_others_by_operation(e: &Entry, n: &crate::aws::Named) -> bool {
    if !n.by_name || e.sigv4.is_none() {
        return false;
    }
    let service = n.service.as_deref().unwrap_or("");
    let listed = |o: &str| {
        e.others_writing
            .iter()
            .filter_map(|r| op_pattern(r)?.ok())
            .any(|p| p.matches(service, o))
    };
    match &n.op {
        crate::aws::Op::Unnamed => false,
        crate::aws::Op::One(o) => listed(o),
        crate::aws::Op::Several(_) => e.others_writing.iter().any(|r| op_pattern(r).is_some()),
    }
}

/// **A path's segments as a route sees them**: empty segments dropped (so a
/// trailing or doubled slash changes nothing), and each percent-escape
/// undone where it can't steer a route (#2148; j2 on #2147), so a read of
/// `My%20Documents` is a read.
/// - **An escaped `/` stays in its segment** (GitLab names a project
///   `group%2Fproject`); [`kind`] reads such a path both ways.
/// - **A byte of 0x80 and up stays as it came**, escaped (`caf%C3%A9`): a
///   UTF-8 name's. A server may read it as an ASCII letter (IIS's best
///   fit), so the layers that only tighten take it for any literal
///   ([`Route::matches`]); a read route's literal never matches it. **Only
///   whole UTF-8 characters, and none a server could fold into a
///   separator** (j2's MUST 1 on #2149; [`folds_to_a_separator`]): a run of
///   them that isn't UTF-8 (an overlong `%C0%AE`, a stray continuation, a
///   surrogate) is refused, and so is a fullwidth `．` or `／`, which would
///   take a segment away or add one. A character sent as it is, unescaped,
///   is ruled the same and kept escaped.
/// - **Refused (`None`)**, as a path that could hide a route from this
///   matching and still reach it upstream: an escaped `.` (a `..` spelled
///   so), `\`, `%` (escaped twice), `;` (a path parameter, which some
///   servers route past: deploy's N2 on #1364), `?` or `#` (which end a
///   path, read again), or a control byte; a bare `\` or `;`; an escape
///   that isn't two hex digits; a name with a space at either end, which
///   a server may trim; and a `.` or `..` segment.
pub(crate) fn segments(path: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for raw in path.split('/').filter(|p| !p.is_empty()) {
        let b = raw.as_bytes();
        let mut seg = String::with_capacity(raw.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' {
                let c = escaped_at(b, i)?;
                match c {
                    b'.' | b'\\' | b'%' | b';' | b'?' | b'#' => return None,
                    c if c.is_ascii_control() => return None,
                    // **A run of kept bytes**: whole UTF-8 characters, none
                    // that folds into a separator, kept as they came.
                    c if !c.is_ascii() => {
                        let start = i;
                        let mut run = Vec::new();
                        while let Some(x) = escaped_at(b, i).filter(|x| !x.is_ascii()) {
                            run.push(x);
                            i += 3;
                        }
                        let text = std::str::from_utf8(&run).ok()?;
                        if text.chars().any(folds_to_a_separator) {
                            return None;
                        }
                        seg.push_str(&raw[start..i]);
                        continue;
                    }
                    c => seg.push(c as char),
                }
                i += 3;
            } else if !b[i].is_ascii() {
                // **A character sent as it is**: ruled as one escaped, and
                // kept escaped, so it's the same segment either way.
                let ch = raw[i..].chars().next()?;
                if folds_to_a_separator(ch) {
                    return None;
                }
                for x in ch.to_string().bytes() {
                    seg.push_str(&format!("%{x:02X}"));
                }
                i += ch.len_utf8();
            } else {
                if b[i] == b'\\' || b[i] == b';' {
                    return None;
                }
                seg.push(b[i] as char);
                i += 1;
            }
        }
        // A `.` or `..`, whole or between escaped slashes (`..%2Fkeys`), which
        // a server that decodes them would walk; a space at either end.
        if seg
            .split('/')
            .any(|p| p == "." || p == ".." || p.starts_with(' ') || p.ends_with(' '))
        {
            return None;
        }
        out.push(seg);
    }
    Some(out)
}

/// **The byte a `%` at `i` stands for**, where two hex digits follow it.
fn escaped_at(b: &[u8], i: usize) -> Option<u8> {
    if b.get(i) != Some(&b'%') {
        return None;
    }
    let hex = b
        .get(i + 1..i + 3)
        .filter(|h| h.iter().all(u8::is_ascii_hexdigit))?;
    u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()
}

/// **What [`segments`] refuses escaped**, and so refuses a character a
/// server could fold into.
const SEPARATORS: &[char] = &['.', '/', '\\', ';', '?', '#', '%'];

/// **Whether a server that folds characters could read `c` as a
/// separator** (j2's MUST 1 on #2149): its NFKC form holds one of
/// [`SEPARATORS`] -- a fullwidth `．` or `／`, `‥`, `…`, `⁇`, the Greek
/// question mark -- or it's `¥` or `₩`, which are `\` in the Japanese and
/// Korean code pages, or a division or fraction slash, which a best-fit
/// mapping reads as `/`. Fullwidth digits, letters and brackets aren't.
fn folds_to_a_separator(c: char) -> bool {
    use unicode_normalization::UnicodeNormalization as _;
    matches!(c, '\u{A5}' | '\u{20A9}' | '\u{2215}' | '\u{2044}')
        || std::iter::once(c).nfkc().any(|f| SEPARATORS.contains(&f))
}

/// **A segment as a server that folds characters may read it** (#2149):
/// its kept escapes undone, in NFKC. Only for what it might be taken for,
/// never to route by.
fn folded(seg: &str) -> String {
    use unicode_normalization::UnicodeNormalization as _;
    let b = seg.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match escaped_at(b, i) {
            Some(x) => {
                out.push(x);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).nfkc().collect()
}

fn safe_method(m: &str) -> bool {
    matches!(m, "GET" | "HEAD" | "OPTIONS")
}

/// **What a request is where no connection says** (Ponto step 10a): a
/// server's call to a host none of its connections serves. A read by its
/// method alone, and never with a method-override header or a path that
/// could be hiding one.
pub(crate) fn bare_kind(method: &str, path: &str, overridden: Option<&str>) -> Kind {
    if overridden.is_none() && safe_method(method) && segments(path).is_some() {
        Kind::Read
    } else {
        Kind::Change
    }
}

/// **What this request is to `e`.** `query` is the request's own query
/// string, before any swap; `body` is the request's body when it was read
/// (a POST to the entry's GraphQL path, up to a bound), `None` otherwise.
/// `overridden` is the request's method-override headers' values, joined
/// with commas, when it has any (deploy's N1 on #1364): some frameworks take
/// one for the method, so each is matched as well as the method sent, and
/// the request is never a read.
pub(crate) fn kind(
    e: &Entry,
    method: &str,
    path: &str,
    query: Option<&str>,
    content_type: Option<&str>,
    body: Option<&[u8]>,
    overridden: Option<&str>,
) -> Kind {
    if let Some(o) = overridden {
        // The method sent and each overriding one: whichever a server takes.
        let methods = std::iter::once(method.to_string()).chain(o.split(',').map(|m| {
            let m = m.trim().to_ascii_uppercase();
            if !m.is_empty() && m.bytes().all(|b| b.is_ascii_uppercase()) {
                m
            } else {
                "POST".to_string()
            }
        }));
        for m in methods.collect::<Vec<_>>() {
            if kind(e, &m, path, query, content_type, body, None) == Kind::Money {
                return Kind::Money;
            }
        }
        return Kind::Change;
    }
    let Some(segs) = segments(path) else {
        // A path that could be hiding a route: money, where there is any.
        return if safe_method(method) {
            Kind::Change
        } else {
            unread(e)
        };
    };
    // **A change that addresses something by an OData key** (deploy's note
    // on #1414): Graph takes `/users('yuki@x')/sendMail` for
    // `/users/yuki@x/sendMail`, which no route's segments match, so it's
    // money where there is any.
    // **Its brackets as a server may fold them** (#2149): fullwidth too.
    if !safe_method(method) && segs.iter().any(|s| folded(s).contains(['(', ')', '\''])) {
        return unread(e);
    }
    // **An escaped `/` is read both ways** ([`views`]). The tightening
    // layers match either; a read route must match both.
    let ways = views(segs.clone());
    let names = query_names(query);
    let on = |list: &[String], ext: bool| {
        let one = |v: &Vec<String>| {
            // The tightening layers also see the path with its OData type
            // casts left out: `/users/{id}/microsoft.graph.user/sendMail` is
            // `/users/{id}/sendMail`.
            let uncast = without_casts(v);
            list.iter().filter_map(|r| route(r).ok()).any(|r| {
                r.matches(method, v, &names, ext)
                    || (ext && uncast != *v && r.matches(method, &uncast, &names, ext))
            })
        };
        if ext {
            ways.iter().any(one)
        } else {
            ways.iter().all(one)
        }
    };
    // **Money is a change** (#2039): a read is never held.
    if !safe_method(method) && on(&e.money, true) {
        return Kind::Money;
    }
    if on(&e.changes, true) {
        return Kind::Change;
    }
    if on(&e.reads, false) {
        return Kind::Read;
    }
    // **A read only by its body** (Ponto 10d): on every view of its path,
    // with no query, sent as JSON, a JSON object whose every top-level key
    // its route names. Its server reads it so: one sent as anything else,
    // or encoded, might be read differently (j2's condition 1 on #1507),
    // so it's what its method says. Its body is read for it only where it
    // can be (the server's `readable_of`).
    if query.is_none()
        && json_typed(content_type)
        && e.reads_with_keys.iter().any(|r| {
            route_matches(&r.route, method, path) && body.is_some_and(|b| only_keys(b, &r.keys))
        })
    {
        return Kind::Read;
    }
    let graphql = graphql_path(e.graphql.as_deref(), path);
    if graphql != OnGraphql::No {
        // The documents it asks for: `None` where they can't be read, as a
        // persisted query's, a GET with no `query`, or a body over the bound.
        let docs = match method {
            "POST" => body.and_then(|b| graphql_docs(b, content_type)),
            "GET" | "HEAD" => {
                let qs = query.map(|q| params(q, "query")).unwrap_or_default();
                (!qs.is_empty()).then_some(qs)
            }
            "OPTIONS" => return Kind::Read,
            _ => None,
        };
        let changes = docs
            .as_ref()
            .is_none_or(|ds| ds.iter().any(|d| graphql_changes(d)));
        if !changes {
            // **A query naming one of `changes`' fields is a change** (j2's
            // note 3 on #1425): GitLab's `ciVariables` hands over values.
            // One whose tokens can't be read might name it.
            let named: Vec<&str> = e
                .changes
                .iter()
                .filter_map(|r| graphql_ask(r).and_then(Result::ok))
                .collect();
            let names = |d: &String| {
                tokens(d).is_none_or(|t| {
                    t.iter()
                        .any(|t| matches!(t, Tok::Name(n) if named.contains(n)))
                })
            };
            if !named.is_empty() && docs.as_ref().is_some_and(|ds| ds.iter().any(names)) {
                return Kind::Change;
            }
            // **Off its path as written, a read only where its method says
            // so too** (#1527 S12): `graphql.json` is matched only to
            // tighten, as a route's extension is.
            return if graphql == OnGraphql::Exactly || safe_method(method) {
                Kind::Read
            } else {
                Kind::Change
            };
        }
        let asks: Vec<&str> = e
            .money
            .iter()
            .filter_map(|r| graphql_ask(r).and_then(Result::ok))
            .collect();
        if !asks.is_empty() {
            // **Field by field, or it asks** (G1): a mutation it can't read
            // that way might be any of them.
            let fields: Option<Vec<String>> = docs.and_then(|ds| {
                ds.iter()
                    .map(|d| mutation_fields(d))
                    .collect::<Option<Vec<_>>>()
                    .map(|v| v.concat())
            });
            match fields {
                Some(fs) if !fs.iter().any(|f| asks.contains(&f.as_str())) => {}
                _ => return Kind::Money,
            }
        }
        return Kind::Change;
    }
    if safe_method(method) {
        Kind::Read
    } else {
        Kind::Change
    }
}

/// **Whether `e` refuses this request** ([`Entry::refuses`], #2078 PR 2),
/// by the method sent or any overriding one, as [`kind`] takes them: a
/// change on one of its routes, on any view of its path; or, on its GraphQL
/// path, a mutation with one of its fields, or whose fields can't be read,
/// whose body names one of its ids.
///
/// **A path that can't be read is left to the rest of the rules**: where
/// the entry lists money, as GitHub's does, it's held as money, so its card
/// shows it.
pub(crate) fn refuses(
    e: &Entry,
    method: &str,
    path: &str,
    content_type: Option<&str>,
    body: Option<&[u8]>,
    overridden: Option<&str>,
) -> bool {
    let Some(r) = &e.refuses else {
        return false;
    };
    let overriding = overridden.into_iter().flat_map(|o| {
        o.split(',').map(|m| {
            let m = m.trim().to_ascii_uppercase();
            if !m.is_empty() && m.bytes().all(|b| b.is_ascii_uppercase()) {
                m
            } else {
                "POST".to_string()
            }
        })
    });
    let methods: Vec<String> = std::iter::once(method.to_string())
        .chain(overriding)
        .collect();
    methods
        .iter()
        .any(|m| refuses_as(e, r, m, path, content_type, body))
}

fn refuses_as(
    e: &Entry,
    r: &crate::protocol::Refuses,
    method: &str,
    path: &str,
    content_type: Option<&str>,
    body: Option<&[u8]>,
) -> bool {
    if safe_method(method) {
        return false;
    }
    let Some(segs) = segments(path) else {
        return false;
    };
    let ways = views(segs);
    let on_a_route = r
        .routes
        .iter()
        .filter_map(|x| route(x).ok())
        .any(|x| ways.iter().any(|v| x.matches(method, v, &[], true)));
    if on_a_route {
        return true;
    }
    if r.ids.is_empty() || method != "POST" {
        return false;
    }
    if graphql_path(e.graphql.as_deref(), path) == OnGraphql::No {
        return false;
    }
    let Some(body) = body else {
        return false;
    };
    let fields: Vec<&str> = r
        .graphql
        .iter()
        .filter_map(|g| graphql_ask(g).and_then(Result::ok))
        .collect();
    let asked: Option<Vec<String>> = graphql_docs(body, content_type).and_then(|ds| {
        ds.iter()
            .map(|d| mutation_fields(d))
            .collect::<Option<Vec<_>>>()
            .map(|v| v.concat())
    });
    let one_of_its_fields = match asked {
        Some(fs) => fs.iter().any(|f| fields.contains(&f.as_str())),
        None => true,
    };
    one_of_its_fields && names_one(body, &r.ids)
}

/// **Whether a body names one of `ids`**: as it was sent, or in any string
/// in it read as JSON, so an id written with escapes is still seen. An
/// escape inside a GraphQL string isn't undone.
fn names_one(body: &[u8], ids: &[String]) -> bool {
    let ids: Vec<&str> = ids
        .iter()
        .map(String::as_str)
        .filter(|i| !i.is_empty())
        .collect();
    fn strings<'a>(v: &'a serde_json::Value, out: &mut Vec<&'a str>) {
        match v {
            serde_json::Value::String(s) => out.push(s),
            serde_json::Value::Array(a) => a.iter().for_each(|v| strings(v, out)),
            serde_json::Value::Object(m) => m.values().for_each(|v| strings(v, out)),
            _ => {}
        }
    }
    let raw = String::from_utf8_lossy(body);
    if ids.iter().any(|id| raw.contains(id)) {
        return true;
    }
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
        return false;
    };
    let mut all = Vec::new();
    strings(&v, &mut all);
    all.iter().any(|s| ids.iter().any(|id| s.contains(id)))
}

/// Every value of a query parameter, decoded (`+` as a space, as a form
/// sends it): a server may take any of them (deploy's N3 on #1364).
fn params(query: &str, name: &str) -> Vec<String> {
    query
        .split('&')
        .filter_map(|p| {
            let (k, v) = p.split_once('=')?;
            let k = crate::swap::decode(&k.replace('+', " "));
            (k == name.as_bytes()).then(|| {
                String::from_utf8_lossy(&crate::swap::decode(&v.replace('+', " "))).into_owned()
            })
        })
        .collect()
}

/// **The GraphQL documents a request body asks for**: one, or a batch's.
/// `None` for a body it can't read: not JSON, or an operation with no
/// `query` (a persisted query sends only its hash).
pub(crate) fn graphql_docs(body: &[u8], content_type: Option<&str>) -> Option<Vec<String>> {
    if content_type.is_some_and(|c| c.to_ascii_lowercase().starts_with("application/graphql")) {
        return std::str::from_utf8(body).ok().map(|d| vec![d.to_string()]);
    }
    let one = |v: &serde_json::Value| v.get("query")?.as_str().map(str::to_string);
    match serde_json::from_slice::<serde_json::Value>(body).ok()? {
        v @ serde_json::Value::Object(_) => one(&v).map(|d| vec![d]),
        serde_json::Value::Array(a) if !a.is_empty() => a.iter().map(one).collect(),
        _ => None,
    }
}

/// **Whether a GraphQL document holds a mutation or a subscription** at its
/// top level, outside strings and comments. A name there that is
/// `mutation` for any other reason counts too: it costs a yes, never a write.
/// So does a document that doesn't end where it should.
pub(crate) fn graphql_changes(doc: &str) -> bool {
    let b = doc.as_bytes();
    let (mut i, mut depth) = (0usize, 0i64);
    while i < b.len() {
        match b[i] {
            b'#' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'"' if b[i..].starts_with(b"\"\"\"") => {
                i += 3;
                loop {
                    if i >= b.len() {
                        return true;
                    }
                    if b[i..].starts_with(b"\\\"\"\"") {
                        i += 4;
                    } else if b[i..].starts_with(b"\"\"\"") {
                        i += 3;
                        break;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            b'"' => {
                i += 1;
                loop {
                    match b.get(i) {
                        None | Some(b'\n') => return true,
                        Some(b'\\') => i += 2,
                        Some(b'"') => {
                            i += 1;
                            break;
                        }
                        Some(_) => i += 1,
                    }
                }
                continue;
            }
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => depth -= 1,
            c if depth == 0 && (c.is_ascii_alphabetic() || c == b'_') => {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                if matches!(&doc[start..i], "mutation" | "subscription") {
                    return true;
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    depth != 0
}

/// **Whether this request reads what other people wrote** (Yuki,
/// 2026-11-01): one of `e`'s [`Entry::others_writing`] routes -- a key in
/// parentheses read as its segment's name, as Graph writes
/// `messages('id')` -- or, on its GraphQL path, a document naming one of
/// its `GRAPHQL` fields anywhere, or one that can't be read, which might.
/// It only ever marks a turn, so it errs that way.
pub(crate) fn reads_others(
    e: &Entry,
    method: &str,
    path: &str,
    query: Option<&str>,
    content_type: Option<&str>,
    body: Option<&[u8]>,
) -> bool {
    if e.others_writing.is_empty() {
        return false;
    }
    let Some(segs) = segments(path) else {
        return true;
    };
    let named: Vec<String> = segs
        .iter()
        .map(|s| s.split('(').next().unwrap_or(s).to_string())
        .collect();
    let routed = e
        .others_writing
        .iter()
        .filter(|r| graphql_ask(r).is_none())
        .filter_map(|r| route(r).ok())
        .any(|r| {
            let q = query_names(query);
            r.matches(method, &segs, &q, true)
                || r.matches(method, &named, &q, true)
                || r.matches(method, &split_escaped(&segs), &q, true)
        });
    if routed {
        return true;
    }
    let fields: Vec<&str> = e
        .others_writing
        .iter()
        .filter_map(|r| graphql_ask(r).and_then(Result::ok))
        .collect();
    if fields.is_empty() || graphql_path(e.graphql.as_deref(), path) == OnGraphql::No {
        return false;
    }
    let docs = match method {
        "POST" => body.and_then(|b| graphql_docs(b, content_type)),
        "GET" | "HEAD" => {
            let qs = query.map(|q| params(q, "query")).unwrap_or_default();
            (!qs.is_empty()).then_some(qs)
        }
        _ => return false,
    };
    docs.is_none_or(|ds| {
        ds.iter().any(|d| {
            tokens(d).is_none_or(|t| {
                t.iter()
                    .any(|t| matches!(t, Tok::Name(n) if fields.contains(n)))
            })
        })
    })
}

/// A GraphQL token, as [`mutation_fields`] reads them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tok<'a> {
    Name(&'a str),
    Punct(u8),
    Spread,
    Other,
}

/// A document's tokens, strings and comments left out; `None` if a string
/// doesn't end.
fn tokens(doc: &str) -> Option<Vec<Tok<'_>>> {
    let b = doc.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() || c == b',' {
            i += 1;
        } else if c == b'#' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if b[i..].starts_with(b"\"\"\"") {
            i += 3;
            loop {
                if i >= b.len() {
                    return None;
                }
                if b[i..].starts_with(b"\\\"\"\"") {
                    i += 4;
                } else if b[i..].starts_with(b"\"\"\"") {
                    i += 3;
                    break;
                } else {
                    i += 1;
                }
            }
        } else if c == b'"' {
            i += 1;
            loop {
                match b.get(i) {
                    None | Some(b'\n') => return None,
                    Some(b'\\') => i += 2,
                    Some(b'"') => {
                        i += 1;
                        break;
                    }
                    Some(_) => i += 1,
                }
            }
        } else if b[i..].starts_with(b"...") {
            out.push(Tok::Spread);
            i += 3;
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Name(&doc[start..i]));
        } else if b"{}()[]:@$=!|&".contains(&c) {
            out.push(Tok::Punct(c));
            i += 1;
        } else {
            out.push(Tok::Other);
            i += 1;
        }
    }
    Some(out)
}

/// **Each mutation's top-level fields, by name and not alias** (deploy's G1
/// on #1364). `None` where one can't be read field by field: a fragment
/// spread or inline fragment at its top, braces that don't match, or a
/// string that doesn't end.
pub(crate) fn mutation_fields(doc: &str) -> Option<Vec<String>> {
    let t = tokens(doc)?;
    let mut out = Vec::new();
    let (mut i, mut depth) = (0usize, 0i64);
    while i < t.len() {
        match t[i] {
            Tok::Name("mutation") if depth == 0 => {
                // Past its name, variables and directives, to its selections.
                i += 1;
                let mut paren = 0i64;
                while i < t.len() {
                    match t[i] {
                        Tok::Punct(b'(') => paren += 1,
                        Tok::Punct(b')') => paren -= 1,
                        Tok::Punct(b'{') if paren == 0 => break,
                        _ => {}
                    }
                    i += 1;
                }
                if i >= t.len() {
                    return None;
                }
                i += 1;
                let (mut d, mut paren) = (1i64, 0i64);
                while i < t.len() && d > 0 {
                    let top = d == 1 && paren == 0;
                    match t[i] {
                        Tok::Punct(b'{') => d += 1,
                        Tok::Punct(b'}') => d -= 1,
                        Tok::Punct(b'(') => paren += 1,
                        Tok::Punct(b')') => paren -= 1,
                        Tok::Spread if top => return None,
                        Tok::Name(_) if top && i > 0 && t[i - 1] == Tok::Punct(b'@') => {}
                        Tok::Name(n) if top => {
                            if t.get(i + 1) == Some(&Tok::Punct(b':')) {
                                // An alias: the field is the name after it.
                                match t.get(i + 2) {
                                    Some(Tok::Name(f)) => out.push(f.to_string()),
                                    _ => return None,
                                }
                                i += 3;
                                continue;
                            }
                            out.push(n.to_string());
                        }
                        _ => {}
                    }
                    i += 1;
                }
                if d != 0 {
                    return None;
                }
            }
            Tok::Punct(b'{') | Tok::Punct(b'(') | Tok::Punct(b'[') => {
                depth += 1;
                i += 1;
            }
            Tok::Punct(b'}') | Tok::Punct(b')') | Tok::Punct(b']') => {
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    (depth == 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{KeyedRead, Secret};

    /// **Whether a GraphQL request's body asks for a change**: any operation in
    /// it a mutation or a subscription. A body that isn't one it can read
    /// counts as a change: it costs a yes, never a write.
    fn graphql_body_changes(body: &[u8], content_type: Option<&str>) -> bool {
        graphql_docs(body, content_type).is_none_or(|ds| ds.iter().any(|d| graphql_changes(d)))
    }

    fn entry(rule: Rule) -> Entry {
        Entry {
            connection: "x".into(),
            placeholder: "vilago-secret:x".into(),
            secret: Secret::new("s"),
            hosts: vec!["api.x.com".into()],
            placements: vec![],
            private_host: None,
            rule,
            money: vec![
                "POST /repos/{owner}/{repo}/keys".into(),
                "POST /user/keys".into(),
            ],
            reads: vec!["POST /search".into()],
            reads_with_keys: vec![],
            changes: vec!["GET /logout".into()],
            graphql: Some("/graphql".into()),
            nobody_to_ask: false,
            token_endpoint: None,
            jwt: false,
            others_writing: vec![],
            sigv4: None,
            all_money: false,
            stores: Vec::new(),
            storable: false,
            swap_only: None,
            refuses: None,
        }
    }

    fn k(method: &str, path: &str) -> Kind {
        kind(&entry(Rule::Free), method, path, None, None, None, None)
    }

    /// **A route read by its body's keys** (Ponto 10d): a read only on its
    /// method and path, with no query, sent as JSON alone (j2's condition 1
    /// on #1507), its body one JSON object whose every top-level key it
    /// names, as a JSON parser reads them. Anything else is what its method
    /// says, and what always asks still does.
    #[test]
    fn a_route_read_by_its_bodys_keys_is_a_read_only_as_it_names() {
        let mut e = entry(Rule::Free);
        e.reads_with_keys = vec![KeyedRead {
            route: "POST /v2/search".into(),
            keys: vec!["query".into(), "limit".into(), "origin".into()],
        }];
        let json = Some("application/json");
        let k = |p: &str, q: Option<&str>, ct: Option<&str>, b: &str| {
            kind(&e, "POST", p, q, ct, Some(b.as_bytes()), None)
        };
        let read = r#"{"query":"x","limit":5,"origin":"mcp"}"#;
        assert_eq!(k("/v2/search", None, json, read), Kind::Read);
        for ct in [
            "application/json; charset=utf-8",
            "Application/JSON;charset=\"UTF-8\"",
        ] {
            assert_eq!(k("/v2/search", None, Some(ct), read), Kind::Read, "{ct}");
        }
        assert_eq!(
            k("/v2/search", None, json, r#"{"query":"x","query":"y"}"#),
            Kind::Read,
            "a key given twice is one name"
        );
        for body in [
            r#"{"query":"x","scrapeOptions":{"actions":[{"type":"click"}]}}"#,
            r#"{"query":"x","scrape\u004fptions":{}}"#,
            r#"{"query":"x","Query":"y"}"#,
            r#"[{"query":"x"}]"#,
            r#""query""#,
            "query=x",
            "",
        ] {
            assert_eq!(k("/v2/search", None, json, body), Kind::Change, "{body}");
        }
        for q in [Some("x=1"), Some("")] {
            assert_eq!(k("/v2/search", q, json, read), Kind::Change, "{q:?}");
        }
        for ct in [
            None,
            Some("application/x-www-form-urlencoded"),
            Some("text/plain"),
            Some("application/json; charset=utf-16"),
            Some("application/json; x=1"),
            Some("application/json; x=utf-8"),
            Some("application/json;"),
            Some("application/jsonp"),
            Some("application/vnd.api+json"),
        ] {
            assert_eq!(k("/v2/search", None, ct, read), Kind::Change, "{ct:?}");
        }
        assert_eq!(k("/v2/scrape", None, json, read), Kind::Change);
        assert_eq!(k("/v2/search/x", None, json, read), Kind::Change);
        assert_eq!(
            kind(&e, "POST", "/v2/search", None, json, None, None),
            Kind::Change,
            "a body not read"
        );
        assert_eq!(
            kind(
                &e,
                "PUT",
                "/v2/search",
                None,
                json,
                Some(read.as_bytes()),
                None
            ),
            Kind::Change
        );
        assert_eq!(
            kind(
                &e,
                "POST",
                "/v2/search",
                None,
                json,
                Some(read.as_bytes()),
                Some("POST")
            ),
            Kind::Change,
            "a method overridden"
        );
        assert!(keyed_route(&e, "POST", "/v2/search") && !keyed_route(&e, "GET", "/v2/search"));
        e.money.push("POST /v2/search".into());
        assert_eq!(
            kind(
                &e,
                "POST",
                "/v2/search",
                None,
                json,
                Some(read.as_bytes()),
                None
            ),
            Kind::Money
        );
    }

    /// **S3's sub-resources always ask by their query** (step 18c): a
    /// bucket's policy, path-style or virtual-hosted, but not an object of
    /// that name, nor a read of the policy.
    #[test]
    fn a_route_that_needs_a_query_parameter_asks_only_with_it() {
        let mut e = entry(Rule::Free);
        e.money = vec!["PUT /**?policy".into(), "DELETE /**?policy".into()];
        let k = |m: &str, p: &str, q: Option<&str>| kind(&e, m, p, q, None, None, None);
        assert_eq!(k("PUT", "/photos", Some("policy")), Kind::Money);
        assert_eq!(k("PUT", "/", Some("policy=")), Kind::Money);
        assert_eq!(
            k("DELETE", "/photos", Some("x-id=DeleteBucketPolicy&policy")),
            Kind::Money
        );
        assert_eq!(k("PUT", "/photos/policy", None), Kind::Change);
        assert_eq!(k("PUT", "/photos", Some("acl")), Kind::Change);
        assert_eq!(k("GET", "/photos", Some("policy")), Kind::Read);
    }

    #[test]
    fn the_layers_first_that_knows_wins() {
        assert_eq!(k("GET", "/user"), Kind::Read);
        assert_eq!(k("HEAD", "/user"), Kind::Read);
        assert_eq!(k("POST", "/issues"), Kind::Change);
        assert_eq!(k("DELETE", "/issues/1"), Kind::Change);
        assert_eq!(k("PROPFIND", "/x"), Kind::Change);
        assert_eq!(k("POST", "/search"), Kind::Read, "a per-path read");
        assert_eq!(k("GET", "/logout"), Kind::Change, "a per-path change");
        assert_eq!(k("POST", "/repos/yuki/example/keys"), Kind::Money);
        assert_eq!(k("POST", "/user/keys"), Kind::Money);
        assert_eq!(
            k("GET", "/user/keys"),
            Kind::Read,
            "the route's method only"
        );
    }

    /// **git over HTTPS**, as the catalog's GitHub entry has it in `reads`:
    /// a fetch's `git-upload-pack` reads, its repository one segment with
    /// `.git` or without; a push's `git-receive-pack` is a change, and so is
    /// a path a segment longer, or the read's name with an extension.
    /// **Graph's other ways of writing a route** (deploy's note on #1414):
    /// an action named with its namespace, a type cast before it, and a key
    /// in parentheses all always ask where the plain route would; reads
    /// keep their exact routes.
    #[test]
    fn odata_namespaces_casts_and_keys_dont_dodge_what_always_asks() {
        let mut e = entry(Rule::Free);
        e.money = vec![
            "POST /{version}/me/sendMail".into(),
            "POST /{version}/me/messages/{id}/send".into(),
            "POST /{version}/me/messages/{id}/forward".into(),
            "POST /{version}/users/{user}/sendMail".into(),
        ];
        e.reads = vec!["POST /{version}/me/search".into()];
        let k = |m: &str, p: &str| kind(&e, m, p, None, None, None, None);
        for path in [
            "/v1.0/me/sendMail",
            "/v1.0/me/microsoft.graph.sendMail",
            "/v1.0/me/Microsoft.Graph.SENDMAIL",
            "/v1.0/me/messages/AAMk1/microsoft.graph.send",
            "/v1.0/me/messages/AAMk1/microsoft.graph.forward",
            "/v1.0/users/yuki@x.com/microsoft.graph.user/sendMail",
            "/v1.0/users/yuki@x.com/microsoft.graph.user/microsoft.graph.sendMail",
            "/v1.0/users('yuki@x.com')/sendMail",
            "/v1.0/me/messages('AAMk1')/send",
            "/v1.0/users(id='yuki')/sendMail",
        ] {
            assert_eq!(k("POST", path), Kind::Money, "{path}");
        }
        // **Any change by a key** asks; a read by one stays a read.
        assert_eq!(k("PATCH", "/v1.0/me/events('AAMk2')"), Kind::Money);
        assert_eq!(k("DELETE", "/v1.0/me/messages('AAMk2')"), Kind::Money);
        assert_eq!(k("GET", "/v1.0/me/messages('AAMk2')"), Kind::Read);
        assert_eq!(k("GET", "/v1.0/users('yuki@x.com')/messages"), Kind::Read);
        // **Not what isn't one**: another action, a one-dot name, the
        // literal inside a longer word.
        assert_eq!(k("POST", "/v1.0/me/events"), Kind::Change);
        assert_eq!(
            k("POST", "/v1.0/me/microsoft.graph.sendMailX"),
            Kind::Change
        );
        assert_eq!(k("POST", "/v1.0/me/xsendMail"), Kind::Change);
        assert_eq!(k("POST", "/v1.0/me/.sendMail"), Kind::Change);
        // **Reads stay exact**: a qualified name isn't the read route.
        assert_eq!(k("POST", "/v1.0/me/search"), Kind::Read);
        assert_eq!(k("POST", "/v1.0/me/microsoft.graph.search"), Kind::Change);
    }

    /// **Others' writing, as an entry lists it** (Yuki, 2026-11-01): its
    /// routes, a Graph key in parentheses, and on its GraphQL path a query
    /// naming a listed field anywhere, or one that can't be read.
    #[test]
    fn reads_of_others_writing_are_the_listed_ones() {
        let mut e = entry(Rule::Free);
        e.others_writing = vec![
            "GET /repos/{owner}/{repo}/issues/**".into(),
            "GET /search/**".into(),
            "GET /{version}/me/messages/**".into(),
            "GRAPHQL issue".into(),
            "GRAPHQL comments".into(),
        ];
        let r = |m: &str, p: &str, q: Option<&str>, body: Option<&str>| {
            reads_others(
                &e,
                m,
                p,
                q,
                Some("application/json"),
                body.map(str::as_bytes),
            )
        };
        for (m, p) in [
            ("GET", "/repos/yuki/v/issues"),
            ("GET", "/repos/yuki/v/issues/7/comments"),
            ("GET", "/search/issues"),
            ("GET", "/v1.0/me/messages"),
            ("GET", "/v1.0/me/messages('AAMk')"),
            ("GET", "/v1.0/me/messages/AAMk/attachments"),
        ] {
            assert!(r(m, p, None, None), "{m} {p}");
        }
        for (m, p) in [
            ("GET", "/repos/yuki/v"),
            ("GET", "/user"),
            ("GET", "/v1.0/me"),
        ] {
            assert!(!r(m, p, None, None), "{m} {p}");
        }
        let q = |doc: &str| serde_json::json!({ "query": doc }).to_string();
        assert!(r(
            "POST",
            "/graphql",
            None,
            Some(&q(
                "{ repository(owner:\"yuki\",name:\"v\") { issue(number:7) { title } } }"
            ))
        ));
        assert!(r(
            "POST",
            "/graphql",
            None,
            Some(&q("query { node(id:\"x\") { ... on PullRequest { comments(first:5) { nodes { body } } } } }"))
        ));
        assert!(!r(
            "POST",
            "/graphql",
            None,
            Some(&q("{ viewer { login } }"))
        ));
        // **A field named only in a string isn't one.**
        assert!(!r(
            "POST",
            "/graphql",
            None,
            Some(&q("{ search(query:\"issue\") { issueCount } }"))
        ));
        // **One it can't read might be anything**: a persisted query.
        assert!(r(
            "POST",
            "/graphql",
            None,
            Some(r#"{"extensions":{"persistedQuery":{}}}"#)
        ));
        assert!(r("GET", "/graphql", Some("query=%7Bissue%7D"), None));
        // **Every read**, as a connection the catalog doesn't vouch for has
        // it (j2's B1 on #1420): any method, any path, GraphQL too.
        let mut every = entry(Rule::Free);
        every.others_writing = vec!["* /**".into()];
        for (m, p) in [("GET", "/user"), ("POST", "/graphql"), ("GET", "/")] {
            assert!(reads_others(&every, m, p, None, None, None), "{m} {p}");
        }
        // **An entry that lists none never marks a turn.**
        let none = entry(Rule::Free);
        assert!(!reads_others(
            &none,
            "GET",
            "/repos/yuki/v/issues",
            None,
            None,
            None
        ));
    }

    /// **An escaped `/` is read both ways** (GitLab's `group%2Fproject`): a
    /// read by such a path stays a read and a change a change, a route that
    /// always asks can't hide behind one, and a read route must hold both
    /// ways.
    #[test]
    fn an_escaped_slash_is_read_both_ways() {
        let mut e = entry(Rule::Free);
        e.money = vec!["POST /api/v4/projects/{id}/hooks".into()];
        e.reads = vec!["POST /api/v4/projects/{id}/search".into()];
        let k = |m: &str, p: &str| kind(&e, m, p, None, None, None, None);
        assert_eq!(k("GET", "/api/v4/projects/yuki%2Fv/issues"), Kind::Read);
        assert_eq!(k("GET", "/api/v4/projects/yuki%2fv"), Kind::Read);
        assert_eq!(k("POST", "/api/v4/projects/yuki%2Fv/issues"), Kind::Change);
        assert_eq!(k("POST", "/api/v4/projects/yuki%2Fv/hooks"), Kind::Money);
        assert_eq!(
            k("POST", "/api/v4/projects/1%2Fhooks"),
            Kind::Money,
            "a route hidden behind an escaped slash"
        );
        assert_eq!(k("POST", "/api/v4/projects/7/search"), Kind::Read);
        assert_eq!(
            k("POST", "/api/v4/projects/yuki%2Fv/search"),
            Kind::Change,
            "a read route must hold both ways"
        );
        // **The other escapes still can't be read**, so never a read.
        assert_eq!(k("GET", "/api/v4/projects/a%2E%2E/x"), Kind::Change);
        assert_eq!(k("GET", "/api/v4/projects/a%5Cb"), Kind::Change);
        assert_eq!(segments("/a/b%2Fc/d").unwrap(), ["a", "b/c", "d"]);
        // **An "always" holds only both ways too** (j2's N1 on #1421): it's a
        // loosening, as a read route is.
        let always = "POST /api/v4/projects/{id}/issues";
        assert!(route_matches(always, "POST", "/api/v4/projects/7/issues"));
        assert!(
            !route_matches(always, "POST", "/api/v4/projects/1%2Fhooks/issues"),
            "a route that holds one way only"
        );
        assert!(route_matches(
            "POST /api/v4/**",
            "POST",
            "/api/v4/projects/yuki%2Fv/issues"
        ));
    }

    #[test]
    fn gits_fetch_reads_and_its_push_changes() {
        let mut e = entry(Rule::Free);
        e.reads = vec!["POST /{owner}/{repo}/git-upload-pack".into()];
        let k = |m: &str, p: &str| kind(&e, m, p, None, None, None, None);
        assert_eq!(
            k("POST", "/vilago-hq/vilago.git/git-upload-pack"),
            Kind::Read
        );
        assert_eq!(k("POST", "/vilago-hq/vilago/git-upload-pack"), Kind::Read);
        assert_eq!(
            k("GET", "/vilago-hq/vilago.git/info/refs"),
            Kind::Read,
            "what a fetch and a push ask for first"
        );
        assert_eq!(
            k("POST", "/vilago-hq/vilago.git/git-receive-pack"),
            Kind::Change
        );
        assert_eq!(k("POST", "/a/b/c/git-upload-pack"), Kind::Change);
        assert_eq!(
            k("POST", "/vilago-hq/vilago.git/git-upload-pack.json"),
            Kind::Change
        );
    }

    #[test]
    fn a_route_isnt_dodged_by_how_the_path_is_written() {
        for p in [
            "/repos/yuki/example/keys/",
            "/repos//yuki/example/keys",
            "/Repos/yuki/example/KEYS",
            "/repos/yuki/example/%6Beys",
        ] {
            assert_eq!(k("POST", p), Kind::Money, "{p}");
        }
        // **An escaped `/` is read both ways** (GitLab's `group%2Fproject`):
        // the route that always asks still does, and a GET is a read.
        assert_eq!(k("POST", "/repos/yuki%2Fexample/keys"), Kind::Money);
        assert_eq!(k("GET", "/repos/yuki%2Fexample/keys"), Kind::Read);
        // Escapes that could reach it upstream by another spelling: never free.
        for p in [
            "/repos/yuki/example/./keys",
            "/repos/yuki/x/..%2Fkeys",
            "/a%5Cb",
        ] {
            assert_eq!(k("POST", p), Kind::Money, "{p}");
            assert_eq!(k("GET", p), Kind::Change, "{p}");
        }
    }

    /// **A name with a space or an accent is read as its server reads it**
    /// (#2148; j2 on #2147): ASCII's escapes undone but those that could
    /// steer a route, a byte of 0x80 and up kept as it came, and what could
    /// still hide a route refused.
    #[test]
    fn a_space_or_an_accent_in_a_name_is_read_as_its_server_reads_it() {
        assert_eq!(
            segments("/remote.php/dav/files/yuki/My%20Documents/caf%C3%A9%20%28v2%29.md").unwrap(),
            [
                "remote.php",
                "dav",
                "files",
                "yuki",
                "My Documents",
                "caf%C3%A9 (v2).md"
            ]
        );
        assert_eq!(
            segments("/x/a%3Ab%40c%2Cd%21%2B%7E%5B%5D%22").unwrap(),
            ["x", "a:b@c,d!+~[]\""]
        );
        for p in [
            "/x/a%2Eb",
            "/x/%2e%2e/b",
            "/x/a%5Cb",
            "/x/a%25b",
            "/x/a%252Fb",
            "/x/a%3Bb",
            "/x/a%3Fb",
            "/x/a%23b",
            "/x/a%00b",
            "/x/a%0Ab",
            "/x/a%09b",
            "/x/a%7Fb",
            "/x/a%1",
            "/x/a%",
            "/x/a%G1",
            "/x/a%+1b",
            "/x/a%%41",
            "/x/..%2Fkeys",
            "/x/a%2F..",
            "/x/a\\b",
            "/x/a;b",
            "/x/%20a",
            "/x/a%20",
            "/x/a%2F%20b",
        ] {
            assert_eq!(segments(p), None, "{p}");
        }
    }

    /// **Nextcloud's reads of a folder with a space and a file with an
    /// accent are reads** (#2148), so a read-only connection lets them
    /// through: a GET, and WebDAV's `PROPFIND` by its read route. GitHub's
    /// contents and an S3 key, the same. A walk spelled with escapes is
    /// still never a read; and the layers that only tighten take a byte
    /// kept escaped for any literal, so money and changes can't hide behind
    /// one, where a read route's or an "always"'s literal never matches it.
    #[test]
    fn a_nextcloud_read_with_spaces_and_utf8_is_a_read() {
        let mut e = entry(Rule::ReadOnly);
        e.reads = vec!["PROPFIND /remote.php/dav/**".into()];
        let k = |e: &Entry, m: &str, p: &str| kind(e, m, p, None, None, None, None);
        let file = "/remote.php/dav/files/yuki/My%20Documents/caf%C3%A9.md";
        for (m, p) in [
            ("GET", file),
            ("HEAD", file),
            ("PROPFIND", file),
            ("PROPFIND", "/remote.php/dav/files/yuki/My%20Documents/"),
            (
                "GET",
                "/repos/yuki/v/contents/docs/My%20Notes%20%28draft%29.md",
            ),
            ("GET", "/photos/2026%20trip/%E6%9D%B1%E4%BA%AC.jpg"),
        ] {
            assert_eq!(k(&e, m, p), Kind::Read, "{m} {p}");
            assert_eq!(verdict(e.rule, k(&e, m, p)), Verdict::Pass, "{m} {p}");
        }
        assert_eq!(bare_kind("GET", file, None), Kind::Read);
        assert_eq!(verdict(e.rule, k(&e, "PUT", file)), Verdict::ReadOnly);
        for p in [
            "/remote.php/dav/files/yuki/x/..%2F..%2Fadmin",
            "/remote.php/dav/files/yuki/%2E%2E/x",
            "/remote.php/dav/files/yuki/a%3Bb",
            "/remote.php/dav/files/yuki/a%20/b",
        ] {
            assert_eq!(k(&e, "GET", p), Kind::Change, "{p}");
            // Money, as any change it can't read where money is listed.
            assert_eq!(k(&e, "PROPFIND", p), Kind::Money, "{p}");
        }
        // **Tightening, a byte kept escaped is any literal.**
        let f = entry(Rule::Free);
        assert_eq!(k(&f, "POST", "/repos/yuki/v/k%C3%A9ys"), Kind::Money);
        assert_eq!(k(&f, "POST", "/user/%EF%BD%8Beys"), Kind::Money);
        assert_eq!(k(&f, "GET", "/l%C3%B6gout"), Kind::Change);
        assert_eq!(k(&f, "POST", "/repos/yuki/My%20Repo/keys"), Kind::Money);
        assert_eq!(k(&f, "POST", "/repos/yuki/v/keys%20"), Kind::Money);
        assert_eq!(
            k(&f, "POST", "/repos/yuki/My%20Repo/issues"),
            Kind::Change,
            "read as it is: a change, not money"
        );
        let mut r = entry(Rule::Free);
        r.reads = vec!["POST /api/search".into()];
        assert_eq!(k(&r, "POST", "/api/search"), Kind::Read);
        assert_eq!(k(&r, "POST", "/api/s%C3%A9arch"), Kind::Change);
        assert!(route_matches("PUT /remote.php/dav/files/**", "PUT", file));
        assert!(!route_matches(
            "POST /repos/{owner}/{repo}/issues",
            "POST",
            "/repos/yuki/v/%C3%AFssues"
        ));
    }

    /// **A byte kept escaped that a server could fold into a separator is
    /// refused** (j2's MUST 1 on #2149): a fullwidth `．` or `／`, a dot
    /// leader, a division slash, `¥` and `₩` (`\` in the Japanese and
    /// Korean code pages), and whatever else NFKC folds into `.`, `/`, `\`,
    /// `;`, `?`, `#` or `%`; and bytes that aren't UTF-8 -- overlong, a stray
    /// continuation, a surrogate, a character cut short -- which an old
    /// decoder may read as `.`. Escaped or as they are. Otherwise a `..`
    /// spelled so takes a segment away, or a `/` adds one, and no route lines
    /// up: Microsoft's sendMail would be a change, where main held it.
    /// **Fullwidth digits and brackets still read**: a Japanese file's name.
    #[test]
    fn a_kept_byte_a_server_could_fold_into_a_dot_or_a_slash_is_refused() {
        let esc =
            |c: char| -> String { c.to_string().bytes().map(|b| format!("%{b:02X}")).collect() };
        for c in [
            '\u{FF0E}', '\u{FF0F}', '\u{FF3C}', '\u{FF1B}', '\u{FF1F}', '\u{FF03}', '\u{FF05}',
            '\u{2024}', '\u{2025}', '\u{2026}', '\u{FE52}', '\u{FE54}', '\u{FE56}', '\u{FE5F}',
            '\u{FE68}', '\u{FE6A}', '\u{2215}', '\u{2044}', '\u{A5}', '\u{20A9}',
            // NFKC's too: a double question mark, the Greek question mark.
            '\u{2047}', '\u{37E}',
        ] {
            let e = esc(c);
            for p in [
                format!("/x/a{e}b"),
                format!("/x/{e}{e}/y"),
                format!("/x/a{c}b"),
            ] {
                assert_eq!(segments(&p), None, "{c:?}: {p}");
            }
        }
        for p in [
            "/x/%C0%AE%C0%AE/y",
            "/x/%C0%AF",
            "/x/%E0%80%AE",
            "/x/a%80b",
            "/x/%ED%A0%80",
            "/x/%E6%9D",
            "/x/%E6%9D%41",
            "/x/%E6%9Da",
        ] {
            assert_eq!(segments(p), None, "{p}");
        }
        // **Read as it is**: 資料（２０２６）.pdf, and Tōkyō.
        let jp =
            "/files/%E8%B3%87%E6%96%99%EF%BC%88%EF%BC%92%EF%BC%90%EF%BC%92%EF%BC%96%EF%BC%89.pdf";
        assert_eq!(
            segments(jp).unwrap(),
            [
                "files",
                "%E8%B3%87%E6%96%99%EF%BC%88%EF%BC%92%EF%BC%90%EF%BC%92%EF%BC%96%EF%BC%89.pdf"
            ]
        );
        assert!(segments("/x/T%C5%8Dky%C5%8D/%EF%BC%A1%EF%BC%A2").is_some());
        let k = |e: &Entry, m: &str, p: &str| kind(e, m, p, None, None, None, None);
        let mut files = entry(Rule::ReadOnly);
        files.reads = vec!["GET /files/**".into()];
        assert_eq!(k(&files, "GET", jp), Kind::Read);
        // **A walk out from under a read route's `/**`** isn't a read.
        for p in [
            "/files/a/%C0%AE%C0%AE/admin",
            "/files/a/%EF%BC%8E%EF%BC%8E/admin",
            "/files/a/%EF%BC%8E%EF%BC%8E%EF%BC%8F%EF%BC%8E%EF%BC%8E/admin",
        ] {
            assert_ne!(k(&files, "GET", p), Kind::Read, "{p}");
        }
        // **Microsoft's sendMail spelled with a folding `..` is money**, as
        // main held it.
        let mut graph = entry(Rule::Free);
        graph.money = vec![
            "POST /{version}/*".into(),
            "POST /{version}/me/sendMail".into(),
            "POST /{version}/users/*/sendMail".into(),
        ];
        for p in [
            "/v1.0/me/contacts/%EF%BC%8E%EF%BC%8E/sendMail",
            "/v1.0/me/contacts/%C0%AE%C0%AE/sendMail",
            "/v1.0/me/contacts/%E2%80%A5/sendMail",
            "/v1.0/me%EF%BC%8FsendMail",
        ] {
            assert_eq!(k(&graph, "POST", p), Kind::Money, "{p}");
        }
        // **And an OData key in fullwidth brackets**, as an escaped one: one
        // segment short of the only route, so only the brackets say so.
        let mut users = entry(Rule::Free);
        users.money = vec!["POST /{version}/users/*/sendMail".into()];
        for p in [
            "/v1.0/users%28%27yuki%27%29/sendMail",
            "/v1.0/users%EF%BC%88%EF%BC%87yuki%EF%BC%87%EF%BC%89/sendMail",
        ] {
            assert_eq!(k(&users, "POST", p), Kind::Money, "{p}");
        }
        assert_eq!(
            k(&graph, "POST", "/v1.0/me/contacts/%EF%BC%92/x"),
            Kind::Change
        );
    }

    #[test]
    fn routes_parse_and_match() {
        let r = route("POST /repos/{owner}/{repo}/keys").unwrap();
        let s = |p: &str| segments(p).unwrap();
        assert!(r.matches("POST", &s("/repos/a/b/keys"), &[], false));
        assert!(!r.matches("POST", &s("/repos/a/b/keys/1"), &[], false));
        assert!(!r.matches("PUT", &s("/repos/a/b/keys"), &[], false));
        let rest = route("* /admin/**").unwrap();
        assert!(rest.matches("GET", &s("/admin"), &[], false));
        assert!(rest.matches("DELETE", &s("/admin/a/b"), &[], false));
        // **A query parameter a route needs** (step 18c): there, in any
        // case and with any value, or the route isn't this request.
        let policy = route("PUT /**?policy").unwrap();
        let q = |q: &str| query_names(Some(q));
        assert!(policy.matches("PUT", &s("/b"), &q("policy"), false));
        assert!(policy.matches("PUT", &s("/"), &q("x=1&Policy="), false));
        assert!(policy.matches("PUT", &s("/b"), &q("pol%69cy"), false));
        assert!(!policy.matches("PUT", &s("/b"), &q("policyx&x=policy"), false));
        assert!(!policy.matches("PUT", &s("/b"), &[], false));
        assert!(!policy.matches("GET", &s("/b"), &q("policy"), false));
        assert!(
            !route_matches("PUT /**?policy", "PUT", "/b"),
            "never an always yes"
        );
        for bad in [
            "post /x",
            "POST x",
            "POST /a?b?c",
            "POST /a?",
            "POST /a?b=1",
            "POST /a?b&c",
            "POST /**/a",
            "/x",
            "POST /a b",
            "POST /{}",
            "POST /a\\b",
        ] {
            assert!(route(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn graphql_a_mutation_is_a_change_and_a_query_a_read() {
        for (doc, change) in [
            ("{ viewer { name } }", false),
            ("query Me { viewer { name } }", false),
            ("query { search(q: \"mutation\") { id } }", false),
            ("# mutation in a comment\nquery { a }", false),
            ("query { a(b: \"\"\"mutation\n\"\"\") }", false),
            ("mutation { createIssue(input: {}) { id } }", true),
            ("  mutation M($x: X) { a }", true),
            ("query Q { a } mutation M { b }", true),
            ("subscription { s }", true),
            ("query { a(b: \"unended) }", true),
            ("query { a ", true),
        ] {
            assert_eq!(graphql_changes(doc), change, "{doc}");
        }
        let json = |q: &str| serde_json::json!({ "query": q }).to_string();
        assert!(!graphql_body_changes(
            json("{ viewer { id } }").as_bytes(),
            None
        ));
        assert!(graphql_body_changes(
            json("mutation { x }").as_bytes(),
            None
        ));
        let batch = serde_json::json!([{ "query": "{ a }" }, { "query": "mutation { b }" }]);
        assert!(graphql_body_changes(batch.to_string().as_bytes(), None));
        let persisted =
            serde_json::json!({ "extensions": { "persistedQuery": { "sha256Hash": "ab" } } });
        assert!(
            graphql_body_changes(persisted.to_string().as_bytes(), None),
            "unseen, so a change"
        );
        assert!(graphql_body_changes(b"not json", None));
        assert!(!graphql_body_changes(
            b"{ viewer { id } }",
            Some("application/graphql")
        ));
    }

    #[test]
    fn graphql_on_its_own_path_only() {
        let e = entry(Rule::Free);
        let q = serde_json::json!({ "query": "{ viewer { id } }" }).to_string();
        let m = serde_json::json!({ "query": "mutation { x }" }).to_string();
        assert_eq!(
            kind(&e, "POST", "/graphql", None, None, Some(q.as_bytes()), None),
            Kind::Read
        );
        assert_eq!(
            kind(&e, "POST", "/graphql", None, None, Some(m.as_bytes()), None),
            Kind::Change
        );
        assert_eq!(
            kind(&e, "POST", "/graphql", None, None, None, None),
            Kind::Change,
            "unread"
        );
        assert_eq!(
            kind(&e, "POST", "/other", None, None, Some(q.as_bytes()), None),
            Kind::Change
        );
        let get = "query=mutation+%7B+x+%7D";
        assert_eq!(
            kind(&e, "GET", "/graphql", Some(get), None, None, None),
            Kind::Change
        );
        assert_eq!(
            kind(
                &e,
                "GET",
                "/graphql",
                Some("query=%7B+a+%7D"),
                None,
                None,
                None
            ),
            Kind::Read
        );
    }

    #[test]
    fn each_rule_with_each_kind() {
        use Kind::*;
        assert_eq!(verdict(Rule::ReadOnly, Read), Verdict::Pass);
        assert_eq!(verdict(Rule::ReadOnly, Change), Verdict::ReadOnly);
        assert_eq!(verdict(Rule::ReadOnly, Money), Verdict::ReadOnly);
        assert_eq!(verdict(Rule::Free, Read), Verdict::Pass);
        assert_eq!(verdict(Rule::Free, Change), Verdict::Pass);
        assert_eq!(verdict(Rule::Free, Money), Verdict::Hold(Money));
    }

    #[test]
    fn a_mutations_top_level_fields_by_name() {
        let f = |d: &str| mutation_fields(d);
        let v = |xs: &[&str]| Some(xs.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(
            f("mutation { createIssue(input: {a: 1}) { issue { id } } }"),
            v(&["createIssue"])
        );
        assert_eq!(f("mutation M($x: ID!) @dir(a: 1) { a: updateRepository(input: {id: $x}) { r { id } } b }"), v(&["updateRepository", "b"]));
        assert_eq!(f("mutation { x @include(if: true) { y } }"), v(&["x"]));
        assert_eq!(f("query { updateRepository { a } }"), v(&[]));
        assert_eq!(
            f("query { mutation { a } }"),
            v(&[]),
            "a field named mutation in a query"
        );
        assert_eq!(
            f("mutation { addComment(body: \"updateRepository }\") { c } }"),
            v(&["addComment"])
        );
        assert_eq!(
            f("mutation { ...F } fragment F on Mutation { updateRepository { a } }"),
            None
        );
        assert_eq!(
            f("mutation { ... on Mutation { updateRepository { a } } }"),
            None
        );
        assert_eq!(f("mutation { a "), None);
        assert_eq!(f("mutation { a(b: \"unended) }"), None);
    }

    fn graphql_entry(asks: &[&str]) -> Entry {
        let mut e = entry(Rule::Free);
        e.money = asks.iter().map(|s| s.to_string()).collect();
        e
    }

    /// **A query naming one of `changes`' fields is a change** (j2's note 3
    /// on #1425): anywhere in it, aliased or nested, or where its tokens
    /// can't be read. Another query is still a read, and a mutation a
    /// change as before.
    #[test]
    fn a_query_naming_a_field_listed_as_a_change_is_one() {
        let mut e = entry(Rule::Free);
        e.changes = vec!["GRAPHQL ciVariables".into()];
        let body = |q: &str| serde_json::json!({ "query": q }).to_string();
        let k = |e: &Entry, q: &str| {
            kind(
                e,
                "POST",
                "/graphql",
                None,
                None,
                Some(body(q).as_bytes()),
                None,
            )
        };
        for q in [
            "{ project(fullPath: \"g/p\") { ciVariables { nodes { key value } } } }",
            "{ project(fullPath: \"g/p\") { v: ciVariables { nodes { value } } } }",
            "query { group(fullPath: \"g\") { ...F } } fragment F on Group { ciVariables { nodes { value } } }",
            "{ ciVariables { nodes { value } } }",
            "{ project(fullPath: \"unterminated) { id } }",
        ] {
            assert_eq!(k(&e, q), Kind::Change, "{q}");
        }
        assert_eq!(
            k(
                &e,
                "{ project(fullPath: \"g/p\") { issues { nodes { title } } } }"
            ),
            Kind::Read
        );
        assert_eq!(
            k(&e, "{ project(fullPath: \"ciVariables\") { name } }"),
            Kind::Read,
            "a string isn't a field"
        );
        assert_eq!(
            k(&e, "mutation { createIssue(input: {}) { issue { id } } }"),
            Kind::Change
        );
        e.changes = vec![];
        assert_eq!(
            k(
                &e,
                "{ project(fullPath: \"g/p\") { ciVariables { nodes { value } } } }"
            ),
            Kind::Read,
            "unlisted"
        );
    }

    /// **A GraphQL field that moves money is money by name and alias**, and
    /// one that can't be read is money only where the entry lists money
    /// (#2039, D4): held there, and passed elsewhere, under the default rule.
    #[test]
    fn a_graphql_field_that_moves_money_does_by_name_and_alias() {
        let e = graphql_entry(&["GRAPHQL updateRepository", "POST /user/keys"]);
        let body = |q: &str| serde_json::json!({ "query": q }).to_string();
        let k = |q: &str| {
            kind(
                &e,
                "POST",
                "/graphql",
                None,
                None,
                Some(body(q).as_bytes()),
                None,
            )
        };
        assert_eq!(
            k("mutation { createPullRequest(input: {}) { pullRequest { id } } }"),
            Kind::Change
        );
        assert_eq!(
            k("mutation { updateRepository(input: {}) { clientMutationId } }"),
            Kind::Money
        );
        assert_eq!(
            k("mutation { x: updateRepository(input: {}) { clientMutationId } }"),
            Kind::Money
        );
        assert_eq!(
            k("mutation { a: addComment(input: {}) { c } b: updateRepository(input: {}) { c } }"),
            Kind::Money
        );
        assert_eq!(
            k("mutation { ...F } fragment F on Mutation { addComment { c } }"),
            Kind::Money,
            "unread"
        );
        assert_eq!(k("{ repository { updateRepository } }"), Kind::Read);
        // Unreadable, with such a list: always asks; without one, a change.
        let persisted = serde_json::json!({ "extensions": {} }).to_string();
        assert_eq!(
            kind(
                &e,
                "POST",
                "/graphql",
                None,
                None,
                Some(persisted.as_bytes()),
                None
            ),
            Kind::Money
        );
        let plain = graphql_entry(&[]);
        assert_eq!(
            kind(
                &plain,
                "POST",
                "/graphql",
                None,
                None,
                Some(persisted.as_bytes()),
                None
            ),
            Kind::Change
        );
        // **Held on the money entry, passed on the other** (#2039).
        let under_default = |e: &Entry| {
            verdict(
                Rule::default(),
                kind(
                    e,
                    "POST",
                    "/graphql",
                    None,
                    None,
                    Some(persisted.as_bytes()),
                    None,
                ),
            )
        };
        assert_eq!(under_default(&e), Verdict::Hold(Kind::Money));
        assert_eq!(under_default(&plain), Verdict::Pass);
        assert_eq!(
            kind(&e, "POST", "/graphql", None, None, None, None),
            Kind::Money,
            "too big to read"
        );
    }

    /// **GraphQL's path is matched as a route is** (#1527 S12): in any case,
    /// on either view of an escaped `/`, and, for what only tightens, with
    /// an extension or a namespace (`graphql.json`). There a query is a read
    /// only where its method says so too; a mutation that always asks does,
    /// and a query naming others' writing marks the turn.
    #[test]
    fn the_graphql_path_matches_as_a_route_does() {
        let body = |q: &str| serde_json::json!({ "query": q }).to_string();
        let read = body("{ viewer { id } }");
        let change = body("mutation { addStar(input: {}) { c } }");
        let asks = body("mutation { updateRepository(input: {}) { c } }");
        let e = graphql_entry(&["GRAPHQL updateRepository"]);
        let post = |p: &str, b: &str| kind(&e, "POST", p, None, None, Some(b.as_bytes()), None);
        for p in ["/graphql", "/GRAPHQL", "/GraphQL/"] {
            assert_eq!(post(p, &read), Kind::Read, "{p}");
            assert_eq!(post(p, &change), Kind::Change, "{p}");
            assert_eq!(post(p, &asks), Kind::Money, "{p}");
        }
        for p in ["/graphql.json", "/GRAPHQL.json", "/v1.graphql"] {
            assert_eq!(post(p, &read), Kind::Change, "{p}: only tightens");
            assert_eq!(post(p, &change), Kind::Change, "{p}");
            assert_eq!(post(p, &asks), Kind::Money, "{p}");
        }
        let get = |p: &str, q: &str| kind(&e, "GET", p, Some(q), None, None, None);
        assert_eq!(get("/graphql.json", "query=%7B+a+%7D"), Kind::Read);
        assert_eq!(
            get("/graphql.json", "query=mutation+%7B+updateRepository+%7D"),
            Kind::Money
        );
        assert_eq!(
            get("/GRAPHQL", "query=mutation+%7B+addStar+%7D"),
            Kind::Change
        );
        // **An escaped `/`, read both ways**: a read only where both are.
        let mut nested = graphql_entry(&["GRAPHQL updateRepository"]);
        nested.graphql = Some("/api/graphql".into());
        let nk = |p: &str, b: &str| kind(&nested, "POST", p, None, None, Some(b.as_bytes()), None);
        assert_eq!(nk("/api/graphql", &read), Kind::Read);
        assert_eq!(nk("/api%2Fgraphql", &read), Kind::Change);
        assert_eq!(nk("/api%2Fgraphql", &asks), Kind::Money);
        // Not its path: what its method says.
        assert_eq!(post("/graphqlx", &asks), Kind::Change);
        assert_eq!(post("/graphql/x", &asks), Kind::Change);
        // **Others' writing on it marks the turn.**
        let mut o = entry(Rule::Free);
        o.others_writing = vec!["GRAPHQL issue".into()];
        let issue = body("{ repository { issue(number: 7) { title } } }");
        for p in ["/graphql", "/GRAPHQL", "/graphql.json"] {
            assert!(
                reads_others(&o, "POST", p, None, None, Some(issue.as_bytes())),
                "{p}"
            );
        }
    }

    #[test]
    fn a_graphql_ask_is_a_name() {
        assert_eq!(
            graphql_ask("GRAPHQL updateRepository"),
            Some(Ok("updateRepository"))
        );
        assert!(graphql_ask("POST /x").is_none());
        for bad in ["GRAPHQL update-repo", "GRAPHQL ", "GRAPHQL 1a"] {
            assert!(matches!(graphql_ask(bad), Some(Err(_))), "{bad}");
        }
    }

    /// Deploy's notes on #1364: N1 an override header, N2 `.json` and `;`,
    /// N3 a GET with no query or more than one.
    #[test]
    fn overrides_extensions_path_parameters_and_every_query() {
        let e = entry(Rule::Free);
        let k = |m: &str, p: &str, o: Option<&str>| kind(&e, m, p, None, None, None, o);
        assert_eq!(k("GET", "/user", Some("DELETE")), Kind::Change);
        assert_eq!(k("GET", "/user", Some("GET")), Kind::Change, "never a read");
        assert_eq!(k("GET", "/repos/a/b/keys", Some("post")), Kind::Money);
        assert_eq!(k("GET", "/repos/a/b/keys", Some("GET, POST")), Kind::Money);
        assert_eq!(
            k("POST", "/user/keys", Some("GET")),
            Kind::Money,
            "the method sent"
        );
        assert_eq!(
            k("POST", "/search", Some("x-y")),
            Kind::Change,
            "a read, overridden"
        );
        assert_eq!(
            k("POST", "/search.json", None),
            Kind::Change,
            "no .ext for a read"
        );
        assert_eq!(k("POST", "/user/keys.json", None), Kind::Money);
        assert_eq!(k("POST", "/repos/a/b/KEYS.xml", None), Kind::Money);
        assert_eq!(k("POST", "/user/keysx", None), Kind::Change, "another word");
        assert_eq!(k("POST", "/user/keys;x", None), Kind::Money);
        assert_eq!(k("GET", "/user;x", None), Kind::Change);
        let g = |q: Option<&str>| kind(&e, "GET", "/graphql", q, None, None, None);
        assert_eq!(g(None), Kind::Change, "an APQ hash: unread");
        assert_eq!(g(Some("extensions=%7B%7D")), Kind::Change);
        assert_eq!(
            g(Some("query=%7B+a+%7D&query=mutation+%7B+b+%7D")),
            Kind::Change
        );
        assert_eq!(g(Some("query=%7B+a+%7D")), Kind::Read);
    }

    /// **`gh`'s own mutations stay free** under a list like GitHub's
    /// (deploy's G1 on #1364), as `gh` and its GraphQL library write them.
    #[test]
    fn ghs_own_mutations_stay_free() {
        let e = graphql_entry(&[
            "GRAPHQL updateRepository",
            "GRAPHQL archiveRepository",
            "GRAPHQL deleteBranchProtectionRule",
        ]);
        for q in [
            "mutation PullRequestCreate($input:CreatePullRequestInput!){createPullRequest(input: $input){pullRequest{id,url}}}",
            "mutation PullRequestMerge($input: MergePullRequestInput!) { mergePullRequest(input: $input) { clientMutationId } }",
            "mutation CommentCreate($input: AddCommentInput!) { addComment(input: $input) { commentEdge { node { url } } } }",
            "mutation PullRequestUpdate($input:UpdatePullRequestInput!){updatePullRequest(input:$input){pullRequest{...on PullRequest{id}}}}",
        ] {
            let body = serde_json::json!({ "query": q, "variables": { "input": {} } }).to_string();
            let k = kind(&e, "POST", "/graphql", None, Some("application/json"), Some(body.as_bytes()), None);
            assert_eq!(k, Kind::Change, "{q}");
        }
    }

    /// **An AWS operation in a list**: its service or `*`, and a name that
    /// may start or end with `*`; anything else is written wrong, and a
    /// route or a `GRAPHQL` field isn't one.
    #[test]
    fn an_operation_is_written_op_service_colon_name() {
        for ok in [
            "OP iam:CreateAccessKey",
            "OP *:Describe*",
            "OP *:*Policy*",
            "OP iam:*",
            "OP ec2-instance-connect:*",
            "OP *:*Permission",
        ] {
            assert!(op_pattern(ok).unwrap().is_ok(), "{ok}");
        }
        for bad in [
            "OP iam",
            "OP IAM:CreateUser",
            "OP iam:Create-User",
            "OP iam:Create*User",
            "OP iam:",
            "OP :x",
            "OP iam:a:b",
        ] {
            assert!(op_pattern(bad).unwrap().is_err(), "{bad}");
        }
        for not in ["OPTIONS /x", "GRAPHQL x", "POST /", "OPx iam:A"] {
            assert!(op_pattern(not).is_none(), "{not}");
        }
        let p = |s: &str| op_pattern(s).unwrap().unwrap();
        assert!(p("OP *:Describe*").matches("ec2", "describeinstances"));
        assert!(p("OP *:*Policy*").matches("kms", "PutKeyPolicy"));
        assert!(p("OP *:*Policy").matches("iam", "AttachRolePolicy"));
        assert!(!p("OP *:*Policy").matches("iam", "PolicyX"));
        assert!(p("OP iam:*").matches("IAM", "CreateUser"));
        assert!(!p("OP iam:*").matches("sts", "AssumeRole"));
        assert!(!p("OP sts:GetSessionToken").matches("sts", "GetSessionTokens"));
    }

    /// An AWS entry's lists, as the catalog's has them in small.
    fn aws(rule: Rule) -> Entry {
        let mut e = entry(rule);
        e.sigv4 = Some(crate::protocol::SigV4 {
            key_id: "AKIDEXAMPLE".into(),
        });
        e.graphql = None;
        e.reads = vec![
            "OP *:Describe*".into(),
            "OP *:Get*".into(),
            "OP *:List*".into(),
        ];
        e.changes = vec!["OP secretsmanager:GetSecretValue".into()];
        e.money = vec![
            "PUT /**?policy".into(),
            "OP sts:GetSessionToken".into(),
            "OP iam:*".into(),
            "OP *:*Policy*".into(),
        ];
        e
    }

    /// **By its operation, where AWS reads it** (step 18c, part 2): a whole
    /// name first, whatever the reads; then the reads; then a family that
    /// always asks; anything else a change.
    #[test]
    fn an_operation_is_ruled_whole_names_then_reads_then_families() {
        let e = aws(Rule::Free);
        assert_eq!(by_operation(&e, "ec2", "DescribeInstances"), Kind::Read);
        assert_eq!(by_operation(&e, "ec2", "TerminateInstances"), Kind::Change);
        assert_eq!(by_operation(&e, "sts", "GetCallerIdentity"), Kind::Read);
        assert_eq!(by_operation(&e, "sts", "GetSessionToken"), Kind::Money);
        assert_eq!(
            by_operation(&e, "secretsmanager", "GetSecretValue"),
            Kind::Change
        );
        assert_eq!(by_operation(&e, "iam", "ListUsers"), Kind::Read);
        assert_eq!(by_operation(&e, "iam", "CreateAccessKey"), Kind::Money);
        assert_eq!(by_operation(&e, "kms", "GetKeyPolicy"), Kind::Read);
        assert_eq!(by_operation(&e, "kms", "PutKeyPolicy"), Kind::Money);
    }

    /// **Where AWS reads a name it rules; anywhere else it only tightens**,
    /// and never below what always asks by its route.
    #[test]
    fn a_name_loosens_only_where_aws_reads_it() {
        use crate::aws::{Named, Op};
        let e = aws(Rule::Free);
        let named = |by_name: bool, service: &str, op: Op| Named {
            service: Some(service.into()),
            by_name,
            op,
        };
        let one = |s: &str| Op::One(s.into());
        let w = |k: Kind, n: &Named| with_operation(&e, k, Some(n));
        // Where AWS reads it: a POST that reads, a GET that changes.
        assert_eq!(
            w(Kind::Change, &named(true, "ec2", one("DescribeInstances"))),
            Kind::Read
        );
        assert_eq!(
            w(Kind::Read, &named(true, "ec2", one("TerminateInstances"))),
            Kind::Change
        );
        assert_eq!(w(Kind::Read, &named(true, "ec2", Op::Unnamed)), Kind::Money);
        assert_eq!(
            w(
                Kind::Change,
                &named(true, "ec2", Op::Several(vec!["A".into(), "B".into()]))
            ),
            Kind::Money
        );
        assert_eq!(
            w(Kind::Money, &named(true, "ec2", one("DescribeInstances"))),
            Kind::Money,
            "never below its route"
        );
        // Anywhere else: only tighter.
        assert_eq!(
            w(Kind::Change, &named(false, "lambda", one("DescribeTable"))),
            Kind::Change
        );
        assert_eq!(
            w(
                Kind::Read,
                &named(false, "elasticbeanstalk", one("TerminateEnvironment"))
            ),
            Kind::Change
        );
        assert_eq!(
            w(Kind::Read, &named(false, "s3", one("DescribeX"))),
            Kind::Read
        );
        assert_eq!(w(Kind::Read, &named(false, "s3", Op::Unnamed)), Kind::Read);
        assert_eq!(
            w(Kind::Change, &named(false, "iam", one("CreateUser"))),
            Kind::Money
        );
        // **Not a SigV4 entry's**: names mean nothing.
        let mut token = e.clone();
        token.sigv4 = None;
        assert_eq!(
            with_operation(
                &token,
                Kind::Read,
                Some(&named(true, "ec2", one("TerminateInstances")))
            ),
            Kind::Read
        );
        // Others' writing, by name, where AWS reads it.
        let mut e = e;
        e.others_writing = vec!["OP sqs:ReceiveMessage".into()];
        assert!(reads_others_by_operation(
            &e,
            &named(true, "sqs", one("ReceiveMessage"))
        ));
        assert!(!reads_others_by_operation(
            &e,
            &named(true, "sqs", one("SendMessage"))
        ));
        assert!(!reads_others_by_operation(
            &e,
            &named(false, "sqs", one("ReceiveMessage"))
        ));
        assert!(reads_others_by_operation(
            &e,
            &named(true, "sqs", Op::Several(vec!["?".into()]))
        ));
    }
}
