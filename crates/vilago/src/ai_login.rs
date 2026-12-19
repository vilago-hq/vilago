//! **No agent holds an AI login** (#1966; the design is
//! `docs/designs/2026-11-24-ai-logins-behind-the-proxy.md`). A Codex turn on
//! its person's ChatGPT login, the one Setup keeps at `secrets/<p>-codex-<p>`,
//! is given a stand-in `auth.json` ([`standin`]): Codex reads its account and
//! plan from it, and holds a JWT-shaped placeholder as its access token. The
//! way out puts the real access token on Codex's own requests to
//! `chatgpt.com`, on its routes alone, and answers its renewal and its
//! sign-out at `auth.openai.com` itself ([`entry`]). So nothing a turn holds
//! or sends can read its person's ChatGPT history, take the login, or sign
//! them out.
//!
//! Yuki approved it for Codex and ChatGPT only (24 Nov). Claude's token is
//! #2002's, and a Codex API key is step 3's: both are given as before.

use anyhow::{Context as _, Result};
use std::path::{Path, PathBuf};

/// **The entry's name in the way out's grants and log.** `_` first, as the
/// install's GitHub token's placeholder has it, so no connection of a
/// person's, whose ids start with a letter, can be called it.
pub(crate) const CONNECTION: &str = "_codex";

/// What its placeholders are made from: `vilago-secret:_codex`.
const ID: &str = "_codex";

/// **What a stand-in holds as its refresh token**, and what the way out's
/// answer to a renewal gives back. Never the real one.
pub(crate) const REFRESH: &str = "vilago-refresh:_codex";

/// The host its swap is on, alone.
pub(crate) const CHATGPT: &str = "chatgpt.com";

/// **Where Codex renews and signs out**: the way out's own to answer.
pub(crate) const AUTH: &str = "auth.openai.com";

/// **Codex's own routes on `chatgpt.com`**, as measured with Codex 0.171
/// (the design's measurement 1): its model and its models' list, its
/// account's routing and settings, and its plugins. Not the rest of
/// `chatgpt.com`, where the same token reads its person's conversations,
/// memories and files, nor the rest of `wham`, which is Codex's cloud tasks.
/// **Not `ps/mcp`** either, ChatGPT's apps gateway (j2's review): refused
/// there, Codex still answered (measured 24 Nov, `logs/j9/1966s`, run `m1`).
pub(crate) const ROUTES: [&str; 5] = [
    "* /backend-api/codex/**",
    "GET /backend-api/wham/accounts/check",
    "GET /backend-api/wham/settings/user",
    "* /backend-api/ps/plugins/**",
    "* /backend-api/plugins/**",
];

/// **How long a stand-in says it lasts**: past a work turn's 3-hour
/// ceiling, and an hour more, so Codex never renews in a turn. It renews
/// within 5 minutes of its access token's `exp` (the design's measurement 4).
pub(crate) const STANDIN_LIFE: u64 = 4 * 3600;

/// **What a Codex turn says when its login can't go behind the way out**
/// (the design's risks): the turn fails, and nothing of the login is in it.
pub(crate) const NO_WAY_OUT: &str =
    "I can't reach ChatGPT right now: its sign-in goes only through \
     the harness's way out, which isn't running.";

/// [`NO_WAY_OUT`] as the error a turn fails with: said to the room in its
/// own words, as a missing login is, not as a guess at what broke.
pub(crate) fn no_way_out() -> anyhow::Error {
    anyhow::Error::new(crate::credentials::NoOwnLogin(NO_WAY_OUT.into()))
}

/// **A person's ChatGPT login, as Setup keeps it**, for a Codex turn given
/// `credentials`: the file, where it's one (`secrets/<p>-codex-<p>`) holding
/// a ChatGPT sign-in. An operator's own `auth.json` or an API key isn't one,
/// and is copied in as before.
pub(crate) fn kept_chatgpt(home: &Path, credentials: Option<&Path>) -> Option<PathBuf> {
    let p = credentials?;
    if !crate::credentials::is_kept_codex_login(home, p) {
        return None;
    }
    read(p).ok().filter(is_chatgpt).map(|_| p.to_path_buf())
}

