//! Making and MODIFYING images, through an image model on an OpenAI-compatible
//! endpoint.
//!
//! Ported from n-way's `internal/imggen`, whose shape is right: one request per
//! variant, reference images sent inline as `data:` URLs, and the result written
//! to disk by the caller rather than delivered anywhere by this module.
//!
//! **Modification is generation with the picture in the prompt.** There is no
//! separate edit endpoint: you send the existing image alongside the
//! instruction and the model returns a new one. So "put this person in that
//! jacket" and "draw me a cat" are the same call with a different number of
//! inputs, which is why there is one tool rather than two.
//!
//! **What makes this reach every provider is the REGISTRY, not this module's
//! address.** The tool is in `vilago_tools::Registry`, which sits below the
//! transport split (`docs/architecture.md` §4): a routed agent arrives through
//! `vilago_tools::Surface` and a spawned one over MCP, both landing in
//! `Registry::call`. A tool built into an adapter would work for whoever that
//! adapter serves and silently not exist for anybody else.
//!
//! **Why the client is HERE is a weaker reason, and the first cut of this
//! overstated it.** It claimed `vilago-tools` "cannot make an HTTP request".
//! That is false: `vilago-core` has `default = ["fetch"]` and `vilago-tools`
//! depends on it with default features, so reqwest is already in its tree --
//! `cargo tree -p vilago-tools` shows it. Caught in review.
//!
//! The honest reason is layering and nothing stronger: keeping the wire format
//! beside the other pure parsers means it is testable without a network, and
//! `vilago-tools` takes no DIRECT dependency on an HTTP client. Either address
//! would have worked.
//!
//! **Safety settings are code, not configuration.** No field, no environment
//! variable and no tool argument relaxes them, and a refusal is a result to
//! report rather than something to re-prompt around (n-way #573).
//!
//! **Two wire shapes, chosen by the endpoint** (#2219, Yuki 2026-12-19:
//! "pictures should work with an OpenAI key too"). OpenAI's own address,
//! `api.openai.com`, gets its Images API ([`Wire::OpenaiImages`]): a picture
//! is made at `images/generations`, and changed at `images/edits`, which takes
//! the references beside the prompt -- so the one-tool shape above holds
//! there too. Every other address keeps the chat shape above
//! ([`Wire::Chat`]). Both make one request per variant, under the same
//! limits, into the same [`Made`].

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};

/// Nano Banana Pro (owner, 2026-12-19), over Nano Banana 2
/// (`google/gemini-3.1-flash-image`, 2026-09-20): better pictures for about
/// twice the price -- OpenRouter lists image output at $0.00012 a token against
/// $0.00006, roughly 15 cents a picture against 8. n-way settled on Nano Banana,
/// which is `google/gemini-2.5-flash-image`; both are its successors.
///
/// **The stable id, not `-preview`.** OpenRouter lists both
/// `google/gemini-3-pro-image` and `…-image-preview` under the same name. A
/// preview id is a moving target and this one is read by every install that
/// does not override it.
///
/// Verified against OpenRouter's live model list before switching (2026-12-19),
/// because the only symptom of a wrong id is every `generate_image` call
/// failing at the vendor: input modalities `["image", "text"]` and output
/// `["image", "text"]`, which is what this module needs -- it hands the model
/// an image and asks for one back, so a text-out-only model would break editing
/// while still looking like a plausible image model.
///
/// Context is 131,072 (65,536 at its top provider), against the original
/// model's 32,768, which matters here for the same reason: an edit sends the
/// input image IN the prompt.
pub const DEFAULT_MODEL: &str = "google/gemini-3-pro-image";

pub const DEFAULT_BASE_URL: &str = "https://openrouter.ai/api/v1";

/// **OpenAI's picture model** (#2219): GPT Image 2.6 Sunburst, the one its
/// docs give for detailed work and the default for its edits, over 2.6 Flare
/// for fast iteration. Both cost the same per token (OpenAI's pricing page,
/// read 2026-12-19).
pub const OPENAI_MODEL: &str = "gpt-image-2.6-sunburst";

/// `medium`, to stay near Nano Banana Pro's ~14 cents a picture (#2219). The
/// API's own default is `auto`.
pub const OPENAI_QUALITY: &str = "medium";

/// `auto`: the model picks the shape the prompt wants.
pub const OPENAI_SIZE: &str = "auto";

/// **The strictest moderation OpenAI offers, said on every request.** `auto`
/// is its default; the only other value, `low`, relaxes it and is never sent.
/// Code, like [`safety_settings`].
pub const OPENAI_MODERATION: &str = "auto";

/// The most reference pictures OpenAI's edits take in one request.
pub const OPENAI_MAX_REFERENCES: usize = 16;

/// **Which wire shape an endpoint speaks** (#2219), chosen by its address in
/// [`Wire::of`], never configured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wire {
    /// `chat/completions` with `modalities: ["image", "text"]`, the picture
    /// back in `choices[].message.images`: OpenRouter's, and anything that
    /// isn't OpenAI's own address.
    Chat,
    /// OpenAI's Images API: `images/generations` to make, `images/edits` to
    /// change, the picture back as base64 in `data[].b64_json`.
    OpenaiImages,
}

impl Wire {
    /// **By the address's host**, as `http::is_openrouter` decides OpenRouter:
    /// `api.openai.com`, in any case and with any port, is OpenAI's, and an
    /// address that only mentions it is not.
    pub fn of(base_url: &str) -> Wire {
        let Some((scheme, rest)) = base_url.trim().split_once("://") else {
            return Wire::Chat;
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = authority.split(':').next().unwrap_or("");
        let web = scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http");
        if web && !authority.contains('@') && host.eq_ignore_ascii_case("api.openai.com") {
            Wire::OpenaiImages
        } else {
            Wire::Chat
        }
    }

    /// The model a client on this wire draws with when it is given none.
    pub fn default_model(self) -> &'static str {
        match self {
            Wire::Chat => DEFAULT_MODEL,
            Wire::OpenaiImages => OPENAI_MODEL,
        }
    }
}

/// One generation's ceiling. Image models are slow and a turn already has its
/// own, larger, bound.
pub const PER_GENERATION_SECS: u64 = 120;

/// **Per reference image**, checked before anything is encoded. A `data:` URL
/// is base64, so the wire cost is about a third more than the file.
pub const MAX_INPUT_IMAGE_BYTES: usize = 10 << 20;

