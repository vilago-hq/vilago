//! **A key the person pastes, for one store** (#1981; the design,
//! `docs/designs/2026-12-02-a-pasted-key-stored.md`). An agent that needs a
//! key it doesn't hold stored in a service -- a Sentry DSN, or a key at a
//! place [`crate::store`]'s list doesn't cover -- sends the service's own
//! store call with a **paste stand-in**, `vilago-paste:<NAME>`, where the
//! key's value goes. The request is held under every rule, the card asks the
//! person to paste the key, sealed on their device, and the harness puts the
//! key in the grant beside their yes ([`crate::Grant::pasted`]). On the
//! agent's next send of exactly that request the key goes in at every place,
//! the answer is withheld, and the key is forgotten with the yes.
//!
//! **Looking for one never refuses or holds up what goes today**: a
//! stand-in that goes out as text leaks nothing, so this is a help to the
//! agent, not a safety check. Only a JSON body read whole is looked in.

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

use crate::store::Step;

/// What a stand-in starts with.
pub(crate) const STAND_IN: &str = "vilago-paste:";

/// **The longest key a person may paste**: a private key in PEM is a few
/// KiB; a sealed handoff is at most 2 KiB anyway.
pub(crate) const VALUE_MAX: usize = 16 * 1024;

/// **What a JSON body says of a stand-in.** Only a whole JSON string
/// value, `vilago-paste:<NAME>` with a NAME [`name_ok`] takes, is one: the
/// words in other text -- an issue comment about this, say -- go as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Look {
    /// None.
    None,
    /// One NAME, as whole JSON string values at these places.
    Found(Found),
    /// One that can't be used, and why, in words for the agent.
    Bad(&'static str),
}

/// **A stand-in found**: its NAME, and every place it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) name: String,
    pub(crate) places: Vec<Vec<Step>>,
}

impl Found {
    /// **Each place, as the card shows it**: `env.0.value`.
    pub(crate) fn shown(&self) -> Vec<String> {
        self.places
            .iter()
            .map(|p| {
                p.iter()
                    .map(|s| match s {
                        Step::Key(k) if k.contains(['.', '[', ']', '"', '\\']) => {
                            format!("[{}]", Value::String(k.clone()))
                        }
                        Step::Key(k) => k.clone(),
                        Step::Index(i) => i.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(".")
            })
            .collect()
    }
}

/// **A NAME the card can show**: `A-Za-z0-9_.-`, 1 to 100.
pub(crate) fn name_ok(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 100
        && n.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

/// **Whether `text` carries a stand-in**: a path or a query, as a server
/// reads them, or a header's value. `vilago-paste:` and a NAME's first
/// character, in any case.
pub(crate) fn in_text(text: &[u8]) -> bool {
    let n = STAND_IN.len();
    text.windows(n + 1).any(|w| {
        w[..n].eq_ignore_ascii_case(STAND_IN.as_bytes())
            && (w[n].is_ascii_alphanumeric() || b"_.-".contains(&w[n]))
    })
}

/// Why two aren't.
const ONE_NAME: &str = "a request asks for one pasted key: it carries stand-ins with two NAMEs";

// serde_json::Value keeps the last occurrence of a key. Check the
// original JSON too before using a sibling as proof of the destination.
struct Unique;
impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(Unique)
    }
}

impl<'de> Visitor<'de> for Unique {
    type Value = Self;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JSON without duplicate fields")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut m: M) -> Result<Self, M::Error> {
        let mut keys = std::collections::HashSet::new();
        while let Some(key) = m.next_key::<String>()? {
            if !keys.insert(key.to_ascii_lowercase()) {
                return Err(de::Error::custom("duplicate field"));
            }
            m.next_value::<Unique>()?;
        }
        Ok(self)
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut s: S) -> Result<Self, S::Error> {
        while s.next_element::<Unique>()?.is_some() {}
        Ok(self)
    }
    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }
}

/// **The stand-ins of a JSON body**, decoded, so an escaped one counts as
/// the one it is. A body that isn't JSON has none.
pub(crate) fn look(body: &[u8]) -> Look {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return Look::None;
    };
    let mut places = Vec::new();
    let mut names: Vec<String> = Vec::new();
    walk(&value, &mut Vec::new(), &mut places, &mut names);
    match names.as_slice() {
        [] => Look::None,
        [_] if serde_json::from_slice::<Unique>(body).is_err() => {
            Look::Bad("a paste needs one unambiguous JSON value per field")
        }
        [_] if places.len() > 20
            || places.iter().any(|path| {
                path.is_empty()
                    || path.iter().any(|s| {
                        matches!(s, Step::Key(k)
                if k.is_empty() || !k.bytes().all(|b| b.is_ascii_graphic()))
                    })
            }) =>
        {
            Look::Bad("the card must show every destination clearly, up to 20 fields")
        }
        [name] => Look::Found(Found {
            name: name.clone(),
            places,
        }),
        _ => Look::Bad(ONE_NAME),
    }
}

