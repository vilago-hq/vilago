//! **Reporting a bug in vilago itself** (#2078;
//! `docs/designs/2026-11-29-report-a-bug.md`, PR 1): which repo it goes to,
//! the filter a report passes before its person reads it, the footer the
//! harness writes under it, and the prefilled new-issue link for a person
//! who files it from their own browser.
//!
//! **The filter refuses what's surely private and flags what might be**
//! (Yuki's decision 3). It catches the slips an agent makes by pasting: an
//! address, a number, a key, a path, a host of this install's. It can't catch
//! a private thing said in plain words, so the card still asks the person to
//! read it all.

/// **The issue repo, from launch** (#487; Yuki's decision 1): vilago's public
/// tracker. Until launch it was a private repo, so no install could file in
/// public before Yuki's go, whatever its config said or lost; the release
/// Yuki said launch with changed this one line. An install can still name its
/// own repo, `[issues] repo`.
pub const ISSUE_REPO: &str = "vilago-hq/vilago";

/// The longest title, in characters, on one line.
pub const TITLE_MAX: usize = 200;
/// **The longest body**, in characters: a mail's (#469), which the card
/// shows whole.
pub const BODY_MAX: usize = 20_000;
/// **How many reports an agent asks to file in a day** (Yuki's decision 4),
/// counted when the card is put up.
pub const ASKS_A_DAY: usize = 3;
/// **The longest prefilled link, in bytes**: GitHub took 6,500 bytes of
/// body and failed from 7,000 (MEASURED 29 Nov with curl, the plan's table),
/// so 6,000 leaves room.
pub const LINK_MAX: usize = 6_000;
/// What a body cut to fit the link ends with.
pub const CUT: &str = "(cut: the rest is in our chat)";

/// **Whether `s` names a GitHub repo**, `owner/name`: an owner of up to 39
/// letters, digits and single hyphens, and a name of up to 100 letters,
/// digits, `.`, `_` and `-`, neither `.` nor `..`.
pub fn repo_ok(s: &str) -> bool {
    let Some((owner, name)) = s.split_once('/') else {
        return false;
    };
    let owner_ok = !owner.is_empty()
        && owner.len() <= 39
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && !owner.contains("--");
    let name_ok = !name.is_empty()
        && name.len() <= 100
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    owner_ok && name_ok
}

/// **What's private to this install, as the filter looks for it**: the
/// harness fills it in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Private {
    /// Paths of its own: `VILAGO_HOME`, refused.
    pub paths: Vec<String>,
    /// Its own host names: its chat relays, the machine's name. Refused.
    pub hosts: Vec<String>,
    /// The display names of the people on it. Flagged.
    pub names: Vec<String>,
}

/// **What the filter found in a report.**
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Screened {
    /// Each thing that stops it, in words that say what to write instead.
    pub refused: Vec<String>,
    /// Each thing its person should look at, for the card.
    pub flags: Vec<String>,
}

impl Screened {
    fn refuse(&mut self, s: String) {
        if !self.refused.contains(&s) {
            self.refused.push(s);
        }
    }
    fn flag(&mut self, s: String) {
        if !self.flags.contains(&s) {
            self.flags.push(s);
        }
    }
}

/// The documentation addresses an example may use, and the loopback one.
fn ip_is_an_example(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            v4.is_loopback()
                || v4.is_unspecified()
                || (a, b, c) == (192, 0, 2)
                || (a, b, c) == (198, 51, 100)
                || (a, b, c) == (203, 0, 113)
        }
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            v6.is_loopback() || v6.is_unspecified() || (s[0], s[1]) == (0x2001, 0x0db8)
        }
    }
}

/// Whether an email address's domain is a reserved example one.
fn domain_is_an_example(domain: &str) -> bool {
    let d = domain.to_ascii_lowercase();
    ["example.com", "example.org", "example.net"]
        .iter()
        .any(|e| d == *e || d.ends_with(&format!(".{e}")))
}

fn is_local_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-')
}

fn is_host_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '-')
}

