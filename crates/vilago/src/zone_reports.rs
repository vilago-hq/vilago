//! **A device's time zone, as an app reports it** (#825).
//!
//! Every app we ship carries `vilago_core::xdc::ZONE_REPORT`, turned on only
//! in a person's 1:1 with their own agent. When the device's zone differs from
//! what that copy of the app last sent, it sends `{type: "zone", timeZone}`.
//! This stores it as the person's zone and says so in the chat. Yuki's rulings,
//! 2026-10-05:
//!
//! - **only the 1:1 with the person's own agent is trusted.** dc-core stores no
//!   sender for a status update, so a group's update is anybody's claim; a
//!   1:1's comes from its one person (or the agent itself, which sends none);
//! - **the latest device report wins**, so a person's zone follows them when
//!   they travel, over a zone they told their agent before;
//! - **the agent's own account is inside the boundary, and makes no report**
//!   (#864): dc-core cannot say which member of the one-to-one sent an update,
//!   so the agent's side is trusted too. Nothing on it sends one -- no turn can
//!   reach the account, and the harness never builds a zone report
//!   (`only_the_devices_script_makes_a_zone_report` pins that);
//! - **the agent says so in the chat**, so a change to when their schedules run
//!   is never silent.

use crate::accounts::AccountMap;
use crate::dc::{ContactId, Message, MsgId, Viewtype};
use anyhow::Result;
use std::path::Path;

/// Read any zone reports on app `msg` of `account`, and store the latest when
/// it is trusted and differs from the person's stored zone.
pub(crate) async fn record_zone_reports(
    home: &Path,
    accounts: &AccountMap,
    registry: &vilago_core::Humans,
    account: u32,
    msg: MsgId,
) -> Result<()> {
    let Some(ctx) = accounts.get(&account).cloned() else {
        return Ok(());
    };
    let Ok(m) = Message::load_from_db(&ctx, msg).await else {
        return Ok(());
    };
    if m.get_viewtype() != Viewtype::Webxdc {
        return Ok(());
    }
    let Some(inst) = registry.instance_for_account(account) else {
        return Ok(());
    };
    let chat_id = m.get_chat_id();
    let chat = crate::dc::chat(&ctx, chat_id).await?;
    // **A group is never trusted**, whatever its update says.
    if vilago_core::ConvId::from_grpid(&chat.grpid).is_some() {
        return Ok(());
    }
    // dc-core does not put SELF in a single chat's members; the filter is
    // belt-and-braces, as in `record_app_updates`.
    let members = crate::dc::members(&ctx, chat_id).await.unwrap_or_default();
    let peers: Vec<ContactId> = members
        .into_iter()
        .filter(|c| *c != ContactId::SELF)
        .collect();
    let [peer] = peers.as_slice() else {
        return Ok(());
    };
    let peer = crate::dc::Contact::get_by_id(&ctx, *peer).await?;
    // **The person is named by the key, not the address** (#655):
    // `direct_conv` names the conversation only for a key the install knows,
    // and the key's person must be this agent's own.
    let Some(conv) = crate::rooms::direct_conv(&ctx, registry, &peer).await? else {
        return Ok(());
    };
    let key = peer.fingerprint().map(|f| f.hex());
    let theirs = registry
        .human_by_key(key.as_deref())
        .is_some_and(|h| h.id == inst.human);
    if !theirs || !registry.is_own_one_to_one(&conv, &inst.key()) {
        return Ok(());
    }

    let cursor = home.join(format!("zone-cursor-{account}-{}", msg.to_u32()));
    let updates = crate::cards::read_updates(&ctx, &cursor, msg).await?;
    if !updates.any() {
        return Ok(());
    }
    let reported = latest_zone(&updates.items);
    // Past everything read: most of an app's updates are not zone reports.
    updates.advance()?;
    let Some(reported) = reported else {
        return Ok(());
    };
    let outcome =
        vilago_core::Zones::open(home).report(&inst.human, &reported, vilago_core::now())?;
    println!(
        "vilago: {}'s device reports {reported}: {outcome:?}",
        inst.human.0
    );
    if let Some(said) = say(&outcome) {
        crate::dc::send_text(&ctx, chat_id, said).await?;
    }
    // **The card learns the zone, so it stops sending** (#863): the seat
    // card's facts carry it, and `post_facts` posts nothing when they have not
    // changed. Not after `Noted`, which changes nothing the card is told.
    if !matches!(
        outcome,
        vilago_core::zones::Reported::Noted | vilago_core::zones::Reported::Unreadable
    ) {
        if let Err(e) =
            crate::board::refresh_seat_card(home, accounts, registry, &inst.key(), &[]).await
        {
            eprintln!("vilago: {}'s card was not told the zone: {e:#}", inst.key());
        }
    }
    Ok(())
}

