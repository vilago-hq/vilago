//! **Two dc-core accounts exchange a message with no network** -- the
//! delivery half of the hermetic tier (#11).
//!
//! #11 recorded this as blocked: dc-core's `TestContext` is `#[cfg(test)]`,
//! and nothing public reached the outgoing SMTP queue. dc-core's `internals`
//! feature makes `Context::sql()` public, and `receive_imf` already is.
//!
//! **Since dc-core v2.61 the queue is not the wire**: it holds a message before
//! it is encrypted, and only dc-core's sending renders it. So each account
//! sends to a relay of its own on 127.0.0.1 (`SmtpSink`), and what the relay
//! kept is handed to the other account's `receive_imf`.
//!
//! No network and no configure: each account is only given an address. Each
//! imports the other's vCard first, because dc-core will not send into an
//! encrypted chat with a contact it has no key for ("e2e encryption
//! unavailable") -- MEASURED in #281's rig.

use deltachat::accounts::Accounts;
use deltachat::chat::{self, ChatId};
use deltachat::config::Config;
use deltachat::contact::{self, ContactId};
use deltachat::context::Context;
use deltachat::message::{Message, MsgId};
use std::path::{Path, PathBuf};
use vilago_core::test_support::SmtpSink;

fn scratch(tag: &str) -> PathBuf {
    vilago_core::test_support::scratch(&format!("hermetic-{tag}"))
}

async fn account(dir: &Path, addr: &str) -> (Accounts, Context, SmtpSink) {
    let mut accounts = Accounts::new(dir.to_path_buf(), true).await.unwrap();
    let id = accounts.add_account().await.unwrap();
    let ctx = accounts.get_account(id).unwrap();
    // dc-core v2.61 (`f7c97d8`): the transport first, then the address.
    deltachat::transport::add_pseudo_transport(&ctx, addr)
        .await
        .unwrap();
    ctx.set_config(Config::ConfiguredAddr, Some(addr))
        .await
        .unwrap();
    // Sending through the relay; fetching from its mailbox, which never
    // answers but lets a stop reach the inbox loop (`SmtpSink::imap_port`).
    let sink = SmtpSink::start();
    let server = |port: u16| {
        format!(
            r#"[{{"connection":{{"host":"127.0.0.1","port":{port},"security":"Plain"}},"user":"sink"}}]"#
        )
    };
    ctx.sql()
        .execute(
            "UPDATE transports SET configured_param = json_set(configured_param, \
               '$.smtp', json(?), '$.imap', json(?))",
            (server(sink.port()), server(sink.imap_port())),
        )
        .await
        .unwrap();
    ctx.start_io().await;
    (accounts, ctx, sink)
}

/// Each account imports the other's card; returns `b` as a contact of `a`.
async fn introduce(a: &Context, b: &Context) -> ContactId {
    let b_card = contact::make_vcard(b, &[ContactId::SELF]).await.unwrap();
    let ids = contact::import_vcard(a, &b_card).await.unwrap();
    let a_card = contact::make_vcard(a, &[ContactId::SELF]).await.unwrap();
    contact::import_vcard(b, &a_card).await.unwrap();
    ids[0]
}

/// Everything `from` sent, as its relay kept it, into `to`.
async fn deliver(from: &Context, relay: &SmtpSink, to: &Context) -> Vec<(ChatId, Vec<MsgId>)> {
    // **Waited for as long as dc-core keeps sending, and said if it stops**
    // (#987), as the harness's own `sent_by`: watched by the queue's head, for
    // two minutes. This once gave up silently after 10 s, and the test failed
    // later for a reason it did not say.
    let mut stall = vilago_core::test_support::Stall::new(std::time::Duration::from_secs(120));
    loop {
        let queued = from
            .sql()
            .count("SELECT COUNT(*) FROM smtp2", ())
            .await
            .unwrap();
        if queued == 0 {
            break;
        }
        let head = from
            .sql()
            .query_get_value::<i64>("SELECT COALESCE(MIN(id), 0) FROM smtp2", ())
            .await
            .unwrap()
            .unwrap_or(0);
        if !stall.waiting(head as u64) {
            let stuck = from
                .sql()
                .query_get_value::<String>(
                    "SELECT GROUP_CONCAT('row ' || id || ' (message ' || msg_id || ', ' \
                     || retries || ' retries)', '; ') FROM smtp2",
                    (),
                )
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
            panic!(
                "dc-core stopped sending its queue to the relay: {queued} left, none sent for \
                 120 s: {stuck}"
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // Only what was addressed to `to`: a relay also carries the copy dc-core
    // sends its sender's other devices.
    let addr = to
        .get_config(Config::ConfiguredAddr)
        .await
        .unwrap()
        .unwrap();
    let mut got = Vec::new();
    for c in relay.take_where(|c| c.to.iter().any(|t| t.eq_ignore_ascii_case(&addr))) {
        if let Some(r) = deltachat::receive_imf::receive_imf(to, &c.data, false)
            .await
            .unwrap()
        {
            got.push((r.chat_id, r.msg_ids));
        }
    }
    got
}

async fn texts(ctx: &Context, got: &[(ChatId, Vec<MsgId>)]) -> Vec<String> {
    let mut out = Vec::new();
    for (_, ids) in got {
        for id in ids {
            out.push(Message::load_from_db(ctx, *id).await.unwrap().get_text());
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn a_one_to_one_message_arrives_with_no_network() {
    let d = scratch("1to1");
    let (_a, j1, j1_relay) = account(&d.join("j1"), "j1@example.org").await;
    let (_b, yuki, _yuki_relay) = account(&d.join("yuki"), "yuki@example.org").await;
    let yuki_in_j1 = introduce(&j1, &yuki).await;
    let chat = ChatId::create_for_contact(&j1, yuki_in_j1).await.unwrap();
    chat::send_text_msg(&j1, chat, "hello from j1".into())
        .await
        .unwrap();

    let got = deliver(&j1, &j1_relay, &yuki).await;
    assert_eq!(
        texts(&yuki, &got).await,
        ["hello from j1"],
        "Yuki's account holds j1's message"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_message_arrives_with_no_network() {
    let d = scratch("group");
    let (_a, j1, j1_relay) = account(&d.join("j1"), "j1@example.org").await;
    let (_b, yuki, _yuki_relay) = account(&d.join("yuki"), "yuki@example.org").await;
    let yuki_in_j1 = introduce(&j1, &yuki).await;
    let group = chat::create_group(&j1, "crew").await.unwrap();
    chat::add_contact_to_chat(&j1, group, yuki_in_j1)
        .await
        .unwrap();
    chat::send_text_msg(&j1, group, "hi crew".into())
        .await
        .unwrap();

    let got = deliver(&j1, &j1_relay, &yuki).await;
    assert!(
        texts(&yuki, &got).await.contains(&"hi crew".to_string()),
        "Yuki's account holds the group message: {:?}",
        texts(&yuki, &got).await
    );
    let (chat_id, _) = got.last().unwrap();
    let c = chat::Chat::load_from_db(&yuki, *chat_id).await.unwrap();
    assert_eq!(c.get_name(), "crew", "in a group of that name");
}
