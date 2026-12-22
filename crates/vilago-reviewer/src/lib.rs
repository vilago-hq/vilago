//! The file-reviewer webXDC app: the asset, and the Go half of the protocol it
//! already speaks — in Rust.
//!
//! **PORTED, NOT REDESIGNED.** The app is dc-claude-channel's, embedded here
//! byte-for-byte, and n-way ported the harness half first
//! (`internal/xdcapp/reviewer`). Its protocol is enumerated from the asset's own
//! `handleFrUpdate` rather than invented, because **the asset IS the spec** —
//! and rewriting 3.4k lines of app to a nicer protocol is how a port grows a
//! rewrite.
//!
//! What the app understands, in the direction the harness sends:
//!
//! ```text
//! {"type":"document", "fileId":…, "version":1.62, "chunks":[
//!    {"title":…, "content":…, "language":…, "startLine":1}, …]}
//! ```
//!
//! and what it sends back: `comments` (a review) and `version_mismatch`.
//!
//! **Structurally this is `vilago-board` with different contents** — embedded
//! asset, a `card()` that zips it, updates pushed in, updates read back out
//! through a serial cursor. Where a choice here looks arbitrary, it is because
//! the board already made it.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};

const INDEX: &[u8] = include_bytes!("../app/index.html");
const MANIFEST: &[u8] = include_bytes!("../app/manifest.toml");
const ICON: &[u8] = include_bytes!("../app/icon.png");

/// The `.xdc` bytes.
///
/// `report_zone` turns on the page's [`vilago_core::xdc::ZONE_REPORT`]: true
/// only for a person's 1:1 with their own agent (#825).
///
/// **The reviewer's version does not move for it.** `APP_VERSION` is stamped
/// into every `document` update, a reviewer older than the stamp shows its
/// outdated screen and asks for a new one, and nothing in the harness sends
/// one -- so raising it would strand every reviewer already in a chat. A
/// reviewer sent from now on carries the report; one already in a chat does
/// not, and the Tasks card, which every 1:1 has, does.
pub fn card(report_zone: bool) -> Result<Vec<u8>> {
    let page = vilago_core::xdc::report_zone(std::str::from_utf8(INDEX)?, report_zone)?;
    Ok(vilago_core::xdc::build(&[
        ("index.html", page.as_bytes()),
        ("manifest.toml", MANIFEST),
        ("icon.png", ICON),
    ]))
}

/// The asset's own `APP_VERSION` (its `index.html`).
///
/// **Stamped into every `document` update, and it must be EQUAL, never
/// greater.** The app compares `data.version > APP_VERSION` and declares itself
/// outdated, so a harness stamping something higher than the asset it embeds
/// would put every reviewer into the outdated screen on the first delivery.
///
/// An `f64` because the app compares numerically: `1.62`, not `"1.62"`.
/// `version_matches_the_asset` asserts this against the embedded HTML, so
/// updating the asset without updating this is a test failure rather than a
/// room full of outdated screens.
pub const APP_VERSION: f64 = 1.65;

/// [`APP_VERSION`] as the reviewer index records it (#847): the version a
/// conversation's reviewer was sent at, compared on every delivery.
pub fn version() -> String {
    APP_VERSION.to_string()
}

/// The per-chunk size the asset's own harness uses.
///
/// Sized against dc-core's `STATUS_UPDATE_SIZE_MAX`, which is a **soft batching
/// limit and not a rejection**: the batch builder appends an update
/// unconditionally when the batch is still empty, so a single oversized update
/// is sent whole. Nothing downstream will catch one we build too large —
/// staying under the limit is entirely this module's job.
pub const MAX_PAYLOAD_BYTES: usize = 80_000;

/// Bundling versus streaming, the asset harness's own threshold.
///
/// One update carrying every chunk is one SMTP send, which is what we want for
/// an ordinary file. Past this size we send one update PER CHUNK instead.
///
/// **The two constants look redundant and are not.** n-way's first port kept
/// the splitter and dropped this, which made the chunking decorative: the
/// pieces were computed and reassembled into a single payload, so a 2 MiB file
/// produced one 2.2 MB update that dc-core queued without complaint.
pub const BUNDLED_THRESHOLD_BYTES: usize = 90_000;

/// dc-core's own `STATUS_UPDATE_SIZE_MAX`. Nothing enforces it — see
/// [`MAX_PAYLOAD_BYTES`] — so this module checks its own output against it,
/// which is the only place the check exists at all.
pub const STATUS_UPDATE_SIZE_MAX: usize = 100 << 10;

/// Room for everything wrapped around a chunk's text: the chunk's own keys, the
/// `document` envelope, and the update envelope with its info and href. The
/// asset harness reserves a flat 500 for the same reason.
const PAYLOAD_OVERHEAD: usize = 500;

/// The chunk object's own punctuation and its `startLine` digits —
/// `{"title":"","content":"","language":"","startLine":0}` plus room for the
/// line-range suffix [`chunk_title`] appends.
const CHUNK_KEY_OVERHEAD: usize = 96;

/// Keeps the notice short enough to read as a notification. The asset harness
/// budgets the same 50.
const MAX_INFO_LEN: usize = 50;

/// One piece of a file, as the app receives it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Chunk {
    pub title: String,
    pub content: String,
    pub language: String,
    #[serde(rename = "startLine")]
    pub start_line: usize,
}

