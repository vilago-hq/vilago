//! **The tools here, for Setup's Tools section** (#1152; Yuki, 2026-10-25:
//! read-only, the approved and the harness's own each marked, and mise's
//! registry to look names up in).
//! - **Approved:** each at the version it is on now, as recorded:
//!   `installs.jsonl` with the nightly update's records laid over it
//!   (`toolupdates::current_versions`, kept by the update itself), never
//!   the version first asked for. A tool removed since isn't there
//!   ([`vilago_core::Installs::approved`]).
//! - **The harness's own** ([`vilago_core::installs::HARNESS_NEEDS`]): only
//!   those mise has here, asked off the async threads at most every
//!   [`ASKED_EVERY`], so a card's facts don't wait on mise each time.
//! - **How installs work:** the sources mise may install from, the free
//!   space, the nightly window, and the registry's address, which the card
//!   shows as text to copy.

use std::path::Path;
use std::time::{Duration, Instant};

use vilago_core::mise::REGISTRY;

/// How long what mise said of the harness's own tools stands.
const ASKED_EVERY: Duration = Duration::from_secs(600);

/// One of the harness's own tools here: the name a person knows it by, its
/// version, and why the harness needs it.
type Own = (String, String, String);

/// **The Tools facts**, for a seat's Setup.
pub(crate) async fn facts(home: &Path) -> serde_json::Value {
    let home = home.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let own = cached(|| match vilago_core::mise::bin() {
            Some(mise) => present(&|spec| vilago_core::mise::newest_installed(&mise, spec)),
            None => Vec::new(),
        });
        of(&home, &own)
    })
    .await
    .unwrap_or(serde_json::Value::Null)
}

/// The harness's own tools that `installed` finds here, in the order
/// [`vilago_core::installs::HARNESS_NEEDS`] gives them.
fn present(installed: &dyn Fn(&str) -> Option<String>) -> Vec<Own> {
    vilago_core::installs::HARNESS_NEEDS
        .iter()
        .filter_map(|(spec, why)| Some((shown(spec), installed(spec)?, (*why).to_string())))
        .collect()
}

/// The name a person knows a harness tool by.
fn shown(spec: &str) -> String {
    match spec {
        "claude" => "Claude Code".to_string(),
        "codex" => "Codex".to_string(),
        s => s.rsplit(['/', ':']).next().unwrap_or(s).to_string(),
    }
}

/// What mise said of the harness's own tools, asked again once it's older
/// than [`ASKED_EVERY`].
fn cached(ask: impl FnOnce() -> Vec<Own>) -> Vec<Own> {
    static SEEN: std::sync::Mutex<Option<(Instant, Vec<Own>)>> = std::sync::Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, own)) = &*seen {
        if at.elapsed() < ASKED_EVERY {
            return own.clone();
        }
    }
    let own = ask();
    *seen = Some((Instant::now(), own.clone()));
    own
}