/// The last zone reported among `items`, the app's status updates in order.
fn latest_zone(items: &[serde_json::Value]) -> Option<String> {
    items.iter().rev().find_map(|it| {
        let p = it.get("payload")?;
        if p.get("type")?.as_str()? != "zone" {
            return None;
        }
        Some(p.get("timeZone")?.as_str()?.trim().to_string())
    })
}

/// What the agent says for what a report did (#863), or `None` when nothing
/// is worth saying: the same zone, a first differing report waiting for a
/// second, a name this harness cannot read, or a question already asked.
fn say(outcome: &vilago_core::zones::Reported) -> Option<String> {
    use vilago_core::zones::Reported;
    match outcome {
        Reported::First { now } => Some(format!(
            "Your device says you're in {}, so I'll run your schedules on {} time.",
            now.name(),
            now.name()
        )),
        Reported::Moved { from, now } => Some(format!(
            "Your device says you're in {} now, not {}. Your schedules will run \
             on {} time from their next run; a one-off reminder keeps the time \
             it was set for.",
            now.name(),
            from.name(),
            now.name()
        )),
        Reported::Ask { said, device } => Some(format!(
            "Your device has said twice that you're in {}, but you told me {}, so \
             your schedules still run on {} time. If you've moved, say \"I'm in \
             {}\" and I'll switch them.",
            device.name(),
            said.name(),
            said.name(),
            device.name()
        )),
        Reported::Same | Reported::Noted | Reported::Unreadable | Reported::AlreadyAsked => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_last_zone_report_is_the_one_read_and_other_updates_are_not() {
        let items = vec![
            json!({"serial": 1, "payload": {"type": "zone", "timeZone": "America/Los_Angeles"}}),
            json!({"serial": 2, "payload": {"type": "facts", "rows": []}}),
            json!({"serial": 3, "payload": {"type": "zone", "timeZone": " Europe/Berlin "}}),
            json!({"serial": 4, "payload": {"kind": "handoff.submit"}}),
        ];
        assert_eq!(latest_zone(&items).as_deref(), Some("Europe/Berlin"));
        assert_eq!(latest_zone(&items[1..2]), None);
    }

    /// **What each outcome says** (#863): a first zone and a move are said, a
    /// disagreement with a zone the person set is asked about, and nothing
    /// else says anything.
    #[test]
    fn each_outcome_says_what_it_should() {
        use vilago_core::zones::Reported;
        let tz = |n: &str| vilago_core::parse_zone(n).unwrap();
        let first = say(&Reported::First {
            now: tz("America/Los_Angeles"),
        })
        .unwrap();
        assert!(first.contains("America/Los_Angeles"), "{first}");
        let moved = say(&Reported::Moved {
            from: tz("America/Los_Angeles"),
            now: tz("Europe/Berlin"),
        })
        .unwrap();
        assert!(
            moved.contains("Europe/Berlin now, not America/Los_Angeles"),
            "{moved}"
        );
        let ask = say(&Reported::Ask {
            said: tz("America/Los_Angeles"),
            device: tz("Europe/Berlin"),
        })
        .unwrap();
        assert!(ask.contains("say \"I'm in Europe/Berlin\""), "{ask}");
        assert!(ask.contains("still run on America/Los_Angeles"), "{ask}");
        for quiet in [
            Reported::Same,
            Reported::Noted,
            Reported::Unreadable,
            Reported::AlreadyAsked,
        ] {
            assert_eq!(say(&quiet), None, "{quiet:?}");
        }
    }
}

/// **The whole path on hermetic dc-core accounts**: the seat card is built
/// reporting, a zone report arrives on it, the harness stores it and says so
/// in the person's 1:1; the same report on a group's app is not stored.
#[cfg(test)]
mod on_real_accounts {
    use super::*;
    use crate::hermetic::Install;

    /// **A report from the person's device arriving at the agent's copy of an
    /// app**, written where dc-core's `receive_status_update` writes it, as
    /// `keycard.rs`'s `arrives` does and for its reason: the offline tier
    /// cannot turn a status update into mail (`flush_status_updates` is
    /// `pub(crate)` in dc-core). What this skips is dc-core's transport and
    /// its member check; everything the harness does with the update runs.
    async fn reports(i: &Install, account: u32, app: MsgId, zone: &str) {
        let item = serde_json::json!({"payload": {"type": "zone", "timeZone": zone}});
        i.accounts[&account]
            .sql()
            .execute(
                "INSERT INTO msgs_status_updates (msg_id, update_item, uid) VALUES (?, ?, NULL)",
                (app, item.to_string()),
            )
            .await
            .unwrap();
    }

    fn yuki() -> vilago_core::HumanId {
        vilago_core::HumanId("yuki".into())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_zone_from_the_persons_own_one_to_one_is_stored_and_said() {
        let i = Install::new("zone-report", &[("yuki", &["zr1"])]).await;
        let key = i.agent("zr1").0.key();
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
            .await
            .unwrap();
        let slug = crate::rooms::seat_of(&i.st.registry, &key).unwrap().slug();
        let card = crate::board::cards(&i.home).load().by_conv[&slug].clone();
        let agent_ctx = &i.accounts[&card.account];
        let ours = MsgId::new(card.msg);
        let page = Message::load_from_db(agent_ctx, ours)
            .await
            .unwrap()
            .get_webxdc_blob(agent_ctx, "index.html")
            .await
            .unwrap();
        assert!(
            String::from_utf8(page)
                .unwrap()
                .contains("var REPORT = /*ZONE*/true/*ZONE_END*/;"),
            "the seat card is built without the report turned on"
        );
        let page = Message::load_from_db(agent_ctx, ours)
            .await
            .unwrap()
            .get_webxdc_blob(agent_ctx, "index.html")
            .await
            .unwrap();
        assert!(
            String::from_utf8(page)
                .unwrap()
                .contains("const SEAT = /*SEAT*/true/*SEAT_END*/;"),
            "the seat card is built as one (#1232)"
        );
        i.deliver().await;
        let chat = i.one_to_one("yuki", "zr1").await;
        let before = i.texts("yuki", chat).await.len();

        reports(&i, card.account, ours, "Europe/Berlin").await;
        record_zone_reports(&i.home, &i.accounts, &i.st.registry, card.account, ours)
            .await
            .unwrap();
        assert_eq!(
            vilago_core::Zones::open(&i.home).of(&yuki()),
            vilago_core::parse_zone("Europe/Berlin").ok()
        );
        i.deliver().await;
        let said = i.texts("yuki", chat).await;
        assert_eq!(said.len(), before + 1, "{said:?}");
        assert!(said.last().unwrap().contains("Europe/Berlin"), "{said:?}");

        // Read again with nothing new: the cursor moved, nothing is said twice.
        record_zone_reports(&i.home, &i.accounts, &i.st.registry, card.account, ours)
            .await
            .unwrap();
        i.deliver().await;
        assert_eq!(i.texts("yuki", chat).await.len(), said.len());

        // **A different zone moves a device-set one on its second report in a
        // row** (#863), and is said; the first alone is remembered, not said.
        reports(&i, card.account, ours, "Asia/Tokyo").await;
        record_zone_reports(&i.home, &i.accounts, &i.st.registry, card.account, ours)
            .await
            .unwrap();
        assert_eq!(
            vilago_core::Zones::open(&i.home).of(&yuki()),
            vilago_core::parse_zone("Europe/Berlin").ok(),
            "one report moved it"
        );
        i.deliver().await;
        assert_eq!(
            i.texts("yuki", chat).await.len(),
            said.len(),
            "a first report was said"
        );
        reports(&i, card.account, ours, "Asia/Tokyo").await;
        record_zone_reports(&i.home, &i.accounts, &i.st.registry, card.account, ours)
            .await
            .unwrap();
        assert_eq!(
            vilago_core::Zones::open(&i.home).of(&yuki()),
            vilago_core::parse_zone("Asia/Tokyo").ok()
        );
        i.deliver().await;
        let moved = i.texts("yuki", chat).await;
        assert!(
            moved
                .last()
                .unwrap()
                .contains("Asia/Tokyo now, not Europe/Berlin"),
            "{moved:?}"
        );
    }

    /// **The real path, one device and one board** (#887 review): the card
    /// sends the device's zone on each open while it disagrees with the
    /// facts, so travel reaches the second report in a row and moves a
    /// device-set zone -- and the facts then carry the new zone, so the next
    /// open sends nothing (the card side is `app.test.mjs`).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_traveller_with_one_board_is_followed_on_the_second_open() {
        let i = Install::new("zone-travel", &[("yuki", &["zt1"])]).await;
        let key = i.agent("zt1").0.key();
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
            .await
            .unwrap();
        let slug = crate::rooms::seat_of(&i.st.registry, &key).unwrap().slug();
        let card = crate::board::cards(&i.home).load().by_conv[&slug].clone();
        let ours = MsgId::new(card.msg);
        let opened = |zone: &'static str| {
            let i = &i;
            async move {
                reports(i, card.account, ours, zone).await;
                record_zone_reports(&i.home, &i.accounts, &i.st.registry, card.account, ours)
                    .await
                    .unwrap();
            }
        };
        let facts_zone = || {
            std::fs::read_to_string(
                i.home
                    .join(format!("board-facts-{}-{}", card.account, card.msg)),
            )
            .ok()
            .and_then(|s| serde_json::from_str::<String>(&s).ok())
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .map(|f| f["zone"].clone())
        };
        opened("America/Los_Angeles").await;
        assert_eq!(facts_zone(), Some(serde_json::json!("America/Los_Angeles")));
        // Travel: the first open in Berlin is remembered, the second moves it.
        opened("Europe/Berlin").await;
        assert_eq!(
            vilago_core::Zones::open(&i.home).of(&yuki()),
            vilago_core::parse_zone("America/Los_Angeles").ok()
        );
        opened("Europe/Berlin").await;
        assert_eq!(
            vilago_core::Zones::open(&i.home).of(&yuki()),
            vilago_core::parse_zone("Europe/Berlin").ok()
        );
        assert_eq!(
            facts_zone(),
            Some(serde_json::json!("Europe/Berlin")),
            "the card is told, so its next open sends nothing"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_zone_reported_in_a_group_is_not_stored() {
        let i = Install::new("zone-report-group", &[("yuki", &["zg1"])]).await;
        let group = i.group("yuki", "planning", &["zg1"]).await;
        let mut app = Message::new(Viewtype::Webxdc);
        app.set_file_from_bytes(
            i.person("yuki"),
            "tasks.xdc",
            &vilago_board::card("", true, false, "").unwrap(),
            None,
        )
        .unwrap();
        deltachat::chat::send_msg(i.person("yuki"), group, &mut app)
            .await
            .unwrap();
        let arrived = i.deliver().await;
        let copy = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("the app reached zg1");
        let account = copy.account.unwrap();
        let shown = Message::load_from_db(&i.accounts[&account], copy.msg_id)
            .await
            .unwrap();
        assert_eq!(
            shown.get_viewtype(),
            Viewtype::Webxdc,
            "the copy is the app"
        );

        reports(&i, account, copy.msg_id, "Europe/Berlin").await;
        record_zone_reports(&i.home, &i.accounts, &i.st.registry, account, copy.msg_id)
            .await
            .unwrap();
        assert_eq!(vilago_core::Zones::open(&i.home).of(&yuki()), None);
    }
}
