//! **`chrome_start`** (#1110 LLD §4.1): the `chrome` shim's way to a
//! Chrome. agent-browser runs `vilago chrome` as its browser, which calls
//! this over the turn's tool socket, as `mxr` calls `mail_json`. The
//! harness starts Chrome outside the agent's sandbox, in a domain of its
//! own (`vilago_browser::host`), and writes the relay's address into
//! agent-browser's `DevToolsActivePort`. This answers only the port and the
//! hold key, which the launcher holds until Chrome ends.

use crate::{refused, Authority, Tool, ToolCtx};
use anyhow::Result;
use serde_json::{json, Value};

pub(crate) fn chrome_start_tool() -> Tool {
    Tool {
        name: "chrome_start",
        description: "Starts this turn's Chrome in the harness, for agent-browser through the \
                      chrome shim (#1110). Not for models.",
        authority: Authority::Anyone,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {"args": {"type": "array", "items": {"type": "string"}}},
            "required": ["args"],
        }),
        handler: chrome_start,
    }
}

/// **The key a turn's Chromes are kept under**: the agent's and the turn's
/// (the review of PR 1). A message's turn id is the same for every agent
/// that answers it (a group's chorus), so by the turn alone one agent's turn
/// ending would end another's Chrome, and they would share one cap. The
/// spawned turn's `EndTurn` is made with this too.
/// The harness counts a running turn under the same key
/// (`host::turn_running`).
pub fn chromes_turn(ctx: &ToolCtx) -> String {
    vilago_browser::host::turn_key(&ctx.instance.to_string(), &ctx.turn.0)
}

fn chrome_start(ctx: &ToolCtx, args: &Value) -> Result<String> {
    let here = std::env::var(vilago_browser::IN_CONTAINER).as_deref() == Ok("1");
    start_if(ctx, args, here)
}

/// [`chrome_start`], told whether this is the container.
fn start_if(ctx: &ToolCtx, args: &Value, in_container: bool) -> Result<String> {
    if !in_container {
        return Err(refused(
            "the harness runs Chrome only in its container; on a host, agent-browser starts Chrome itself",
        ));
    }
    let given: Vec<String> = args
        .get("args")
        .and_then(Value::as_array)
        .ok_or_else(|| refused("args: Chrome's arguments, as strings"))?
        .iter()
        .map(|a| {
            a.as_str()
                .map(str::to_string)
                .ok_or_else(|| refused("args: Chrome's arguments, as strings"))
        })
        .collect::<Result<_>>()?;
    let instance = ctx.instance.to_string();
    let turn = chromes_turn(ctx);
    // **The wall, set up for this call** (#1526), as a command's is.
    let behind = ctx.for_a_command();
    let s = vilago_browser::host::start_on_with(
        &ctx.home,
        vilago_browser::host::Asked {
            instance: &instance,
            turn: &turn,
            // Its own folder on a turn for another (#1168): agent-browser
            // keeps the profile under TMPDIR, which is there.
            workspace: ctx.own_root(),
            chrome_args: &given,
        },
        // **Behind the wall, its relay is reached on the namespace's own
        // port** (Ponto step 16b), which the harness routes by the path.
        behind.wall.as_ref().map(|w| w.port),
        // **A press that would pay is held for its person** (#2040).
        ctx.pay.as_ref().map(|hook| hook(ctx)),
    )?;
    Ok(json!({"port": s.port, "hold": s.hold}).to_string())
}

/// **`site_login`** (#1110; agent-driven logins, LLD 2026-10-24): a
/// person's login for a website, kept in Setup. The agent logs in itself in
/// its own browser; the harness types the password into the box the agent
/// focused, and keeps the session. The agent never sees the password or a
/// cookie. Refused to a ring note and to an envoy.
pub fn site_login_tool() -> Tool {
    Tool {
        name: "site_login",
        description: "Your person's login for a website, kept in Setup. Open the site's login page \
                      with agent-browser first, then call this with no action: it puts a kept session \
                      in, and tells you the username and how to log in. You log in yourself; for \
                      the password, click into the password box and call this with action \
                      \"password\" -- you never see it. Other actions: \"code\" asks your person \
                      for a sign-in code, \"keep\" keeps the session once you're in, \"failed\" \
                      tells your person it didn't go through.",
        authority: Authority::OwnerOnly,
        read_only: false,
        destructive: true,
        schema: json!({
            "type": "object",
            "properties": {
                "site": {"type": "string", "description": "The website, as its address or its domain."},
                "action": {"type": "string", "enum": ["open", "password", "code", "keep", "failed"],
                    "description": "open (the default): the kept session, the username and how to log in. password: type the password into the focused password box. code: ask your person for a sign-in code, in this turn. keep: keep the session once logged in. failed: the login didn't go through."},
                "kind": {"type": "string", "enum": ["refused", "other"],
                    "description": "For failed: refused when the site refused the username or password; other for anything else."},
                "said": {"type": "string", "description": "For failed: what the site said, in its words."}
            },
            "required": ["site"],
        }),
        handler: site_login,
    }
}

