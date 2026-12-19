//! **The integrations' tests that drive vilago's own flows** (#1633, #1575
//! step 7.1). They moved with their modules to `vilago-integrations`, but
//! these call vilago's approval flow (`questions::run_action`), which that
//! crate cannot reach, so they are here. Their bodies are as they were; only
//! the imports are new.

/// From `calendar`'s tests.
mod calendar {
    use crate::calendar::{
        a_vdirsyncer, a_write, calendars_of, credentials, escape, find_event, ics_plain,
        list_calendars, main_prop, pick, prepare_write, prop_value, reach_calendars_at, GOOGLE_DAV,
        WRITE_WITHIN,
    };
    use std::path::Path;
    use vilago_core::actions::{CalOp, CalendarWrite};

    /// **Live, against Google, with a real account** (#447): one event,
    /// "vilago write test — safe to delete", three days out, added through the
    /// store, a yes and the executor; looked up on Google; deleted the same
    /// way; then checked gone. Yuki approved exactly this, on his Personal
    /// calendar (2026-09-27). Ignored unless run by hand:
    ///
    /// ```text
    /// VILAGO_LIVE_GOOGLE_ACCOUNT=<address> VILAGO_LIVE_GOOGLE_PASSWORD_FILE=<file> \
    ///   [VILAGO_LIVE_CALENDAR=Personal] \
    ///   cargo test -p vilago --bin vilago live_a_real_write -- --ignored --nocapture
    /// ```
    ///
    /// The password is read from its file here and written 0600 into a scratch
    /// home: never an argument, never printed. The sync after each write runs
    /// a stand-in vdirsyncer -- the confined sync was measured live in #459;
    /// this measures the write. It prints statuses and the test event's own
    /// title, nothing else from the calendar.
    #[test]
    #[ignore]
    fn live_a_real_write() {
        use vilago_core::actions::Action;
        let (Some(account), Some(pw_file)) = (
            std::env::var_os("VILAGO_LIVE_GOOGLE_ACCOUNT"),
            std::env::var_os("VILAGO_LIVE_GOOGLE_PASSWORD_FILE"),
        ) else {
            eprintln!(
                "skipping: set VILAGO_LIVE_GOOGLE_ACCOUNT and VILAGO_LIVE_GOOGLE_PASSWORD_FILE"
            );
            return;
        };
        let calendar = std::env::var("VILAGO_LIVE_CALENDAR").unwrap_or_else(|_| "Personal".into());
        let home = vilago_core::test_support::scratch("calendar-live-write");
        let yuki = vilago_core::HumanId("yuki".into());
        crate::connections::link_google(
            &home,
            &yuki,
            account.to_str().unwrap(),
            std::fs::read_to_string(&pw_file).unwrap().trim(),
        )
        .unwrap();
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, GOOGLE_DAV, &bin);

        let store = vilago_core::OwnerActions::open(&home).unwrap();
        let approve = |w: CalendarWrite| {
            let p = store
                .propose(
                    &yuki,
                    &vilago_core::ids::AgentId("yuki/j1".into()),
                    &vilago_core::ids::ConvId("live".into()),
                    &vilago_core::TurnId::message("live@x"),
                    Action::CalendarWrite(w),
                )
                .unwrap();
            store.asked(p.seq, 1).unwrap();
            store.answer(p.seq, &yuki, true).unwrap().unwrap()
        };
        let outcome = |request: u64| {
            store
                .unannounced()
                .unwrap()
                .into_iter()
                .find(|o| o.request == request)
                .map(|o| o.result)
                .expect("no outcome recorded")
        };

        let day = (chrono::Utc::now() + chrono::Duration::days(3)).format("%Y-%m-%d");
        let create = prepare_write(
            &home,
            &yuki,
            CalendarWrite {
                calendar: calendar.clone(),
                title: Some("vilago write test — safe to delete".into()),
                start: Some(format!("{day}T12:00:00Z")),
                end: Some(format!("{day}T12:30:00Z")),
                ..a_write(CalOp::Create)
            },
            None,
        )
        .expect("the create was not worth asking");
        println!("LIVE: calendar found as {:?}", create.calendar);
        let req = approve(create);
        let Action::CalendarWrite(asked) = &req.action else {
            unreachable!("a calendar write")
        };
        let uid = asked.uid.clone().unwrap();
        crate::questions::run_action(&home, &req).unwrap();
        let created = outcome(req.request);
        println!("LIVE: create -> {created:?}");
        created.expect("the create failed; nothing to delete");