/// **The facts**, from the installs record and the harness's own `own`.
pub(crate) fn of(home: &Path, own: &[Own]) -> serde_json::Value {
    let installs = vilago_core::Installs::open(home).ok();
    let now_on = vilago_core::toolupdates::current_versions(
        &installs
            .as_ref()
            .and_then(|i| i.installed_versions_at().ok())
            .unwrap_or_default(),
        &vilago_core::toolupdates::ToolUpdates::open(home)
            .and_then(|u| u.read_all())
            .unwrap_or_default(),
    );
    let approved: Vec<serde_json::Value> = installs
        .as_ref()
        .and_then(|i| i.approved().ok())
        .unwrap_or_default()
        .into_iter()
        .map(|a| {
            let version = now_on
                .iter()
                .find(|(t, _)| *t == a.tool || *t == a.spec)
                .map(|(_, v)| v.clone())
                .unwrap_or(a.version);
            serde_json::json!({"tool": a.tool, "spec": a.spec, "version": version})
        })
        .collect();
    let harness: Vec<serde_json::Value> = own
        .iter()
        .map(|(name, version, why)| serde_json::json!({"name": name, "version": version, "why": why}))
        .collect();
    let (opens, closes) = (
        vilago_core::toolupdates::WINDOW_OPENS,
        vilago_core::toolupdates::WINDOW_CLOSES,
    );
    serde_json::json!({
        "approved": approved,
        "harness": harness,
        "backends": vilago_core::mise::INSTALLABLE_BACKENDS,
        "free": vilago_core::mise::free_bytes(&vilago_core::mise::install_target(home))
            .map(vilago_core::mise::human),
        "window": format!(
            "{:02}:{:02}–{:02}:{:02} Pacific",
            opens.0, opens.1, closes.0, closes.1
        ),
        "registry": REGISTRY,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vilago_core::{AgentId, ConvId, HumanId, Installs, TurnId};

    /// An install of `tool` approved and done, as the harness records one.
    fn install(s: &Installs, tool: &str, spec: &str, v: &str) {
        let (h, a, c) = (
            HumanId("yuki".into()),
            AgentId("yuki/j1".into()),
            ConvId("room-1".into()),
        );
        let p = s
            .propose_for_as_with_reason(
                &h,
                &a,
                &c,
                &TurnId::message("m"),
                tool,
                v,
                spec,
                None,
                false,
                None,
            )
            .unwrap();
        s.asked(p.seq, 1).unwrap();
        let req = s.answer(p.seq, &h, true).unwrap().expect("a yes");
        s.installed_ok(req.request, tool, v).unwrap();
    }

    /// **An approved tool is at the version it's on now**, the nightly
    /// update's, not the one first asked for; **one removed since isn't
    /// there** (deploy's review of the plan, 1 and 2).
    #[test]
    fn the_approved_are_at_their_version_now_and_a_removed_one_isnt_there() {
        let home = vilago_core::test_support::scratch("tools-facts-approved");
        let s = Installs::open(&home).unwrap();
        install(&s, "ripgrep", "aqua:BurntSushi/ripgrep", "15.0.0");
        install(&s, "jq", "aqua:jqlang/jq", "1.8.1");
        vilago_core::toolupdates::ToolUpdates::open(&home)
            .unwrap()
            .record(vilago_core::toolupdates::Kind::Updated {
                tool: "ripgrep".into(),
                from: "15.0.0".into(),
                to: "15.1.0".into(),
                sha256: None,
            })
            .unwrap();
        let (h, a, c) = (
            HumanId("yuki".into()),
            AgentId("yuki/j1".into()),
            ConvId("room-1".into()),
        );
        let p = s
            .propose_removal(
                &h,
                &a,
                &c,
                &TurnId::message("m"),
                "jq",
                "1.8.1",
                "aqua:jqlang/jq",
                true,
                None,
            )
            .unwrap();
        s.asked(p.seq, 1).unwrap();
        let req = s.answer(p.seq, &h, true).unwrap().expect("a yes");
        s.removed_ok(req.request, "jq").unwrap();
        let f = of(&home, &[]);
        assert_eq!(
            f["approved"],
            serde_json::json!([{"tool": "ripgrep", "spec": "aqua:BurntSushi/ripgrep", "version": "15.1.0"}])
        );
    }

    /// **Only the harness's own tools that are here are listed** (deploy's
    /// review of the plan, 3), each by the name a person knows it by.
    #[test]
    fn only_the_harness_tools_here_are_listed() {
        let own = present(&|spec| match spec {
            "claude" => Some("2.1.0".into()),
            "aqua:astral-sh/uv" => Some("0.8.0".into()),
            _ => None,
        });
        let names: Vec<&str> = own.iter().map(|(n, _, _)| n.as_str()).collect();
        assert_eq!(names, ["uv", "Claude Code"]);
        assert!(
            own.iter().all(|(_, _, why)| !why.is_empty()),
            "each says why"
        );
    }

    /// **How installs work, and where names are looked up**: the sources
    /// mise may install from, the nightly window and the registry.
    #[test]
    fn the_facts_say_how_installs_work_and_where_names_are() {
        let home = vilago_core::test_support::scratch("tools-facts-how");
        let f = of(&home, &[]);
        assert_eq!(
            f["backends"],
            serde_json::json!(["core", "aqua", "github", "gitlab", "ubi"])
        );
        assert_eq!(f["registry"], REGISTRY);
        assert_eq!(f["window"], "03:15–04:30 Pacific");
        assert_eq!(f["approved"], serde_json::json!([]));
        assert_eq!(f["harness"], serde_json::json!([]));
    }
}