fn site_login(ctx: &ToolCtx, args: &Value) -> Result<String> {
    let site = args
        .get("site")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| refused("site: the website, as its address or its domain"))?;
    let action = match args.get("action").and_then(Value::as_str).unwrap_or("open") {
        "open" => crate::SiteAction::Open,
        "password" => crate::SiteAction::Password,
        "code" => crate::SiteAction::Code,
        "keep" => crate::SiteAction::Keep,
        "failed" => crate::SiteAction::Failed {
            refused: match args.get("kind").and_then(Value::as_str) {
                Some("refused") => true,
                Some("other") => false,
                _ => return Err(refused("kind: refused, or other")),
            },
            said: args
                .get("said")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        },
        _ => return Err(refused("action: open, password, code, keep or failed")),
    };
    let Some(hook) = ctx.site_login.clone() else {
        return Ok("Website logins can't be used from here: there is no harness to ask.".into());
    };
    hook(crate::SiteAsk {
        // **The harness's** (#1205): a routed turn's with its shim endpoint.
        harness_browser: ctx.run_shims.is_some(),
        site: site.to_string(),
        action,
        key: chromes_turn(ctx),
        row: ctx.task.as_ref().map(|t| t.0.clone()),
        from: ctx.conv_name.clone(),
        conv: ctx.conv.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Registry, Requester, REDUCED_REFUSES};

    #[test]
    fn outside_the_container_it_starts_nothing() {
        let root = vilago_core::test_support::scratch("chrome-start-host");
        let ctx = ToolCtx::for_test(&root, "j1", "c1", Requester::Owner);
        let e = start_if(
            &ctx,
            &serde_json::json!({"args": ["--user-data-dir=/x"]}),
            false,
        )
        .unwrap_err();
        assert!(e.to_string().contains("only in its container"), "{e}");
    }

    #[test]
    fn its_args_must_be_strings() {
        let root = vilago_core::test_support::scratch("chrome-start-args");
        let ctx = ToolCtx::for_test(&root, "j1", "c1", Requester::Owner);
        assert!(start_if(&ctx, &serde_json::json!({"args": [1]}), true).is_err());
        assert!(start_if(&ctx, &serde_json::json!({}), true).is_err());
    }

    /// **Behind the wall, agent-browser is told the namespace's port**
    /// (Ponto step 16b): the one its commands reach the relay on, through
    /// the harness. Answered and written into `DevToolsActivePort`, against
    /// a stand-in Chrome that answers each DevTools call.
    #[test]
    fn behind_the_wall_chrome_is_reached_on_the_namespaces_port() {
        let root = vilago_core::test_support::scratch("chrome-start-wall");
        let mut ctx = ToolCtx::for_test(&root, "j1", "c1", Requester::Owner);
        ctx.home = vilago_core::test_support::short_scratch();
        let dir = ctx.home.join("chrome/chrome-1.2.3.4/chrome-linux64");
        std::fs::create_dir_all(&dir).unwrap();
        // Answers each DevTools call on fd 3 with `{"id":N,"result":{}}` on
        // fd 4, as vilago-browser's own stand-in does.
        const STAND_IN: &str = r#"#!/bin/bash
while IFS= read -r -d '' m <&3; do
  id=$(printf '%s' "$m" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  printf '{"id":%s,"result":{}}\0' "$id" >&4
done
"#;
        std::fs::write(dir.join("chrome"), STAND_IN).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir.join("chrome"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let profile = ctx.own_root().join(".tmp/agent-browser-chrome-1");
        std::fs::create_dir_all(&profile).unwrap();
        ctx.wall = Some(crate::Wall {
            port: 4711,
            serve: std::sync::Arc::new(|_, _| {}),
        });
        let args = serde_json::json!({"args": [
            format!("--user-data-dir={}", profile.display()),
            "--headless=new",
        ]});
        let said = start_if(&ctx, &args, true).unwrap();
        let answer: Value = serde_json::from_str(&said).unwrap();
        assert_eq!(answer["port"], 4711, "{said}");
        let active = std::fs::read_to_string(profile.join("DevToolsActivePort")).unwrap();
        assert_eq!(active.lines().next(), Some("4711"), "{active}");
        vilago_browser::host::end_turn(&ctx.home, &chromes_turn(&ctx));
    }

    /// **Two agents answering one message keep their own Chromes** (the
    /// review of PR 1): one agent's turn ending leaves the other's alone.
    #[test]
    fn two_agents_answering_one_message_have_their_own_chromes() {
        let root = vilago_core::test_support::scratch("chrome-start-chorus");
        let mk = |agent| {
            let mut c = ToolCtx::for_test(&root, agent, "c1", Requester::Owner);
            c.turn = vilago_core::TurnId::message("x@y");
            c
        };
        let (a, b) = (mk("j1"), mk("j2"));
        assert_eq!(a.turn, b.turn, "one message, one turn id");
        assert_ne!(chromes_turn(&a), chromes_turn(&b));
        assert!(chromes_turn(&a).ends_with("m:x@y"), "{}", chromes_turn(&a));
    }

    /// **Served to the shim, never offered to a model, never to a ring note**
    /// (LLD §4.1): unlisted, kept exactly while `run` is, and refused to a
    /// reduced turn.
    #[test]
    fn it_is_served_unlisted_with_run_and_refused_to_a_ring_note() {
        let r = Registry::standard();
        assert!(r.unlisted_names().contains(&"chrome_start"));
        assert!(!r.names().contains(&"chrome_start"));
        assert!(REDUCED_REFUSES.contains(&"chrome_start"));
        assert!(!r
            .without(&["run"])
            .unlisted_names()
            .contains(&"chrome_start"));
        assert_eq!(
            Registry::standard().only(&["run"]).unlisted_names(),
            ["chrome_start"]
        );
    }

    #[test]
    fn site_login_is_owner_only_and_asks_the_harness_for_this_turns_key() {
        let t = site_login_tool();
        assert_eq!(t.name, "site_login");
        assert!(t.authority == Authority::OwnerOnly);
        let root = vilago_core::test_support::scratch("site-login-tool");
        let mut ctx = ToolCtx::for_test(&root, "j1", "c1", Requester::Owner);
        let none = (t.handler)(&ctx, &json!({"site": "example.com"})).unwrap();
        assert!(none.contains("no harness"), "{none}");
        let asked = std::sync::Arc::new(std::sync::Mutex::new(None));
        let a = std::sync::Arc::clone(&asked);
        ctx.site_login = Some(std::sync::Arc::new(move |ask: crate::SiteAsk| {
            *a.lock().unwrap() = Some(ask);
            Ok("Logged in".into())
        }));
        assert_eq!(
            (t.handler)(&ctx, &json!({"site": " example.com "})).unwrap(),
            "Logged in"
        );
        let ask = asked.lock().unwrap().take().unwrap();
        assert_eq!(ask.site, "example.com");
        assert_eq!(ask.action, crate::SiteAction::Open, "open by default");
        assert_eq!(ask.key, chromes_turn(&ctx));
        assert!((t.handler)(&ctx, &json!({})).is_err(), "a site is needed");
        // Each action, and a failure's kind and words.
        for (args, want) in [
            (
                json!({"site": "a.example", "action": "password"}),
                crate::SiteAction::Password,
            ),
            (
                json!({"site": "a.example", "action": "code"}),
                crate::SiteAction::Code,
            ),
            (
                json!({"site": "a.example", "action": "keep"}),
                crate::SiteAction::Keep,
            ),
            (
                json!({"site": "a.example", "action": "failed", "kind": "refused", "said": "Wrong password"}),
                crate::SiteAction::Failed {
                    refused: true,
                    said: "Wrong password".into(),
                },
            ),
            (
                json!({"site": "a.example", "action": "failed", "kind": "other"}),
                crate::SiteAction::Failed {
                    refused: false,
                    said: String::new(),
                },
            ),
        ] {
            (t.handler)(&ctx, &args).unwrap();
            assert_eq!(asked.lock().unwrap().take().unwrap().action, want, "{args}");
        }
        for bad in [
            json!({"site": "a.example", "action": "login"}),
            json!({"site": "a.example", "action": "failed"}),
            json!({"site": "a.example", "action": "failed", "kind": "maybe"}),
        ] {
            assert!((t.handler)(&ctx, &bad).is_err(), "{bad}");
            assert!(asked.lock().unwrap().is_none(), "{bad}: nothing asked");
        }
    }

    /// **`site_login` is listed for the person's own turns** (#1110 2c, once
    /// Setup can add a login): offered to a model, `OwnerOnly`, and refused to
    /// a ring note and to an envoy (Yuki, 2026-10-22), each with its words
    /// (`a_ring_turn_is_refused_each_private_tool`,
    /// `an_envoy_is_refused_each_local_or_personal_tool`). It was dark until
    /// then (deploy's review of #1156).
    #[test]
    fn site_login_is_listed_for_the_persons_own_turns() {
        let r = Registry::standard();
        assert!(r.names().contains(&"site_login"));
        assert!(!r.unlisted_names().contains(&"site_login"));
        assert!(REDUCED_REFUSES.contains(&"site_login"));
        assert!(crate::ENVOY_REFUSES.contains(&"site_login"));
        let root = vilago_core::test_support::scratch("site-login-listed");
        let mut ctx = ToolCtx::for_test(&root, "j1", "c1", Requester::Owner);
        ctx.site_login = Some(std::sync::Arc::new(|_: crate::SiteAsk| {
            Ok("Logged in".to_string())
        }));
        let o = r.call(&ctx, "site_login", &json!({"site": "example.com"}));
        assert!(o.is_ok(), "{}", o.text());
        assert_eq!(o.text(), "Logged in");
    }
}
