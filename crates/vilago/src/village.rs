//! **The Board's People** (#966; docs/designs/2026-10-10-board-lld.md
//! §14-15): who is in the village, in a person's seat facts, and Invite
//! someone, from the founder's own seat card.
//!
//! **Seat facts only**, as `jobs` (#965): a status update reaches everyone in
//! the chat, and these go only to a person's own one-to-ones. The list
//! discloses nothing new: every agent already sees the village as a
//! directory (`who_can_take_work`).

use crate::state::State;
use vilago_core::HumanId;
use vilago_home::here::Here;

/// **Who is in the village, as the People list reads it**, in the order they
/// were registered: `{name, you, founder, joined, agents}`. The founder has no
/// date: they joined nobody's install.
pub(crate) fn village_facts(st: &State, viewer: &HumanId) -> Vec<serde_json::Value> {
    st.registry
        .humans
        .iter()
        .map(|h| {
            let founder = st.registry.is_operator(&h.id);
            serde_json::json!({
                "name": h.display,
                "you": &h.id == viewer,
                "founder": founder,
                "joined": if founder { None } else { h.joined_at },
                "agents": st.registry.instances_of(&h.id).len(),
            })
        })
        .collect()
}

/// **Why an Invite tap is refused before anything is recorded**, or `None`:
/// only the founder invites (`invite_person` is `OperatorOnly`, LLD §15).
pub(crate) fn invite_refusal(st: &State, person: &HumanId) -> Option<String> {
    if !st.registry.is_operator(person) {
        let founder = st
            .registry
            .operator()
            .and_then(|o| st.registry.humans.iter().find(|h| &h.id == o))
            .map(|h| h.display.clone())
            .unwrap_or_else(|| "the founder".into());
        return Some(format!("Only {founder} can invite someone."));
    }
    None
}

/// **This module's state, the install's** (#1668, step 3 of #1661).
#[derive(Default)]
struct VillageState {
    /// [`invite_locks`].
    invite_locks: vilago_core::held::KeyedLocks<String>,
    /// [`invite_waits`].
    #[cfg(test)]
    invite_waits: std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>>,
}

/// `home`'s [`VillageState`].
fn state(home: &std::path::Path) -> &'static VillageState {
    vilago_core::install::Install::of(home).get::<VillageState>()
}

/// **One install's Invite taps one at a time** (#982 minors): see
/// `seat_updates`. Keyed by the home, since the tests run many installs in
/// one process.
fn invite_locks(home: &std::path::Path) -> &'static vilago_core::held::KeyedLocks<String> {
    &state(home).invite_locks
}

/// **Invite someone, from the founder's own seat card** (#966). Read by
/// `work::on_card_tap` beside the seat's other handlers; a group's card is
/// nobody's seat and never gets here.
pub(crate) fn on_seat_updates<'a>(
    home: &'a std::path::Path,
    accounts: &'a crate::accounts::AccountMap,
    st: &'a State,
    account: u32,
    msg: u32,
    seat: &'a vilago_core::InstanceKey,
    items: &'a [serde_json::Value],
) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>> {
    Box::pin(async move {
        let at = Here::new(home, accounts, st);
        seat_updates(at, account, msg, seat, items).await?;
        // **And Make visitor** (#971 §2.3), from the same People tab.
        crate::visiting::seat_updates(at, account, msg, seat, items).await
    })
}