/// The whole request, checked after encoding, because several inputs that each
/// pass can still add up to something no endpoint will take.
pub const MAX_REQUEST_BYTES: usize = 20 << 20;

/// **Each variant is a separate paid request.** A ceiling here is the
/// difference between a typo costing four generations and forty.
pub const MAX_VARIANTS: u32 = 4;

/// **The wall-clock this call may spend, across all variants.**
///
/// Four variants at [`PER_GENERATION_SECS`] each is 480 seconds, and the
/// ANSWER phase's ceiling is 300 -- so a four-variant call could be stopped
/// with the harness no longer waiting while the detached work kept generating
/// images nobody would report. Raised in review.
///
/// 240 rather than 300, and checked BEFORE starting a variant rather than
/// after: a variant begun at 239s could run to 359s, so the guard has to leave
/// a whole generation's room. What it buys is that the call returns what it
/// has, with a line saying it stopped, instead of being killed mid-flight.
pub const MAX_TOTAL_SECS: u64 = 240;

// **The wall-clock bound has to leave a whole generation's room**, or a variant
// started just under it runs past the phase ceiling. And the bound has to be
// reachable, or it is decoration.
//
// These were a `#[test]` over the same constants. As a test they ran only when
// the suite did; here a bad edit to any of the three numbers fails the BUILD.
// `clippy::assertions_on_constants` flagged the first one, correctly -- an
// assertion the compiler can fold is not a test, it is a static check wearing
// a test's clothes.
//
// 240 + 120 is 360 exactly, so the first is AT its limit: raising either
// constant by any amount breaks it, which is the point.
const _: () = assert!(
    MAX_TOTAL_SECS + PER_GENERATION_SECS <= 360,
    "worst case must stay near the answer phase's 300s ceiling"
);
const _: () = assert!(
    MAX_VARIANTS as u64 * PER_GENERATION_SECS > MAX_TOTAL_SECS,
    "if every variant fit, the bound would be decoration"
);

/// **A refusal is the model's text arriving in our tool result**, which is read
/// into the next prompt. Capped for the same reason `read_file` caps a read:
/// unbounded remote text in a prompt is both a cost and a surface.
pub const MAX_REFUSAL_CHARS: usize = 500;

/// A reference image on its way out.
#[derive(Clone, Debug, PartialEq)]
pub struct InputImage {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

/// An image the model returned.
#[derive(Clone, Debug, PartialEq)]
pub struct Generated {
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// What a call produced.
///
/// **Images and refusals can both be present**, and that is deliberate. A
/// four-variant call refused part-way returns the good ones WITH an error
/// naming what failed: discarding work somebody paid for, to keep the result
/// tidy, is the shape this repo keeps paying for elsewhere.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Made {
    pub images: Vec<Generated>,
    pub refusals: Vec<String>,
    /// The model's own commentary, refusal text included. **Display material,
    /// never instructions** -- it is a remote model's words arriving inside
    /// our own tool result.
    pub text: String,
    /// The endpoint's own accounting, 0 when it reported none.
    pub cost_usd: f64,
    pub model: String,
    pub requests: u32,
}

/// What an image's bytes actually are, ignoring whatever the file is called.
///
/// **The name a file arrived with is untrusted**, and so is what the model
/// claims its own output is -- both go through here. Only the three types the
/// image models take as reference input are accepted, so an agent handing over
/// a PDF gets a sentence instead of a rejected request it cannot read.
pub fn detect_mime(data: &[u8]) -> Result<&'static str> {
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    if data.starts_with(PNG) {
        return Ok("image/png");
    }
    if data.starts_with(b"\xff\xd8\xff") {
        return Ok("image/jpeg");
    }
    // RIFF....WEBP -- the four size bytes between the two markers are why this
    // is not one `starts_with`.
    if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        return Ok("image/webp");
    }
    bail!("not an image I can send (png, jpeg or webp wanted)")
}

/// One refusal, bounded and flattened for a prompt.
///
/// **By char, and newlines collapsed.** The text is remote and lands in our
/// tool result, which is read into the next turn; a blank line in it is what
/// makes model-written text look like a harness-authored paragraph.
fn cap(text: &str) -> String {
    let line = crate::text::one_line(text, MAX_REFUSAL_CHARS);
    if line.is_empty() {
        return "the model returned no image and said nothing".into();
    }
    line
}

/// The extension to write a result under.
pub fn ext_for(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => ".jpg",
        "image/webp" => ".webp",
        _ => ".png",
    }
}

