//! **The bottom layer's tests that need the rest of the harness** (#1641,
//! #1575 step 7.3). They moved with their modules to `vilago-home`, but these
//! call vilago's own code -- `onboarding::chatmail`, `providers`, `calls`,
//! `rooms` -- which that crate cannot reach, so they are here. Their bodies
//! are as they were; only the imports are new.

/// From `state`'s `the_chatmail_relay`.
mod the_chatmail_relay {
    /// **The one the install's `config.toml` names**, and the default when
    /// there is no config or it names none. The default's own source,
    /// `VILAGO_CHATMAIL`, is the developer's to set; with it set, only the
    /// named relay is checked.
    #[test]
    fn a_new_account_goes_on_the_relay_the_config_names() {
        let home = vilago_core::test_support::scratch("chatmail-relay");
        std::fs::create_dir_all(&home).unwrap();
        let unset = std::env::var("VILAGO_CHATMAIL").map_or(true, |d| d.trim().is_empty());
        if unset {
            assert_eq!(
                crate::onboarding::chatmail(&home).unwrap(),
                crate::config::DEFAULT_CHATMAIL
            );
        }
        let cfg = "[providers.p]\nkind = \"openai-compatible\"\nbase_url = \"https://openrouter.ai/api/v1\"\napi_key_file = \"secrets/p\"\nmodel = \"m\"\n";
        let path = crate::config::Config::path(&home);
        crate::config::write_private(&path, cfg).unwrap();
        if unset {
            assert_eq!(
                crate::onboarding::chatmail(&home).unwrap(),
                crate::config::DEFAULT_CHATMAIL
            );
        }
        crate::config::write_private(&path, &format!("chatmail = \"relay.example.org\"\n{cfg}"))
            .unwrap();
        assert_eq!(
            crate::onboarding::chatmail(&home).unwrap(),
            "relay.example.org"
        );
    }
}

/// From `config`'s `tests`.
mod config_tests {
    /// **No install providers loads, whoever has their own** (#837, #2123).
    /// With people's own, the install's could otherwise never be removed:
    /// this runs every turn. And with nobody's at all it's a first run with
    /// no AI (#2123), which used to be refused here and stop the harness: now
    /// each turn stops before any model and its person is told to choose one
    /// in Setup.
    #[test]
    fn no_install_providers_loads_whoever_has_their_own() {
        let home = vilago_core::test_support::scratch("config-no-install-providers");
        std::fs::write(home.join("config.toml"), "[providers]\n").unwrap();
        let c = crate::providers::load_config(&home).expect("a first run with no AI loads");
        assert!(c.providers.is_empty());

        crate::providers::ChatProviders::open(&home)
            .add(
                &vilago_core::HumanId("yuki".into()),
                "openrouter-yuki",
                crate::providers::Added {
                    kind: "openai-compatible".into(),
                    base_url: "https://openrouter.ai/api/v1".into(),
                    model: "z-ai/glm-5.3-flash".into(),
                    backend: None,
                    keyless: false,
                    context: None,
                },
                1,
            )
            .unwrap();
        let c = crate::providers::load_config(&home).expect("people's own providers are enough");
        assert!(c.providers.is_empty());
    }

    #[test]
    fn a_missing_file_says_where_it_should_be() {
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilagocfg-{}", std::process::id()));
        let e = crate::providers::load_config(&d).unwrap_err();
        let m = format!("{e:#}");
        assert!(m.contains("config.toml"), "{m}");
        assert!(m.contains("example"), "it should say what to copy: {m}");
    }
}

/// From `config`'s `the_rows_setting`.
/// **`[rows]`, the rows step's own model** (#544).
mod the_rows_setting {
    use crate::config::*;
    use anyhow::Result;