        // Edit it: the If-Match PUT, on the etag the question would show. A
        // failure is kept and reported after the delete, which always runs.
        let edited_title = "vilago write test — safe to delete (edited)";
        let edited = prepare_write(
            &home,
            &yuki,
            CalendarWrite {
                calendar: calendar.clone(),
                uid: Some(uid.clone()),
                title: Some(edited_title.into()),
                ..a_write(CalOp::Edit)
            },
            None,
        )
        .map_err(|e| format!("{e:#}"))
        .and_then(|w| {
            let was = w.was.clone().unwrap();
            println!(
                "LIVE: edit looked up as {:?}, etag {} chars",
                was.title,
                was.etag.len()
            );
            let req = approve(w);
            crate::questions::run_action(&home, &req).unwrap();
            outcome(req.request)
        });
        println!("LIVE: edit -> {edited:?}");
        let (account, password) = credentials(&home, &yuki).unwrap();
        let cals = list_calendars(GOOGLE_DAV, &account, &password, true).unwrap();
        let cal = pick(&cals, &calendar).unwrap();
        let title_now = find_event(&account, &password, cal, &uid)
            .unwrap()
            .and_then(|f| main_prop(&f.lines, "SUMMARY").map(|l| ics_plain(prop_value(l))));
        println!("LIVE: title on Google after the edit: {title_now:?}");

        let del = prepare_write(
            &home,
            &yuki,
            CalendarWrite {
                calendar: calendar.clone(),
                uid: Some(uid.clone()),
                ..a_write(CalOp::Delete)
            },
            None,
        );
        let del = match del {
            Ok(d) => d,
            Err(e) => panic!("LEFT ON THE CALENDAR: {uid} -- the lookup failed: {e:#}"),
        };
        let was = del.was.clone().unwrap();
        println!(
            "LIVE: found on Google by UID as {:?} at {}, etag {} chars",
            was.title,
            was.start,
            was.etag.len()
        );
        let req = approve(del);
        crate::questions::run_action(&home, &req).unwrap();
        let deleted = outcome(req.request);
        println!("LIVE: delete -> {deleted:?}");
        if deleted.is_err() {
            panic!("LEFT ON THE CALENDAR: {uid}");
        }

