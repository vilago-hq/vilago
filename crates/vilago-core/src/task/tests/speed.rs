use super::*;
use crate::ids::{ConvId, HumanId, InstanceKey};

#[test]
#[ignore]
fn speed_a_work_turns_reads() {
    const ROUNDS: u32 = 20;
    let t = Tasks::open(&crate::test_support::scratch("speed-reads")).unwrap();
    let yuki = HumanId("yuki".into());
    let room = ConvId("room".into());
    let j1 = Party::Agent {
        instance: InstanceKey::new("yuki", "j1"),
    };
    let mut written = 0usize;
    for size in [2_000usize, 10_000, 30_000] {
        while written < size {
            let made = t
                .create(NewRow {
                    conv: room.clone(),
                    by: Some(Party::Human {
                        human: yuki.clone(),
                    }),
                    verb: Verb::Do,
                    pointer: Pointer::new(format!("p{written}")).unwrap(),
                    to: j1.clone(),
                    ..Default::default()
                })
                .unwrap();
            written += 1;
            for k in 0..9 {
                t.append(
                    &made.id,
                    &room,
                    Some(j1.clone()),
                    TaskAct::Noted {
                        text: format!("line {k}, as long as a note runs"),
                    },
                )
                .unwrap();
                written += 1;
            }
        }
        let start = std::time::Instant::now();
        for _ in 0..ROUNDS {
            std::hint::black_box(t.sweep(Sweep::HandOut).unwrap());
        }
        let sweep = start.elapsed() / ROUNDS;
        let start = std::time::Instant::now();
        for _ in 0..ROUNDS {
            std::hint::black_box(
                t.view(&Viewer::Person { human: &yuki })
                    .unwrap()
                    .into_rows(),
            );
        }
        let view = start.elapsed() / ROUNDS;
        eprintln!("SPEED store reads: {written} transitions: a sweep {sweep:?}, a view {view:?}");
    }
}