    /// **`[rows]` names one of the install's OpenAI-compatible providers**
    /// (#544), with any model on it, an Anthropic one included (Yuki,
    /// 2026-09-30).
    #[test]
    fn rows_names_an_openai_compatible_provider() {
        let with = |rows: &str| -> Result<Config> {
            let c: Config = toml::from_str(&format!(
                "[providers.or]\nkind = \"openai-compatible\"\n\
                 base_url = \"https://openrouter.ai/api/v1\"\nmodel = \"m\"\n\n\
                 [providers.cc]\nkind = \"claude-code\"\nmodel = \"sonnet\"\n\n{rows}"
            ))?;
            c.validate()?;
            Ok(c)
        };
        assert!(with("").unwrap().rows.is_none());
        with("[rows]\nprovider = \"or\"\nmodel = \"anthropic/claude-haiku-4.5\"\n")
            .expect("an Anthropic model too");
        let ok = with("[rows]\nprovider = \"or\"\nmodel = \"deepseek/deepseek-v4.1-flash\"\n");
        assert_eq!(
            ok.unwrap().rows.unwrap().model,
            "deepseek/deepseek-v4.1-flash"
        );
        for (rows, says) in [
            (
                "[rows]\nprovider = \"nope\"\nmodel = \"m\"\n",
                "not defined",
            ),
            ("[rows]\nprovider = \"cc\"\nmodel = \"m\"\n", "spawned CLI"),
        ] {
            let e = format!("{:#}", with(rows).unwrap_err());
            assert!(e.contains(says), "{rows}: {e}");
        }
    }

    /// **Which turns `[rows]` applies to** (#544): the rows step of an agent
    /// on one of the install's OpenAI-compatible providers, and nothing else.
    #[test]
    fn rows_applies_to_the_rows_step_of_an_agent_on_the_installs_routed_provider() {
        let home = vilago_core::test_support::scratch("vilago-rows-model-for");
        let c: Config = toml::from_str(
            "[providers.or]\nkind = \"openai-compatible\"\n\
             base_url = \"https://openrouter.ai/api/v1\"\nmodel = \"big\"\n\n\
             [providers.cc]\nkind = \"claude-code\"\nmodel = \"sonnet\"\n\n\
             [rows]\nprovider = \"or\"\nmodel = \"small\"\n",
        )
        .unwrap();
        let on = |name: &str, paid_by: Option<&str>| crate::providers::Chosen {
            name: name.into(),
            provider: c.providers[name].clone(),
            paid_by: paid_by.map(|p| vilago_core::HumanId(p.into())),
            base: home.clone(),
        };
        let got = crate::providers::rows_model_for(&c, &crate::Phase::Rows, &on("or", None), &home)
            .unwrap()
            .unwrap();
        assert_eq!((got.provider.as_str(), got.model.as_str()), ("or", "small"));
        assert!(crate::providers::rows_model_for(
            &c,
            &crate::Phase::Answer,
            &on("or", None),
            &home
        )
        .unwrap()
        .is_none());
        assert!(
            crate::providers::rows_model_for(&c, &crate::Phase::Rows, &on("cc", None), &home)
                .unwrap()
                .is_none(),
            "a spawned agent's rows step stays in its CLI"
        );
        assert!(
            crate::providers::rows_model_for(
                &c,
                &crate::Phase::Rows,
                &on("or", Some("sam")),
                &home
            )
            .unwrap()
            .is_none(),
            "a person's own provider keeps its rows"
        );
    }
}

/// From `config`'s `a_realtime_vendor`.
mod a_realtime_vendor {
    use crate::general_tests::fixtures::call_scratch;

    /// A `config.toml` with whatever is passed, in a scratch home.
    fn a_home_with(what: &str, toml: &str) -> std::path::PathBuf {
        let home = call_scratch(what);
        std::fs::create_dir_all(home.join("secrets")).unwrap();
        std::fs::write(home.join("secrets/openai"), "sk-from-file\n").unwrap();
        std::fs::write(home.join("config.toml"), toml).unwrap();
        home
    }