        let still = find_event(&account, &password, cal, &uid).unwrap();
        let (status, _) = vilago_core::http::dav_with_password(
            "PROPFIND",
            &format!("{}{}.ics", cal.url, escape(&uid)),
            &account,
            &password,
            &[("Depth", "0")],
            None,
            WRITE_WITHIN,
        )
        .unwrap();
        println!(
            "LIVE: after the delete: found by UID {}, PROPFIND of its address {status}",
            still.is_some()
        );
        assert!(
            still.is_none() && status == 404,
            "LEFT ON THE CALENDAR: {uid}"
        );
        assert_eq!(edited.map(|_| ()), Ok(()), "the edit failed");
        assert_eq!(
            title_now.as_deref(),
            Some(edited_title),
            "the edit did not reach Google"
        );
    }

    /// **Live** (#1017 §10.3): one event, "vilago #1017 test — safe to
    /// delete", tomorrow at noon UTC on Yuki's iCloud calendar -- the
    /// account's own, none named -- added through the store, a yes and the
    /// executor; changed the same way; looked up on Apple; deleted; then
    /// checked gone. Yuki approved exactly this in the LLD (§10.3). Prints
    /// statuses and yes or no only, and the event's UID if it is left on the
    /// calendar. Run by hand with `VILAGO_LIVE_ICLOUD_ACCOUNT`,
    /// `VILAGO_LIVE_ICLOUD_PASSWORD_FILE` (mode 600) and
    /// `VILAGO_LIVE_VDIRSYNCER`.
    #[test]
    #[ignore = "writes a test event to a real iCloud calendar; run by hand"]
    fn live_an_icloud_event_is_added_changed_and_deleted() {
        use vilago_core::actions::Action;
        let (Some(account), Some(file), Some(vdirsyncer)) = (
            std::env::var_os("VILAGO_LIVE_ICLOUD_ACCOUNT"),
            std::env::var_os("VILAGO_LIVE_ICLOUD_PASSWORD_FILE"),
            std::env::var_os("VILAGO_LIVE_VDIRSYNCER"),
        ) else {
            eprintln!("skipping: set VILAGO_LIVE_ICLOUD_ACCOUNT, _PASSWORD_FILE and VILAGO_LIVE_VDIRSYNCER");
            return;
        };
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the password file must be mode 600");
        let home = vilago_core::test_support::scratch("calendar-live-icloud-write");
        let yuki = vilago_core::HumanId("yuki".into());
        let l = crate::connections::link_icloud(
            &home,
            &yuki,
            account.to_str().unwrap(),
            std::fs::read_to_string(&file).unwrap().trim(),
        )
        .unwrap();
        reach_calendars_at(&home, GOOGLE_DAV, Path::new(&vdirsyncer));
        let store = vilago_core::OwnerActions::open(&home).unwrap();
        let approve = |w: CalendarWrite| {
            let p = store
                .propose(
                    &yuki,
                    &vilago_core::ids::AgentId("yuki/j1".into()),
                    &vilago_core::ids::ConvId("live".into()),
                    &vilago_core::TurnId::message("live@x"),
                    Action::CalendarWrite(w),
                )
                .unwrap();
            store.asked(p.seq, 1).unwrap();
            store.answer(p.seq, &yuki, true).unwrap().unwrap()
        };
        let run = |req: &vilago_core::actions::Pending| {
            crate::questions::run_action(&home, req).unwrap();
            store
                .unannounced()
                .unwrap()
                .into_iter()
                .find(|o| o.request == req.request)
                .map(|o| o.result)
                .expect("no outcome recorded")
        };
        let day = (chrono::Utc::now() + chrono::Duration::days(1)).format("%Y-%m-%d");
        let create = prepare_write(
            &home,
            &yuki,
            CalendarWrite {
                calendar: String::new(),
                title: Some("vilago #1017 test — safe to delete".into()),
                start: Some(format!("{day}T12:00:00Z")),
                end: Some(format!("{day}T12:30:00Z")),
                ..a_write(CalOp::Create)
            },
            None,
        )
        .expect("the create was not worth asking");
        println!(
            "LIVE: asked for the iCloud account's own calendar: {}",
            create.account_kind.as_deref() == Some("icloud")
        );
        let calendar = create.calendar.clone();
        let req = approve(create);
        let Action::CalendarWrite(asked) = &req.action else {
            unreachable!("a calendar write")
        };
        let uid = asked.uid.clone().unwrap();
        let created = run(&req);
        println!("LIVE: create -> {}", created.is_ok());
        created.expect("the create failed; nothing to delete");
        let edited_title = "vilago #1017 test — safe to delete (edited)";
        let edited = prepare_write(
            &home,
            &yuki,
            CalendarWrite {
                calendar: calendar.clone(),
                uid: Some(uid.clone()),
                title: Some(edited_title.into()),
                ..a_write(CalOp::Edit)
            },
            None,
        )
        .map_err(|e| format!("{e:#}"))
        .and_then(|w| run(&approve(w)));
        println!("LIVE: edit -> {}", edited.is_ok());
        let (acct, pw, cals) = calendars_of(&home, &yuki, &l, GOOGLE_DAV).unwrap();
        let cal = pick(&cals, &calendar).unwrap();
        let title_now = find_event(&acct, &pw, cal, &uid)
            .unwrap()
            .and_then(|f| main_prop(&f.lines, "SUMMARY").map(|l| ics_plain(prop_value(l))));
        println!(
            "LIVE: the edit reached Apple: {}",
            title_now.as_deref() == Some(edited_title)
        );
        let del = match prepare_write(
            &home,
            &yuki,
            CalendarWrite {
                calendar: calendar.clone(),
                uid: Some(uid.clone()),
                ..a_write(CalOp::Delete)
            },
            None,
        ) {
            Ok(d) => d,
            Err(e) => panic!("LEFT ON THE CALENDAR: {uid} -- the lookup failed: {e:#}"),
        };
        let deleted = run(&approve(del));
        println!("LIVE: delete -> {}", deleted.is_ok());
        if deleted.is_err() {
            panic!("LEFT ON THE CALENDAR: {uid}");
        }
        let still = find_event(&acct, &pw, cal, &uid).unwrap();
        let (status, _) = vilago_core::http::dav_with_password(
            "PROPFIND",
            &format!("{}{}.ics", cal.url, escape(&uid)),
            &acct,
            &pw,
            &[("Depth", "0")],
            None,
            WRITE_WITHIN,
        )
        .unwrap();
        println!(
            "LIVE: after the delete: found by UID {}, PROPFIND of its address {status}",
            still.is_some()
        );
        assert!(
            still.is_none() && status == 404,
            "LEFT ON THE CALENDAR: {uid}"
        );
        assert!(edited.is_ok(), "the edit failed");
        assert_eq!(
            title_now.as_deref(),
            Some(edited_title),
            "the edit did not reach Apple"
        );
    }
}