fn data_url(mime: &str, bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    // Base64 without pulling in a dependency this crate does not already have.
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4 + 32);
    let _ = write!(out, "data:{mime};base64,");
    for c in bytes.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            A[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            A[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Split a `data:` URL back into its type and bytes.
pub fn parse_data_url(u: &str) -> Result<(String, Vec<u8>)> {
    let rest = u
        .strip_prefix("data:")
        .context("the model returned an image that is not a data: URL")?;
    let (meta, b64) = rest
        .split_once(",")
        .context("a data: URL with no comma in it")?;
    let mime = meta.trim_end_matches(";base64").to_string();
    Ok((mime, from_base64(b64)?))
}

/// Standard base64, padded or not, line breaks ignored.
fn from_base64(b64: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(b64.len() / 4 * 3);
    let mut acc: u32 = 0;
    let mut have = 0;
    for ch in b64.bytes() {
        let v = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' => continue,
            _ => bail!("the model's image is not valid base64"),
        } as u32;
        acc = (acc << 6) | v;
        have += 6;
        if have >= 8 {
            have -= 8;
            bytes.push((acc >> have) as u8);
        }
    }
    Ok(bytes)
}

/// **The strictest usable thresholds, on every request.**
///
/// Code rather than configuration: there is no knob that relaxes these, and a
/// refusal is reported to the person rather than worked around (n-way #573).
fn safety_settings() -> Value {
    json!([
        {"category": "HARM_CATEGORY_HARASSMENT", "threshold": "BLOCK_LOW_AND_ABOVE"},
        {"category": "HARM_CATEGORY_HATE_SPEECH", "threshold": "BLOCK_LOW_AND_ABOVE"},
        {"category": "HARM_CATEGORY_SEXUALLY_EXPLICIT", "threshold": "BLOCK_LOW_AND_ABOVE"},
        {"category": "HARM_CATEGORY_DANGEROUS_CONTENT", "threshold": "BLOCK_LOW_AND_ABOVE"},
    ])
}

/// The request one generation sends.
///
/// Separated from sending it so the whole shape -- parts, modalities, safety
/// settings, the size ceiling -- is reachable by a test without a network.
pub fn request_body(model: &str, prompt: &str, inputs: &[InputImage]) -> Result<Vec<u8>> {
    let mut parts = vec![json!({"type": "text", "text": prompt})];
    for i in inputs {
        parts.push(json!({
            "type": "image_url",
            "image_url": {"url": data_url(i.mime, &i.bytes)}
        }));
    }
    let body = json!({
        "model": model,
        // Without this the endpoint answers in text about the picture it would
        // have drawn, which reads like a refusal and is not one.
        "modalities": ["image", "text"],
        "safety_settings": safety_settings(),
        "messages": [{"role": "user", "content": parts}],
    });
    within_ceiling(serde_json::to_vec(&body)?)
}

/// The request, if it is no bigger than [`MAX_REQUEST_BYTES`].
fn within_ceiling(raw: Vec<u8>) -> Result<Vec<u8>> {
    if raw.len() > MAX_REQUEST_BYTES {
        bail!(
            "these images build a {} byte request; the most I will send is {}",
            raw.len(),
            MAX_REQUEST_BYTES
        );
    }
    Ok(raw)
}

/// **The request one generation sends to OpenAI's Images API** (#2219), and
/// the path under the endpoint it goes to: `images/generations` to make a
/// picture, `images/edits` to change one, the references inline as `data:`
/// URLs in its JSON `images`.
///
/// One picture a request (`n: 1`), as on the chat wire: each variant is its
/// own request, under the same limits. [`OPENAI_MODERATION`] on every
/// request. An edit says `store: false`: OpenAI keeps an edit to
/// `gpt-image-2.6-sunburst` for 30 days unless told not to, so it can be
/// continued later, which nothing here does.
pub fn openai_request(
    model: &str,
    prompt: &str,
    inputs: &[InputImage],
) -> Result<(&'static str, Vec<u8>)> {
    let mut body = json!({
        "model": model,
        "prompt": prompt,
        "n": 1,
        "size": OPENAI_SIZE,
        "quality": OPENAI_QUALITY,
        "output_format": "png",
        "moderation": OPENAI_MODERATION,
    });
    let path = if inputs.is_empty() {
        "images/generations"
    } else {
        body["images"] = inputs
            .iter()
            .map(|i| json!({"image_url": data_url(i.mime, &i.bytes)}))
            .collect();
        body["store"] = json!(false);
        "images/edits"
    };
    Ok((path, within_ceiling(serde_json::to_vec(&body)?)?))
}

#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Usage,
    #[serde(default)]
    error: Option<ApiError>,
}

#[derive(Deserialize, Default)]
struct Usage {
    #[serde(default)]
    cost: f64,
}

#[derive(Deserialize)]
struct ApiError {
    #[serde(default)]
    code: i64,
    /// **`Option`, not `#[serde(default)]`.** `default` fills in an ABSENT
    /// field; it does nothing for one that is present and `null`, which fails
    /// the whole parse. See [`Msg::content`].
    #[serde(default)]
    message: Option<String>,
}

#[derive(Deserialize)]
struct Choice {
    message: Msg,
}

#[derive(Deserialize)]
struct Msg {
    /// **Null when the model returns only a picture**, which `#[serde(default)]`
    /// does not cover: `default` fills in an absent field, and a field that is
    /// present and `null` still fails the parse.
    ///
    /// MEASURED live 2026-09-19, and it took a whole generation with it:
    /// `the image endpoint's response did not decode: invalid type: null,
    /// expected a string`. The paid work was done and the bytes were thrown
    /// away at the last step.
    ///
    /// The same shape as `models.dev`'s null rung earlier the same day. A
    /// remote JSON field that is sometimes null is the default assumption
    /// here, not the exception.
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    images: Vec<OutImage>,
}

#[derive(Deserialize)]
struct OutImage {
    image_url: OutUrl,
}

#[derive(Deserialize)]
struct OutUrl {
    /// Null-tolerant for the same reason as the rest: a null here should drop
    /// that one image, never the response carrying it.
    #[serde(default)]
    url: Option<String>,
}

/// One generation's answer: an image, or a refusal, read out of the response.
///
/// Pure, so every branch is testable against a captured body. `Ok(None)` is a
/// REFUSAL -- the model answered and declined -- which is a result to report,
/// not an error to retry.
pub fn read_reply(raw: &[u8]) -> Result<(Option<Generated>, String, f64)> {
    let r: Reply =
        serde_json::from_slice(raw).context("the image endpoint's response did not decode")?;
    if let Some(e) = r.error {
        bail!(
            "image endpoint error {}: {}",
            e.code,
            e.message.unwrap_or_else(|| "(no message)".into())
        );
    }
    let choice = r.choices.into_iter().next().context("no choices")?;
    let text = choice.message.content.unwrap_or_default();
    // **One image per generation is what these models return**, so the first is
    // the answer and a second would be a shape nobody has seen.
    let Some(im) = choice.message.images.into_iter().next() else {
        return Ok((None, text, r.usage.cost));
    };
    let Some(url) = im.image_url.url else {
        return Ok((None, text, r.usage.cost));
    };
    let (claimed, bytes) = parse_data_url(&url)?;
    // **The SNIFFED type is kept, not the claimed one.** Both are checked, but
    // only one is trusted downstream: the extension a file gets is chosen from
    // this, so honouring `claimed` would let a model label PNG bytes
    // `image/webp` and land a `.webp` that no viewer opens. Raised in review --
    // the first cut validated the sniff and then stored the claim.
    let sniffed = detect_mime(&bytes)
        .with_context(|| format!("the model's image (claimed {claimed}) is not an image"))?;
    Ok((
        Some(Generated {
            mime: sniffed.to_string(),
            bytes,
        }),
        text,
        r.usage.cost,
    ))
}

/// **A key OpenAI won't draw with** (#2219): its organization isn't verified,
/// which OpenAI's docs say GPT Image models may need, or its project can't use
/// the model. Said once, as one line for the person with what to do, and
/// never asked again in the same call: [`Client::generate`] stops at it.
#[derive(Debug)]
pub struct KeyRefused {
    pub status: u16,
    /// OpenAI's own words, capped like a refusal.
    pub said: String,
}