/// **The tap is the founder's yes** (LLD §15), recorded with the ask through
/// the path `vilago admit` takes, and with the card, which the run loop's
/// `invite_pending` tells what came of it. Answered here only when refused.
///
/// **One install's taps one at a time** (#982 minors): `work::on_card_tap`
/// lets go of a card's tap lock before the seat handlers run, and each of a
/// person's agents has a card, so two taps can be handled at once. Each
/// would read the labels taken before either wrote, and both be "Invitee";
/// and the same tap, handled twice at once, would pass the check for a tap
/// already taken.
async fn seat_updates(
    at: Here<'_>,
    account: u32,
    msg: u32,
    seat: &vilago_core::InstanceKey,
    items: &[serde_json::Value],
) -> anyhow::Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let taps: Vec<&serde_json::Value> = items
        .iter()
        .map(|it| &it["payload"])
        .filter(|p| vilago_board::kinds::takes(vilago_board::kinds::Handler::Invites, p))
        .collect();
    if taps.is_empty() {
        return Ok(());
    }
    let Some(ctx) = accounts.get(&account).cloned() else {
        return Ok(());
    };
    let card = crate::dc::MsgId::new(msg);
    // **Their own one-to-one, still** (#807's check), as for Delete.
    if !crate::keycard::still_their_one_to_one(&ctx, st, card, &seat.human).await? {
        eprintln!(
            "vilago: {}'s Board card is not in their one-to-one; its invite.request is not answered",
            seat.human.0
        );
        return Ok(());
    }
    let Some(conv) = crate::rooms::seat_of(&st.registry, seat) else {
        return Ok(());
    };
    let store = vilago_core::invites::Invites::open(home)?;
    let _one = invite_locks(home).lock(home.display().to_string()).await;
    let mut asked = false;
    for p in taps {
        let request = p["request"].as_str().unwrap_or("");
        if p["v"] != 1 || request.len() != 16 || !request.bytes().all(|b| b.is_ascii_hexdigit()) {
            eprintln!(
                "vilago: {}'s Board card sent an invite.request it cannot have; not answered",
                seat.human.0
            );
            continue;
        }
        // **The same tap twice makes one invite** (Review Focus 2).
        if store.from_card(request)? {
            continue;
        }
        if let Some(why) = invite_refusal(st, &seat.human) {
            crate::cards::post(
                home,
                &ctx,
                card,
                result_json(request, false, None, None, &why),
                None,
            )
            .await?;
            continue;
        }
        let from = vilago_core::invites::FromCard {
            account,
            msg,
            request: request.to_string(),
        };
        let label = vilago_core::invites::label(&st.registry, &store.reserved()?);
        // A test's window: the label read, the yes not yet written.
        #[cfg(test)]
        if invite_waits(home).lock().unwrap().contains(home) {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
        match store.request_from_card(&seat.human, &seat.agent, &conv, &label, from) {
            Ok(_) => asked = true,
            Err(e) => {
                let why = crate::approvals::capitalized(&format!("{e:#}"));
                crate::cards::post(
                    home,
                    &ctx,
                    card,
                    result_json(request, false, None, None, &why),
                    None,
                )
                .await?;
            }
        }
    }
    // **Made now, not at the next tick**: the loop carries out decisions
    // when nudged (`approvals::nudge`).
    if asked {
        crate::approvals::nudge();
    }
    Ok(())
}

/// The homes whose Invite taps a test holds between the label and the yes,
/// so a second tap handled at once has the chance to read the same labels.
#[cfg(test)]
pub(crate) fn invite_waits(
    home: &std::path::Path,
) -> &'static std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>> {
    &state(home).invite_waits
}

