//! ONE-OFF migration: the pre-ADR-0004 timeline format -> the current Event.
//!
//! The live install predates ADR 0004 ("what a message is"). Its entries carry
//! `at` as a float-seconds STRING, no `conv`, no `actor` and no `cause`, and
//! name four kinds directly. This build refuses the whole file -- correctly,
//! and that refusal is what stopped a deploy from overwriting 37 entries.
//!
//! Written in Rust rather than as a JSON script so the OUTPUT SHAPE is produced
//! by the real types: a hand-rolled writer would encode today's guess at the
//! serde tags, which is exactly the class of error being migrated away from.
//!
//! Driven by env vars so it is inert in the gate.
use serde_json::Value;
use std::path::{Path, PathBuf};
use vilago_core::{
    AccountId, Actor, ChatKey, ConvId, Event, EventKind, InstanceKey, MsgRef, Part, Rung, Timeline,
};

fn conv_for(stem: &str) -> ConvId {
    // The slug is lossy, so a ConvId is normally read back from the entries --
    // but these entries have no conv field at all. Both live conversations
    // invert exactly, and the assertion below is what proves it rather than
    // assuming it.
    if let Some(rest) = stem.strip_prefix("d_") {
        let parts: Vec<&str> = rest.split('_').collect();
        // <local>_<domain>_<tld>_<local>_<domain>_<tld>
        assert_eq!(parts.len(), 6, "unexpected direct slug: {stem}");
        let a = format!("{}@{}.{}", parts[0], parts[1], parts[2]);
        let b = format!("{}@{}.{}", parts[3], parts[4], parts[5]);
        let c = ConvId::direct(&a, &b);
        assert_eq!(c.slug(), stem, "the reconstruction must round-trip");
        c
    } else {
        let c = ConvId(stem.to_string());
        assert_eq!(c.slug(), stem, "grpid is not slug-stable: {stem}");
        c
    }
}

fn at_secs(v: &Value) -> u64 {
    let s = v.as_str().expect("at was a string in the old format");
    s.split('.').next().unwrap().parse().expect("unix seconds")
}

fn convert(o: &Value, conv: &ConvId) -> Event {
    let seq = o["seq"].as_u64().expect("seq");
    let at = at_secs(&o["at"]);
    let (actor, kind) = match o["kind"].as_str().expect("kind") {
        "utterance" => (
            Actor::Person {
                address: o["from"].as_str().unwrap().to_string(),
                key: None,
            },
            EventKind::Said {
                parts: vec![Part::text(o["text"].as_str().unwrap_or(""))],
                msg: Some(MsgRef {
                    // Never recorded then. dc-core's own doc says it may be
                    // empty; inventing one would be worse than admitting none.
                    rfc724: String::new(),
                    seen_at: ChatKey::new(
                        AccountId(o["chat"]["account"].as_u64().unwrap() as u32),
                        o["chat"]["chat"].as_u64().unwrap() as u32,
                    ),
                    local_id: o["msg"].as_u64().unwrap() as u32,
                }),
                via: None,
            },
        ),
        "turn_outcome" => {
            let inst = &o["instance"];
            (
                Actor::Agent {
                    instance: InstanceKey::new(
                        inst["human"].as_str().unwrap(),
                        inst["agent"].as_str().unwrap(),
                    ),
                },
                EventKind::TurnOutcome {
                    instance: InstanceKey::new(
                        inst["human"].as_str().unwrap(),
                        inst["agent"].as_str().unwrap(),
                    ),
                    reply: o["reply"].as_str().map(str::to_string),
                    ok: o["ok"].as_bool().unwrap_or(false),
                    note: o["note"].as_str().map(str::to_string),
                    usage: None, // not measured then
                },
            )
        }
        // The harness is what surfaced it and what decided; neither carried an
        // actor in the old format, so this is the honest attribution rather
        // than a reconstructed one.
        "delivery" => (
            Actor::Harness,
            EventKind::Delivery {
                to: o["to"].as_str().unwrap().to_string(),
                rung: match o["rung"].as_str().unwrap() {
                    "free" => Rung::Free,
                    "glance" => Rung::Glance,
                    "read" => Rung::Read,
                    "interrupt" => Rung::Interrupt,
                    other => panic!("unknown rung {other}"),
                },
                summary: o["summary"].as_str().unwrap_or("").to_string(),
            },
        ),
        "decision" => (
            Actor::Harness,
            EventKind::Decision {
                what: o["what"].as_str().unwrap().to_string(),
                reason: o["reason"].as_str().unwrap().to_string(),
            },
        ),
        other => panic!("unknown kind {other}"),
    };
    Event {
        seq,
        at,
        conv: conv.clone(),
        actor,
        cause: None, // never recorded
        kind,
    }
}

#[test]
fn migrate() {
    let (Ok(inp), Ok(outp)) = (
        std::env::var("VILAGO_MIGRATE_IN"),
        std::env::var("VILAGO_MIGRATE_OUT"),
    ) else {
        return;
    };
    let indir = PathBuf::from(&inp).join("conv");
    let outdir = PathBuf::from(&outp).join("conv");
    std::fs::create_dir_all(&outdir).unwrap();
    let mut total = 0;
    for e in std::fs::read_dir(&indir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().and_then(|x| x.to_str()) != Some("jsonl") {
            continue;
        }
        let stem = p.file_stem().unwrap().to_str().unwrap().to_string();
        let conv = conv_for(&stem);
        let mut out = String::new();
        let mut n = 0;
        let mut expect_seq = 0;
        for line in std::fs::read_to_string(&p).unwrap().lines() {
            if line.trim().is_empty() {
                continue;
            }
            let o: Value = serde_json::from_str(line).expect("old line parses");
            let ev = convert(&o, &conv);
            // Seq must stay strictly increasing, or the reader's own
            // invariant is broken by the migration itself.
            assert!(ev.seq > expect_seq, "seq went backwards in {stem}");
            expect_seq = ev.seq;
            out.push_str(&serde_json::to_string(&ev).unwrap());
            out.push('\n');
            n += 1;
        }
        std::fs::write(outdir.join(format!("{stem}.jsonl")), out).unwrap();
        println!("  {stem}: {n} entries -> {conv:?}");
        total += n;
    }
    println!("MIGRATED={total}");

    // Read it back through the REAL reader. The migration is only done if the
    // thing that refused the old file accepts the new one.
    let store = vilago_core::Store::open(&outp);
    let convs = store.conversations().expect("conversations");
    let mut back = 0;
    for c in &convs {
        let tl = Timeline::open(Path::new(&outp), c).unwrap();
        back += tl
            .read_all()
            .expect("the new reader must accept this")
            .len();
    }
    println!("READ-BACK={back} across {} conversations", convs.len());
    assert_eq!(back, total, "every migrated entry must read back");
}