/// From `mail_send`'s tests.
mod mail_send {
    use crate::mail_send::{a_mail, prepare, send_dir, send_with, set_up, FAKE_SEND};
    use std::path::Path;
    use vilago_core::actions::MailSend;

    /// **Live: one self-addressed mail through the real mxr and Gmail** (#471).
    /// The whole path -- the store, a yes, the executor, a one-shot confined
    /// mxr -- from the person's Gmail to the same address, subject "vilago
    /// send test -- safe to delete". Only with Yuki's OK; ignored unless run by
    /// hand:
    ///
    /// ```text
    /// VILAGO_LIVE_GOOGLE_ACCOUNT=<address> VILAGO_LIVE_GOOGLE_PASSWORD_FILE=<file> \
    ///   VILAGO_LIVE_MXR=<mxr binary> \
    ///   cargo test -p vilago --bin vilago live_a_real_send -- --ignored --nocapture
    /// ```
    ///
    /// The password is read from its file here, never an argument, never
    /// printed; it prints the outcome and what mxr's run left behind.
    #[test]
    #[ignore]
    fn live_a_real_send() {
        use vilago_core::actions::Action;
        let (Some(account), Some(pw_file), Some(mxr)) = (
            std::env::var("VILAGO_LIVE_GOOGLE_ACCOUNT").ok(),
            std::env::var_os("VILAGO_LIVE_GOOGLE_PASSWORD_FILE"),
            std::env::var_os("VILAGO_LIVE_MXR"),
        ) else {
            eprintln!(
                "skipping: set VILAGO_LIVE_GOOGLE_ACCOUNT, _PASSWORD_FILE and VILAGO_LIVE_MXR"
            );
            return;
        };
        let home = vilago_core::test_support::scratch("mail-send-live");
        let yuki = vilago_core::HumanId("yuki".into());
        crate::connections::link_google(
            &home,
            &yuki,
            &account,
            std::fs::read_to_string(&pw_file).unwrap().trim(),
        )
        .unwrap();
        let log = home.join("live-log");
        std::fs::create_dir_all(&log).unwrap();
        send_with(&home, Path::new(&mxr), &log);

        let m = prepare(
            &home,
            &yuki,
            MailSend {
                to: vec![account.clone()],
                cc: vec![],
                subject: "vilago send test -- safe to delete".into(),
                body: "This is vilago's live send test (#471), sent through mxr on the \
                       person's yes. It is safe to delete."
                    .into(),
                from: None,
                from_kind: None,
                reply: None,
            },
            None,
        )
        .unwrap();
        let store = vilago_core::OwnerActions::open(&home).unwrap();
        let p = store
            .propose(
                &yuki,
                &vilago_core::AgentId("yuki/j1".into()),
                &vilago_core::ConvId("live".into()),
                &vilago_core::TurnId::message("live@x"),
                Action::MailSend(m),
            )
            .unwrap();
        store.asked(p.seq, 1).unwrap();
        let req = store.answer(p.seq, &yuki, true).unwrap().unwrap();
        crate::questions::run_action(&home, &req).unwrap();
        let out = store.unannounced().unwrap();
        println!("LIVE: send -> {:?}", out[0].result);
        let left: Vec<String> = walk(&send_dir(&home, &yuki));
        println!("LIVE: left in the send instance: {left:?}");
        assert!(out[0].result.is_ok(), "the send failed");
        assert!(
            !left.iter().any(|p| p.ends_with("secrets.toml")
                || p == "run"
                || p.starts_with("run/")
                || p == "data"
                || p.starts_with("data/")),
            "{left:?}"
        );
    }