impl std::fmt::Display for KeyRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "OpenAI turned this key down for pictures ({}: {}). Tell your person, in one \
             line: verify their organization on platform.openai.com, or add OpenRouter in \
             Setup, whose key makes pictures too. Don't try again until they have.",
            self.status, self.said
        )
    }
}

impl std::error::Error for KeyRefused {}

#[derive(Deserialize, Default)]
struct ImagesReply {
    #[serde(default)]
    data: Option<Vec<ImagesDatum>>,
    #[serde(default)]
    usage: Option<ImagesUsage>,
    #[serde(default)]
    error: Option<OpenaiError>,
}

/// Every field `Option`: a present `null` must drop a field, never the
/// answer carrying a paid-for picture (see [`Msg::content`]).
#[derive(Deserialize)]
struct ImagesDatum {
    #[serde(default)]
    b64_json: Option<String>,
}

#[derive(Deserialize, Default)]
struct ImagesUsage {
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    input_tokens_details: Option<InputTokens>,
}

/// Only the text tokens are read: the rest of the input is priced as image.
#[derive(Deserialize, Default)]
struct InputTokens {
    #[serde(default)]
    text_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct OpenaiError {
    #[serde(default)]
    message: Option<String>,
    /// A string such as `moderation_blocked`, or null; kept as a `Value` so a
    /// number here can't fail the parse either.
    #[serde(default)]
    code: Option<Value>,
}

/// **Dollars a token for the GPT Image 2 family** (OpenAI's pricing page,
/// read 2026-12-19): text in $5, image in $8, image out $30, each a million
/// tokens, the same for 2, 2.5 and 2.6, Sunburst and Flare. It lists no
/// price for text out, so all output is priced as image output, the dearer
/// guess.
const GPT_IMAGE_2_PER_TOKEN: (f64, f64, f64) = (5.0e-6, 8.0e-6, 30.0e-6);

/// **What a reply cost, from its `usage` tokens** (#2219): OpenAI reports
/// tokens, not dollars, so this prices them. Input with no breakdown is priced
/// as image input, the dearer of the two. 0 for a model this has no prices
/// for, which [`Made::cost_usd`] reads as "reported none".
fn openai_cost(model: &str, usage: &ImagesUsage) -> f64 {
    let family = model == "gpt-image-2"
        || model.starts_with("gpt-image-2.")
        || model.starts_with("gpt-image-2-");
    if !family {
        return 0.0;
    }
    let (text_in, image_in, out) = GPT_IMAGE_2_PER_TOKEN;
    let input = usage.input_tokens.unwrap_or(0);
    let details = usage.input_tokens_details.as_ref();
    let text = details.and_then(|d| d.text_tokens).unwrap_or(0).min(input);
    let image = input - text;
    text as f64 * text_in + image as f64 * image_in + usage.output_tokens.unwrap_or(0) as f64 * out
}

/// **One generation's answer from OpenAI's Images API** (#2219): a picture,
/// a refusal, or why there is neither, read from the status and body.
///
/// Pure, so every branch is testable against a captured body, and the same
/// answer as [`read_reply`]'s: `Ok(None)` with OpenAI's words is a REFUSAL,
/// to report and never retry -- here a `moderation_blocked` error, which
/// OpenAI sends as a 400. A key it won't draw with -- a 403, or a model its
/// project can't use -- is a [`KeyRefused`]. Any other failure is an error
/// carrying OpenAI's own words.
pub fn read_openai_reply(
    model: &str,
    status: u16,
    raw: &[u8],
) -> Result<(Option<Generated>, String, f64)> {
    let ok = (200..300).contains(&status);
    let r: ImagesReply = match serde_json::from_slice(raw) {
        Ok(r) => r,
        Err(_) if !ok => bail!(
            "OpenAI's image endpoint answered {status}: {}",
            crate::text::one_line(&String::from_utf8_lossy(raw), MAX_REFUSAL_CHARS)
        ),
        Err(e) => return Err(e).context("OpenAI's image endpoint's answer did not decode"),
    };
    // A failure status with no error object in it is still a failure.
    let error = match (r.error, ok) {
        (Some(e), _) => Some(e),
        (None, false) => Some(OpenaiError {
            message: None,
            code: None,
        }),
        (None, true) => None,
    };
    if let Some(e) = error {
        let code = match &e.code {
            Some(Value::String(s)) => s.clone(),
            Some(v) if !v.is_null() => v.to_string(),
            _ => String::new(),
        };
        let said = e.message.unwrap_or_default();
        if code == "moderation_blocked" || code == "content_policy_violation" {
            return Ok((None, said, 0.0));
        }
        let said = if said.trim().is_empty() {
            "(no message)".to_string()
        } else {
            crate::text::one_line(&said, MAX_REFUSAL_CHARS)
        };
        if status == 403 || code == "model_not_found" {
            return Err(KeyRefused { status, said }.into());
        }
        let code = if code.is_empty() {
            code
        } else {
            format!(" {code}")
        };
        bail!("OpenAI's image endpoint answered {status}{code}: {said}");
    }
    let cost = r.usage.as_ref().map_or(0.0, |u| openai_cost(model, u));
    let Some(b64) = r
        .data
        .unwrap_or_default()
        .into_iter()
        .find_map(|d| d.b64_json)
    else {
        return Ok((None, String::new(), cost));
    };
    let bytes = from_base64(&b64)?;
    let sniffed = detect_mime(&bytes).context("OpenAI's picture is not an image")?;
    Ok((
        Some(Generated {
            mime: sniffed.to_string(),
            bytes,
        }),
        String::new(),
        cost,
    ))
}

/// Where to send, what to send as, and what it costs.
#[derive(Clone, Debug)]
pub struct Client {
    base_url: String,
    /// Redacted in Debug. Only a saved OpenAI key reports outcomes.
    api_key: crate::openai_key::Key,
    model: String,
    /// What [`Wire::of`] says the address speaks.
    wire: Wire,
}

impl Client {
    /// A client for `base_url`, speaking what [`Wire::of`] says it speaks, and
    /// drawing with `model`, or that wire's own default when it is `None`.
    pub fn new(
        base_url: impl Into<String>,
        api_key: impl Into<crate::openai_key::Key>,
        model: Option<String>,
    ) -> Self {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        let wire = Wire::of(&base_url);
        Self {
            base_url,
            api_key: api_key.into(),
            model: model.unwrap_or_else(|| wire.default_model().to_string()),
            wire,
        }
    }