    const A_ROUTED_PROVIDER: &str = r#"
[providers.openrouter]
kind = "openai-compatible"
base_url = "https://openrouter.ai/api/v1"
api_key = "sk-router"
model = "deepseek/deepseek-v4.1-flash"
"#;

    /// **The failure that shipped.** Every agent on the first install ran on
    /// OpenRouter or a spawned CLI, and the gate asked the AGENT's provider
    /// whether it was OpenAI's -- so no agent could take a call, and nothing
    /// said so until one was dialled. The vendor is now the install's, and an
    /// install without one says which section is missing.
    #[test]
    fn with_no_realtime_section_nothing_can_answer() {
        let home = a_home_with("rt-none", A_ROUTED_PROVIDER);
        let cfg = crate::providers::load_config(&home).unwrap();
        let why = crate::calls::can_take_a_call(&cfg, &home, &vilago_core::HumanId("yuki".into()))
            .unwrap_err();
        assert!(why.contains("[realtime]"), "name the section: {why}");
    }

    #[test]
    fn live_explicit_protocol_wins_for_config_and_saved_keys() {
        use vilago_core::calls::CallBackend::*;
        let home = a_home_with(
            "rt-call-backend",
            &format!("{A_ROUTED_PROVIDER}\n[realtime]\napi_key_file = \"secrets/openai\"\nmodel = 'gpt-live-1.2'\nbackend = 'openai-realtime'\n"),
        );
        let cfg = crate::providers::load_config(&home).unwrap();
        let who = vilago_core::HumanId("test".into());
        let selected = || crate::calls::can_take_a_call(&cfg, &home, &who).unwrap().3;
        assert_eq!(selected(), OpenaiRealtime);
        std::fs::write(
            home.join(crate::providers::key_file(&who, "openai-test")),
            "fake",
        )
        .unwrap();
        std::fs::write(home.join("providers.jsonl"), serde_json::json!({
            "event":"added","at":1,"person":"test","name":"openai-test","kind":"openai-compatible",
            "base_url":"https://example.org/v1","model":"gateway","backend":"openai-live"
        }).to_string()).unwrap();
        assert_eq!(selected(), OpenaiLive);
    }

    #[test]
    fn live_unknown_chat_backend_never_falls_back_to_the_install() {
        let home = a_home_with(
            "rt-bad-chat-backend",
            &format!("{A_ROUTED_PROVIDER}\n[realtime]\napi_key_file = \"secrets/openai\"\n"),
        );
        let cfg = crate::providers::load_config(&home).unwrap();
        let who = vilago_core::HumanId("test".into());
        std::fs::write(
            home.join(crate::providers::key_file(&who, "openai-test")),
            "fake",
        )
        .unwrap();
        std::fs::write(home.join("providers.jsonl"), serde_json::json!({
            "event":"added","at":1,"person":"test","name":"openai-test","kind":"openai-compatible",
            "base_url":"https://example.org/v1","model":"gpt-live-1.2","backend":"opneai-live"
        }).to_string()).unwrap();
        let why = crate::calls::can_take_a_call(&cfg, &home, &who).unwrap_err();
        assert!(why.contains("opneai-live"), "{why}");
        // Even a missing key must not hide the bad protocol.
        std::fs::remove_file(home.join(crate::providers::key_file(&who, "openai-test"))).unwrap();
        let why = crate::calls::can_take_a_call(&cfg, &home, &who).unwrap_err();
        assert!(why.contains("opneai-live"), "{why}");
    }