/// **Each email address in `text`**, and each `@name` that isn't one.
fn addresses_and_mentions(text: &str) -> (Vec<String>, Vec<String>) {
    let chars: Vec<char> = text.chars().collect();
    let (mut addresses, mut mentions) = (Vec::new(), Vec::new());
    for (i, &c) in chars.iter().enumerate() {
        if c != '@' {
            continue;
        }
        let mut l = i;
        while l > 0 && is_local_char(chars[l - 1]) {
            l -= 1;
        }
        let mut r = i + 1;
        while r < chars.len() && is_host_char(chars[r]) {
            r += 1;
        }
        let local: String = chars[l..i].iter().collect();
        let domain: String = chars[i + 1..r]
            .iter()
            .collect::<String>()
            .trim_end_matches(['.', '-'])
            .to_string();
        let tld_ok = domain
            .rsplit_once('.')
            .is_some_and(|(_, tld)| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()));
        if !local.is_empty() && tld_ok {
            addresses.push(format!("{local}@{domain}"));
        } else if local.is_empty() {
            let name: String = chars[i + 1..]
                .iter()
                .take_while(|c| c.is_ascii_alphanumeric() || **c == '-')
                .collect();
            if !name.is_empty() && name.len() <= 39 {
                mentions.push(format!("@{name}"));
            }
        }
    }
    (addresses, mentions)
}

/// **Each run of digits, separators and `+` in `text` that reads as a
/// phone number**: 7 to 15 digits in two groups or more (or after a `+`),
/// no group longer than 8 (but after a `+`, one run), and not a date, a
/// time or a dotted version.
fn phone_numbers(text: &str) -> Vec<String> {
    let is_part = |c: char| c.is_ascii_digit() || matches!(c, '+' | ' ' | '-' | '.' | '(' | ')');
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let starts = chars[i].is_ascii_digit() || chars[i] == '+' || chars[i] == '(';
        let after_word = i > 0 && chars[i - 1].is_alphanumeric();
        if !starts || after_word {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < chars.len() && is_part(chars[j]) {
            j += 1;
        }
        let run: String = chars[i..j].iter().collect();
        let run = run.trim_end_matches([' ', '-', '.', '(']).to_string();
        // What follows the run itself, once its trailing separators are off.
        let end = i + run.chars().count();
        let before_word = end < chars.len() && chars[end].is_alphanumeric();
        i = j.max(i + 1);
        if before_word {
            continue;
        }
        let groups: Vec<&str> = run
            .split(|c: char| !c.is_ascii_digit())
            .filter(|g| !g.is_empty())
            .collect();
        let digits: usize = groups.iter().map(|g| g.len()).sum();
        let plus = run.starts_with('+');
        let seps: String = run
            .chars()
            .filter(|c| !c.is_ascii_digit() && *c != '+')
            .collect();
        // A dotted run is a version or an address, but for a dotted 3-3-4
        // number (j2's nit on #2092: `555.123.4567`).
        let dotted_only = !seps.is_empty()
            && seps.chars().all(|c| c == '.')
            && groups.iter().map(|g| g.len()).collect::<Vec<_>>() != [3, 3, 4];
        let date = groups.windows(3).any(|w| {
            w[0].len() == 4
                && w[1].len() == 2
                && w[2].len() == 2
                && run.contains(&format!("{}-{}-{}", w[0], w[1], w[2]))
        });
        if (7..=15).contains(&digits)
            && (groups.len() >= 2 || plus)
            // A `+` and one run of digits is an international number written
            // whole: `+4930123456`.
            && (groups.iter().all(|g| g.len() <= 8) || (plus && groups.len() == 1))
            && !date
            && !dotted_only
        {
            out.push(run.trim().to_string());
        }
    }
    out
}

/// **Each word of `text`**, split on spaces and the punctuation around a
/// word: what IP addresses, keys and links are read from.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '"' | '\'' | '`' | '<' | '>'))
        .map(|w| w.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '*')))
        .filter(|w| !w.is_empty())
}

/// **[`words`], split at `=` and `:` too**: what keys are read from, so
/// `GITHUB_TOKEN=ghp_…` and `key:sk-ant-…` are each a key (j2's review of
/// #2092, 4).
pub fn key_words(text: &str) -> impl Iterator<Item = &str> {
    words(text)
        .flat_map(|w| w.split(['=', ':']))
        .filter(|w| !w.is_empty())
}

/// **Each IP address in `text`** that isn't an example's (j2's review of
/// #2092, 5): every maximal run of hex digits, `:` and `.`, wherever it sits
/// -- after `peer=` or `host:`, before `/24` or a port, inside a link -- read
/// whole, then without a last `:port`.
fn ip_addresses(text: &str) -> Vec<String> {
    let in_run = |c: char| c.is_ascii_hexdigit() || c == ':' || c == '.';
    let mut out = Vec::new();
    let mut runs: Vec<String> = Vec::new();
    let mut run = String::new();
    for c in text.chars().chain(std::iter::once(' ')) {
        if in_run(c) {
            run.push(c);
        } else if !run.is_empty() {
            runs.push(std::mem::take(&mut run));
        }
    }
    for r in runs {
        let r = r.trim_start_matches('.').trim_end_matches('.');
        // A leading `:` is a `host:` before it; a single one, never `::`.
        let r = if r.starts_with(':') && !r.starts_with("::") {
            &r[1..]
        } else {
            r
        };
        let port_off = r
            .rsplit_once(':')
            .filter(|(_, p)| !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()))
            .map(|(a, _)| a);
        let found = std::iter::once(r)
            .chain(port_off)
            .find_map(|c| c.parse::<std::net::IpAddr>().ok());
        if let Some(ip) = found {
            if !ip_is_an_example(ip) && !out.contains(&ip.to_string()) {
                out.push(ip.to_string());
            }
        }
    }
    out
}