    /// Every file under `dir`, as paths relative to it.
    fn walk(dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut todo = vec![dir.to_path_buf()];
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    todo.push(p.clone());
                }
                out.push(p.strip_prefix(dir).unwrap().display().to_string());
            }
        }
        out.sort();
        out
    }

    /// **Measured, sending nothing: the real mxr, confined, through the whole
    /// path** (#471) -- the store, a yes, the executor, `daemon --stdio`, the
    /// draft handed over by `$EDITOR` -- with mxr's own `fake` send provider,
    /// so no mail leaves the machine. What the stand-in cannot show: that the
    /// real binary runs under this sandbox and says it sent. Ignored unless
    /// run by hand with `VILAGO_LIVE_MXR=<mxr binary>`.
    #[test]
    #[ignore]
    fn live_real_mxr_confined_with_its_fake_provider() {
        use vilago_core::actions::Action;
        let Some(mxr) = std::env::var_os("VILAGO_LIVE_MXR") else {
            eprintln!("skipping: set VILAGO_LIVE_MXR");
            return;
        };
        FAKE_SEND.with(|f| f.set(true));
        let (home, yuki) = set_up("live-fake");
        let log = home.join("live-log");
        std::fs::create_dir_all(&log).unwrap();
        send_with(&home, Path::new(&mxr), &log);
        let m = prepare(
            &home,
            &yuki,
            MailSend {
                from: None,
                ..a_mail()
            },
            None,
        )
        .unwrap();
        let store = vilago_core::OwnerActions::open(&home).unwrap();
        let p = store
            .propose(
                &yuki,
                &vilago_core::AgentId("yuki/j1".into()),
                &vilago_core::ConvId("live".into()),
                &vilago_core::TurnId::message("live@x"),
                Action::MailSend(m),
            )
            .unwrap();
        store.asked(p.seq, 1).unwrap();
        let req = store.answer(p.seq, &yuki, true).unwrap().unwrap();
        crate::questions::run_action(&home, &req).unwrap();
        let out = store.unannounced().unwrap();
        println!("LIVE(fake): send -> {:?}", out[0].result);
        let left = walk(&send_dir(&home, &yuki));
        println!("LIVE(fake): left in the send instance: {left:?}");
        FAKE_SEND.with(|f| f.set(false));
        assert!(
            out[0].result.is_ok(),
            "the real mxr did not send with its fake provider"
        );
    }
}

/// From `bluesky`'s tests (its `writing_carried`).
mod bluesky {
    use vilago_core::actions::{Action, BlueskyPost};
    use vilago_integrations::bluesky::stand_ins::{bluesky, ready, scratch, yuki};

    /// **A yes carries it out, and what it said is recorded** for the agent
    /// to say where it was asked, through the store's `run_action`.
    #[test]
    fn a_yes_carries_it_out_and_records_what_it_said() {
        let home = scratch("bsky-c-yes");
        let _f = bluesky(&home, false, (200, "{}"));
        let store = vilago_core::OwnerActions::open(&home).unwrap();
        let a = Action::BlueskyPost(BlueskyPost {
            text: "Hello".into(),
            reply_to: None,
            quote: None,
            ready: Some(ready()),
            rkey: None,
            images: vec![],
        });
        let p = store
            .propose_as_with_reason(
                &yuki(),
                &vilago_core::AgentId("yuki/j1".into()),
                &vilago_core::ConvId("room".into()),
                &vilago_core::provision::TurnId::generated("t"),
                a,
                false,
                None,
            )
            .unwrap();
        store.asked(p.seq, 1).unwrap();
        let pending = store
            .answer(p.seq, &yuki(), true)
            .unwrap()
            .expect("pending");
        crate::questions::run_action(&home, &pending).unwrap();
        let done = store.unannounced().unwrap();
        assert_eq!(done.len(), 1);
        let Ok(said) = &done[0].result else {
            panic!("{:?}", done[0].result)
        };
        assert!(
            said.starts_with("Posted: https://bsky.app/profile/yuki.bsky.social/post/"),
            "{said}"
        );
    }

