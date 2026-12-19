//! **The timeline benchmark** (spec §6): the database's first-start import,
//! and each window read from the file and from the database, at growing
//! sizes. PR 2 times each window both ways, and appends to the file alone and
//! to both. PR 3 times the readers it narrowed both ways: the digest across
//! every room, a catch-up's input, a call seed's best case (the 26 newest
//! conversation rows), a search that matches nothing (the worst case), and a
//! capture tick. Run it by hand, with nothing else heavy running, since it
//! times things:
//!
//! ```text
//! env VILAGO_BENCH_SCALES=1,10,100 \
//!   cargo test --release -p vilago-core --lib db::bench -- --ignored --nocapture
//! ```
//!
//! **Scale k** is 8·⌈√k⌉ rooms of 400·⌈√k⌉ entries each, plus one busy room
//! of 1,652·⌈√k⌉ entries, from home's largest room (MEASURED 2026-10-12).
//! Lines average about 1.5 KB, as home's do. k = 1 is about today's home; k =
//! 400 is about ten people for a year. **Synthetic data only**: install data
//! is never copied. It writes under the workspace's `target/bench-timelines`.

use super::{timelines, Db};
use crate::event::{Actor, EventKind};
use crate::ids::ConvId;
use crate::ids::InstanceKey;
use crate::test_support::{synthetic_timeline, write_timeline, Mix};
use crate::timeline::Timeline;
use crate::timeline::{Narrow, Store};
use std::time::{Duration, Instant};

/// The median of five runs.
fn time<R>(f: impl Fn() -> R) -> Duration {
    let mut runs: Vec<Duration> = (0..5)
        .map(|_| {
            let t = Instant::now();
            std::hint::black_box(f());
            t.elapsed()
        })
        .collect();
    runs.sort();
    runs[2]
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn mb(bytes: u64) -> f64 {
    bytes as f64 / 1e6
}

fn bytes_under(dir: &std::path::Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|es| {
            es.filter_map(|e| e.ok()?.metadata().ok())
                .map(|m| m.len())
                .sum()
        })
        .unwrap_or(0)
}