/// **Each tailnet name in `text`**, `*.ts.net` (j2's review of #2092, 5).
fn tailnet_names(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for w in words(text) {
        let host = w
            .split("://")
            .last()
            .unwrap_or(w)
            .split(['/', '?', '#', ':', '@'])
            .find(|h| h.to_ascii_lowercase().ends_with(".ts.net"))
            .map(|h| h.trim_end_matches('.').to_ascii_lowercase());
        if let Some(h) = host {
            if !out.contains(&h) {
                out.push(h);
            }
        }
    }
    out
}

/// **A character that draws as nothing** (j2's review of #2092, 1): tag
/// characters, zero-width ones and joiners, bidi controls, variation
/// selectors, fillers and private use. Text with one in it could carry what
/// the card doesn't show.
pub fn invisible(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x034F | 0x061C | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x180B..=0x180F
        | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0F
        | 0xFEFF | 0xFFA0 | 0xFFF0..=0xFFF8 | 0xE000..=0xF8FF | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A | 0xE0000..=0xE007F | 0xE0100..=0xE01EF | 0xF0000..=0xFFFFD
        | 0x100000..=0x10FFFD)
}

/// **The invisible characters in `text`**, as `U+XXXX`, each once, at most
/// five.
fn invisibles(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in text.chars().filter(|c| invisible(*c)) {
        let u = format!("U+{:04X}", c as u32);
        if !out.contains(&u) && out.len() < 5 {
            out.push(u);
        }
    }
    out
}

/// **Each key-shaped word in `text`**, by the start providers give theirs,
/// and vilago's own placeholders.
fn keys(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let tail = |s: &str, chars: &dyn Fn(char) -> bool| s.chars().take_while(|c| chars(*c)).count();
    let alnum = |c: char| c.is_ascii_alphanumeric();
    let token = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let upper = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit();
    for w in key_words(text) {
        let shape = if let Some(r) = ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"]
            .iter()
            .find_map(|p| w.strip_prefix(p))
        {
            tail(r, &alnum) >= 20
        } else if let Some(r) = w.strip_prefix("github_pat_") {
            tail(r, &token) >= 20
        } else if let Some(r) = w.strip_prefix("sk-") {
            tail(r, &token) >= 16
        } else if let Some(r) = ["xoxa-", "xoxb-", "xoxp-", "xoxr-", "xoxs-"]
            .iter()
            .find_map(|p| w.strip_prefix(p))
        {
            tail(r, &token) >= 10
        } else if let Some(r) = w.strip_prefix("AKIA") {
            tail(r, &upper) >= 16
        } else {
            false
        };
        if shape {
            out.push(format!("{}…", w.chars().take(6).collect::<String>()));
        }
    }
    if text.contains("-----BEGIN") {
        out.push("-----BEGIN".into());
    }
    if text.contains(crate::ponto::PLACEHOLDER) {
        out.push(crate::ponto::PLACEHOLDER.into());
    }
    out
}

/// **Each run of 32 or more key-like characters**, hex or base64, with both
/// letters and digits: a key, or a hash.
fn long_runs(text: &str) -> Vec<String> {
    let in_run = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-');
    let mut out = Vec::new();
    for w in words(text) {
        // Not a link, whose path is read as a link.
        if w.contains("://") {
            continue;
        }
        let mut run = String::new();
        for c in w.chars().chain(std::iter::once(' ')) {
            if in_run(c) {
                run.push(c);
                continue;
            }
            let both = run.chars().any(|c| c.is_ascii_digit())
                && run.chars().any(|c| c.is_ascii_alphabetic());
            if run.len() >= 32 && both {
                out.push(format!("{}…", run.chars().take(8).collect::<String>()));
            }
            run.clear();
        }
    }
    out
}