/// The kept login, read whole and bounded.
fn read(kept: &Path) -> Result<serde_json::Value> {
    let bytes = zeroize::Zeroizing::new(
        std::fs::read(kept).with_context(|| format!("reading {}", kept.display()))?,
    );
    anyhow::ensure!(bytes.len() <= 64 * 1024, "{} is too long", kept.display());
    serde_json::from_slice(&bytes).with_context(|| format!("{} isn't JSON", kept.display()))
}

/// Whether `v` is a ChatGPT sign-in with its tokens, as Setup keeps one.
fn is_chatgpt(v: &serde_json::Value) -> bool {
    v["auth_mode"] == "chatgpt"
        && v["tokens"]["access_token"].is_string()
        && v["tokens"]["refresh_token"].is_string()
}

/// **The stand-in's access token, saying it runs out at `exp`**: the way
/// out finds it by its header and signature, whatever its payload says
/// (Ponto step 13a2), as a Codex that renewed holds one with a later `exp`.
pub(crate) fn placeholder(exp: u64) -> String {
    vilago_core::ponto::jwt_placeholder(ID, Some(exp))
}

/// `b`, base64url without padding.
fn b64(b: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// **The claims a stand-in's `id_token` carries**: the account, plan and
/// user ids from the real one's, which Codex reads and sends as they are
/// (`chatgpt-account-id`). Identifiers, not credentials. Not its email,
/// name or anything else it says.
fn non_secret_claims(id_token: &str) -> serde_json::Map<String, serde_json::Value> {
    use base64::Engine as _;
    let payload = id_token
        .split('.')
        .nth(1)
        .and_then(|p| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(p.trim_end_matches('='))
                .ok()
        })
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .unwrap_or_default();
    let auth = &payload["https://api.openai.com/auth"];
    let mut out = serde_json::Map::new();
    for k in [
        "chatgpt_account_id",
        "chatgpt_plan_type",
        "chatgpt_user_id",
        "user_id",
    ] {
        if let Some(s) = auth.get(k).filter(|v| v.is_string()) {
            out.insert(k.to_string(), s.clone());
        }
    }
    out
}

