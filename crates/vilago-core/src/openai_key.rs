//! The key used for a picture or voice session. A person's saved OpenAI
//! key reports conclusive results to Setup (#2261). A plain key has no
//! observer. Neither the key nor a remote error string reaches the observer.

use crate::Secret;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    Unauthorized,
    Quota,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unauthorized => "OpenAI refused the key (HTTP 401)",
            Self::Quota => "OpenAI has no credits remaining (HTTP 429)",
        })
    }
}

impl std::error::Error for Refusal {}

/// A 429 can also mean too many requests just now. Look for the
/// provider's quota code or an explicit out-of-credit message.
fn out_of_credit(body: &str) -> bool {
    let parsed = serde_json::from_str::<serde_json::Value>(body).ok();
    let error = parsed.as_ref().map(|v| v.get("error").unwrap_or(v));
    if let Some(e) = error {
        for field in ["code", "type"] {
            match e[field].as_str() {
                Some("insufficient_quota" | "billing_hard_limit_reached") => return true,
                Some("rate_limit_exceeded") => return false,
                _ => {}
            }
        }
    }
    let message = error
        .and_then(|e| e["message"].as_str().or_else(|| e.as_str()))
        .unwrap_or(body)
        .to_ascii_lowercase();
    message.contains("no credits remaining")
        || message.contains("exceeded your current quota")
        || message.contains("insufficient credits")
        || message.contains("insufficient_quota")
}

type Observer = dyn Fn(Result<(), Refusal>) + Send + Sync;

#[derive(Clone)]
pub struct Key {
    secret: Secret,
    observer: Option<Arc<Observer>>,
}

impl<T: Into<Secret>> From<T> for Key {
    fn from(key: T) -> Self {
        Self {
            secret: key.into(),
            observer: None,
        }
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.secret.fmt(f)
    }
}

impl Key {
    pub fn observing(
        mut self,
        observer: impl Fn(Result<(), Refusal>) + Send + Sync + 'static,
    ) -> Self {
        self.observer = Some(Arc::new(observer));
        self
    }

    pub fn secret(&self) -> &Secret {
        &self.secret
    }

    pub fn accepted(&self) {
        if let Some(observe) = &self.observer {
            observe(Ok(()));
        }
    }

    /// Report only a conclusive refusal. Its fixed text is safe to show
    /// even if the provider echoed the bearer token in its reply.
    pub fn refused(&self, status: u16, body: &str) -> Option<Refusal> {
        let why = match status {
            401 => Refusal::Unauthorized,
            429 if out_of_credit(body) => Refusal::Quota,
            _ => return None,
        };
        if let Some(observe) = &self.observer {
            observe(Err(why));
        }
        Some(why)
    }
}