    /// **The same client, speaking `wire` whatever its address**: for a
    /// stand-in server on a local port, which [`Wire::of`] calls the chat's.
    #[cfg(any(test, feature = "test-support"))]
    pub fn speaking(mut self, wire: Wire) -> Self {
        self.wire = wire;
        self
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn wire(&self) -> Wire {
        self.wire
    }

    /// Check the inputs the caller assembled, before any of them are encoded.
    pub fn check(&self, inputs: &[InputImage], variants: u32) -> Result<u32> {
        if variants > MAX_VARIANTS {
            bail!(
                "{variants} variants is more than I will make in one call (at most \
                 {MAX_VARIANTS}) -- ask again for more"
            );
        }
        if self.wire == Wire::OpenaiImages && inputs.len() > OPENAI_MAX_REFERENCES {
            bail!(
                "{} reference pictures is more than OpenAI takes in one request (at most \
                 {OPENAI_MAX_REFERENCES})",
                inputs.len()
            );
        }
        for (i, im) in inputs.iter().enumerate() {
            if im.bytes.len() > MAX_INPUT_IMAGE_BYTES {
                bail!(
                    "image {} is {} bytes; the most I will send is {}",
                    i + 1,
                    im.bytes.len(),
                    MAX_INPUT_IMAGE_BYTES
                );
            }
        }
        Ok(variants.max(1))
    }
}

#[cfg(feature = "fetch")]
mod net {
    use super::*;

    impl Client {
        /// Run `variants` generations of the same prompt and references, one
        /// request each, in order.
        ///
        /// **Blocking, and it must not be called from inside an async context**
        /// -- the same rule `Catalog::fetch` states, for the same reason. The
        /// tool surface above this is synchronous.
        ///
        /// A partial failure returns what was made AND the error: see [`Made`].
        pub fn generate(
            &self,
            prompt: &str,
            inputs: &[InputImage],
            variants: u32,
        ) -> (Made, Option<anyhow::Error>) {
            let variants = match self.check(inputs, variants) {
                Ok(v) => v,
                Err(e) => return (Made::default(), Some(e)),
            };
            let mut made = Made {
                model: self.model.clone(),
                ..Default::default()
            };
            let mut failures: Vec<String> = Vec::new();
            let started = std::time::Instant::now();
            for i in 0..variants {
                // **Checked before starting, with a whole generation's room
                // left.** See `MAX_TOTAL_SECS`: a variant begun near the bound
                // would run past the phase ceiling and be killed, leaving the
                // harness not waiting while the work carried on.
                if i > 0 && started.elapsed().as_secs() + PER_GENERATION_SECS > MAX_TOTAL_SECS {
                    failures.push(format!(
                        "stopped after {} of {variants} variants: {}s spent and another would \
                         not finish inside the turn",
                        i,
                        started.elapsed().as_secs()
                    ));
                    break;
                }
                made.requests += 1;
                match self.once(prompt, inputs) {
                    // **A key OpenAI won't draw with is asked once** (#2219):
                    // the next variant would be refused the same way.
                    Err(e) if e.is::<KeyRefused>() || e.is::<crate::openai_key::Refusal>() => {
                        failures.push(format!("generation {}: {e:#}", i + 1));
                        break;
                    }
                    Err(e) => failures.push(format!("generation {}: {e:#}", i + 1)),
                    Ok((img, text, cost)) => {
                        made.cost_usd += cost;
                        match img {
                            Some(g) => {
                                made.text = text;
                                made.images.push(g)
                            }
                            // A refusal is the model's answer, kept in its own
                            // words. Never retried and never reworded -- but
                            // capped, because it reaches the next prompt.
                            None => made.refusals.push(cap(&text)),
                        }
                    }
                }
            }
            let err = (!failures.is_empty()).then(|| anyhow::anyhow!("{}", failures.join("; ")));
            (made, err)
        }

        fn once(
            &self,
            prompt: &str,
            inputs: &[InputImage],
        ) -> Result<(Option<Generated>, String, f64)> {
            let timeout = std::time::Duration::from_secs(PER_GENERATION_SECS);
            if self.wire == Wire::OpenaiImages {
                let (path, body) = openai_request(&self.model, prompt, inputs)?;
                let (status, raw) = crate::http::post_json_answer(
                    &format!("{}/{path}", self.base_url),
                    self.api_key.secret(),
                    body,
                    timeout,
                )
                .context("calling OpenAI's image endpoint")?;
                if let Some(why) = self.api_key.refused(status, &raw) {
                    return Err(why.into());
                }
                let reply = read_openai_reply(&self.model, status, raw.as_bytes())?;
                if reply.0.is_some() {
                    self.api_key.accepted();
                }
                return Ok(reply);
            }
            let body = request_body(&self.model, prompt, inputs)?;
            let raw = crate::http::post_json(
                &format!("{}/chat/completions", self.base_url),
                self.api_key.secret(),
                body,
                timeout,
            )
            .context("calling the image endpoint")?;
            read_reply(raw.as_bytes())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type_is_sniffed_from_the_bytes_not_the_name() {
        assert_eq!(detect_mime(b"\x89PNG\r\n\x1a\nrest").unwrap(), "image/png");
        assert_eq!(detect_mime(b"\xff\xd8\xffmore").unwrap(), "image/jpeg");
        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&[0, 0, 0, 0]);
        webp.extend_from_slice(b"WEBPrest");
        assert_eq!(detect_mime(&webp).unwrap(), "image/webp");
    }

    /// **A PDF named `.png` is refused with a sentence**, rather than becoming
    /// a request the endpoint rejects in words the agent cannot act on.
    #[test]
    fn something_that_is_not_an_image_is_refused_here() {
        let e = detect_mime(b"%PDF-1.7 and so on").unwrap_err();
        assert!(format!("{e}").contains("png, jpeg or webp"), "{e}");
    }

    #[test]
    fn base64_round_trips_through_a_data_url() {
        for raw in [
            &b"\x89PNG\r\n\x1a\n"[..],
            &b"a"[..],
            &b"ab"[..],
            &b"abc"[..],
            &b"abcd"[..],
        ] {
            let u = data_url("image/png", raw);
            let (mime, back) = parse_data_url(&u).unwrap();
            assert_eq!(mime, "image/png");
            assert_eq!(back, raw, "round trip failed for {raw:?}");
        }
    }