fn walk(v: &Value, at: &mut Vec<Step>, places: &mut Vec<Vec<Step>>, names: &mut Vec<String>) {
    if places.len() > 20 {
        return;
    }
    match v {
        Value::String(s) => {
            if let Some(n) = s.strip_prefix(STAND_IN).filter(|n| name_ok(n)) {
                if !names.iter().any(|m| m == n) {
                    names.push(n.to_string());
                }
                places.push(at.clone());
            }
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                at.push(Step::Index(i));
                walk(x, at, places, names);
                at.pop();
            }
        }
        Value::Object(m) => {
            for (k, x) in m {
                at.push(Step::Key(k.clone()));
                walk(x, at, places, names);
                at.pop();
            }
        }
        _ => {}
    }
}

/// **Whether a JSON body carries `needle`** in any string or key, decoded,
/// so an escaped one is found as what it is (j2's MUST 1 on #2154).
pub(crate) fn carries(body: &[u8], needle: &str) -> bool {
    fn any(v: &Value, needle: &str) -> bool {
        match v {
            Value::String(s) => s.contains(needle),
            Value::Array(a) => a.iter().any(|x| any(x, needle)),
            Value::Object(m) => m.iter().any(|(k, x)| k.contains(needle) || any(x, needle)),
            _ => false,
        }
    }
    serde_json::from_slice::<Value>(body).is_ok_and(|v| any(&v, needle))
}

/// **The body with the pasted key at every place found**, and the rest of
/// it as it was, compared as JSON.
pub(crate) fn swap(body: &[u8], f: &Found, value: &str) -> Option<Vec<u8>> {
    let mut v: Value = serde_json::from_slice(body).ok()?;
    crate::store::put(&mut v, &f.places, value)?;
    serde_json::to_vec(&v).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn look_at(v: Value) -> Look {
        look(v.to_string().as_bytes())
    }

    #[test]
    fn a_stand_in_is_found_at_every_place_it_is_a_whole_string() {
        let Look::Found(f) = look_at(json!({"env": [
            {"key": "SENTRY_DSN", "value": "vilago-paste:SENTRY_DSN", "target": ["production"]},
            {"key": "SENTRY_DSN", "value": "vilago-paste:SENTRY_DSN", "target": ["preview"]}
        ]})) else {
            panic!("found")
        };
        assert_eq!(f.name, "SENTRY_DSN");
        assert_eq!(f.shown(), vec!["env.0.value", "env.1.value"]);
        // **Escaped, it's the one it is.**
        let escaped = br#"{"value":"vilago-paste:K_1"}"#;
        assert!(matches!(look(escaped), Look::Found(f) if f.name == "K_1"));
    }

    /// **Only a whole value is one**: the words in other text, or with no
    /// NAME it takes, go as text -- a comment about this feature, say.
    #[test]
    fn what_isnt_a_whole_stand_in_is_text_and_two_names_are_bad() {
        for (why, v) in [
            ("inside a string", json!({"v": "Bearer vilago-paste:K"})),
            ("an empty name", json!({"v": "vilago-paste:"})),
            ("a name with a space", json!({"v": "vilago-paste:A B"})),
            (
                "written about",
                json!({"body": "send `vilago-paste:<NAME>` as the value"}),
            ),
            ("as a key", json!({"vilago-paste:K": "x"})),
            ("in another case", json!({"v": "VILAGO-PASTE:K"})),
        ] {
            assert_eq!(look_at(v), Look::None, "{why}");
        }
        assert_eq!(
            look_at(json!({"a": "vilago-paste:A", "b": "vilago-paste:B"})),
            Look::Bad(ONE_NAME)
        );
        let long = format!("vilago-paste:{}", "a".repeat(101));
        assert_eq!(look_at(json!({ "v": long })), Look::None);
        // In a path, a query or a header: the words and a NAME's start.
        assert!(in_text(b"/v1/Vilago-Paste:K"));
        assert!(!in_text(b"/v1/vilago-paste:"));
        assert!(!in_text(b"q=vilago-paste:%3CNAME%3E"));
    }

    #[test]
    fn a_body_with_none_or_not_json_has_none() {
        assert_eq!(look_at(json!({"v": "vilago-secret:x"})), Look::None);
        assert_eq!(look(b"v=vilago-paste:K"), Look::None);
    }

    #[test]
    fn the_swap_puts_the_key_at_every_place_and_changes_nothing_else() {
        let body = json!({"a": ["vilago-paste:K", 2], "b": {"c": "vilago-paste:K"}, "n": null});
        let Look::Found(f) = look_at(body.clone()) else {
            panic!("found")
        };
        let out: Value = serde_json::from_slice(
            &swap(body.to_string().as_bytes(), &f, "sk-PASTED-123").unwrap(),
        )
        .unwrap();
        assert_eq!(
            out,
            json!({"a": ["sk-PASTED-123", 2], "b": {"c": "sk-PASTED-123"}, "n": null})
        );
    }
}