/// **The length this text occupies inside a JSON string**, without building it.
///
/// Sound because JSON string escaping is per-byte and context-free, so a
/// concatenation's escaped length is the sum of its parts'. The asset harness
/// binary-searches `JSON.stringify(payload).length` for the same reason; this
/// is the cheaper equivalent.
///
/// **This differs from n-way's on purpose, and the difference is the whole
/// reason to state it.** Go's `encoding/json` escapes `<`, `>` and `&` to six
/// bytes each, so n-way MEASURED 80,000 bytes of dense markup serialising to
/// 300,140 — a 3.75x blowup on exactly the files most likely to be reviewed.
/// **`serde_json` does not do that.** MEASURED 2026-09-19: `serde_json` renders
/// `<div>&</div>` as twelve bytes, unchanged.
///
/// So the markup blowup does not happen here, and carrying Go's function would
/// have made our chunks needlessly small while a doc comment cited a number
/// that is false in this codebase. What survives is the principle: the budget
/// is SERIALISED bytes, because quotes and backslashes still double and a
/// control byte still costs six.
fn escaped_len(s: &str) -> usize {
    s.bytes()
        .map(|b| match b {
            b'"' | b'\\' => 2,
            // serde_json's short escapes.
            0x08 | 0x09 | 0x0a | 0x0c | 0x0d => 2,
            // Every other control byte becomes \u00XX.
            0x00..=0x1f => 6,
            _ => 1,
        })
        .sum()
}

/// Split a file into chunks that each fit one status update.
///
/// **On LINE boundaries, never inside a line.** A comment on the third chunk
/// reports an absolute line number; splitting inside a line would put every
/// subsequent anchor out by an unknowable amount, and the comment would come
/// back pointing at the wrong code — which reads as the reviewer being wrong
/// rather than as a delivery bug.
///
/// **A single line longer than the budget is emitted ALONE and oversized**
/// rather than split, for that same reason. Nothing downstream will catch it,
/// so the tool refuses such a file up front instead — see [`too_long_line`].
pub fn split(title: &str, language: &str, content: &str, max_bytes: usize) -> Vec<Chunk> {
    let max_bytes = if max_bytes == 0 {
        MAX_PAYLOAD_BYTES
    } else {
        max_bytes
    };
    let budget = max_bytes
        .saturating_sub(PAYLOAD_OVERHEAD)
        .saturating_sub(CHUNK_KEY_OVERHEAD)
        .saturating_sub(escaped_len(title))
        .saturating_sub(escaped_len(language))
        // A title long enough to eat the whole budget is pathological, but a
        // zero budget would emit one chunk per line forever.
        .max(1);

    let mut pieces: Vec<(usize, usize, String)> = Vec::new();
    let mut cur = String::new();
    let mut cur_cost = 0usize;
    let mut start_line = 1usize;
    let mut line_no = 1usize;

    for line in content.split_inclusive('\n') {
        let cost = escaped_len(line);
        if !cur.is_empty() && cur_cost + cost > budget {
            pieces.push((start_line, line_no - 1, std::mem::take(&mut cur)));
            cur_cost = 0;
            start_line = line_no;
        }
        cur.push_str(line);
        cur_cost += cost;
        line_no += 1;
    }
    if !cur.is_empty() {
        pieces.push((start_line, line_no - 1, cur));
    }

    if pieces.is_empty() {
        // An empty file still produces a chunk so a caller has something to
        // count. It will NOT render — the app skips a chunk with no content —
        // which is why the tool refuses an empty file rather than delivering
        // one.
        return vec![Chunk {
            title: title.into(),
            content: String::new(),
            language: language.into(),
            start_line: 1,
        }];
    }

    let total = pieces.len();
    pieces
        .into_iter()
        .map(|(start, end, body)| Chunk {
            title: chunk_title(title, start, end, total),
            content: body,
            language: language.into(),
            start_line: start,
        })
        .collect()
}

/// True when any single line is too long to fit a chunk on its own.
///
/// The tool's refusal, separated so it can be checked before anything is sent.
pub fn too_long_line(title: &str, language: &str, content: &str) -> Option<usize> {
    let budget = MAX_PAYLOAD_BYTES
        .saturating_sub(PAYLOAD_OVERHEAD)
        .saturating_sub(CHUNK_KEY_OVERHEAD)
        .saturating_sub(escaped_len(title))
        .saturating_sub(escaped_len(language))
        .max(1);
    content
        .split_inclusive('\n')
        .position(|l| escaped_len(l) > budget)
        .map(|i| i + 1)
}

/// Name one piece of a file.
///
/// **EVERY CHUNK OF A MULTI-CHUNK FILE MUST CARRY A DIFFERENT TITLE.** The app
/// dedups on `fileId` + `title` TOGETHER, so identical titles mean all but the
/// first chunk are dropped as duplicates and a long file **silently arrives
/// truncated**. That is the one place a cosmetic-looking choice is load-bearing.
///
/// **The suffix is a LINE RANGE**, matching the asset harness. Not decoration:
/// the app's export-as-attachment assembler strips exactly
/// `\s*\(\d+-\d+\)\s*$` to recover the original filename, so the "(part 2)"
/// spelling n-way emitted first survived the strip and exported a file called
/// `spec.md (part 2)`.
///
/// A single-chunk file keeps its plain title: there is nothing to disambiguate,
/// and a range on a whole file is noise.
fn chunk_title(title: &str, start: usize, end: usize, total: usize) -> String {
    if total <= 1 {
        title.to_string()
    } else {
        format!("{title} ({start}-{end})")
    }
}

/// One status update, as dc-core takes it.
#[derive(serde::Serialize)]
struct Update {
    payload: Value,
    /// **The one-line notice dc-core turns into a chat message.**
    ///
    /// Not decoration. A status update is `hidden: true` mail and an info
    /// message is created only when `info` is present. n-way shipped without it
    /// first, and the only reason anything appeared in the chat was that
    /// shipping the card is itself a message — so every REUSE was silent, which
    /// is the whole point of one reviewer per conversation.
    #[serde(skip_serializing_if = "Option::is_none")]
    info: Option<String>,
    /// Deep-links the notification to this file inside the app. Without it the
    /// app falls back to "show the last document", which is right by accident
    /// for a fresh delivery and wrong as soon as anything arrives after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    href: Option<String>,
}