#[test]
#[ignore = "a benchmark, run by hand: see the module doc"]
fn timelines_at_growing_sizes() {
    let scales: Vec<u64> = std::env::var("VILAGO_BENCH_SCALES")
        .unwrap_or_else(|_| "1".into())
        .split(',')
        .map(|s| {
            s.trim()
                .parse()
                .expect("VILAGO_BENCH_SCALES is a list of numbers")
        })
        .collect();
    let base =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bench-timelines");
    println!(
        "| scale | rooms | entries | JSONL MB | DB MB | import s | busy room | tail(40) ms file / db \
         | conversation_tail(40) ms file / db | since(tip-50) ms file / db | append µs file / both \
         | synced append µs file / both |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|");
    let mut readers: Vec<String> = Vec::new();
    for k in scales {
        let root = base.join(format!("k{k}"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let r = (k as f64).sqrt().ceil() as usize;
        let (rooms, per, busy) = (8 * r, 400 * r, 1652 * r);
        for i in 0..rooms {
            let conv = format!("room-{i}");
            write_timeline(
                &root,
                &conv,
                &synthetic_timeline(&conv, per, i as u64 + 1, Mix::default()),
                false,
            );
        }
        write_timeline(
            &root,
            "busy",
            &synthetic_timeline("busy", busy, 999, Mix::default()),
            false,
        );
        let jsonl = bytes_under(&root.join("conv"));

        // The import first, as the harness's boot does. **Two knobs for its
        // investigation** (#1043 PR 3, Task 7): the write connection's page
        // cache, and the `rfc724` index left out.
        let db = Db::for_home(&root).unwrap();
        if let Ok(mib) = std::env::var("VILAGO_BENCH_CACHE_MIB") {
            let kib = mib
                .parse::<i64>()
                .expect("VILAGO_BENCH_CACHE_MIB is a number")
                * 1024;
            db.with_write(|tx| {
                tx.execute_batch(&format!("PRAGMA cache_size = -{kib};"))?;
                Ok(())
            })
            .unwrap();
        }
        if std::env::var("VILAGO_BENCH_NO_RFC724").is_ok() {
            db.with_write(|tx| {
                tx.execute_batch("DROP INDEX events_rfc724;")?;
                Ok(())
            })
            .unwrap();
        }
        // **On the disk first** (Task 7): a boot imports files written long
        // ago, and the import timed while the kernel still flushed the files
        // just generated, or the build before them, MEASURED 1.3 to 16.5 s
        // at scale 10 for the same work.
        std::process::Command::new("sync").status().unwrap();
        let t = Instant::now();
        timelines::catch_up_all(&db).unwrap();
        let import = t.elapsed();

        let both = Timeline::open(&root, &ConvId("busy".into())).unwrap();
        let file = Timeline::open(&root, &ConvId("busy".into()))
            .unwrap()
            .reading_the_file();
        let tip = file.tip().unwrap();
        let pair = |f: &dyn Fn(&Timeline)| (time(|| f(&file)), time(|| f(&both)));
        let tail = pair(&|t: &Timeline| {
            t.tail(40).unwrap();
        });
        let ctail = pair(&|t: &Timeline| {
            t.conversation_tail(40).unwrap();
        });
        let since = pair(&|t: &Timeline| {
            t.since(tip.saturating_sub(50)).unwrap();
        });

        // **The readers PR 3 narrowed, from the file and from the database**
        // (#1043 PR 3; spec §6). The file side is each reader as it was:
        // the whole timeline, then the rule.
        let tasks = crate::task::Tasks::open(&root).unwrap();
        let me = InstanceKey::new("yuki", "j1");
        let convs: Vec<crate::digest::Seen> = (0..rooms)
            .map(|i| format!("room-{i}"))
            .chain(["busy".to_owned()])
            .map(|c| crate::digest::Seen {
                conv: ConvId(c.clone()),
                name: c,
                direct: false,
                people: Vec::new(),
                cutoff: None,
                shown: Some(tip.saturating_sub(50)),
            })
            .collect();
        let digest = (
            time(|| {
                crate::digest::build_seen_since_whole(&root, &tasks, &me, &convs, None, None)
                    .unwrap()
            }),
            time(|| {
                crate::digest::Digest::build_seen_since(&root, &tasks, &me, &convs, None, None)
                    .unwrap()
            }),
        );
        let from = tip.saturating_sub(50);
        let catch_up = (
            time(|| crate::catchup::between(&file.read_all().unwrap(), from, tip, Some(&me))),
            time(|| {
                crate::catchup::between(
                    &both.for_catch_up(from, tip).unwrap(),
                    from,
                    tip,
                    Some(&me),
                )
            }),
        );
        let conversation = Narrow {
            conversation: true,
            ..Narrow::default()
        };
        // **A call seed's best case, not `call_tail`** (#1043 PR 3's review,
        // I-1): `call_tail` stops only once both its budgets are full, 40
        // spoken and 40 typed. In a room with fewer than 40 lines ever spoken
        // on a call, which is most rooms, it reads every conversation row, as
        // a search that matches nothing does.
        let seed = (
            time(|| {
                file.read_all()
                    .unwrap()
                    .iter()
                    .rev()
                    .filter(|e| e.kind.is_conversation())
                    .take(26)
                    .count()
            }),
            time(|| {
                let mut n = 0;
                both.newest(&conversation, |_| {
                    n += 1;
                    n == 26
                })
                .unwrap()
                .len()
            }),
        );
        let found = Narrow {
            kinds: &["work_outcome"],
            conversation: true,
            ..Narrow::default()
        };
        let search = (
            time(|| file.read_all().unwrap().len()),
            time(|| {
                (
                    both.corrections().unwrap().len(),
                    both.newest(&found, |_| false).unwrap().len(),
                )
            }),
        );
        let capture = time(|| {
            for c in Store::open(&root).conversations().unwrap() {
                Timeline::open(&root, &c).unwrap().tail(1).unwrap();
            }
        });
        readers.push(format!(
            "| {k} | {:.1} / {:.1} | {:.2} / {:.2} | {:.2} / {:.2} | {:.1} / {:.1} | {:.1} |",
            ms(digest.0),
            ms(digest.1),
            ms(catch_up.0),
            ms(catch_up.1),
            ms(seed.0),
            ms(seed.1),
            ms(search.0),
            ms(search.1),
            ms(capture),
        ));

        let only =
            crate::jsonl::Appender::<crate::event::Event>::new(root.join("conv/only-file.jsonl"));
        let decision = || EventKind::Decision {
            what: "bench".into(),
            reason: "an ordinary append".into(),
        };
        let ev = |seq, kind| crate::event::Event {
            seq,
            at: crate::now(),
            conv: ConvId("only-file".into()),
            actor: Actor::Harness,
            cause: None,
            kind,
        };
        let said = || EventKind::Said {
            parts: vec![],
            msg: None,
            via: None,
        };
        let t = Instant::now();
        for _ in 0..200 {
            only.append(|s| ev(s, decision())).unwrap();
        }
        let append_file = t.elapsed() / 200;
        let w = Timeline::open(&root, &ConvId("writes".into())).unwrap();
        let t = Instant::now();
        for _ in 0..200 {
            w.append(Actor::Harness, None, decision()).unwrap();
        }
        let append_both = t.elapsed() / 200;
        let t = Instant::now();
        for _ in 0..50 {
            only.append_durable(|s| ev(s, said())).unwrap();
        }
        let synced_file = t.elapsed() / 50;
        let t = Instant::now();
        for _ in 0..50 {
            w.append(Actor::Harness, None, said()).unwrap();
        }
        let synced_both = t.elapsed() / 50;
        drop((both, w, db));
        rusqlite::Connection::open(root.join(super::file_name()))
            .unwrap()
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
        let db_bytes = std::fs::metadata(root.join(super::file_name()))
            .unwrap()
            .len();
        let us = |d: Duration| d.as_secs_f64() * 1e6;

        println!(
            "| {k} | {rooms} | {} | {:.1} | {:.1} | {:.2} | {busy} | {:.2} / {:.2} | {:.2} / {:.2} | {:.2} / {:.2} | {:.0} / {:.0} | {:.0} / {:.0} |",
            rooms * per + busy,
            mb(jsonl),
            mb(db_bytes),
            import.as_secs_f64(),
            ms(tail.0),
            ms(tail.1),
            ms(ctail.0),
            ms(ctail.1),
            ms(since.0),
            ms(since.1),
            us(append_file),
            us(append_both),
            us(synced_file),
            us(synced_both),
        );
    }
    println!(
        "\n| scale | digest, every room ms file / db | catch-up ms file / db | 26 newest conversation \
         rows (a call seed's best case) ms file / db | search, no match ms file / db | capture tick ms |"
    );
    println!("|---|---|---|---|---|---|");
    for r in readers {
        println!("{r}");
    }
}
