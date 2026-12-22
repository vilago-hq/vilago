//! Board changes relative to the last successful send (#2272).
//! Only the harness can opt a stream in. Nothing in an incoming update
//! can turn this on or establish that the page understands it.

use super::{Cause, Key};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

// Only issued readers can receive deltas. Switching off here returns
// even those copies to full views without changing their records.
const SEND_BOARD_DELTAS: bool = true;
const MAX_DELTAS: u64 = 31;

fn enabled(_home: &Path) -> bool {
    #[cfg(test)]
    if super::snapshots(_home)
        .disable_board_deltas
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return false;
    }
    SEND_BOARD_DELTAS
}

/// Choose at handoff, under the send lock. A held offer never becomes
/// the base. Return the patch and the new number since the last full.
pub(super) fn candidate(
    home: &Path,
    cards: &crate::board::Cards,
    key: Key,
    cause: Cause,
    id: &str,
    n: u64,
    full: &Value,
) -> Option<(Value, u64)> {
    if !enabled(home) || key.2 != super::SNAPSHOTS[0] || cause.forced() || cause == Cause::Open {
        return None;
    }
    // Personal groups can be seats too. Require a real one-to-one.
    let card = cards
        .by_conv
        .values()
        .find(|c| c.account == key.0 && c.msg == key.1)?;
    if !card.board_delta
        || card.seat != Some(true)
        || card.retired
        || card.identity.is_empty()
        || id.is_empty()
        || card.id != id
        || !vilago_board::is_card_id(id)
        || vilago_core::ConvId(card.conv.clone()).pair().is_none()
    {
        return None;
    }
    let (last, receipt) = super::last_view(home, key, id)?;
    let base = receipt["n"].as_u64()?;
    let depth = match receipt.get("deltas") {
        None => 0, // Full, including receipts written before delta support.
        Some(d) => d.as_u64()?,
    };
    if base == 0 || base >= n || n > vilago_board::SAFE_INTEGER || depth >= MAX_DELTAS {
        return None;
    }
    let patch = difference(&last, full, base)?;
    // The envelope, line, counter and encoded signature length are the
    // same either way, so compare the two payloads before signing once.
    (patch.to_string().len() < full.to_string().len()).then_some((patch, depth + 1))
}

struct Rows<'a> {
    order: Vec<&'a str>,
    by_id: BTreeMap<&'a str, &'a Value>,
}

fn rows(view: &Value) -> Option<Rows<'_>> {
    if view["type"] != "facts"
        || view["v"] != vilago_board::ASSET_VERSION
        || ["_sent", vilago_board::SIG, "replaced"]
            .iter()
            .any(|&k| view.get(k).is_some())
    {
        return None;
    }
    let mut by_id = BTreeMap::new();
    let mut order = Vec::new();
    for row in view["rows"].as_array()? {
        let id = row["id"].as_str()?;
        if id.is_empty() || by_id.insert(id, row).is_some() {
            return None;
        }
        order.push(id);
    }
    Some(Rows { order, by_id })
}