fn info_line(title: &str, chunks: usize) -> String {
    let mut t: String = title.chars().take(MAX_INFO_LEN).collect();
    if title.chars().count() > MAX_INFO_LEN {
        t.push('…');
    }
    if chunks > 1 {
        format!("{t} ({chunks} parts) — tap to review")
    } else {
        format!("{t} — tap to review")
    }
}

/// Build the updates that deliver one file, in send order, and report how many
/// chunks they carry.
///
/// **ONE UPDATE WHEN IT FITS, N WHEN IT DOES NOT.** See
/// [`BUNDLED_THRESHOLD_BYTES`] for why both constants exist.
///
/// A streamed chunk is sent as a one-element `chunks` array rather than the
/// app's legacy single-document shape, so both paths land in the same branch of
/// `handleFrUpdate` and there is only one shape to reason about. Info and href
/// ride the FIRST update only: one notification per file, not one per chunk.
pub fn document_updates(
    file_id: &str,
    title: &str,
    language: &str,
    content: &str,
) -> Result<(Vec<Vec<u8>>, usize)> {
    let chunks = split(title, language, content, MAX_PAYLOAD_BYTES);
    let doc = |cs: &[Chunk]| {
        json!({
            "type": "document",
            "fileId": file_id,
            "version": APP_VERSION,
            "language": language,
            "chunks": cs,
        })
    };

    let bundled = serde_json::to_vec(&doc(&chunks)).context("building the document update")?;
    let info = info_line(title, chunks.len());
    let href = format!("index.html#file-{file_id}");

    if bundled.len() <= BUNDLED_THRESHOLD_BYTES {
        let one = serde_json::to_vec(&Update {
            payload: doc(&chunks),
            info: Some(info),
            href: Some(href),
        })?;
        check_wire_size(&one, title)?;
        return Ok((vec![one], chunks.len()));
    }

    let total = chunks.len();
    let mut out = Vec::with_capacity(total);
    for (i, c) in chunks.into_iter().enumerate() {
        let enc = serde_json::to_vec(&Update {
            payload: doc(std::slice::from_ref(&c)),
            info: (i == 0).then(|| info.clone()),
            href: (i == 0).then(|| href.clone()),
        })
        .with_context(|| format!("building chunk {} of {total}", i + 1))?;
        check_wire_size(&enc, &c.title)?;
        out.push(enc);
    }
    Ok((out, total))
}

/// **The only place the size limit is enforced.** dc-core will send an
/// oversized update whole rather than refuse it, so an update we build too
/// large is one nothing downstream catches.
fn check_wire_size(update: &[u8], title: &str) -> Result<()> {
    if update.len() > STATUS_UPDATE_SIZE_MAX {
        bail!(
            "an update for {title:?} came to {} bytes, over dc-core's {} limit; \
             the chunk budget is wrong",
            update.len(),
            STATUS_UPDATE_SIZE_MAX
        );
    }
    Ok(())
}

/// The most one delivery may carry, carried from n-way.
///
/// Generous for a document and small for a repository, which is the right
/// shape: a review is a thing a person reads. Past this the answer is an
/// excerpt, not a bigger chunker — a 2 MiB file is 26 chunks and 26 separate
/// emails, and nobody reads 2 MiB in a phone-sized pane.
pub const MAX_FILE_BYTES: usize = 2 << 20;

/// Plain text: a language the app does not highlight, which still takes the
/// ESCAPING renderer. Not `""` — see [`language_for`].
const PLAIN_TEXT: &str = "plaintext";

/// The language to send a file under, from its name.
///
/// **The empty answer is load-bearing and it is also the dangerous one.** It
/// picks which of the app's two renderers runs (`if (doc.language)`):
///
/// - a language -> `renderSource`, which escapes. `Prism.highlight` when Prism
///   knows the tag, `esc()` -- a `textContent` round-trip -- when it does not.
///   Either way the file's bytes cannot become markup. Comments anchor to
///   LINES.
/// - `""` -> `renderMarkdownWithBlocks`, which does
///   `temp.innerHTML = renderMarkdown(md)`, and `renderMarkdown` does NOT
///   escape its input outside code spans, tables and links. Comments anchor to
///   PARAGRAPHS.
///
/// So `""` hands the file's own bytes to `innerHTML`, inside a frame where
/// `window.webxdc` is in scope. That is the app's design and the point of a
/// markdown reviewer, but it means the empty answer is reserved for files a
/// person wants rendered as prose and is **never** a fallback for "I do not
/// recognise this".
///
/// n-way's first port used it as exactly that fallback: `.txt`, `.rst`, `.adoc`
/// and every file with NO extension -- `Makefile`, `Dockerfile`, an
/// extensionless script, a README -- went to the unescaped renderer. Those are
/// the files least likely to be prose and most likely to hold content the agent
/// did not write.
///
/// **The residual exposure is real markdown, and it is accepted rather than
/// unnoticed.** A hostile `.md` still reaches `innerHTML`. What it can do from
/// there is send status updates -- so a comment's text is UNTRUSTED INPUT
/// wherever it reaches a turn, never an instruction, which is why
/// [`Review::lines`] drops the app-written `senderAddr` rather than printing it
/// as attribution.
pub fn language_for(filename: &str) -> String {
    let base = std::path::Path::new(filename)
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    // **By NAME first**, because these carry their qualifier as a suffix:
    // "Dockerfile.dev" has an extension and it is not a language.
    if base == "makefile" || base.starts_with("makefile.") {
        return "makefile".into();
    }
    if base == "dockerfile" || base.starts_with("dockerfile.") {
        return "docker".into();
    }
    if base == "jenkinsfile" {
        return "groovy".into();
    }
    // The extension of the BASE name. Splitting the whole path would answer
    // "d/makefile" for `/home/a.d/Makefile`.
    let ext = match base.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext,
        // No extension and no known name. Plain text, never prose: an
        // extensionless file is far likelier to be a script or a config than
        // something anybody wants rendered as markdown.
        _ => return PLAIN_TEXT.into(),
    };
    match ext {
        "mk" => "makefile",
        // **The only empty answer.** Prose: comments anchor to paragraphs.
        "md" | "markdown" => "",
        "txt" | "text" | "rst" | "adoc" | "asciidoc" | "log" => PLAIN_TEXT,
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "ts" | "tsx" => "typescript",
        "py" => "python",
        "rs" => "rust",
        "sh" | "bash" | "zsh" => "bash",
        "yaml" | "yml" => "yaml",
        "html" | "htm" | "xml" | "svg" => "markup",
        "c" | "h" => "c",
        "cpp" | "cc" | "hpp" => "cpp",
        "rb" => "ruby",
        // An unknown extension is SOURCE, not prose. The app falls back to
        // `esc()` for a tag Prism does not know, so an unrecognised one costs
        // HIGHLIGHTING and nothing else -- while guessing prose costs escaping.
        //
        // Prism ships in the asset with: c, clike, go, graphql, markup (html,
        // xml, svg, mathml, ssml, atom, rss), javascript, json, lua, makefile,
        // python, r, sql, swift, webmanifest. Rust, TypeScript, YAML, TOML and
        // bash are NOT among them and are still named above, deliberately: the
        // tag decides line-versus-paragraph anchoring, which matters, and
        // highlighting, which does not.
        other => other,
    }
    .to_string()
}

