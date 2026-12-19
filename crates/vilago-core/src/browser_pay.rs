//! **A yes to a press that would pay on a website, kept** (#2040): the
//! relay held the press and the person said yes on its card
//! (`Action::BrowserPay`), so the same press -- the same agent, site and
//! button -- goes through once, within [`YES_FOR`]. The relay (in the
//! `vilago-tools` closure) spends it; `run_action` keeps it.

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The yeses not yet spent, under the home.
const FILE: &str = "browser-pay-yeses.json";

/// How long a yes waits for the press it is for: a day, as a held
/// connection request's does.
pub const YES_FOR: u64 = 24 * 3600;

/// One yes: whose, for what, and when.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Yes {
    /// The request it answered, `actions:N`.
    pub id: String,
    pub human: String,
    pub agent: String,
    pub site: String,
    pub button: String,
    pub at: u64,
}

/// A button's words as they are compared: lower case, one space between
/// words.
pub fn same_words(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Held only to read the yeses or write them.
fn lock() -> std::sync::MutexGuard<'static, ()> {
    static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
    L.lock().unwrap_or_else(|e| e.into_inner())
}

fn read(home: &Path) -> Vec<Yes> {
    std::fs::read(home.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write(home: &Path, all: &[Yes]) -> Result<()> {
    crate::atomic::replace(&home.join(FILE), &serde_json::to_vec(all)?, Some(0o600))
        .with_context(|| format!("writing {FILE}"))
}

/// **Keep a yes**, for the same press once. Older than [`YES_FOR`] go.
pub fn keep(home: &Path, yes: Yes) -> Result<()> {
    let _l = lock();
    let now = crate::now();
    let mut all = read(home);
    all.retain(|y| y.at + YES_FOR > now && y.id != yes.id);
    all.push(yes);
    write(home, &all)
}

/// **Spend the yes for exactly this press**: the same person's agent, the
/// same site, the same button's words, within [`YES_FOR`]. Whether there was
/// one. One that can't be marked spent isn't used.
pub fn spend(home: &Path, human: &str, agent: &str, site: &str, button: &str) -> bool {
    let _l = lock();
    let now = crate::now();
    let mut all = read(home);
    let words = same_words(button);
    let Some(i) = all.iter().position(|y| {
        y.human == human
            && y.agent == agent
            && y.site.eq_ignore_ascii_case(site)
            && same_words(&y.button) == words
            && y.at + YES_FOR > now
    }) else {
        return false;
    };
    all.remove(i);
    write(home, &all).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yes(id: &str, at: u64) -> Yes {
        Yes {
            id: id.into(),
            human: "yuki".into(),
            agent: "j1".into(),
            site: "shop.example".into(),
            button: "Place order".into(),
            at,
        }
    }

    /// **A yes is for the same press, once**: the same agent, site and
    /// button's words, however the words are cased or spaced.
    #[test]
    fn a_yes_is_spent_once_by_the_same_press_only() {
        let home = crate::test_support::scratch("browser-pay-yes");
        keep(&home, yes("actions:1", crate::now())).unwrap();
        assert!(
            !spend(&home, "yuki", "j2", "shop.example", "Place order"),
            "another agent"
        );
        assert!(
            !spend(&home, "mia", "j1", "shop.example", "Place order"),
            "another person"
        );
        assert!(
            !spend(&home, "yuki", "j1", "other.example", "Place order"),
            "another site"
        );
        assert!(
            !spend(&home, "yuki", "j1", "shop.example", "Pay now"),
            "another button"
        );
        assert!(spend(
            &home,
            "yuki",
            "j1",
            "SHOP.example",
            "  place   ORDER "
        ));
        assert!(
            !spend(&home, "yuki", "j1", "shop.example", "Place order"),
            "once"
        );
    }

    /// **A yes older than a day is not used**, and is dropped when the next
    /// is kept.
    #[test]
    fn an_old_yes_is_not_used() {
        let home = crate::test_support::scratch("browser-pay-old");
        keep(&home, yes("actions:1", crate::now() - YES_FOR - 5)).unwrap();
        assert!(!spend(&home, "yuki", "j1", "shop.example", "Place order"));
        keep(&home, yes("actions:2", crate::now())).unwrap();
        assert_eq!(read(&home).len(), 1, "the old one went");
    }
}