/// Whole rows and whole top-level values. Use membership for deletion
/// because indexing a missing field also gives JSON null.
fn difference(before: &Value, after: &Value, base: u64) -> Option<Value> {
    if before == after {
        return None;
    }
    let old = rows(before)?;
    let new = rows(after)?;
    let mut patch = json!({"type":"factsDelta","v":1,"base":base});
    let mut changed = Vec::new();
    for id in &new.order {
        let row = new.by_id[id];
        if old.by_id.get(id) != Some(&row) {
            changed.push(row);
        }
    }
    if !changed.is_empty() {
        patch["rows"] = json!(changed);
    }
    if new.order != old.order {
        let removed: Vec<_> = old
            .order
            .iter()
            .filter(|id| !new.by_id.contains_key(**id))
            .collect();
        if !removed.is_empty() {
            patch["remove"] = json!(removed);
        }
        patch["order"] = json!(new.order);
    }
    for (k, v) in after.as_object()? {
        if k != "rows" && before.get(k) != Some(v) {
            patch["set"][k] = v.clone();
        }
    }
    let unset: Vec<_> = before
        .as_object()?
        .keys()
        .filter(|k| after.get(k).is_none())
        .collect();
    if !unset.is_empty() {
        patch["unset"] = json!(unset);
    }
    Some(patch)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::board::{cards, CardRef};
    use crate::cards::{self, post, post_now, snapshots, Cause};
    use crate::dc::MsgId;
    use crate::hermetic::Install;
    use serde_json::json;
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    use tokio::time::timeout;

    // An independent reader of the documented format. Keep row order
    // unless the update names the complete new order.
    fn apply(mut view: Value, d: &Value) -> Value {
        assert_eq!(d["type"], "factsDelta");
        assert_eq!(d["v"], 1);
        for k in d["unset"].as_array().into_iter().flatten() {
            assert!(view
                .as_object_mut()
                .unwrap()
                .remove(k.as_str().unwrap())
                .is_some());
        }
        if let Some(set) = d["set"].as_object() {
            view.as_object_mut().unwrap().extend(set.clone());
        }
        let rows = view["rows"].as_array_mut().unwrap();
        for id in d["remove"].as_array().into_iter().flatten() {
            let pos = rows.iter().position(|r| r["id"] == *id).unwrap();
            rows.remove(pos);
        }
        for changed in d["rows"].as_array().into_iter().flatten() {
            if let Some(r) = rows.iter_mut().find(|r| r["id"] == changed["id"]) {
                *r = changed.clone();
            } else {
                rows.push(changed.clone());
            }
        }
        if let Some(order) = d.get("order") {
            let mut pool = std::mem::take(rows);
            for id in order.as_array().unwrap() {
                let pos = pool.iter().position(|r| r["id"] == *id).unwrap();
                rows.push(pool.remove(pos));
            }
            assert!(pool.is_empty());
        }
        view
    }

    /// What each post shows, with board patches folded into their base.
    /// The sender tests below still inspect the actual signed posts.
    pub(crate) fn test_views(raw: &str) -> impl Iterator<Item = Value> {
        let mut board = Value::Null;
        let mut rev = Value::Null;
        serde_json::from_str::<Vec<Value>>(raw)
            .unwrap()
            .into_iter()
            .map(move |mut u| {
                let mut p = u["payload"].take();
                let n = p["sig"]["n"].clone();
                if p["type"] == "factsDelta" {
                    assert_eq!(p["base"], rev);
                    p = apply(board.take(), &p);
                } else {
                    p = cards::unsigned(p);
                }
                if p["type"] == "facts" {
                    board = p.clone();
                    rev = n;
                }
                p
            })
    }

    fn facts(n: u64) -> Value {
        json!({"type":"facts","v":vilago_board::ASSET_VERSION,"rows":[
            {"id":"t1","updatedAt":n},{"id":"t2","title":"0".repeat(480)}],
            "counts":{"done":1},"zone":null})
    }

    fn check(before: &Value, after: &Value) -> Value {
        let d = difference(before, after, 123).expect("a change");
        assert_eq!(d["base"], 123);
        assert_eq!(
            serde_json::to_vec(&apply(before.clone(), &d)).unwrap(),
            serde_json::to_vec(after).unwrap()
        );
        d
    }

    #[test]
    fn random_edits_rebuild_the_full_view_byte_for_byte() {
        // Deterministic so a failing sequence can be replayed.
        let mut seed = 2272u64;
        let mut pick = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((seed >> 32) as usize) % n
        };
        let mut a = facts(0);
        let mut changes = 0;
        for n in 3..1003 {
            let mut b = a.clone();
            let rows = b["rows"].as_array_mut().unwrap();
            let pos = pick(rows.len().max(1));
            match pick(7) {
                0 | 1 => rows.insert(pos, json!({"id":format!("t{n}"),"lean":n.to_string()})),
                2 if !rows.is_empty() => {
                    rows.remove(pos);
                }
                3 if !rows.is_empty() => {
                    rows[pos] = json!({"id":rows[pos]["id"],"lines":[n],"outcome":null})
                }
                4 => rows.reverse(),
                5 => {
                    b.as_object_mut().unwrap().remove("tags");
                    b["counts"] = json!({"done":n});
                }
                _ => {
                    b["tags"] = json!([{"open":n}]);
                    b["people"] = json!([n]);
                }
            }
            if n % 4 == 0 {
                b["standing"] = json!({"allowed":[n]});
            }
            if a != b {
                check(&a, &b);
                changes += 1;
            } else {
                assert!(difference(&a, &b, 123).is_none());
            }
            a = b;
        }
        assert!(changes > 900);
    }

    #[test]
    fn metadata_null_and_removal_are_different() {
        let a = facts(1);
        let mut b = a.clone();
        b.as_object_mut().unwrap().remove("zone");
        b["counts"] = Value::Null;
        b["app"] = json!(2);
        let d = check(&a, &b);
        assert_eq!(d["unset"], json!(["zone"]));
        assert_eq!(d["set"], json!({"counts":null,"app":2}));
        assert!(d.get("order").is_none() && d.get("rows").is_none());
        check(&b, &a);
    }

    #[test]
    fn eviction_reorder_and_empty_page_have_explicit_order() {
        let a = facts(0);
        let mut b = a.clone();
        b["rows"][0] = json!({"id":"t3","updatedAt":7});
        let d = check(&a, &b);
        assert_eq!(d["remove"], json!(["t1"]));
        assert_eq!(d["rows"], json!([b["rows"][0]]));
        assert_eq!(d["order"], json!(["t3", "t2"]));
        let mut c = b.clone();
        c["rows"].as_array_mut().unwrap().reverse();
        let reorder = check(&b, &c);
        assert_eq!(reorder["order"], json!(["t2", "t3"]));
        assert!(reorder.get("rows").is_none());
        b["rows"] = json!([]);
        assert_eq!(check(&c, &b)["order"], json!([]));
        check(&b, &a);
    }

    #[test]
    fn only_unambiguous_versions_and_ids_can_chain() {
        let a = facts(0);
        let b = facts(1);
        let d = check(&a, &b);
        assert_eq!(d["rows"], json!([b["rows"][0]]));
        assert!(d.get("order").is_none());
        for invalid in [
            json!([{"id":"t1"},{"id":"t1"}]),
            json!([{"id":""}]),
            json!([{}]),
            Value::Null,
        ] {
            let mut bad = a.clone();
            bad["rows"] = invalid;
            assert!(difference(&bad, &b, 1).is_none());
            assert!(difference(&b, &bad, 1).is_none());
        }
        let mut old = a.clone();
        old["v"] = json!(1);
        assert!(difference(&old, &b, 1).is_none());
    }

    #[test]
    fn registered_only_as_a_harness_type() {
        use vilago_board::kinds::{row, Key, Sender};
        let k = row(Key::Type, "factsDelta").unwrap();
        assert_eq!(k.sender, Sender::Harness);
        assert!(!k.tap && k.handler.is_none());
        assert!(vilago_board::index_html().contains("factsDelta"));
    }

    // Real dc-core posts to an isolated, newly issued seat copy.
    struct Copy {
        i: Install,
        card: CardRef,
    }
    impl Copy {
        async fn new(label: &str) -> Self {
            let i = Install::new(label, &[("p1", &["bd1"])]).await;
            let key = i.agent("bd1").0.key();
            crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
                .await
                .unwrap();
            let card = cards(&i.home).load().by_conv.into_values().next().unwrap();
            assert!(card.board_delta);
            Self { i, card }
        }
        fn record(&self, f: impl FnOnce(&mut CardRef)) {
            cards(&self.i.home)
                .update(|c| f(c.by_conv.values_mut().next().unwrap()))
                .unwrap();
        }
        fn switch(&self, on: bool) {
            snapshots(&self.i.home)
                .disable_board_deltas
                .store(!on, Ordering::SeqCst);
        }
        fn msg(&self) -> MsgId {
            MsgId::new(self.card.msg)
        }
        fn ctx(&self) -> &crate::dc::Context {
            &self.i.accounts[&self.card.account]
        }
        fn path(&self) -> std::path::PathBuf {
            crate::board::facts_path(&self.i.home, self.card.account, self.card.msg)
        }
        async fn history(&self) -> Vec<Value> {
            let raw = self
                .ctx()
                .get_webxdc_status_updates(
                    self.msg(),
                    deltachat::webxdc::StatusUpdateSerial::new(0),
                )
                .await
                .unwrap();
            serde_json::from_str(&raw).unwrap()
        }
        async fn send(&self, p: Value) -> Value {
            post(&self.i.home, self.ctx(), self.msg(), p, None)
                .await
                .unwrap();
            self.history().await.pop().unwrap()["payload"].take()
        }
        async fn full(&self, p: Value) -> Value {
            post_now(&self.i.home, self.ctx(), self.msg(), p.clone(), None)
                .await
                .unwrap();
            let sent = self.history().await.pop().unwrap()["payload"].take();
            assert_eq!(cards::unsigned(sent.clone()), p);
            sent
        }
        fn verified(&self, p: &Value) -> u64 {
            use base64::Engine as _;
            use ed25519_dalek::Verifier as _;
            let b64 = base64::engine::general_purpose::STANDARD;
            let pk = b64.decode(&self.card.identity).unwrap().try_into().unwrap();
            let key = ed25519_dalek::VerifyingKey::from_bytes(&pk).unwrap();
            let n = p["sig"]["n"].as_u64().unwrap();
            let sig = b64
                .decode(p["sig"]["s"].as_str().unwrap())
                .unwrap()
                .try_into()
                .unwrap();
            let body = vilago_board::signed_message(&self.card.id, n, p).unwrap();
            key.verify(&body, &ed25519_dalek::Signature::from_bytes(&sig))
                .unwrap();
            n
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn off_unsupported_and_group_copies_send_only_full_views() {
        timeout(Duration::from_secs(45), async {
            let f = Copy::new("delta-switch").await;
            f.switch(false);
            f.full(facts(0)).await;
            for n in 1..=3 {
                let p = f.send(facts(n)).await;
                f.verified(&p);
                assert_eq!(cards::unsigned(p), facts(n));
            }
            assert!(f
                .history()
                .await
                .iter()
                .all(|u| u["payload"]["type"] != "factsDelta"));
            f.switch(true);
            f.record(|c| c.board_delta = false);
            let mut claim = facts(4);
            claim["board_delta"] = json!(true);
            assert_eq!(cards::unsigned(f.send(claim.clone()).await), claim);
            f.record(|c| {
                c.board_delta = true;
                c.conv = "group00000000001".into();
            });
            assert_eq!(cards::unsigned(f.send(facts(5)).await), facts(5));
            f.record(|c| {
                c.conv = f.card.conv.clone();
                c.seat = Some(false);
            });
            assert_eq!(cards::unsigned(f.send(facts(6)).await), facts(6));
            f.record(|c| c.seat = Some(true));
            assert_eq!(f.send(facts(7)).await["type"], "factsDelta");
            f.switch(false);
            assert_eq!(cards::unsigned(f.send(facts(8)).await), facts(8));
            f.i.stop_io().await;
        })
        .await
        .unwrap();
    }

    // Lose the last patch. With no later base to expose the gap, only
    // the revision on open distinguishes these two devices.
    #[tokio::test(flavor = "multi_thread")]
    async fn opening_behind_the_last_send_forces_one_full() {
        timeout(Duration::from_secs(45), async {
            let f = Copy::new("delta-last").await;
            let i = &f.i;
            let conv = vilago_core::ConvId(f.card.conv.clone());
            let mut view =
                cards::last_view(&i.home, (f.card.account, f.card.msg, "facts"), &f.card.id)
                    .unwrap()
                    .0;
            view["warn"] = json!("0");
            let old = f.verified(&f.full(view).await);
            let refresh = || crate::board::refresh_board(&i.home, &i.accounts, &i.st, &conv, &[]);
            refresh().await.unwrap();
            let history = f.history().await;
            let last = &history.last().unwrap()["payload"];
            assert_eq!(last["type"], "factsDelta");
            let current = f.verified(last);
            let open = |rev| json!({"payload":{"type":"opened","boardRev":rev,"configRev":0}});
            for (rev, extra) in [(current, 0), (old, 1)] {
                let batch =
                    json!([open(rev),{"payload":{"type":"opened","boardRev":0,"report":true}}]);
                let ask = vilago_board::opened_in(&batch.to_string()).unwrap();
                crate::board::answer_opened(
                    &i.home,
                    &i.accounts,
                    &i.st,
                    f.card.account,
                    &conv,
                    &ask,
                )
                .await
                .unwrap();
                assert_eq!(f.history().await.len(), history.len() + extra);
            }
            let repaired = f.history().await.pop().unwrap();
            assert_eq!(repaired["payload"]["type"], "facts");
            assert!(f.verified(&repaired["payload"]) > current);
            i.stop_io().await;
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn signed_chain_skips_other_streams_and_resets_after_31() {
        timeout(Duration::from_secs(60), async {
            let f = Copy::new("delta-chain").await;
            let mut base = f.verified(&f.full(facts(0)).await);
            let mut view = facts(0);
            let before = f.history().await.len();
            for n in 1..=33 {
                if n == 2 {
                    let cfg = json!({"kind":"agentconfig.facts","v":1,"jobs":[1]});
                    assert_eq!(cards::unsigned(f.send(cfg.clone()).await), cfg);
                    cards::forget_held(&f.i.home);
                }
                let p = f.send(facts(n)).await;
                let rev = f.verified(&p);
                assert!(rev > base);
                if n == 32 {
                    assert_eq!(p["type"], "facts");
                    view = cards::unsigned(p);
                } else {
                    assert_eq!(p["type"], "factsDelta");
                    assert_eq!(p["base"], base);
                    view = apply(view, &p);
                }
                assert_eq!(
                    serde_json::to_vec(&view).unwrap(),
                    serde_json::to_vec(&facts(n)).unwrap()
                );
                base = rev;
            }
            f.send(facts(33)).await;
            assert_eq!(f.history().await.len(), before + 34);
            let counts = snapshots(&f.i.home).counts.lock().unwrap()[&("facts", Cause::Refresh)];
            assert_eq!((counts.sent, counts.deltas, counts.skipped), (33, 32, 1));
            f.i.stop_io().await;
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cheap_full_repair_and_uncertain_receipts_restart_the_chain() {
        timeout(Duration::from_secs(45), async {
            let f = Copy::new("delta-base").await;
            f.full(facts(0)).await;
            assert_eq!(f.send(facts(1)).await["type"], "factsDelta");
            let small = json!({"type":"facts","v":vilago_board::ASSET_VERSION,"rows":[]});
            assert_eq!(cards::unsigned(f.send(small.clone()).await), small);
            let repair = f.full(facts(1)).await;
            assert_eq!(f.send(facts(2)).await["base"], repair["sig"]["n"]);
            std::fs::remove_file(f.path()).unwrap();
            assert_eq!(cards::unsigned(f.send(facts(3)).await), facts(3));
            let store = vilago_core::json::Store::<String>::new(f.path());
            for receipt in [
                json!({"n":1,"card":"other"}),
                json!({"card":f.card.id}),
                json!({"n":1,"card":f.card.id,"deltas":45}),
                json!({"n":0,"card":f.card.id}),
            ] {
                let mut bad = facts(3);
                bad["_sent"] = receipt;
                store.update(|s| *s = bad.to_string()).unwrap();
                let before = f.history().await.len();
                assert_eq!(cards::unsigned(f.send(facts(4)).await), facts(4));
                assert_eq!(f.history().await.len(), before + 1);
            }
            let last = f.history().await.pop().unwrap()["payload"]["sig"]["n"].clone();
            assert_eq!(f.send(facts(5)).await["base"], last);
            f.i.stop_io().await;
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn held_changes_diff_from_last_sent_and_keep_the_move() {
        timeout(Duration::from_secs(45), async {
            let f = Copy::new("delta-hold").await;
            *cards::snapshot_every(&f.i.home).lock().unwrap() = Some(Duration::from_secs(2));
            let start = f.full(facts(1)).await;
            let before = f.history().await.len();
            let mut waiting = facts(2);
            waiting["tags"] = json!([1]);
            post(
                &f.i.home,
                f.ctx(),
                f.msg(),
                waiting,
                Some(cards::Line {
                    info: "1",
                    href: "#row-t1",
                }),
            )
            .await
            .unwrap();
            f.send(facts(3)).await;
            let now = f.history().await;
            assert_eq!(now.len(), before + 1);
            let line = &now[before];
            assert_eq!(line["info"], "1");
            assert_eq!(line["href"], "#row-t1");
            assert_eq!(line["payload"]["type"], "move");
            let m = f.verified(&line["payload"]);
            tokio::time::sleep(Duration::from_secs(3)).await;
            let after = f.history().await;
            assert_eq!(after.len(), before + 2);
            let d = &after[before + 1]["payload"];
            assert_eq!(d["base"], start["sig"]["n"]);
            assert!(f.verified(d) > m);
            assert_eq!(apply(facts(1), d), facts(3));
            f.i.stop_io().await;
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn measure_signed_envelopes_and_recover_after_signing_failure() {
        timeout(Duration::from_secs(45), async {
            let f = Copy::new("delta-bytes").await;
            let mut a = facts(1);
            a["rows"] = Value::Array(
                (1..=86)
                    .map(|id| json!({"id":format!("t{id}"),"title":"0".repeat(1100)}))
                    .collect(),
            );
            let mut b = a.clone();
            for i in [0, 23, 85] {
                b["rows"][i]["updatedAt"] = json!(2);
            }
            b["tags"] = json!(["1".repeat(1300)]);
            f.full(a.clone()).await;
            let send = || {
                post(
                    &f.i.home,
                    f.ctx(),
                    f.msg(),
                    b.clone(),
                    Some(cards::Line {
                        info: "1",
                        href: "#row-t1",
                    }),
                )
            };
            send().await.unwrap();
            let delta = f.history().await.pop().unwrap();
            let p = &delta["payload"];
            f.verified(p);
            assert_eq!(p["type"], "factsDelta");
            assert_eq!(apply(a.clone(), p), b);
            assert_eq!(delta["info"], "1");
            assert_eq!(delta["href"], "#row-t1");
            let full = f.full(b.clone()).await;
            let bytes = |p: &Value| {
                serde_json::to_vec(&json!({"payload":p,"info":"1","href":"#row-t1"}))
                    .unwrap()
                    .len()
            };
            println!("rows=86 edits=3 full={} delta={}", bytes(&full), bytes(p));
            assert!(bytes(p) < bytes(&full));
            let totals = snapshots(&f.i.home).counts.lock().unwrap()[&("facts", Cause::Move)];
            assert_eq!(
                (totals.with_line, totals.deltas, totals.bytes),
                (1, 1, bytes(p) as u64)
            );

            let path = f.i.home.join("handoffs/identity");
            let saved = std::fs::read(&path).unwrap();
            std::fs::write(&path, b"0").unwrap();
            let unsigned = f.send(a.clone()).await;
            assert_eq!(unsigned, a);
            assert!(!f.path().exists());
            std::fs::write(&path, saved).unwrap();
            let retry = f.send(a.clone()).await;
            f.verified(&retry);
            assert_eq!(cards::unsigned(retry), a);
            f.i.stop_io().await;
        })
        .await
        .unwrap();
    }
}