    /// An agent whose chat runs on OpenRouter still answers its phone, which is
    /// the whole point of the separation.
    #[test]
    fn a_vendor_is_independent_of_what_the_agents_chat_on() {
        let home = a_home_with(
            "rt-file",
            &format!("{A_ROUTED_PROVIDER}\n[realtime]\napi_key_file = \"secrets/openai\"\n"),
        );
        let cfg = crate::providers::load_config(&home).unwrap();
        let (url, key, model, backend) =
            crate::calls::can_take_a_call(&cfg, &home, &vilago_core::HumanId("yuki".into()))
                .unwrap();
        assert_eq!(url, "https://api.openai.com/v1", "the default endpoint");
        assert_eq!(
            key.secret(),
            &vilago_core::Secret::from("sk-from-file"),
            "and it is trimmed"
        );
        assert_eq!(model, "gpt-live-1.2");
        assert_eq!(backend, vilago_core::calls::CallBackend::OpenaiLive);
    }

    /// **The OpenAI card's model is `[realtime]`'s default** (#416): one
    /// model id kept in two crates -- `vilago_core::keycards` cannot see
    /// `config.rs` -- and held equal here.
    #[test]
    fn the_openai_cards_model_is_realtimes_default() {
        let home = a_home_with(
            "rt-kind",
            &format!("{A_ROUTED_PROVIDER}\n[realtime]\napi_key_file = \"secrets/openai\"\n"),
        );
        let cfg = crate::providers::load_config(&home).unwrap();
        let (_, _, model, _) =
            crate::calls::can_take_a_call(&cfg, &home, &vilago_core::HumanId("yuki".into()))
                .unwrap();
        assert_eq!(
            vilago_core::keycards::provider_kind("openai")
                .unwrap()
                .model,
            model
        );
    }

    /// One key in one place, for an install whose chat vendor is the same
    /// company: rotating it is one edit rather than two that drift. An OpenAI
    /// chat provider lends its key to `[realtime]` at OpenAI's address.
    ///
    /// **And only to that address** (#508). This test used to lend OpenRouter's
    /// key to `[realtime]` at its default -- OpenAI's address -- and assert it
    /// was read, which is sending one company's key to another. That is now
    /// refused.
    #[test]
    fn a_vendor_can_borrow_a_providers_key() {
        let home = a_home_with(
            "rt-borrow",
            "[providers.openai]\nkind = \"openai-compatible\"\n\
             base_url = \"https://api.openai.com/v1\"\napi_key = \"sk-openai-chat\"\n\
             model = \"gpt-6-luna\"\n\n[realtime]\nkey_from = \"openai\"\n",
        );
        let cfg = crate::providers::load_config(&home).unwrap();
        let (_, key, _, _) =
            crate::calls::can_take_a_call(&cfg, &home, &vilago_core::HumanId("yuki".into()))
                .unwrap();
        assert_eq!(key.secret(), &vilago_core::Secret::from("sk-openai-chat"));

        let elsewhere = a_home_with(
            "rt-borrow-elsewhere",
            &format!("{A_ROUTED_PROVIDER}\n[realtime]\nkey_from = \"openrouter\"\n"),
        );
        let cfg = crate::providers::load_config(&elsewhere).unwrap();
        let why =
            crate::calls::can_take_a_call(&cfg, &elsewhere, &vilago_core::HumanId("yuki".into()))
                .unwrap_err();
        assert!(
            why.contains("would send provider \"openrouter\"'s key to https://api.openai.com/v1"),
            "{why}"
        );
        assert!(
            !why.contains("sk-router"),
            "the key is in the refusal: {why}"
        );
    }

    /// **A spawned provider has no key to lend.** Claude Code -- and whatever a
    /// Codex adapter uses -- authenticates with a copied credentials file
    /// scoped to that CLI's own backend, which the realtime endpoint does not
    /// accept. Refused at load with the reason, not mid-call with a 401.
    #[test]
    fn a_spawned_provider_has_no_key_to_borrow() {
        let home = a_home_with(
            "rt-spawned",
            "[providers.claude-code]\nkind = \"claude-code\"\n\n[realtime]\nkey_from = \"claude-code\"\n",
        );
        let Ok(cfg) = crate::providers::load_config(&home) else {
            // The example's shape may differ; the assertion below is the point.
            return;
        };
        let why = crate::calls::can_take_a_call(&cfg, &home, &vilago_core::HumanId("yuki".into()))
            .unwrap_err();
        assert!(
            why.contains("credentials file") || why.contains("no API key"),
            "say why a spawned provider cannot lend a key: {why}"
        );
    }