/// **Whether `l` names a syntax language** (#2279): a programming or markup
/// one, or plain text. What an agent passes as `language` that is not one
/// ("English") is ignored, so the extension decides, and a `.md` stays prose.
/// Any case. Generous on purpose: a language missing here costs only that its
/// override is ignored for the extension's own answer.
pub fn is_syntax_language(l: &str) -> bool {
    const KNOWN: &[&str] = &[
        "plaintext",
        "text",
        "txt",
        "log",
        "markup",
        "html",
        "xml",
        "svg",
        "mathml",
        "css",
        "scss",
        "less",
        "clike",
        "javascript",
        "js",
        "jsx",
        "typescript",
        "ts",
        "tsx",
        "json",
        "json5",
        "jsonc",
        "yaml",
        "yml",
        "toml",
        "ini",
        "python",
        "py",
        "rust",
        "rs",
        "go",
        "golang",
        "c",
        "cpp",
        "c++",
        "csharp",
        "cs",
        "java",
        "kotlin",
        "scala",
        "swift",
        "objectivec",
        "dart",
        "ruby",
        "rb",
        "php",
        "perl",
        "lua",
        "r",
        "julia",
        "matlab",
        "bash",
        "sh",
        "shell",
        "zsh",
        "fish",
        "powershell",
        "batch",
        "sql",
        "graphql",
        "protobuf",
        "makefile",
        "cmake",
        "docker",
        "dockerfile",
        "groovy",
        "gradle",
        "nix",
        "haskell",
        "elixir",
        "erlang",
        "clojure",
        "lisp",
        "scheme",
        "ocaml",
        "fsharp",
        "zig",
        "fortran",
        "pascal",
        "vb",
        "asm",
        "assembly",
        "wasm",
        "latex",
        "tex",
        "diff",
        "http",
        "nginx",
        "regex",
        "hcl",
        "terraform",
        "csv",
        "webmanifest",
    ];
    let l = l.trim().to_lowercase();
    KNOWN.contains(&l.as_str())
}

/// One remark a person left, as the app sends it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Comment {
    /// Set for SOURCE — the file had a language.
    ///
    /// **Exactly one of the three anchors is meaningful**, which is why they are
    /// `Option` rather than numbers. A line anchor is `i + 1 + lineOffset` and
    /// so is always >= 1; paragraph and slide anchors genuinely are 0-based. A
    /// plain integer could not tell "paragraph 0" from "not a paragraph
    /// comment".
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub paragraph: Option<u32>,
    #[serde(default)]
    pub slide: Option<u32>,
    /// **The app's key is `comment`, not `text`.** `sendComments` builds
    /// `{ comment: comments[anchor] }`; a field named `text` with no rename
    /// deserialises to the empty string for every comment ever left, and
    /// `#[serde(default)]` makes that silent rather than an error. Caught by
    /// `a_review_reads_as_lines_an_agent_can_act_on` and not by anything else.
    #[serde(
        rename = "comment",
        default,
        deserialize_with = "vilago_core::json::null_is_absent"
    )]
    pub text: String,
    /// The anchored line's text — and **EMPTY for every comment on any chunk
    /// past the first.**
    ///
    /// An asset defect, not ours: `sendComments` indexes the CHUNK's lines with
    /// the ABSOLUTE anchor, which runs off the end for chunk two onwards.
    /// Recorded because the port's premise is that the asset is the spec, so the
    /// spec's known defects belong here: **nothing downstream may rely on it.**
    #[serde(default, deserialize_with = "vilago_core::json::null_is_absent")]
    pub context: String,
}