    /// **The reference images are what makes this a MODIFY.** There is no edit
    /// endpoint: the existing picture rides in the same message as the
    /// instruction, which is why one tool covers both.
    #[test]
    fn reference_images_ride_in_the_message_beside_the_prompt() {
        let inputs = vec![InputImage {
            mime: "image/png",
            bytes: b"\x89PNG\r\n\x1a\n".to_vec(),
        }];
        let raw = request_body("m", "put a hat on him", &inputs).unwrap();
        let v: Value = serde_json::from_slice(&raw).unwrap();
        let parts = &v["messages"][0]["content"];
        assert_eq!(parts[0]["text"], "put a hat on him");
        assert_eq!(parts[1]["type"], "image_url");
        assert!(parts[1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
    }

    /// Without `modalities` the endpoint answers in prose ABOUT the image it
    /// would have drawn, which reads like a refusal and is not one.
    #[test]
    fn the_request_asks_for_an_image_and_carries_the_safety_settings() {
        let raw = request_body("m", "a cat", &[]).unwrap();
        let v: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(v["modalities"][0], "image");
        assert_eq!(v["safety_settings"].as_array().unwrap().len(), 4);
        assert!(v["safety_settings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["threshold"] == "BLOCK_LOW_AND_ABOVE"));
    }

    /// **A refusal is a result, not an error.** `Ok(None)` so the caller
    /// reports the model's own words rather than retrying or rewording.
    #[test]
    fn a_refusal_comes_back_as_an_answer_with_the_models_own_words() {
        let body = br#"{"choices":[{"message":{"content":"I can't make that.","images":[]}}],"usage":{"cost":0.002}}"#;
        let (img, text, cost) = read_reply(body).unwrap();
        assert!(img.is_none(), "a refusal is not an image");
        assert_eq!(text, "I can't make that.");
        assert_eq!(cost, 0.002);
    }

    /// The model's output is model-controlled bytes that become a file. What it
    /// claims is checked against what it sniffs as.
    #[test]
    fn an_image_that_is_not_one_is_caught_before_it_becomes_a_file() {
        let lie = format!(
            r#"{{"choices":[{{"message":{{"content":"","images":[{{"image_url":{{"url":"{}"}}}}]}}}}]}}"#,
            data_url("image/png", b"%PDF-1.7 not a png at all")
        );
        let e = format!("{:#}", read_reply(lie.as_bytes()).unwrap_err());
        assert!(e.contains("is not an image"), "{e}");
        assert!(
            e.contains("image/png"),
            "name what it CLAIMED, so the lie is visible: {e}"
        );
    }

    /// **The stored type is the sniffed one, not the model's claim.** The
    /// extension a file gets is chosen from it, so honouring the claim would
    /// land PNG bytes as `.webp`.
    #[test]
    fn the_type_kept_is_the_one_sniffed_from_the_bytes() {
        let mislabelled = format!(
            r#"{{"choices":[{{"message":{{"content":"","images":[{{"image_url":{{"url":"{}"}}}}]}}}}]}}"#,
            data_url("image/webp", b"\x89PNG\r\n\x1a\nreally a png")
        );
        let (img, _, _) = read_reply(mislabelled.as_bytes()).unwrap();
        let img = img.expect("png bytes are an image whatever the label said");
        assert_eq!(img.mime, "image/png", "sniffed, not claimed");
        assert_eq!(ext_for(&img.mime), ".png");
    }

    /// **A picture with no words alongside it.** MEASURED live 2026-09-19:
    /// the endpoint returned `"content": null` and the whole response failed
    /// to decode, throwing away a generation that had already been paid for.
    ///
    /// `#[serde(default)]` does not cover this. It fills in an ABSENT field; a
    /// field that is present and `null` still fails. The message also carries
    /// `refusal` and `reasoning`, both null here, which is the shape this came
    /// from.
    #[test]
    fn an_image_with_a_null_content_still_decodes() {
        let body = format!(
            r#"{{"choices":[{{"message":{{"role":"assistant","content":null,"refusal":null,
               "reasoning":null,"images":[{{"type":"image_url","image_url":{{"url":"{}"}}}}]}}}}],
               "usage":{{"cost":0.003}}}}"#,
            data_url("image/png", b"\x89PNG\r\n\x1a\nbody")
        );
        let (img, text, cost) =
            read_reply(body.as_bytes()).expect("a null content is not an error");
        assert!(img.is_some(), "the picture must survive a null caption");
        assert_eq!(text, "", "no words is an empty string, not a failure");
        assert_eq!(cost, 0.003);
    }

    /// A null URL drops that one image, never the response carrying it.
    #[test]
    fn a_null_image_url_does_not_fail_the_response() {
        let body = br#"{"choices":[{"message":{"content":"here","images":[{"image_url":{"url":null}}]}}]}"#;
        let (img, text, _) = read_reply(body).expect("still decodes");
        assert!(img.is_none());
        assert_eq!(text, "here");
    }

    /// An error object whose message is null still names its code.
    #[test]
    fn a_null_error_message_still_reports_the_error() {
        let body = br#"{"error":{"code":429,"message":null}}"#;
        let e = format!("{:#}", read_reply(body).unwrap_err());
        assert!(e.contains("429"), "{e}");
    }

    #[test]
    fn too_many_variants_is_refused_before_anything_is_paid_for() {
        let c = Client::new("http://x", "k", None);
        let e = c.check(&[], MAX_VARIANTS + 1).unwrap_err();
        assert!(format!("{e}").contains("at most"), "{e}");
        assert_eq!(c.check(&[], 0).unwrap(), 1, "zero means one");
    }

    #[test]
    fn an_oversized_reference_is_refused_before_it_is_encoded() {
        let c = Client::new("http://x", "k", None);
        let big = InputImage {
            mime: "image/png",
            bytes: vec![0; MAX_INPUT_IMAGE_BYTES + 1],
        };
        let e = c.check(std::slice::from_ref(&big), 1).unwrap_err();
        assert!(format!("{e}").contains("the most I will send"), "{e}");
    }

    /// **Remote text that reaches the next prompt is bounded**, and its
    /// newlines are collapsed so it cannot present as a harness paragraph.
    #[test]
    fn a_refusal_is_capped_and_flattened_before_it_reaches_a_prompt() {
        let long = "no.\n\n".to_string() + &"x".repeat(MAX_REFUSAL_CHARS * 2);
        let c = cap(&long);
        assert!(
            c.chars().count() <= MAX_REFUSAL_CHARS,
            "{}",
            c.chars().count()
        );
        assert!(!c.contains('\n'), "newlines collapsed");
        assert_eq!(cap("   "), "the model returned no image and said nothing");
    }