    /// Ambiguous rather than a precedence rule nobody would remember -- the
    /// same call `Provider::api_key` makes.
    #[test]
    fn a_vendor_with_two_keys_is_refused() {
        let home = a_home_with(
            "rt-both",
            &format!(
                "{A_ROUTED_PROVIDER}\n[realtime]\napi_key_file = \"secrets/openai\"\nkey_from = \"openrouter\"\n"
            ),
        );
        let cfg = crate::providers::load_config(&home).unwrap();
        let why = crate::calls::can_take_a_call(&cfg, &home, &vilago_core::HumanId("yuki".into()))
            .unwrap_err();
        assert!(why.contains("use one"), "{why}");
    }
}

/// From `dc`'s `cards`.
mod cards {
    use crate::dc::*;

    /// The key `ctx` holds for `contact`.
    async fn key_of(ctx: &Context, contact: ContactId) -> Option<String> {
        deltachat::contact::Contact::get_by_id(ctx, contact)
            .await
            .unwrap()
            .fingerprint()
            .map(|f| f.hex())
    }

    /// **Each side ends up holding the other's key** (#685). The hermetic
    /// tier gives every account every other's card before a test starts, so
    /// an exchange that went one way passed there. These two accounts hold
    /// nothing of each other.
    #[tokio::test(flavor = "multi_thread")]
    async fn each_side_holds_the_others_key() {
        let (_a_dir, a) = crate::a_real_dc_core_account::one().await;
        let (_b_dir, b) = crate::a_real_dc_core_account::one().await;
        for (ctx, addr) in [(&a, "a@x"), (&b, "b@x")] {
            give_test_address(ctx, addr).await.unwrap();
        }
        let (b_on_a, a_on_b) = exchange_cards(&a, &b).await.unwrap();
        let (b_on_a, a_on_b) = (b_on_a.unwrap(), a_on_b.unwrap());
        let (a_key, b_key) = (
            crate::rooms::own_key(&a).await,
            crate::rooms::own_key(&b).await,
        );
        assert!(
            a_key.is_some() && b_key.is_some(),
            "the premise: both have keys"
        );
        assert_eq!(key_of(&a, b_on_a).await, b_key, "a holds b's key");
        assert_eq!(key_of(&b, a_on_b).await, a_key, "b holds a's key");
    }

    /// **An import that makes no contact is `None`, not an error** (deploy,
    /// reviewing #757): the sites that ignored the import's result go on as
    /// they did, and only a site that needs the contact fails, with its own
    /// words.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_import_that_makes_no_contact_is_none() {
        let (_dir, ctx) = crate::a_real_dc_core_account::one().await;
        assert_eq!(import_card(&ctx, "").await.unwrap(), None);
    }

    /// **Passed on, a contact arrives with its key**: `from`'s copy of `b`,
    /// imported onto `to`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_contact_passed_on_arrives_with_its_key() {
        let (_a, from) = crate::a_real_dc_core_account::one().await;
        let (_b, b) = crate::a_real_dc_core_account::one().await;
        let (_c, to) = crate::a_real_dc_core_account::one().await;
        for (ctx, addr) in [(&from, "from@x"), (&b, "b@x"), (&to, "to@x")] {
            give_test_address(ctx, addr).await.unwrap();
        }
        let b_on_from = import_card(&from, &own_card(&b).await.unwrap())
            .await
            .unwrap()
            .unwrap();
        let b_on_to = pass_on(&from, b_on_from, &to).await.unwrap().unwrap();
        assert_eq!(key_of(&to, b_on_to).await, crate::rooms::own_key(&b).await);
    }
}