/// **Each link in `text` to anywhere but GitHub and vilago.dev**, by host.
fn other_links(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for w in words(text) {
        let Some(rest) = w
            .strip_prefix("https://")
            .or_else(|| w.strip_prefix("http://"))
        else {
            continue;
        };
        let host = rest
            .split(['/', '?', '#', ':'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let ours = ["github.com", "vilago.dev"]
            .iter()
            .any(|h| host == *h || host.ends_with(&format!(".{h}")));
        if !host.is_empty() && !ours {
            out.push(host);
        }
    }
    out
}

/// Whether `needle` is in `hay` as a whole word, ignoring case.
fn has_word(hay: &str, needle: &str) -> bool {
    let (hay, needle) = (hay.to_lowercase(), needle.to_lowercase());
    if needle.is_empty() {
        return false;
    }
    let bounded = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
    hay.match_indices(&needle).any(|(at, _)| {
        bounded(hay[..at].chars().next_back()) && bounded(hay[at + needle.len()..].chars().next())
    })
}

/// **A report's title and body, screened** (the plan's section 3).
pub fn screen(title: &str, body: &str, private: &Private) -> Screened {
    let text = format!("{title}\n{body}");
    let mut s = Screened::default();
    let hidden = invisibles(&text);
    if !hidden.is_empty() {
        s.refuse(format!(
            "characters that show as nothing ({}): your person couldn't read what they say on \
             the card, so take them out",
            hidden.join(", ")
        ));
    }
    let (addresses, mentions) = addresses_and_mentions(&text);
    for a in addresses {
        let domain = a.rsplit_once('@').map_or("", |(_, d)| d);
        if !domain_is_an_example(domain) {
            s.refuse(format!(
                "an email address ({a}): say whose it is instead, such as \"a contact's address\""
            ));
        }
    }
    for p in phone_numbers(&text) {
        s.refuse(format!(
            "what looks like a phone number ({p}): leave it out, or say \"a phone number\""
        ));
    }
    for ip in ip_addresses(&text) {
        s.refuse(format!(
            "an IP address ({ip}): say what it is instead, such as \"the machine's address\", or \
             use 192.0.2.1"
        ));
    }
    for t in tailnet_names(&text) {
        s.refuse(format!(
            "a tailnet name ({t}): say \"a machine on the person's network\" instead"
        ));
    }
    for k in keys(&text) {
        s.refuse(format!(
            "what looks like a key or token ({k}): never put one in a report"
        ));
    }
    for p in ["/home/", "/Users/"]
        .iter()
        .map(|p| p.to_string())
        .chain(private.paths.iter().filter(|p| p.len() > 1).cloned())
    {
        if text.contains(&p) {
            s.refuse(format!(
                "a path under someone's home ({p}): say \"a file in my workspace\" or name only \
                 the file"
            ));
        }
    }
    for h in private
        .hosts
        .iter()
        .filter(|h| h.contains('.') || h.len() >= 4)
    {
        if has_word(&text, h) {
            s.refuse(format!(
                "a host name of this install's ({h}): say \"this install's chat relay\" or \"the \
                 machine\" instead"
            ));
        }
    }
    if text.lines().any(|l| l.trim_start().starts_with('>')) {
        s.flag("a quoted line, which may be from a chat or a mail".into());
    }
    for n in private.names.iter().filter(|n| n.chars().count() >= 3) {
        if has_word(&text, n) {
            s.flag(format!("the name {n}, a person on this install"));
        }
    }
    for m in mentions {
        s.flag(format!("{m}, which notifies that GitHub user"));
    }
    for h in other_links(&text) {
        s.flag(format!("a link to {h}"));
    }
    for r in long_runs(&text) {
        s.flag(format!(
            "a long run of letters and digits ({r}), which may be a key"
        ));
    }
    s
}

/// Only new issues on the public tracker use Vilago's bug form. The
/// container tells us nothing about its host or how it was installed.
#[derive(Clone, Copy)]
pub enum Footer {
    Plain,
    BugForm { built_from_source: bool },
}

const VERSION: &str = "### Vilago version\n\n";
const SOURCE: &str = "\n\n### How it was installed\n\nBuilt from source";

/// What the harness writes under the draft, on the card and in the post.
pub fn footer(
    version: &str,
    commit: &str,
    runtime: &str,
    model: &str,
    at: u64,
    style: Footer,
) -> String {
    let when = chrono::DateTime::from_timestamp(at as i64, 0)
        .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| at.to_string());
    let version = format!("vilago {version}, commit {commit}");
    let details = format!(
        "runtime {runtime}, model {model} · {when} UTC · filed by an agent through report_bug"
    );
    match style {
        Footer::Plain => format!("---\n{version} · {details}"),
        Footer::BugForm { built_from_source } => {
            let install = if built_from_source { SOURCE } else { "" };
            format!("{VERSION}{version}{install}\n\n---\n{details}")
        }
    }
}

/// The three answers in the public bug form, in order. Never silently
/// discard a preamble or merge a fourth section into a different field.
pub fn sections(body: &str) -> Option<(&str, &str, &str)> {
    let mut parts = body.strip_prefix("### ")?.split("\n### ");
    let mut answer = |label: &str| {
        let (heading, value) = parts.next()?.split_once('\n')?;
        let value = value.trim();
        (heading.trim_end() == label && !value.is_empty()).then_some(value)
    };
    let steps = answer("What you did")?;
    let expected = answer("What you expected")?;
    let actual = answer("What happened")?;
    parts.next().is_none().then_some((steps, expected, actual))
}

/// Use the field ids in .github/ISSUE_TEMPLATE/bug_report.yml. A card
/// keeps its exact footer across upgrades, so an old one gets a plain
/// link too. GitHub documents text prefills. Offer the known install
/// option as well, leaving both required dropdowns for the person to check.
fn form_link(title: &str, body: &str, footer: &str) -> Option<String> {
    let (steps, expected, actual) = sections(body)?;
    let (version, details) = footer.strip_prefix(VERSION)?.split_once("\n\n---\n")?;
    let (version, install) = match version.strip_suffix(SOURCE) {
        Some(version) => (version, "&install=Built%20from%20source"),
        None => (version, ""),
    };
    if version.contains('\n') {
        return None;
    }
    Some(format!(
        "https://github.com/{ISSUE_REPO}/issues/new?title={}&template=bug_report.yml\
         &version={}{install}&steps={}&expected={}&actual={}",
        encoded(title),
        encoded(version),
        encoded(steps),
        encoded(expected),
        encoded(&format!("{actual}\n\n---\n{details}"))
    ))
}

/// **`s` as a URL's query value**: every byte but the unreserved ones,
/// percent-encoded.
fn encoded(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The public bug form when it fits, otherwise a plain new issue.
/// Both carry the title, draft and footer within the same byte limit.
pub fn new_issue_link(repo: &str, title: &str, body: &str, footer: &str) -> String {
    new_issue_link_cut(repo, title, body, footer).0
}

/// **The largest `k` in `1..n` for which `fits(k)`**, where it's monotone:
/// what fits for `k` fits for less. `None` when not even 1 does.
fn most(n: usize, fits: impl Fn(usize) -> bool) -> Option<usize> {
    let (mut lo, mut hi) = (0usize, n.saturating_sub(1));
    if hi == 0 || !fits(1) {
        return None;
    }
    lo += 1;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    Some(lo)
}

/// **[`new_issue_link`], and whether its body was cut** (j2's review of
/// #2092, 3), so a person can be given the whole text another way. Cut at
/// a line where it can be, else at a word, so one long line isn't cut to
/// nothing.
pub fn new_issue_link_cut(repo: &str, title: &str, body: &str, footer: &str) -> (String, bool) {
    // Never cut a required field out of the form. Fall back to the
    // plain draft first, then use the same line and word limits as before.
    if repo == ISSUE_REPO {
        if let Some(link) = form_link(title, body, footer).filter(|l| l.len() <= LINK_MAX) {
            return (link, false);
        }
    }
    let link = |body: &str| {
        format!(
            "https://github.com/{repo}/issues/new?title={}&body={}",
            encoded(title),
            encoded(&format!("{body}\n\n{footer}"))
        )
    };
    let whole = link(body);
    if whole.len() <= LINK_MAX {
        return (whole, false);
    }
    let cut_to = |kept: String| link(format!("{kept}\n\n{CUT}").trim_start());
    let lines: Vec<&str> = body.lines().collect();
    if let Some(keep) = most(lines.len(), |k| {
        cut_to(lines[..k].join("\n")).len() <= LINK_MAX
    }) {
        return (cut_to(lines[..keep].join("\n")), true);
    }
    let words: Vec<&str> = body.split(' ').collect();
    if let Some(keep) = most(words.len(), |k| {
        cut_to(words[..k].join(" ")).len() <= LINK_MAX
    }) {
        return (cut_to(words[..keep].join(" ")), true);
    }
    let only = cut_to(String::new());
    if only.len() <= LINK_MAX {
        return (only, true);
    }
    // Not even the title and the footer fit: the title alone, cut.
    let mut t: String = title.to_string();
    loop {
        let l = format!(
            "https://github.com/{repo}/issues/new?title={}&body={}",
            encoded(&t),
            encoded(CUT)
        );
        if l.len() <= LINK_MAX || t.is_empty() {
            return (l, true);
        }
        t.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn private() -> Private {
        Private {
            paths: vec!["/srv/vilago-home".into()],
            hosts: vec!["chat.example-relay.org".into(), "base".into()],
            names: vec!["Yuki".into(), "Mia".into()],
        }
    }

    fn refused(body: &str) -> Vec<String> {
        screen("A card never comes", body, &private()).refused
    }

    fn flags(body: &str) -> Vec<String> {
        screen("A card never comes", body, &private()).flags
    }

    #[test]
    fn a_repo_is_owner_and_name() {
        for ok in ["someone/example", "vilago-hq/vilago", "a-b/c.d_e"] {
            assert!(repo_ok(ok), "{ok}");
        }
        for bad in [
            "",
            "hiroyuki",
            "/vilago",
            "hiroyuki/",
            "-a/b",
            "a--b/c",
            "a/..",
            "a/b/c",
            "a/b c",
            "https://github.com/a/b",
        ] {
            assert!(!repo_ok(bad), "{bad}");
        }
        assert!(repo_ok(ISSUE_REPO));
    }

    /// **From launch, the public repo** (#487; Yuki's decision 1): pinned, so
    /// a change to it is a decision made in a release, on purpose. Before
    /// launch it was a private repo.
    #[test]
    fn the_built_in_repo_is_the_public_one_from_launch() {
        assert_eq!(ISSUE_REPO, "vilago-hq/vilago");
    }

    /// **A clean report passes**, and the examples' addresses, the
    /// documentation IPs, a date, a time, a version, an issue number and a
    /// commit pass with it. The positive control for every refusal below.
    #[test]
    fn a_clean_report_has_nothing_refused_or_flagged() {
        let body = "What happened: I tapped Make a signing key and no card came.\n\
                    Steps: open Setup, tap it twice. Expected: one answer.\n\
                    It began on 2026-11-29 at 20:11, on vilago 0.6.251 and commit 7e9e0d2, \
                    after #2074. A test address is someone@example.org, and the server was \
                    192.0.2.10:8080 and [2001:db8::1]:443, or 127.0.0.1. See \
                    https://github.com/someone/example/issues/2074.";
        let s = screen(
            "A card never comes after Make a signing key",
            body,
            &private(),
        );
        assert!(s.refused.is_empty(), "{:?}", s.refused);
        assert!(s.flags.is_empty(), "{:?}", s.flags);
    }

    #[test]
    fn an_email_address_is_refused() {
        let r = refused("It came from ana.lee+x@gmail.com yesterday.");
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].contains("ana.lee+x@gmail.com"), "{r:?}");
    }

    #[test]
    fn a_phone_number_is_refused() {
        for n in [
            "+1 555 123 4567",
            "(555) 123-4567",
            "555-123-4567",
            "+4930123456",
        ] {
            let r = refused(&format!("They called from {n} twice."));
            assert_eq!(r.len(), 1, "{n}: {r:?}");
            assert!(r[0].contains("phone number"), "{n}: {r:?}");
        }
        // Not a phone number: a timestamp, a date and time, a version.
        for not in ["at 1795812345", "on 2026-11-29 20:11", "mxr 0.6.251.1"] {
            assert!(
                refused(not).iter().all(|r| !r.contains("phone")),
                "{not}: {:?}",
                refused(not)
            );
        }
    }

    #[test]
    fn an_ip_address_is_refused() {
        for (text, ip) in [
            ("It reached 100.101.42.17 and stopped.", "100.101.42.17"),
            (
                "The relay at 81.169.145.92:443 refused it.",
                "81.169.145.92",
            ),
            ("It listened on [2a01:4f8::1]:8080.", "2a01:4f8::1"),
        ] {
            let r = refused(text);
            assert_eq!(r.len(), 1, "{text}: {r:?}");
            assert!(r[0].contains(ip), "{text}: {r:?}");
        }
    }

    #[test]
    fn each_key_shape_is_refused() {
        for k in [
            "ghp_0123456789abcdefghijABCDEFGHIJ",
            "github_pat_11AAAAAAA0123456789abcdef",
            "gho_0123456789abcdefghijABCDEFGHIJ",
            "sk-proj-0123456789abcdefABCDEF",
            "xoxb-1234567890-abcdefghij",
            "AKIAABCDEFGHIJKLMNOP",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            "vilago-secret:github",
        ] {
            let r = refused(&format!("The log said {k} there."));
            assert!(r.iter().any(|r| r.contains("key or token")), "{k}: {r:?}");
        }
        // Not keys: words that start the same way.
        assert!(refused("a desk-top task-1 sk-short").is_empty());
    }

    #[test]
    fn a_path_under_a_home_is_refused() {
        for p in [
            "/home/jo/.vilago/h/yuki/j1/workspace/notes.md",
            "/Users/jo/Desktop/x",
            "/srv/vilago-home/catalog/v1.json",
        ] {
            let r = refused(&format!("It wrote {p} empty."));
            assert!(r.iter().any(|r| r.contains("path")), "{p}: {r:?}");
        }
    }

    #[test]
    fn a_host_of_the_installs_is_refused() {
        let r = refused("It went through chat.example-relay.org and hung.");
        assert!(
            r.iter().any(|r| r.contains("chat.example-relay.org")),
            "{r:?}"
        );
        let r = refused("The machine base ran out of disk.");
        assert!(r.iter().any(|r| r.contains("base")), "{r:?}");
        // Inside another word, it's no host.
        assert!(refused("The database was fine.").is_empty());
    }

    #[test]
    fn what_might_be_private_is_flagged_not_refused() {
        let cases = [
            (
                "> Can you book it for Tuesday?\nThen it failed.",
                "quoted line",
            ),
            ("Mia saw it too.", "the name Mia"),
            ("I told @octocat about it.", "@octocat"),
            (
                "The page at https://shop.example.co.uk/basket broke.",
                "shop.example.co.uk",
            ),
            (
                "It printed 9f2a4c8e0b7d16e5a3c2f1b0d9e8c7a6b5f4e3d2 and stopped.",
                "long run",
            ),
        ];
        for (body, flag) in cases {
            let s = screen("A card never comes", body, &private());
            assert!(s.refused.is_empty(), "{body}: {:?}", s.refused);
            assert!(
                s.flags.iter().any(|f| f.contains(flag)),
                "{body}: {:?}",
                s.flags
            );
        }
        // A name inside a word isn't the name.
        assert!(flags("Yukio and Mial were never here.").is_empty());
    }

    /// **What draws as nothing is refused** (j2's review of #2092, 1): a tag
    /// character, a zero-width space, a bidi control, a variation selector
    /// and private use, each named.
    #[test]
    fn invisible_characters_are_refused_by_name() {
        for (c, name) in [
            ('\u{E0041}', "U+E0041"),
            ('\u{200B}', "U+200B"),
            ('\u{202E}', "U+202E"),
            ('\u{FE0F}', "U+FE0F"),
            ('\u{E000}', "U+E000"),
            ('\u{2066}', "U+2066"),
        ] {
            let r = refused(&format!("No card came{c}."));
            assert!(
                r.iter()
                    .any(|r| r.contains("show as nothing") && r.contains(name)),
                "{name}: {r:?}"
            );
        }
        // Positive control: accents and other scripts show, and pass.
        assert!(refused("Café, naïve, Ελληνικά, 日本語.").is_empty());
    }

    /// **A key after `=` or `:` is a key** (j2's review of #2092, 4).
    #[test]
    fn a_key_after_an_equals_or_a_colon_is_refused() {
        for text in [
            format!("GITHUB_TOKEN=ghp_{}", "a".repeat(36)),
            format!("key:sk-proj-{}", "b".repeat(30)),
        ] {
            let r = refused(&text);
            assert!(
                r.iter().any(|r| r.contains("key or token")),
                "{text}: {r:?}"
            );
        }
    }

    /// **An address anywhere is an address** (j2's review of #2092, 5): after
    /// `peer=` or `host:`, before a prefix length, inside a link, and one
    /// ending in `::`; and a tailnet name.
    #[test]
    fn an_address_anywhere_and_a_tailnet_name_are_refused() {
        for (text, what) in [
            ("peer=100.101.42.17:443 dropped", "100.101.42.17"),
            ("it set host:10.0.0.5 then", "10.0.0.5"),
            ("on 10.0.0.5/24 only", "10.0.0.5"),
            ("open http://100.77.203.9:8080/ failed", "100.77.203.9"),
            ("it bound 2a01:4f8:: then", "2a01:4f8::"),
            ("reach base.tail1234.ts.net from it", "base.tail1234.ts.net"),
        ] {
            let r = refused(text);
            assert!(r.iter().any(|r| r.contains(what)), "{text}: {r:?}");
        }
        // Positive control: a time, a MAC address and a version pass.
        assert!(refused("at 20:11:00, on aa:bb:cc:dd:ee:ff, vilago 0.6.251").is_empty());
    }

    /// **A dotted 3-3-4 number is a phone number** (j2's nit on #2092).
    #[test]
    fn a_dotted_phone_number_is_refused() {
        let r = refused("They rang 555.123.4567 twice.");
        assert!(r.iter().any(|r| r.contains("phone number")), "{r:?}");
    }

    /// **One long line is cut at a word, not to nothing** (j2's review of
    /// #2092, 3), and the link says it was cut.
    #[test]
    fn one_long_line_is_cut_at_a_word() {
        let f = footer(
            "0.1.0",
            "7e9e0d2",
            "claude-code",
            "sonnet",
            1,
            Footer::Plain,
        );
        let long = "word ".repeat(3_000);
        let (l, cut) = new_issue_link_cut("someone/example", "Long", long.trim_end(), &f);
        assert!(cut);
        assert!(l.len() <= LINK_MAX, "{}", l.len());
        assert!(l.contains("&body=word%20word%20word"), "cut to nothing");
        let (l, cut) = new_issue_link_cut("someone/example", "Short", "One line.", &f);
        assert!(!cut);
        assert!(l.contains("One%20line."));
    }

    #[test]
    fn the_footer_says_version_commit_runtime_model_and_when() {
        assert_eq!(
            footer(
                "0.1.0",
                "7e9e0d2",
                "claude-code",
                "sonnet",
                1_795_983_060,
                Footer::Plain
            ),
            "---\nvilago 0.1.0, commit 7e9e0d2 · runtime claude-code, model sonnet · 2026-11-29 \
             20:11 UTC · filed by an agent through report_bug"
        );
    }

    /// **The link decodes back to the report**, and a long one is cut at a
    /// line to fit, saying so.
    #[test]
    fn the_link_carries_the_report_and_fits() {
        let part = |link: &str, name: &str| {
            url::Url::parse(link)
                .unwrap()
                .query_pairs()
                .find(|(key, _)| key == name)
                .unwrap_or_else(|| panic!("missing {name} in {link}"))
                .1
                .into_owned()
        };
        let draft = "### What you did\n1. Tap & wait.\n2. Retry.\n\n\
                     ### What you expected\nA ✓\n\n### What happened\nNothing? #1";
        let form_footer = footer(
            "0.1.0",
            "7e9e0d2",
            "m",
            "n",
            1_795_983_060,
            Footer::BugForm {
                built_from_source: true,
            },
        );
        let form_footer = form_footer.as_str();
        let l = new_issue_link(ISSUE_REPO, "A card & a ✓", draft, form_footer);
        assert_eq!(part(&l, "template"), "bug_report.yml");
        assert_eq!(part(&l, "title"), "A card & a ✓");
        assert_eq!(part(&l, "version"), "vilago 0.1.0, commit 7e9e0d2");
        assert_eq!(part(&l, "install"), "Built from source");
        assert_eq!(part(&l, "steps"), "1. Tap & wait.\n2. Retry.");
        assert_eq!(part(&l, "expected"), "A ✓");
        assert_eq!(
            part(&l, "actual"),
            "Nothing? #1\n\n---\nruntime m, model n · 2026-11-29 20:11 UTC · filed by an agent through report_bug"
        );
        for (repo, body, footer) in [
            ("someone/example", draft, form_footer),
            (ISSUE_REPO, "Free text", form_footer),
            (
                ISSUE_REPO,
                "### What you did\n\n### What you expected\nX\n### What happened\nY",
                form_footer,
            ),
            (ISSUE_REPO, draft, "---\nvilago 0.1.0"),
        ] {
            let (l, cut) = new_issue_link_cut(repo, "Test", body, footer);
            assert!(!cut && !l.contains("template="));
            assert_eq!(part(&l, "body"), format!("{body}\n\n{footer}"));
        }
        let long = format!("{draft}{}", " ✓".repeat(1000));
        let (l, cut) = new_issue_link_cut(ISSUE_REPO, "Long", &long, form_footer);
        assert!(cut && l.len() <= LINK_MAX && !l.contains("template="));
        assert!(part(&l, "body").ends_with(&format!("{CUT}\n\n{form_footer}")));

        let f = footer(
            "0.1.0",
            "7e9e0d2",
            "claude-code",
            "sonnet",
            1,
            Footer::Plain,
        );
        let l = new_issue_link("someone/example", "A card & a ✓", "Line 1\nLine 2", &f);
        assert!(l.starts_with("https://github.com/someone/example/issues/new?title="));
        assert_eq!(part(&l, "title"), "A card & a ✓");
        assert_eq!(part(&l, "body"), format!("Line 1\nLine 2\n\n{f}"));

        let long: String = (0..400)
            .map(|i| format!("Line {i} of what happened\n"))
            .collect();
        let l = new_issue_link("someone/example", "Long", &long, &f);
        assert!(l.len() <= LINK_MAX, "{}", l.len());
        let body = part(&l, "body");
        assert!(body.starts_with("Line 0 of what happened\n"), "{body}");
        assert!(body.ends_with(&format!("{CUT}\n\n{f}")), "{body}");
        assert!(!body.contains("Line 399"));
    }
}