    /// **Each Bluesky write from Yuki's own turn goes out with no card**
    /// (#2036): `bluesky_post`, `bluesky_react` and `bluesky_message`, called
    /// as a turn calls them, are each kept as allowed and carried out against
    /// the stand-in, and what came of each waits to be said in the chat it
    /// was asked in. Nothing waits on Yuki.
    #[test]
    fn each_bluesky_write_from_an_owner_turn_goes_out_with_no_card_and_is_said() {
        use vilago_core::actions::{MessageReady, ReactReady, Shown, StrongRef, Target};
        let home = scratch("bsky-at-once");
        let f = bluesky(&home, false, (200, "{}"));
        let mut c = vilago_tools::ToolCtx::for_test(
            &home,
            "j1",
            "yuki-one-to-one",
            vilago_tools::Requester::Owner,
        );
        // As the harness looks each up: the account, and what it names.
        c.bluesky_prepare = Some(std::sync::Arc::new(|a, _, _| {
            Ok(match a {
                Action::BlueskyPost(mut p) => {
                    p.ready = Some(ready());
                    Action::BlueskyPost(p)
                }
                Action::BlueskyReact(mut r) => {
                    r.ready = Some(ReactReady {
                        as_handle: "yuki.bsky.social".into(),
                        as_did: "did:plc:yuki1".into(),
                        subject: Target {
                            post: StrongRef {
                                uri: "at://did:plc:bob/app.bsky.feed.post/3kb".into(),
                                cid: "bafybob".into(),
                            },
                            shown: Shown {
                                by: "@bob.bsky.social".into(),
                                text: "what bob said".into(),
                                carries: None,
                                link: None,
                            },
                        },
                    });
                    Action::BlueskyReact(r)
                }
                Action::BlueskyMessage(mut m) => {
                    m.ready = Some(MessageReady {
                        as_handle: "yuki.bsky.social".into(),
                        as_did: "did:plc:yuki1".into(),
                        to_handle: "bob.bsky.social".into(),
                        to_did: "did:plc:bob".into(),
                        facets: vec![],
                        quoted: None,
                    });
                    Action::BlueskyMessage(m)
                }
                other => other,
            })
        }));
        let r = vilago_tools::Registry::standard();
        for (tool, args) in [
            ("bluesky_post", serde_json::json!({"text": "Hello"})),
            (
                "bluesky_react",
                serde_json::json!({"post": "at://did:plc:bob/app.bsky.feed.post/3kb",
                    "react": "like"}),
            ),
            (
                "bluesky_message",
                serde_json::json!({"to": "bob.bsky.social", "text": "See you at 7"}),
            ),
        ] {
            let out = r.call(&c, tool, &args);
            assert!(
                out.is_ok() && out.text().starts_with("The harness is going to"),
                "{tool}: {}",
                out.text()
            );
        }
        let store = vilago_core::OwnerActions::open(&home).unwrap();
        assert!(store.live().unwrap().is_empty(), "a card waits");
        let allowed: Vec<_> = store
            .proposals()
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| {
                store.proposals().settled_how(e.seq).ok().flatten()
                    == Some(vilago_core::proposals::Settled::Allowed)
            })
            .collect();
        assert_eq!(allowed.len(), 3, "each kept as allowed");
        for req in store.pending().unwrap() {
            crate::questions::run_action(&home, &req).unwrap();
        }
        let done = store.unannounced().unwrap();
        assert_eq!(done.len(), 3, "{done:?}");
        let said: Vec<String> = done
            .iter()
            .map(|d| {
                assert_eq!(d.conv, vilago_core::ConvId("yuki-one-to-one".into()));
                d.result.clone().unwrap_or_else(|e| panic!("{e}"))
            })
            .collect();
        assert!(
            said[0].starts_with("Posted: https://bsky.app/profile/yuki.bsky.social/post/"),
            "{said:?}"
        );
        assert_eq!(
            f.seen()
                .iter()
                .filter(|s| s.path.contains("sendMessage"))
                .count(),
            1,
            "{said:?}"
        );
        assert_eq!(
            f.seen()
                .iter()
                .filter(|s| s.path.contains("applyWrites"))
                .count(),
            2,
            "a post and a like: {said:?}"
        );
    }
}