/// **The stand-in `auth.json` for a turn on `kept`**, at `now` (Unix
/// seconds). What Codex reads from it is all it gets: its account id as it
/// is; an `id_token` with the real one's account, plan and user ids and a
/// signature nobody checks (measured: Codex doesn't, run `e1`); a
/// JWT-shaped placeholder as its access token, running out after
/// [`STANDIN_LIFE`]; [`REFRESH`] as its refresh token; and renewed now, so
/// it doesn't renew at its start. **Not one real token.**
pub(crate) fn standin(kept: &Path, now: u64) -> Result<String> {
    let v = read(kept)?;
    anyhow::ensure!(is_chatgpt(&v), "{} isn't a ChatGPT login", kept.display());
    let t = &v["tokens"];
    let exp = now + STANDIN_LIFE;
    let mut claims = serde_json::Map::new();
    claims.insert(
        "https://api.openai.com/auth".into(),
        non_secret_claims(t["id_token"].as_str().unwrap_or_default()).into(),
    );
    claims.insert("exp".into(), exp.into());
    let id_token = format!(
        "{}.{}.{}",
        b64(br#"{"alg":"none","typ":"JWT"}"#),
        b64(serde_json::Value::Object(claims).to_string().as_bytes()),
        b64(b"vilago-standin")
    );
    let renewed = chrono::DateTime::from_timestamp(now as i64, 0)
        .context("a time out of range")?
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let account = t["account_id"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_default();
    let doc = serde_json::json!({
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": null,
        "tokens": {
            "id_token": id_token,
            "access_token": placeholder(exp),
            "refresh_token": REFRESH,
            "account_id": account,
        },
        "last_refresh": renewed,
    });
    Ok(serde_json::to_string_pretty(&doc)?)
}

/// **The stand-in written into a Codex turn's config folder `cfg`**, in
/// place of a copy of the real login: whole, at 0600, as a copy was.
pub(crate) fn seed_standin(cfg: &Path, kept: &Path, now: u64) -> Result<()> {
    let s = standin(kept, now)?;
    vilago_core::atomic::replace_outside(&cfg.join("auth.json"), s.as_bytes(), Some(0o600))
        .with_context(|| format!("writing a stand-in login in {}", cfg.display()))
}

/// **The way out's entry for a turn on `kept`**, at `now`: the real access
/// token, put on `authorization` on [`CHATGPT`]'s [`ROUTES`] alone, and
/// nowhere else; its renewal and its revocation at [`AUTH`] answered by the
/// way out, never sent on. Free, since its changes are Codex's model calls,
/// which nobody is asked about.
pub(crate) fn entry(kept: &Path, now: u64) -> Result<vilago_proxy::Entry> {
    use vilago_proxy::{Entry, Placement, Rule, Secret, SwapOnly, TokenEndpoint};
    let v = read(kept)?;
    anyhow::ensure!(is_chatgpt(&v), "{} isn't a ChatGPT login", kept.display());
    let access = v["tokens"]["access_token"]
        .as_str()
        .context("a ChatGPT login with no access token")?;
    let exp = now + STANDIN_LIFE;
    Ok(Entry {
        connection: CONNECTION.into(),
        placeholder: placeholder(exp),
        secret: Secret::new(access),
        hosts: vec![CHATGPT.into(), AUTH.into()],
        placements: vec![Placement::Header("authorization".into())],
        private_host: None,
        rule: Rule::Free,
        reads: vec![],
        reads_with_keys: vec![],
        changes: vec![],
        graphql: None,
        nobody_to_ask: false,
        token_endpoint: Some(TokenEndpoint {
            host: AUTH.into(),
            path: "/oauth/token".into(),
            refresh_placeholder: REFRESH.into(),
            expires_at: Some(exp),
            revoke: Some("/oauth/revoke".into()),
        }),
        jwt: true,
        others_writing: vec![],
        sigv4: None,
        money: vec![],
        all_money: false,
        stores: vec![],
        storable: false,
        swap_only: Some(SwapOnly {
            host: CHATGPT.into(),
            routes: ROUTES.iter().map(|r| r.to_string()).collect(),
            who: "Codex".into(),
        }),
        refuses: None,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// **Made-up ChatGPT tokens** (#1966): each a value no stand-in may
    /// hold, its email too.
    pub(crate) const ACCESS: &str = "REAL-ACCESS-made-up-0001";
    pub(crate) const REFRESH_REAL: &str = "REAL-REFRESH-made-up-0002";
    pub(crate) const EMAIL: &str = "made-up@example.org";

    /// **A made-up ChatGPT login, as Setup keeps one**: an `id_token` whose
    /// signature is made up too, with Codex's claims and an email.
    pub(crate) fn chatgpt_login() -> String {
        let claims = serde_json::json!({
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "acct-madeup",
                "chatgpt_plan_type": "plus",
                "chatgpt_user_id": "user-madeup",
                "user_id": "user-madeup",
            },
            "email": EMAIL,
            "exp": 4_102_444_800u64,
        });
        let id = format!(
            "{}.{}.{}",
            b64(br#"{"alg":"RS256","typ":"JWT","kid":"made-up"}"#),
            b64(claims.to_string().as_bytes()),
            b64(b"REAL-ID-SIGNATURE-made-up-0003")
        );
        serde_json::json!({
            "auth_mode": "chatgpt",
            "OPENAI_API_KEY": null,
            "tokens": {
                "id_token": id,
                "access_token": ACCESS,
                "refresh_token": REFRESH_REAL,
                "account_id": "acct-madeup",
            },
            "last_refresh": "2026-11-20T00:00:00Z",
        })
        .to_string()
    }

    /// The real values a stand-in, an environment or a file must not hold.
    pub(crate) fn real_values() -> [&'static str; 4] {
        [ACCESS, REFRESH_REAL, EMAIL, "REAL-ID-SIGNATURE"]
    }

    /// Yuki's login, kept where Setup keeps it, in a scratch home.
    pub(crate) fn kept_in(home: &Path) -> PathBuf {
        let kept = home.join("secrets").join("yuki-codex-yuki");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, chatgpt_login()).unwrap();
        kept
    }

    /// **The stand-in holds no real value** (#1966): its account and plan
    /// are the real login's, its access token the way out's placeholder,
    /// running out after a turn's longest, its refresh token the way out's,
    /// and it was renewed now.
    #[test]
    fn the_stand_in_holds_no_real_value() {
        let home = vilago_core::test_support::scratch("ai-login-standin");
        let kept = kept_in(&home);
        let now = 1_795_000_000;
        let s = standin(&kept, now).unwrap();
        for real in real_values() {
            assert!(!s.contains(real), "the stand-in holds {real}: {s}");
        }
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        let t = &v["tokens"];
        assert_eq!(v["auth_mode"], "chatgpt");
        assert_eq!(t["account_id"], "acct-madeup");
        assert_eq!(t["refresh_token"], REFRESH);
        assert_eq!(t["access_token"], placeholder(now + STANDIN_LIFE));
        assert_eq!(v["last_refresh"], "2026-11-18T11:06:40Z");
        let id = non_secret_claims(t["id_token"].as_str().unwrap());
        assert_eq!(id["chatgpt_account_id"], "acct-madeup");
        assert_eq!(id["chatgpt_plan_type"], "plus");
        assert_eq!(id.len(), 4, "the ids and nothing else: {id:?}");
        // Written where Codex reads it, at 0600.
        let cfg = home.join("cfg");
        std::fs::create_dir_all(&cfg).unwrap();
        seed_standin(&cfg, &kept, now).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        let m = std::fs::metadata(cfg.join("auth.json")).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(cfg.join("auth.json")).unwrap(), s);
    }

    /// **Its entry puts the real token on Codex's routes alone** (#1966):
    /// the real access token, swapped by the stand-in's ends, its renewal
    /// and sign-out the way out's, and a grant the way out takes.
    #[test]
    fn its_entry_puts_the_real_token_on_codexs_routes_alone() {
        let home = vilago_core::test_support::scratch("ai-login-entry");
        let kept = kept_in(&home);
        let e = entry(&kept, 1_795_000_000).unwrap();
        assert_eq!(e.secret.expose(), ACCESS);
        assert!(e.jwt);
        assert_eq!(e.hosts, [CHATGPT, AUTH]);
        let only = e.swap_only.as_ref().unwrap();
        assert_eq!(only.host, CHATGPT);
        assert!(!only.routes.iter().any(|r| r.contains("ps/mcp")));
        let te = e.token_endpoint.as_ref().unwrap();
        assert_eq!((te.host.as_str(), te.path.as_str()), (AUTH, "/oauth/token"));
        assert_eq!(te.revoke.as_deref(), Some("/oauth/revoke"));
        assert_eq!(te.refresh_placeholder, REFRESH);
        // The stand-in's access token is the entry's placeholder by its
        // ends, whatever its `exp`.
        let ends = |p: &str| {
            let v: Vec<&str> = p.split('.').collect();
            (v[0].to_string(), v[2].to_string())
        };
        let s: serde_json::Value =
            serde_json::from_str(&standin(&kept, 1_700_000_000).unwrap()).unwrap();
        assert_eq!(
            ends(s["tokens"]["access_token"].as_str().unwrap()),
            ends(&e.placeholder)
        );
        let g = vilago_proxy::Grant {
            turn: "yuki.j1.0123456789ab".into(),
            secret: vilago_proxy::Secret::new("turn-secret-0123456789"),
            entries: vec![e],
            allowed: vec![],
            pasted: Vec::new(),
            call: None,
        };
        vilago_proxy::check_grant(&g).unwrap();
    }

    /// **Only a ChatGPT login Setup keeps is put behind the way out**: an
    /// operator's file, or an API key, isn't one.
    #[test]
    fn only_a_chatgpt_login_setup_keeps_is_one() {
        let home = vilago_core::test_support::scratch("ai-login-kept");
        let kept = kept_in(&home);
        assert_eq!(kept_chatgpt(&home, Some(&kept)), Some(kept.clone()));
        assert_eq!(kept_chatgpt(&home, None), None);
        let theirs = home.join("codex-auth.json");
        std::fs::write(&theirs, chatgpt_login()).unwrap();
        assert_eq!(
            kept_chatgpt(&home, Some(&theirs)),
            None,
            "an operator's file"
        );
        std::fs::write(
            &kept,
            r#"{"auth_mode":"apikey","OPENAI_API_KEY":"sk-made-up","tokens":null}"#,
        )
        .unwrap();
        assert_eq!(kept_chatgpt(&home, Some(&kept)), None, "an API key");
    }
}