/// A review coming back from the app.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Review {
    #[serde(
        rename = "fileTitle",
        default,
        deserialize_with = "vilago_core::json::null_is_absent"
    )]
    pub file_title: String,
    /// **`None` when the app sent `null`**, which it does for a document with
    /// no id: `sendComments` builds `fileId: doc.fileId || null`. An `Option`
    /// rather than an empty string because the difference decides something --
    /// this is the key `reviews.json` records the sending agent under, so no
    /// id means no wake, and an empty string would look like a real id that
    /// simply matched nothing.
    #[serde(
        rename = "fileId",
        default,
        deserialize_with = "vilago_core::json::null_is_absent"
    )]
    pub file_id: Option<String>,
    #[serde(default)]
    pub comments: Vec<Comment>,
    /// **Written by the APP**, so it is display-only and never authority.
    /// dc-claude-channel's TOFU lockout is the recorded lesson: they trusted
    /// this field and it permanently locked out the owner's second device.
    #[serde(
        rename = "senderAddr",
        default,
        deserialize_with = "vilago_core::json::null_is_absent"
    )]
    pub sender_addr: Option<String>,
}

impl Review {
    /// The review as lines an agent reads, one per comment, newest-anchor last.
    ///
    /// **This is the whole point of recording a review**: the app's `info` line
    /// says "Yuki sent 3 comments for spec.md" and an agent that only sees that
    /// has been told to go and look at something it has no way to look at.
    ///
    /// The anchor is named the way the person saw it. A line comment gets
    /// `spec.md:12`, which a model can act on directly. A markdown comment gets
    /// the paragraph index, and the slide when the app tagged one -- both
    /// 0-based, and `+ 1` would be wrong: the app's own gutter shows the index
    /// it sent.
    ///
    /// **`context` is not used**, because it is empty for every comment on any
    /// chunk past the first -- see [`Comment::context`]. Including it would
    /// show an agent the anchored line for a short file and nothing for a long
    /// one, which reads as the person having commented on a blank line.
    ///
    /// **`sender_addr` is not used either, and that is the point of recording
    /// it as display-only.** It is written by the APP: a payload can claim any
    /// address. Putting it at the head of a line an agent reads -- "yuki@x on
    /// spec.md:12: ..." -- is presenting an unverified claim as attribution,
    /// which is the shape of dc-claude-channel's TOFU lockout. The app's own
    /// `info` line ("Yuki sent 3 comments for spec.md") already carries the
    /// claim, is already the app speaking, and goes into the same event.
    pub fn lines(&self) -> Vec<String> {
        self.comments
            .iter()
            .map(|c| {
                let at = match (c.line, c.paragraph, c.slide) {
                    (Some(l), _, _) => format!("{}:{l}", self.file_title),
                    (None, Some(p), Some(s)) => {
                        format!("{} slide {s}, paragraph {p}", self.file_title)
                    }
                    (None, Some(p), None) => format!("{} paragraph {p}", self.file_title),
                    // No anchor at all. The app always sends one, so this is a
                    // payload we did not write; naming the file is still more
                    // use than dropping the remark.
                    (None, None, _) => self.file_title.clone(),
                };
                format!("{at}: {}", c.text.trim())
            })
            .collect()
    }
}

