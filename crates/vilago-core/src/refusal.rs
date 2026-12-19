//! **Why a model provider refused a turn, as a type** (#957).
//!
//! Each runtime makes one from what it has where the wire is: a routed
//! adapter from the HTTP status and body, Claude Code from its rate-limit
//! event and `api_error_status`, Codex from its `turn.failed` sentence. The
//! harness writes the words from the type and never searches the text, as it
//! does for [`crate::LoginRefused`]. A 401 is not one of these: it stays
//! `LoginRefused`, with its own notice and renewal.
//!
//! It displays as the failure always read (`raw`), so the log and anything
//! that still formats the error see the same text as before.

use serde_json::Value;

/// **Which service refused**, by the name a person knows it by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Service {
    OpenRouter,
    OllamaCloud,
    Claude,
    Codex,
    /// Any other OpenAI-compatible server, by its provider entry's name.
    Other(String),
}

impl Service {
    /// **A routed provider's service, from its base URL.** OpenRouter and
    /// Ollama Cloud by their hosts; anything else by the entry's `name`.
    pub fn of_base(name: &str, base_url: &str) -> Service {
        if crate::http::is_openrouter(base_url) {
            return Service::OpenRouter;
        }
        let host = reqwest::Url::parse(base_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_ascii_lowercase));
        match host.as_deref() {
            Some(h) if h == "ollama.com" || h.ends_with(".ollama.com") => Service::OllamaCloud,
            _ => Service::Other(name.to_string()),
        }
    }

    /// The name said to a person.
    pub fn name(&self) -> &str {
        match self {
            Service::OpenRouter => "OpenRouter",
            Service::OllamaCloud => "Ollama Cloud",
            Service::Claude => "Claude",
            Service::Codex => "Codex",
            Service::Other(n) => n,
        }
    }
}

/// **What kind of refusal**, each with a different next move for a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// A subscription's usage limit (Claude, Codex): wait for the reset.
    UsageLimit,
    /// Too many requests just now: try again shortly.
    RateLimited,
    /// The account has no credits: add some.
    NoCredits,
    /// The model asked for is not served: pick another.
    ModelUnavailable { model: Option<String> },
    /// The service could not reach the model: try again shortly.
    Overloaded,
}

/// **A refusal**: who, what kind, and when it resets if that is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub service: Service,
    pub kind: Kind,
    /// The reset, in Unix seconds, when the provider said.
    pub until: Option<u64>,
    /// The failure as it always read, for the log.
    pub raw: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.raw)
    }
}

impl std::error::Error for Refused {}

/// **A refusal from an HTTP status and its body** (DOCUMENTED, OpenRouter's
/// and Ollama's error pages, read 2026-10-10): 402 credits, 429 rate limit,
/// 404 model, 502 model down, 503 OpenRouter's "no available model provider
/// that meets your routing requirements" and Ollama's overload. A 400 counts
/// only when its body names a missing model. `None` for anything else, which
/// is said as it always was. `retry_after` is the header's seconds.
pub fn of_http(
    service: Service,
    status: u16,
    body: &str,
    model: &str,
    retry_after: Option<u64>,
    now: u64,
    raw: String,
) -> Option<Refused> {
    let unavailable = || Kind::ModelUnavailable {
        model: Some(model.to_string()),
    };
    let kind = match status {
        402 => Kind::NoCredits,
        429 => Kind::RateLimited,
        404 => unavailable(),
        503 if service == Service::OpenRouter => unavailable(),
        502 | 503 | 529 => Kind::Overloaded,
        400 if names_a_missing_model(body) => unavailable(),
        _ => return None,
    };
    let until = match kind {
        Kind::RateLimited => retry_after.map(|s| now + s),
        _ => None,
    };
    Some(Refused {
        service,
        kind,
        until,
        raw,
    })
}

/// **A refusal sent inside a 200 stream** (DOCUMENTED): OpenRouter's error
/// object carries a numeric `code`, read as a status; Ollama's is a bare
/// string, read by its words. Ollama Cloud's plan limits are not documented,
/// so its "usage limit" reads as a rate limit until one is seen.
pub fn of_stream_error(
    service: Service,
    error: &Value,
    model: &str,
    now: u64,
    raw: String,
) -> Option<Refused> {
    if let Some(code) = error.get("code").and_then(Value::as_u64) {
        let code = u16::try_from(code).ok()?;
        return of_http(service, code, &error.to_string(), model, None, now, raw);
    }
    let said = error
        .as_str()
        .or_else(|| error.get("message").and_then(Value::as_str))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let kind = if said.contains("rate limit")
        || said.contains("too many requests")
        || said.contains("usage limit")
    {
        Kind::RateLimited
    } else if names_a_missing_model(&said) {
        Kind::ModelUnavailable {
            model: Some(model.to_string()),
        }
    } else {
        return None;
    };
    Some(Refused {
        service,
        kind,
        until: None,
        raw,
    })
}