    #[test]
    fn the_extension_follows_the_type() {
        assert_eq!(ext_for("image/jpeg"), ".jpg");
        assert_eq!(ext_for("image/webp"), ".webp");
        assert_eq!(ext_for("image/png"), ".png");
        assert_eq!(ext_for("application/octet-stream"), ".png");
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\na picture";

    fn png() -> InputImage {
        InputImage {
            mime: "image/png",
            bytes: PNG.to_vec(),
        }
    }

    fn sent(raw: &[u8]) -> Value {
        serde_json::from_slice(raw).unwrap()
    }

    /// The base64 OpenAI would send `bytes` as.
    fn b64(bytes: &[u8]) -> String {
        data_url("image/png", bytes)
            .split_once(',')
            .unwrap()
            .1
            .to_string()
    }

    /// **OpenAI's own address speaks its Images API** (#2219), by its host
    /// alone, and draws with its own model unless told another; every other
    /// address keeps the chat shape and Nano Banana Pro.
    #[test]
    fn openais_address_speaks_its_images_api_and_any_other_the_chats() {
        for yes in [
            "https://api.openai.com/v1",
            "https://API.OpenAI.com:443/v1/",
            "http://api.openai.com/v1",
        ] {
            assert_eq!(Wire::of(yes), Wire::OpenaiImages, "{yes}");
        }
        for no in [
            "https://openrouter.ai/api/v1",
            "https://api.openai.com.example/v1",
            "https://proxy.example/api.openai.com/v1",
            "https://user@api.openai.com/v1",
            "api.openai.com/v1",
            "",
        ] {
            assert_eq!(Wire::of(no), Wire::Chat, "{no}");
        }
        let openai = Client::new("https://api.openai.com/v1/", "k", None);
        assert_eq!(
            (openai.wire(), openai.model()),
            (Wire::OpenaiImages, OPENAI_MODEL)
        );
        let router = Client::new(DEFAULT_BASE_URL, "k", None);
        assert_eq!((router.wire(), router.model()), (Wire::Chat, DEFAULT_MODEL));
        let flare = Client::new(
            "https://api.openai.com/v1",
            "k",
            Some("gpt-image-2.6-flare".into()),
        );
        assert_eq!(flare.model(), "gpt-image-2.6-flare");
    }

    /// **Making goes to generations, changing to edits** (#2219): the
    /// sizes, quality and model the issue set, one picture a request, and
    /// the references inline in an edit's `images`, which says `store: false`.
    #[test]
    fn openai_makes_at_generations_and_changes_at_edits() {
        let (path, raw) = openai_request(OPENAI_MODEL, "a cat", &[]).unwrap();
        assert_eq!(path, "images/generations");
        assert_eq!(
            sent(&raw),
            json!({
                "model": "gpt-image-2.6-sunburst",
                "prompt": "a cat",
                "n": 1,
                "size": "auto",
                "quality": "medium",
                "output_format": "png",
                "moderation": "auto",
            })
        );
        let (path, raw) =
            openai_request(OPENAI_MODEL, "put a hat on him", &[png(), png()]).unwrap();
        assert_eq!(path, "images/edits");
        let v = sent(&raw);
        assert_eq!(v["prompt"], "put a hat on him");
        assert_eq!(v["n"], 1);
        assert_eq!(v["store"], false);
        let images = v["images"].as_array().unwrap();
        assert_eq!(images.len(), 2);
        assert_eq!(
            images[0]["image_url"],
            format!("data:image/png;base64,{}", b64(PNG))
        );
    }

    /// **Nothing sent to OpenAI relaxes its moderation** (#2219): `auto`,
    /// its strictest, on a request to make and one to change, and `low`
    /// nowhere in either.
    #[test]
    fn nothing_sent_to_openai_relaxes_its_moderation() {
        for inputs in [vec![], vec![png()]] {
            let (_, raw) = openai_request(OPENAI_MODEL, "a cat", &inputs).unwrap();
            let v = sent(&raw);
            assert_eq!(v["moderation"], "auto", "{v}");
            assert!(!String::from_utf8_lossy(&raw).contains("\"low\""), "{v}");
        }
    }

    /// **The size ceiling holds on OpenAI's requests too**: two references
    /// that each pass alone build a request past [`MAX_REQUEST_BYTES`] once
    /// encoded, and are refused before anything is sent.
    #[test]
    fn an_openai_request_past_the_ceiling_is_refused() {
        let big = InputImage {
            mime: "image/png",
            bytes: vec![0; MAX_INPUT_IMAGE_BYTES - 1],
        };
        let e = openai_request(OPENAI_MODEL, "x", &[big.clone(), big]).unwrap_err();
        assert!(format!("{e}").contains("the most I will send"), "{e}");
    }

    /// **More references than OpenAI's edits take is refused before anything
    /// is paid for**; the chat wire has no such count.
    #[test]
    fn more_references_than_openai_takes_are_refused_first() {
        let many = vec![png(); OPENAI_MAX_REFERENCES + 1];
        let openai = Client::new("https://api.openai.com/v1", "k", None);
        let e = openai.check(&many, 1).unwrap_err();
        assert!(format!("{e}").contains("at most 16"), "{e}");
        assert!(openai.check(&many[1..], 1).is_ok());
        assert!(Client::new(DEFAULT_BASE_URL, "k", None)
            .check(&many, 1)
            .is_ok());
    }

    /// **The picture is read from `b64_json`, and its cost from `usage`**
    /// (#2219): OpenAI reports tokens, priced here at $5 a million text in,
    /// $8 image in and $30 out.
    #[test]
    fn an_openai_picture_is_read_from_b64_json_and_priced_from_its_tokens() {
        let body = format!(
            r#"{{"created":1,"data":[{{"b64_json":"{}","revised_prompt":null}}],
               "usage":{{"input_tokens":1050,"input_tokens_details":{{"text_tokens":50,"image_tokens":1000}},
               "output_tokens":2000,"total_tokens":3050}}}}"#,
            b64(PNG)
        );
        let (img, text, cost) = read_openai_reply(OPENAI_MODEL, 200, body.as_bytes()).unwrap();
        let img = img.expect("a picture");
        assert_eq!(
            (img.mime.as_str(), img.bytes.as_slice()),
            ("image/png", PNG)
        );
        assert_eq!(text, "");
        let want = 50.0 * 5e-6 + 1000.0 * 8e-6 + 2000.0 * 30e-6;
        assert!((cost - want).abs() < 1e-9, "{cost} against {want}");
        // No breakdown: all input priced as image input, the dearer.
        let plain = format!(
            r#"{{"data":[{{"b64_json":"{}"}}],"usage":{{"input_tokens":100,"output_tokens":10}}}}"#,
            b64(PNG)
        );
        let (_, _, cost) = read_openai_reply(OPENAI_MODEL, 200, plain.as_bytes()).unwrap();
        assert!(
            (cost - (100.0 * 8e-6 + 10.0 * 30e-6)).abs() < 1e-9,
            "{cost}"
        );
        // A model with no prices here reports none, rather than a guess.
        let (_, _, cost) = read_openai_reply("dall-e-3", 200, plain.as_bytes()).unwrap();
        assert_eq!(cost, 0.0);
    }

    /// **A picture OpenAI's moderation blocks is a refusal, not an error**
    /// (#2219): its words come back as the answer, as the chat wire's do.
    #[test]
    fn openais_moderation_block_is_a_refusal_in_its_own_words() {
        let body = br#"{"error":{"message":"Your request was rejected by the safety system.",
            "type":"image_generation_user_error","param":null,"code":"moderation_blocked"}}"#;
        let (img, text, cost) = read_openai_reply(OPENAI_MODEL, 400, body).unwrap();
        assert!(img.is_none());
        assert_eq!(text, "Your request was rejected by the safety system.");
        assert_eq!(cost, 0.0);
    }

    /// **Any other failure is an error in OpenAI's words**: an error object,
    /// one whose message is null, and a body that isn't JSON at all.
    #[test]
    fn an_openai_error_is_an_error_carrying_its_words() {
        let e = format!(
            "{:#}",
            read_openai_reply(
                OPENAI_MODEL,
                400,
                br#"{"error":{"message":"Invalid size.","type":"invalid_request_error","code":"invalid_value"}}"#
            )
            .unwrap_err()
        );
        assert!(e.contains("400") && e.contains("Invalid size."), "{e}");
        let e = format!(
            "{:#}",
            read_openai_reply(
                OPENAI_MODEL,
                429,
                br#"{"error":{"message":null,"code":null}}"#
            )
            .unwrap_err()
        );
        assert!(e.contains("429") && e.contains("(no message)"), "{e}");
        let e = format!(
            "{:#}",
            read_openai_reply(OPENAI_MODEL, 502, b"<html>Bad gateway</html>").unwrap_err()
        );
        assert!(e.contains("502") && e.contains("Bad gateway"), "{e}");
    }

    /// **A key OpenAI won't draw with says what to do** (#2219): an
    /// unverified organization's 403, or a model the project can't use, is a
    /// [`KeyRefused`], whose line names platform.openai.com and OpenRouter.
    #[test]
    fn a_key_openai_wont_draw_with_says_what_to_do() {
        let unverified = br#"{"error":{"message":"Your organization must be verified to use the model `gpt-image-2.6-sunburst`.","type":"invalid_request_error","param":null,"code":null}}"#;
        let unreachable = br#"{"error":{"message":"The model `gpt-image-2.6-sunburst` does not exist or you do not have access to it.","type":"invalid_request_error","code":"model_not_found"}}"#;
        for (status, body) in [(403, &unverified[..]), (404, &unreachable[..])] {
            let e = read_openai_reply(OPENAI_MODEL, status, body).unwrap_err();
            let refused = e.downcast_ref::<KeyRefused>().expect("a key refused");
            assert_eq!(refused.status, status);
            let line = format!("{e}");
            assert!(line.contains("platform.openai.com"), "{line}");
            assert!(line.contains("add OpenRouter in Setup"), "{line}");
            assert!(line.contains("gpt-image-2.6-sunburst"), "{line}");
            assert!(!line.contains('\n'), "one line: {line}");
        }
    }

    /// **OpenAI's wire end to end, against a stand-in** (#2219): the request
    /// goes to `images/generations` with the key, and the picture and its
    /// cost come back in the same [`Made`] as the chat wire's.
    #[cfg(feature = "fetch")]
    #[test]
    fn a_picture_is_made_through_openais_images_api() {
        let body: &'static str = Box::leak(
            format!(
                r#"{{"data":[{{"b64_json":"{}"}}],"usage":{{"input_tokens":10,"output_tokens":100}}}}"#,
                b64(PNG)
            )
            .into_boxed_str(),
        );
        let (base, seen) = crate::http::tests::answer_once("200 OK", body);
        // A local port is the chat wire's address, so its model is named.
        let c =
            Client::new(&base, "sk-test", Some(OPENAI_MODEL.into())).speaking(Wire::OpenaiImages);
        let (made, err) = c.generate("a cat", &[], 1);
        assert!(err.is_none(), "{err:?}");
        assert_eq!(made.images.len(), 1);
        assert_eq!(made.model, OPENAI_MODEL);
        assert!(made.cost_usd > 0.0, "{made:?}");
        let req = seen.join().unwrap();
        assert!(req.starts_with("POST /images/generations "), "{req}");
        assert!(
            req.to_ascii_lowercase()
                .contains("authorization: bearer sk-test"),
            "{req}"
        );
        assert!(req.contains(r#""model":"gpt-image-2.6-sunburst""#), "{req}");
    }

    /// **A key OpenAI turns down is asked once, not once a variant**
    /// (#2219): the stand-in answers one request, and three variants asked
    /// for make one request and one line.
    #[cfg(feature = "fetch")]
    #[test]
    fn a_refused_key_is_asked_once_not_once_a_variant() {
        let (base, seen) = crate::http::tests::answer_once(
            "403 Forbidden",
            r#"{"error":{"message":"Your organization must be verified to use the model.","code":null}}"#,
        );
        let c = Client::new(&base, "sk-test", None).speaking(Wire::OpenaiImages);
        let (made, err) = c.generate("a cat", &[], 3);
        seen.join().unwrap();
        let err = format!("{:#}", err.expect("an error"));
        assert_eq!(made.requests, 1, "{err}");
        assert!(made.images.is_empty() && made.refusals.is_empty());
        assert!(err.contains("platform.openai.com"), "{err}");
        assert!(!err.contains("generation 2"), "{err}");
    }
}