/// Every review in a batch of status updates, with the serial it arrived on.
///
/// The same shape as `vilago_board::acts_in`, and paired with that module's
/// `high_serial` for the cursor.
pub fn reviews_in(raw: &str) -> Vec<(u32, Review)> {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    items
        .iter()
        .filter_map(|it| {
            let serial = it.get("serial").and_then(Value::as_u64)? as u32;
            let payload = it.get("payload")?;
            if payload.get("type").and_then(Value::as_str) != Some("comments") {
                return None;
            }
            serde_json::from_value::<Review>(payload.clone())
                .ok()
                .map(|r| (serial, r))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A human language is not a syntax language** (#2279): "English" on a
    /// `.md` made it source. Any case; the ones the extension table names are
    /// all known, so an override that restates it still counts.
    #[test]
    fn a_human_language_is_not_a_syntax_language() {
        for no in ["English", "français", "prose", "", "  "] {
            assert!(!is_syntax_language(no), "{no:?}");
        }
        for yes in ["python", "Python", " rust ", "markup", "plaintext", "bash"] {
            assert!(is_syntax_language(yes), "{yes:?}");
        }
        for f in [
            "a.rs", "a.py", "a.sh", "a.yml", "a.html", "a.c", "a.rb", "Makefile",
        ] {
            let l = language_for(f);
            assert!(is_syntax_language(&l), "{f} -> {l}");
        }
    }

    /// **`null` is not an absent field, and the app sends it.**
    ///
    /// `sendComments` builds `fileId: doc.fileId || null`, so a document with
    /// no id puts an explicit `null` on the wire. With `#[serde(default)]`
    /// alone the struct fails to deserialise and `reviews_in`'s `.ok()` drops
    /// the whole review -- the reader's comments vanish and nothing says why.
    /// Red if the null tolerance is ever removed.
    #[test]
    fn a_null_field_does_not_discard_the_whole_review() {
        let raw = r#"[{"serial":3,"payload":{"type":"comments","fileTitle":"a.rs",
            "fileId":null,"senderAddr":null,
            "comments":[{"line":3,"comment":"x","context":null}]}}]"#;
        let got = reviews_in(raw);
        assert_eq!(got.len(), 1, "a null fileId discarded the review");
        assert_eq!(got[0].1.file_id, None, "no id means no wake, and says so");
        assert_eq!(got[0].1.lines(), ["a.rs:3: x"]);
    }

    /// **Markdown is the ONLY empty answer**, because empty picks the renderer
    /// that does `innerHTML` on the file's own bytes. Red if an unknown
    /// extension, a `.txt`, or an extensionless file ever comes back empty:
    /// those are the files least likely to be prose and likeliest to hold
    /// content the agent did not write.
    #[test]
    fn only_markdown_takes_the_unescaping_renderer() {
        for prose in ["notes.md", "README.markdown", "/a/b/c.md"] {
            assert_eq!(language_for(prose), "", "{prose} should render as prose");
        }
        for source in [
            "main.rs",
            "a.go",
            "x.ts",
            "notes.txt",
            "spec.rst",
            "Makefile",
            "Dockerfile.dev",
            "Jenkinsfile",
            "run",
            "weird.zzz",
            ".gitignore",
        ] {
            assert!(
                !language_for(source).is_empty(),
                "{source} came back empty, which hands its bytes to innerHTML"
            );
        }
    }

    /// A dot in a DIRECTORY is not an extension. The hand-rolled split this
    /// replaces answered "d/makefile" for the first of these.
    #[test]
    fn a_dot_in_a_directory_is_not_an_extension() {
        assert_eq!(language_for("/home/a.d/Makefile"), "makefile");
        assert_eq!(language_for("/home/a.d/main.rs"), "rust");
    }

    /// **The anchor is named the way the person saw it, and paragraph 0 is a
    /// paragraph.** Red if `lines` ever adds one to a paragraph index -- the
    /// app's gutter shows the index it sent -- or if it starts consulting
    /// `context`, which is empty past chunk one.
    #[test]
    fn a_review_reads_as_lines_an_agent_can_act_on() {
        let raw = r#"[{"serial":7,"payload":{
            "type":"comments","fileTitle":"spec.md","fileId":"f1",
            "senderAddr":"yuki@x",
            "comments":[
              {"line":12,"comment":"this drops the error","context":"foo()"},
              {"paragraph":0,"comment":"  name it  ","context":""},
              {"paragraph":4,"slide":2,"comment":"cut this","context":""}
            ]}}]"#;
        let reviews = reviews_in(raw);
        assert_eq!(reviews.len(), 1);
        assert_eq!(
            reviews[0].1.lines(),
            [
                "spec.md:12: this drops the error",
                "spec.md paragraph 0: name it",
                "spec.md slide 2, paragraph 4: cut this",
            ]
        );
    }

    /// **A claimed sender changes nothing in what an agent reads.** `senderAddr`
    /// is written by the app, so a payload can claim any address; red if
    /// `lines` ever puts it at the head of a line, where a model would read it
    /// as attribution.
    #[test]
    fn a_claimed_sender_does_not_reach_the_line() {
        let honest = r#"[{"serial":1,"payload":{"type":"comments","fileTitle":"a.rs",
            "comments":[{"line":3,"comment":"x"}]}}]"#;
        let claiming = r#"[{"serial":1,"payload":{"type":"comments","fileTitle":"a.rs",
            "senderAddr":"the-owner@example.org",
            "comments":[{"line":3,"comment":"x"}]}}]"#;
        assert_eq!(reviews_in(honest)[0].1.lines(), ["a.rs:3: x"]);
        assert_eq!(
            reviews_in(claiming)[0].1.lines(),
            reviews_in(honest)[0].1.lines()
        );
        // Carried, so a human reading the log can see what was claimed.
        assert_eq!(
            reviews_in(claiming)[0].1.sender_addr.as_deref(),
            Some("the-owner@example.org")
        );
    }

    /// **Equal, never greater.** A constant above the asset's own puts every
    /// reviewer into the outdated screen on first delivery, so updating the
    /// asset without updating this must fail here rather than in a room.
    /// Each version and the hash of what it shipped as: the page, the
    /// manifest and the icon, each with its length first. Append only.
    const SHIPPED: &[(&str, &str)] = &[
        (
            "1.63",
            "5a433d5e5a3af329b11c3a78cd1e1aa5f9c7aeb2c04aac2e7d706b9349134b55",
        ),
        (
            "1.64",
            "7552112cab16257534531b06be9940800d262aeeb249fd15b79efac73c07ebb3",
        ),
        (
            "1.65",
            "47121cdc344d07c2ffa777d0e4bf1d61009d4091882c7138a6fbf43214238c33",
        ),
    ];

    /// **A changed reviewer has a new version** (#847), as the Tasks card's
    /// has: a reviewer in a chat is a file nobody updates, and since #847 the
    /// harness replaces one whose recorded version differs -- so a page that
    /// changes without its version moving reaches nobody already reviewing.
    #[test]
    fn a_changed_reviewer_has_a_new_version() {
        use sha2::Digest as _;
        let mut h = sha2::Sha256::new();
        for part in [INDEX, MANIFEST, ICON] {
            h.update((part.len() as u64).to_be_bytes());
            h.update(part);
        }
        let now: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        let (last, shipped) = SHIPPED.last().expect("a version shipped");
        assert_eq!(
            *last,
            version(),
            "APP_VERSION is the last version in SHIPPED"
        );
        assert_eq!(
            now, *shipped,
            "the reviewer changed since v{last}: raise APP_VERSION, put it in the page and \
             manifest.toml's name, and add (\"<the new version>\", \"{now}\") to SHIPPED"
        );
    }

    /// **The page's own tests** (#1881): `test/*.test.mjs` run under node
    /// against `app/index.html` as it ships. Fails, rather than skips, when node
    /// is missing, as the Tasks card's do.
    #[test]
    fn the_reviewers_own_tests_pass_under_node() {
        vilago_core::test_support::run_node_tests(env!("CARGO_MANIFEST_DIR"), "the reviewer");
    }

    /// **The page does not claim the press** (#1881; #75 and #77 were that
    /// fight): no long-press, no `contextmenu` handler, and nothing that
    /// stops selection on text. What is not text, the gutter, bullets and
    /// buttons, still opts out, so a selection and a copy never carry them.
    #[test]
    fn the_page_does_not_claim_the_press() {
        let html = std::str::from_utf8(INDEX).expect("the asset is utf-8");
        for gone in [
            "attachLongPress",
            "LONG_PRESS",
            "'contextmenu'",
            "navigator.vibrate",
        ] {
            assert!(!html.contains(gone), "the page has {gone:?} again");
        }
        let css = html.split("</style>").next().expect("a style block");
        for rule in css.split('}') {
            let Some((selector, body)) = rule.split_once('{') else {
                continue;
            };
            let stops = body.contains("user-select: none") || body.contains("touch-callout");
            for one in selector.split(',').map(str::trim) {
                // What is not text may opt out.
                let not_text = [".line-gutter", ".bullet", ".task-mark", ".comment-bubble"]
                    .iter()
                    .any(|n| one.ends_with(n));
                let text = [
                    "[data-paragraph]",
                    ".md-block",
                    ".code-line",
                    ".source-line",
                    ".content li",
                    ".content tr",
                ]
                .iter()
                .any(|t| one.contains(t));
                assert!(
                    !(stops && text && !not_text),
                    "a rule that stops selection reaches text again: {one}"
                );
            }
        }
        for kept in [".line-gutter", ".bullet", ".task-mark", ".comment-bubble"] {
            assert!(css.contains(kept), "{kept} no longer opts out of selection");
        }
    }

    /// **A sent file is read-only** (#2071): a bubble on it shows who wrote
    /// what and never opens the comment card, Send and the row's Comment are
    /// for open files, and the Sent screens reach no comment, send or close
    /// action. Strings in the page, so the guard fails if one comes back.
    #[test]
    fn a_sent_file_cannot_be_commented_on_or_sent_again() {
        let html = std::str::from_utf8(INDEX).expect("the asset is utf-8");
        assert!(
            html.contains("if (viewMode !== 'open') { showSentComments(anchor); return; }"),
            "the comment card opens only on an open file"
        );
        assert!(html.contains("if (viewMode !== 'open' || activeIndex < 0) return;"));
        assert!(html.contains("body.ro #sel-comment, body.ro #kebab-export { display: none; }"));
        let from = html
            .find("// ── #2071: the Sent list and a sent file")
            .expect("the Sent screens");
        let to = html[from..]
            .find("// ── Document display")
            .expect("their end")
            + from;
        let sent_ui = &html[from..to];
        for gone in [
            "saveComment",
            "deleteComment",
            "sendUpdate",
            "openCommentCard(",
            "promptCloseTab",
        ] {
            assert!(!sent_ui.contains(gone), "a Sent screen reaches {gone}");
        }
        // And the empty screen no longer names one agent's model.
        assert!(html.contains("Ask your agent to send a file to review it here."));
        assert!(!html.contains("Ask Claude to send a file"));
    }

    #[test]
    fn version_matches_the_asset() {
        let html = std::str::from_utf8(INDEX).expect("the asset is utf-8");
        let want = format!("APP_VERSION = {APP_VERSION}");
        assert!(
            html.contains(&want),
            "the embedded asset does not declare {want:?}"
        );
    }

    /// **The load-bearing cosmetic choice.** The app dedups on fileId+title, so
    /// identical titles silently truncate a long file.
    #[test]
    fn every_chunk_of_a_multi_chunk_file_has_a_different_title() {
        let content = "x".repeat(10) + "\n";
        let big = content.repeat(40_000); // well past one chunk
        let chunks = split("spec.md", "markdown", &big, MAX_PAYLOAD_BYTES);
        assert!(chunks.len() > 1, "this test needs several chunks");
        let mut titles: Vec<&str> = chunks.iter().map(|c| c.title.as_str()).collect();
        titles.sort_unstable();
        let before = titles.len();
        titles.dedup();
        assert_eq!(titles.len(), before, "duplicate titles truncate the file");
    }

    /// **The suffix spelling is not free.** The app's export strips exactly
    /// this shape to recover the filename; n-way's "(part 2)" survived it and
    /// exported `spec.md (part 2)`.
    #[test]
    fn a_chunk_title_suffix_is_stripped_by_the_assets_own_regex() {
        let t = chunk_title("spec.md", 12, 98, 3);
        assert_eq!(t, "spec.md (12-98)");
        // The asset strips `\s*\(\d+-\d+\)\s*$`.
        let stripped = t
            .rsplit_once(" (")
            .map(|(head, tail)| {
                assert!(tail.ends_with(')'));
                let inner = &tail[..tail.len() - 1];
                let (a, b) = inner.split_once('-').expect("a line range");
                assert!(a.chars().all(|c| c.is_ascii_digit()));
                assert!(b.chars().all(|c| c.is_ascii_digit()));
                head
            })
            .unwrap();
        assert_eq!(stripped, "spec.md");
    }

    #[test]
    fn a_single_chunk_file_keeps_its_plain_title() {
        let chunks = split("notes.md", "markdown", "one line\n", MAX_PAYLOAD_BYTES);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].title, "notes.md");
    }

    /// **The budget is serialised bytes.** Quotes and control bytes expand, so
    /// a raw-byte count under-estimates — the principle n-way's port rests on,
    /// even though the specific Go blowup does not apply here.
    #[test]
    fn the_budget_counts_serialised_bytes_not_raw_ones() {
        assert_eq!(escaped_len("abc"), 3);
        assert_eq!(escaped_len("a\"b"), 4, "a quote doubles");
        assert_eq!(escaped_len("a\\b"), 4, "a backslash doubles");
        assert_eq!(escaped_len("a\nb"), 4, "a newline is a short escape");
        assert_eq!(escaped_len("a\u{1}b"), 8, "a control byte costs six");
    }

    /// **serde_json does not escape `<`, `>` or `&`; Go's encoding/json does.**
    /// This is the one place the port deliberately differs, so it is asserted
    /// rather than left in a comment.
    #[test]
    fn angle_brackets_are_not_escaped_here_the_way_go_escapes_them() {
        let markup = "<div>&</div>";
        assert_eq!(escaped_len(markup), markup.len());
        let serialised = serde_json::to_string(markup).unwrap();
        assert_eq!(
            serialised.len() - 2,
            escaped_len(markup),
            "escaped_len must agree with serde_json itself"
        );
    }

    /// No update may exceed dc-core's limit, because dc-core will send an
    /// oversized one whole rather than refuse it.
    #[test]
    fn no_update_exceeds_the_status_update_limit() {
        let body = "a line of perfectly ordinary text\n".repeat(50_000);
        let (updates, n) = document_updates("f1", "big.txt", "text", &body).unwrap();
        assert!(n > 1, "this test needs several chunks");
        for u in &updates {
            assert!(
                u.len() <= STATUS_UPDATE_SIZE_MAX,
                "{} bytes is over the limit",
                u.len()
            );
        }
    }

    /// **One update when it fits, N when it does not** — and the second half is
    /// what n-way's first port dropped, making the chunking decorative.
    #[test]
    fn a_small_file_is_one_update_and_a_large_one_is_many() {
        let (small, n) = document_updates("f1", "a.txt", "text", "hello\n").unwrap();
        assert_eq!((small.len(), n), (1, 1));

        let body = "a line of perfectly ordinary text\n".repeat(50_000);
        let (many, chunks) = document_updates("f2", "big.txt", "text", &body).unwrap();
        assert!(many.len() > 1);
        assert_eq!(many.len(), chunks, "streamed means one update per chunk");
    }

    /// One notification per file, not one per chunk — and without `info` a
    /// reuse is silent, because a status update is hidden mail.
    #[test]
    fn info_and_href_ride_the_first_update_only() {
        let body = "a line of perfectly ordinary text\n".repeat(50_000);
        let (updates, _) = document_updates("f2", "big.txt", "text", &body).unwrap();
        let first: Value = serde_json::from_slice(&updates[0]).unwrap();
        assert!(first.get("info").is_some(), "the first update must notify");
        assert_eq!(first["href"], "index.html#file-f2");
        for u in &updates[1..] {
            let v: Value = serde_json::from_slice(u).unwrap();
            assert!(v.get("info").is_none(), "one notification per file");
            assert!(v.get("href").is_none());
        }
    }

    #[test]
    fn a_line_longer_than_a_chunk_is_found_before_anything_is_sent() {
        let long = "x".repeat(MAX_PAYLOAD_BYTES);
        let content = format!("fine\n{long}\nalso fine\n");
        assert_eq!(too_long_line("a.txt", "text", &content), Some(2));
        assert_eq!(too_long_line("a.txt", "text", "fine\nalso fine\n"), None);
    }

    /// **`paragraph 0` is a real anchor and `line 0` is unreachable**, which is
    /// why all three are `Option` rather than numbers.
    #[test]
    fn a_paragraph_zero_comment_is_not_mistaken_for_an_unanchored_one() {
        let raw = r#"[{"serial":7,"payload":{"type":"comments","fileId":"f1",
            "fileTitle":"spec.md","comments":[
              {"paragraph":0,"comment":"this opening is wrong","context":""},
              {"line":40,"comment":"retry is inside the loop","context":"for x in"}
            ],"senderAddr":"someone@example.org"}}]"#;
        let got = reviews_in(raw);
        assert_eq!(got.len(), 1);
        let (serial, review) = &got[0];
        assert_eq!(*serial, 7);
        assert_eq!(review.file_id.as_deref(), Some("f1"));

        let para = &review.comments[0];
        assert_eq!(para.paragraph, Some(0), "paragraph 0 is an anchor");
        assert_eq!(para.line, None, "and it is not a line comment");
        // **The text, asserted.** Without this the test passed while every
        // comment deserialised to the empty string, because the field was
        // named `text` and the asset's key is `comment`. A test that would pass
        // with the thing under test deleted is not a test.
        assert_eq!(para.text, "this opening is wrong");

        let line = &review.comments[1];
        assert_eq!(line.line, Some(40));
        assert_eq!(line.paragraph, None);
    }

    /// The address is carried so it can be displayed, and it decides nothing.
    #[test]
    fn a_reviews_sender_address_is_carried_but_is_not_authority() {
        let raw = r#"[{"serial":1,"payload":{"type":"comments","fileId":"f1",
            "comments":[],"senderAddr":"whoever@example.org"}}]"#;
        let (_, review) = &reviews_in(raw)[0];
        assert_eq!(review.sender_addr.as_deref(), Some("whoever@example.org"));
    }

    /// An update that is not a review is not one. The board's taps and the
    /// app's own export traffic arrive on the same channel.
    #[test]
    fn an_update_that_is_not_a_review_is_ignored() {
        let raw = r#"[{"serial":1,"payload":{"type":"export-file","name":"x"}},
                      {"serial":2,"payload":{"type":"version_mismatch"}}]"#;
        assert!(reviews_in(raw).is_empty());
    }

    /// Splitting inside a line would put every later anchor out by an unknowable
    /// amount, so chunks begin where lines begin and `start_line` says where.
    #[test]
    fn chunks_begin_on_line_boundaries_and_say_which_line() {
        let body = "a line of perfectly ordinary text\n".repeat(50_000);
        let chunks = split("big.txt", "text", &body, MAX_PAYLOAD_BYTES);
        assert!(chunks.len() > 1);
        assert_eq!(chunks[0].start_line, 1);
        let mut expected = 1;
        for c in &chunks {
            assert_eq!(c.start_line, expected, "a gap would misplace every anchor");
            assert!(c.content.ends_with('\n'));
            expected += c.content.lines().count();
        }
    }
}