/// Whether a body names a missing model (OpenRouter's "No endpoints found",
/// a "model ... not found", "does not exist", "not a valid model").
fn names_a_missing_model(body: &str) -> bool {
    let low = body.to_ascii_lowercase();
    low.contains("no endpoints found")
        || (low.contains("model")
            && (low.contains("not found")
                || low.contains("does not exist")
                || low.contains("not a valid model")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: u64 = 1_791_684_000;

    fn http(service: Service, status: u16, body: &str) -> Option<Kind> {
        of_http(
            service,
            status,
            body,
            "qwen3-coder",
            None,
            NOW,
            "raw".into(),
        )
        .map(|r| r.kind)
    }

    /// **Each documented status reads as its kind** (DOCUMENTED bodies, 2026-10-10).
    #[test]
    fn each_documented_status_is_its_kind() {
        let or = || Service::OpenRouter;
        assert_eq!(
            http(
                or(),
                402,
                r#"{"error":{"code":402,"message":"Insufficient credits"}}"#
            ),
            Some(Kind::NoCredits)
        );
        assert_eq!(
            http(
                or(),
                429,
                r#"{"error":{"code":429,"message":"Rate limit exceeded"}}"#
            ),
            Some(Kind::RateLimited)
        );
        assert_eq!(
            http(
                or(),
                404,
                r#"{"error":{"code":404,"message":"No endpoints found for qwen3-coder"}}"#
            ),
            Some(Kind::ModelUnavailable {
                model: Some("qwen3-coder".into())
            })
        );
        assert_eq!(http(or(), 502, "{}"), Some(Kind::Overloaded));
        assert_eq!(
            http(
                Service::OllamaCloud,
                404,
                r#"{"error":"model 'qwen3-coder' not found"}"#
            ),
            Some(Kind::ModelUnavailable {
                model: Some("qwen3-coder".into())
            })
        );
    }

    /// **A 503 is two things**: OpenRouter's says no provider meets the
    /// routing (the model, as asked, is not served); Ollama's is overload.
    #[test]
    fn a_503_is_the_model_on_openrouter_and_overload_elsewhere() {
        assert_eq!(
            http(Service::OpenRouter, 503, "{}"),
            Some(Kind::ModelUnavailable {
                model: Some("qwen3-coder".into())
            })
        );
        assert_eq!(
            http(Service::OllamaCloud, 503, "{}"),
            Some(Kind::Overloaded)
        );
    }

    /// **What is not a refusal stays as it was**: a 500, a 403 (moderation),
    /// a 401 (that is `LoginRefused`), and a 400 about anything but the model.
    #[test]
    fn other_statuses_are_not_refusals() {
        for (status, body) in [
            (500, "internal error"),
            (
                403,
                r#"{"error":{"message":"Input was flagged by moderation"}}"#,
            ),
            (401, r#"{"error":{"message":"User not found.","code":401}}"#),
            (400, r#"{"error":{"message":"unknown field 'tolls'"}}"#),
        ] {
            assert_eq!(http(Service::OpenRouter, status, body), None, "{status}");
        }
        assert_eq!(
            http(
                Service::OpenRouter,
                400,
                r#"{"error":{"message":"qwen3-coder is not a valid model ID"}}"#
            ),
            Some(Kind::ModelUnavailable {
                model: Some("qwen3-coder".into())
            }),
            "a 400 naming the model is one"
        );
    }

    /// **A 429's `Retry-After` is when it resets**; with none, no time.
    #[test]
    fn a_rate_limit_carries_its_retry_after() {
        let r = of_http(
            Service::OpenRouter,
            429,
            "{}",
            "m",
            Some(20),
            NOW,
            "raw".into(),
        )
        .unwrap();
        assert_eq!(r.until, Some(NOW + 20));
        let r = of_http(Service::OpenRouter, 429, "{}", "m", None, NOW, "raw".into()).unwrap();
        assert_eq!(r.until, None);
        let r = of_http(
            Service::OpenRouter,
            402,
            "{}",
            "m",
            Some(20),
            NOW,
            "raw".into(),
        )
        .unwrap();
        assert_eq!(r.until, None, "only a rate limit takes the header");
    }

    /// **Errors inside a 200 stream**: OpenRouter's numeric code, Ollama's string.
    #[test]
    fn a_stream_error_is_read_by_its_code_or_its_words() {
        let or = of_stream_error(
            Service::OpenRouter,
            &json!({"code": 402, "message": "Insufficient credits"}),
            "m",
            NOW,
            "raw".into(),
        );
        assert_eq!(or.map(|r| r.kind), Some(Kind::NoCredits));
        let ol = of_stream_error(
            Service::OllamaCloud,
            &json!("you have reached your hourly usage limit"),
            "m",
            NOW,
            "raw".into(),
        );
        assert_eq!(
            ol.map(|r| r.kind),
            Some(Kind::RateLimited),
            "undocumented: read as a rate limit"
        );
        let other = of_stream_error(
            Service::OllamaCloud,
            &json!("an error was encountered while running the model"),
            "m",
            NOW,
            "raw".into(),
        );
        assert_eq!(other, None);
    }

    /// **The service comes from the host**, and anything else keeps its name.
    #[test]
    fn the_service_is_read_from_the_base_url() {
        assert_eq!(
            Service::of_base("or", "https://openrouter.ai/api/v1"),
            Service::OpenRouter
        );
        assert_eq!(
            Service::of_base("oc", "https://ollama.com/v1"),
            Service::OllamaCloud
        );
        assert_eq!(
            Service::of_base("local", "http://localhost:11434/v1"),
            Service::Other("local".into())
        );
        assert_eq!(Service::Other("local".into()).name(), "local");
    }

    /// It reads as the failure always did.
    #[test]
    fn it_displays_as_its_raw_text() {
        let r = of_http(
            Service::OpenRouter,
            402,
            "{}",
            "m",
            None,
            NOW,
            "or returned 402".into(),
        )
        .unwrap();
        assert_eq!(r.to_string(), "or returned 402");
    }
}