/// The answer to one Invite (`invite.result`). `link` and `until` are `null`
/// on a refusal, so the shape is the same either way.
pub(crate) fn result_json(
    request: &str,
    ok: bool,
    link: Option<&str>,
    until: Option<u64>,
    said: &str,
) -> serde_json::Value {
    serde_json::json!({
        "v": 1, "kind": "invite.result", "request": request, "ok": ok,
        "link": link, "until": until, "said": said,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Who is in the village, as the People list reads it** (#966, LLD
    /// §14): the founder as founder with no date, others with when they
    /// joined, the viewer marked, and how many agents each has.
    #[test]
    fn the_village_says_who_founded_it_who_joined_when_and_who_is_viewing() {
        let mut registry = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .agent("j2")
            .person("mia")
            .agent("m3")
            .build();
        registry.humans[1].joined_at = Some(1_790_000_000);
        let st = State {
            registry,
            ..Default::default()
        };
        let v = village_facts(&st, &HumanId("mia".into()));
        assert_eq!(
            serde_json::json!(v),
            serde_json::json!([
                {"name": st.registry.humans[0].display, "you": false, "founder": true, "joined": null, "agents": 2},
                {"name": st.registry.humans[1].display, "you": true, "founder": false, "joined": 1_790_000_000u64, "agents": 1}
            ])
        );
    }
}

/// **Invite someone, from the founder's own seat card, end to end** (#966):
/// a real card tap through `work::on_card_tap`.
#[cfg(test)]
mod end_to_end {
    use crate::approvals::deciding::answers_of_kind;
    use crate::hermetic::Install;
    use crate::keycard::end_to_end::{a_nonce, on_seat, seat_card};
    use vilago_core::invites::Invites;

    /// Review Focus 1 and 2: Mia, not the founder, is refused and nothing is
    /// recorded; Yuki's is recorded as his yes, labelled "Invitee", with his
    /// card, once however often it arrives; his next is "Invitee 2".
    #[tokio::test(flavor = "multi_thread")]
    async fn the_founder_invites_from_the_card_and_nobody_else_does() {
        let i = Install::new("village-invite", &[("yuki", &["j1"]), ("mia", &["m3"])]).await;
        for agent in ["j1", "m3"] {
            let key = i.agent(agent).0.key();
            crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
                .await
                .unwrap();
        }
        i.deliver().await;
        let tap = || serde_json::json!({"v": 1, "kind": "invite.request", "request": a_nonce()});
        let store = Invites::open(&i.home).unwrap();
        let last = |said: Vec<serde_json::Value>| said.last().cloned().expect("an answer");

        let (ma, mm) = seat_card(&i, "mia");
        on_seat(&i, ma, mm, tap()).await;
        let a = last(answers_of_kind(&i, ma, mm, "invite.result").await);
        assert_eq!(a["ok"], false, "{a}");
        let founder = i.st.registry.humans[0].display.clone();
        assert_eq!(a["said"], format!("Only {founder} can invite someone."));
        assert_eq!(a["link"], serde_json::Value::Null);
        // Nothing at all (#982 minors): not even a proposal no yes followed.
        assert!(store.read_all().unwrap().is_empty(), "nothing recorded");

        let (ja, jm) = seat_card(&i, "yuki");
        let t = tap();
        on_seat(&i, ja, jm, t.clone()).await;
        on_seat(&i, ja, jm, t.clone()).await;
        let pending = store.pending().unwrap();
        assert_eq!(pending.len(), 1, "one invite: {pending:?}");
        // One of each line, not two -- what `pending` would hide (#982 minors).
        let all = store.read_all().unwrap();
        let count =
            |f: fn(&vilago_core::invites::Kind) -> bool| all.iter().filter(|e| f(&e.kind)).count();
        assert_eq!(
            count(|k| matches!(k, vilago_core::invites::Kind::Proposed { .. })),
            1
        );
        assert_eq!(
            count(|k| matches!(k, vilago_core::invites::Kind::Requested { .. })),
            1
        );
        assert_eq!(pending[0].name, "Invitee");
        assert_eq!(pending[0].asked_by.0, "j1");
        let card = pending[0].card.clone().expect("the card");
        assert_eq!((card.account, card.msg), (ja, jm));
        assert_eq!(card.request, t["request"].as_str().unwrap());

        // Another, while the first is open: its own label.
        on_seat(&i, ja, jm, tap()).await;
        let names: Vec<String> = store
            .pending()
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, ["Invitee", "Invitee 2"]);
    }

    /// **Two taps at once make one invite each, each with its own label**
    /// (#982 minors). `work::on_card_tap` lets go of a card's tap lock before
    /// the seat handlers run, and Yuki's j1 and j2 each have a card, so two
    /// Invite taps can be handled at once. Each read the labels taken before
    /// either wrote, and both were "Invitee"; and the same tap, handled twice
    /// at once, passed the check for a tap already taken twice.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_taps_at_once_make_one_invite_each_with_its_own_label() {
        let i = Install::new("village-two-taps", &[("yuki", &["j1", "j2"])]).await;
        let seats: Vec<vilago_core::InstanceKey> = ["j1", "j2"]
            .into_iter()
            .map(|a| i.agent(a).0.key())
            .collect();
        for key in &seats {
            crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, key, &[])
                .await
                .unwrap();
        }
        i.deliver().await;
        let card_of = |key: &vilago_core::InstanceKey| {
            let conv = crate::rooms::seat_of(&i.st.registry, key).unwrap();
            let slug = crate::board::card_conv(&i.st.registry, &conv).slug();
            let c = crate::board::cards(&i.home).load().by_conv[&slug].clone();
            (c.account, c.msg)
        };
        let ((a1, m1), (a2, m2)) = (card_of(&seats[0]), card_of(&seats[1]));
        assert_ne!((a1, m1), (a2, m2), "two cards");
        let tap = |nonce: &str| {
            vec![serde_json::json!({"payload":
                {"v": 1, "kind": "invite.request", "request": nonce}})]
        };
        // The window between the label and the yes, held open.
        super::invite_waits(&i.home)
            .lock()
            .unwrap()
            .insert(i.home.clone());
        let (one, two) = (tap(&a_nonce()), tap(&a_nonce()));
        let (x, y) = tokio::join!(
            super::on_seat_updates(&i.home, &i.accounts, &i.st, a1, m1, &seats[0], &one),
            super::on_seat_updates(&i.home, &i.accounts, &i.st, a2, m2, &seats[1], &two),
        );
        x.unwrap();
        y.unwrap();
        let store = Invites::open(&i.home).unwrap();
        let mut names: Vec<String> = store
            .pending()
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        names.sort();
        assert_eq!(names, ["Invitee", "Invitee 2"]);

        // The same tap twice at once: one invite.
        let nonce = a_nonce();
        let same = tap(&nonce);
        let (x, y) = tokio::join!(
            super::on_seat_updates(&i.home, &i.accounts, &i.st, a1, m1, &seats[0], &same),
            super::on_seat_updates(&i.home, &i.accounts, &i.st, a1, m1, &seats[0], &same),
        );
        x.unwrap();
        y.unwrap();
        super::invite_waits(&i.home).lock().unwrap().remove(&i.home);
        let yeses = store
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| {
                matches!(&e.kind, vilago_core::invites::Kind::Requested { card: Some(c), .. }
                    if c.request == nonce)
            })
            .count();
        assert_eq!(yeses, 1, "one invite for one tap");
    }
}
