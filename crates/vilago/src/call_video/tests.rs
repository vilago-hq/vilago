use super::*;
use crate::badge::{Family, Pair, Pattern, Rgb};
use crate::state::instance_dir;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use vilago_core::test_support::scratch;

fn fixture(tag: &str) -> (std::path::PathBuf, InstanceKey, Spec) {
    let home = scratch(tag);
    let key = InstanceKey::new("a", "j1");
    fs::create_dir_all(instance_dir(&home, &key)).unwrap();
    let spec = Spec {
        pair: Pair {
            solid: Rgb(185, 67, 48),
            partner: Rgb(243, 171, 126),
        },
        pattern: Pattern {
            family: Family::Checker,
            count: 2,
        },
        effort: 2,
    };
    (home, key, spec)
}

fn until(what: &str, condition: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(12);
    while !condition() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub(super) fn drain(home: &Path) {
    until("worker", || !worker(home).queue.lock().unwrap().running);
}

fn count(home: &Path) -> usize {
    worker(home).frames.load(Ordering::SeqCst)
}

#[test]
fn only_a_complete_loop_for_this_agent_and_every_drawn_field_is_reusable() {
    let (home, key, spec) = fixture("glow-key");
    let bytes = make(worker(&home), &key, spec).unwrap();
    assert!(parse(&bytes, &key, spec, VERSION).is_some());
    assert!(parse(&bytes, &key, spec, "old").is_none());
    for other in [InstanceKey::new("a", "j2"), InstanceKey::new("b", "j1")] {
        assert!(parse(&bytes, &other, spec, VERSION).is_none());
    }
    let mut changes = [spec; 5];
    changes[0].pair.solid.0 += 1;
    changes[1].pair.partner.2 += 1;
    changes[2].pattern.family = Family::Dots;
    changes[3].pattern.count = 3;
    changes[4].effort += 1;
    for changed in changes {
        assert!(
            parse(&bytes, &key, changed, VERSION).is_none(),
            "{changed:?}"
        );
    }
    for n in [0, 31, 32, 35, bytes.len() / 2, bytes.len() - 1] {
        assert!(parse(&bytes[..n], &key, spec, VERSION).is_none());
    }
    let mut damaged = bytes.clone();
    let mid = damaged.len() / 2;
    damaged[mid] ^= 1;
    assert!(parse(&damaged, &key, spec, VERSION).is_none());
    damaged = bytes;
    damaged.push(0);
    assert!(parse(&damaged, &key, spec, VERSION).is_none());
}

#[test]
fn one_private_file_replaced_on_change_or_corruption_never_through_a_link() {
    let (home, key, spec) = fixture("glow-disk");
    let dir = instance_dir(&home, &key).join("call-video");
    let file = dir.join("pair.vp8");
    let warm = |s| {
        request(&home, &key, s);
        drain(&home);
        fs::read(&file).unwrap()
    };
    let first = warm(spec);
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(warm(spec), first);
    assert_eq!(count(&home), 30);
    let changed = Spec { effort: 4, ..spec };
    let next = warm(changed);
    assert!(parse(&next, &key, spec, VERSION).is_none());
    assert!(parse(&first, &key, spec, VERSION).is_some());
    assert!(parse(&next, &key, changed, VERSION).is_some());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    for bad in [vec![1; 64], vec![0; 256 * 1024 + 1]] {
        fs::write(&file, bad).unwrap();
        assert!(parse(&warm(changed), &key, changed, VERSION).is_some());
    }
    assert_eq!(count(&home), 120);
    let other = InstanceKey::new("b", "j1");
    fs::create_dir_all(instance_dir(&home, &other)).unwrap();
    symlink(&dir, instance_dir(&home, &other).join("call-video")).unwrap();
    let saved = fs::read(&file).unwrap();
    request(&home, &other, spec);
    drain(&home);
    assert_eq!(fs::read(&file).unwrap(), saved);
    fs::remove_dir_all(instance_dir(&home, &key)).unwrap();
    request(&home, &key, spec);
    drain(&home);
    assert!(!instance_dir(&home, &key).exists());
}

#[test]
fn no_encoding_until_the_last_call_ends_and_latest_icon_wins() {
    let (home, key, spec) = fixture("glow-pause");
    let a = pause(&home);
    let b = pause(&home);
    request(&home, &key, spec);
    until("paused worker", || {
        worker(&home).waiting.load(Ordering::SeqCst)
            || count(&home) > 0
            || !worker(&home).queue.lock().unwrap().running
    });
    assert!(worker(&home).waiting.load(Ordering::SeqCst));
    assert_eq!(count(&home), 0);
    let changed = Spec { effort: 5, ..spec };
    request(&home, &key, changed);
    request(&home, &key, changed);
    drop(a);
    assert_eq!(count(&home), 0);
    drop(b);
    drain(&home);
    let bytes = fs::read(instance_dir(&home, &key).join("call-video/pair.vp8")).unwrap();
    assert!(parse(&bytes, &key, changed, VERSION).is_some());
    assert_eq!(count(&home), 30);
}

// Read the decoded I420, independently of the renderer's conversion.
fn rgb(frame: &[u8], x: i32, y: i32) -> [i32; 3] {
    let x = (192 + x) as usize;
    let y = (192 + y) as usize;
    let l = 298 * (i32::from(frame[y * 384 + x]) - 16);
    let i = 384 * 384 + (y / 2) * 192 + x / 2;
    let u = i32::from(frame[i]) - 128;
    let v = i32::from(frame[i + 192 * 192]) - 128;
    [l + 409 * v, l - 100 * u - 208 * v, l + 516 * u].map(|n| (n + 128) >> 8)
}

fn radial(frame: &[u8], r: f64) -> f64 {
    (0..96)
        .map(|i| {
            let (s, c) = (std::f64::consts::TAU * f64::from(i) / 96.).sin_cos();
            let pos = |a: f64| (192. + r * a) as usize;
            f64::from(frame[pos(s) * 384 + pos(c)])
        })
        .sum::<f64>()
        / 96.
}

#[test]
fn decode_from_each_keyframe_and_check_badge_crop_ring_and_loop_seam() {
    let (home, key, spec) = fixture("glow-frames");
    let bytes = make(worker(&home), &key, spec).unwrap();
    let frames = parse(&bytes, &key, spec, VERSION).unwrap();
    assert_eq!(frames.len(), 30);
    let mut halo = Vec::new();
    let mut ring = Vec::new();
    let mut ring_width = None;
    for group in frames.chunks(10) {
        let mut decoder = vilago_vp8::Decoder::new().unwrap();
        for (i, packet) in group.iter().enumerate() {
            assert_eq!(packet[0] & 1 == 0, i == 0);
            assert_ne!(packet[0] & 16, 0);
            if i == 0 {
                assert_eq!(&packet[3..10], &[0x9d, 1, 0x2a, 128, 1, 128, 1]);
            }
            let frame = decoder.decode(packet).unwrap();
            ring.push(radial(&frame, 61.));
            for (x, y, Rgb(r, g, b)) in [
                (-20, -20, spec.pair.solid),
                (20, -20, spec.pair.partner),
                (43, -26, spec.pair.solid),
            ] {
                let actual = rgb(&frame, x, y);
                for (got, want) in actual.into_iter().zip([r, g, b]) {
                    assert!(
                        (got - i32::from(want)).abs() < 24,
                        "colour at {x},{y} was {actual:?}"
                    );
                }
            }
            assert!(radial(&frame, 61.) > 120.);
            let green = rgb(&frame, 60, 0);
            assert!(
                green[1] > green[0] + 65 && green[1] > green[2] + 35,
                "{green:?}"
            );
            let width = (56..73)
                .filter(|&r| radial(&frame, r as f64) > 120.)
                .count();
            assert!((3..=5).contains(&width), "ring width {width}");
            assert_eq!(width, *ring_width.get_or_insert(width));
            // Fill crop at 9:20 or 20:9 leaves 86 px either side.
            for (idx, &y) in frame[..384 * 384].iter().enumerate() {
                let edge = |n: usize| !(112..272).contains(&n);
                if edge(idx / 384) || edge(idx % 384) {
                    assert!(y.abs_diff(frame[0]) <= 5);
                }
            }
            halo.push(radial(&frame, 67.));
        }
    }
    // The decoded ring and its soft edge must both pulse over the full
    // three seconds. Allow small quantization errors near the extrema.
    for luma in [&ring, &halo] {
        eprintln!("pulse luma {luma:.1?}");
        let amplitude = luma[15] - luma[0];
        assert!(amplitude > 16., "no visible pulse");
        assert!((luma[29] - luma[0]).abs() < 4., "jump at the seam");
        for (tick, &y) in luma.iter().enumerate() {
            let phase = std::f64::consts::TAU * tick as f64 / 30.;
            let expected = luma[0] + amplitude * (1. - phase.cos()) / 2.;
            assert!(
                (y - expected).abs() < 5.,
                "frame {tick} luma {y}, expected {expected}"
            );
        }
        assert_ne!(luma[..15], luma[15..]);
    }
}

#[test]
fn the_ring_has_one_peak_and_no_still_frames() {
    let (_, _, spec) = fixture("pulse-cycle");
    let icon = render::Icon::new(spec);
    let ring: Vec<_> = (0..30).map(|i| radial(&icon.frame(i), 61.)).collect();
    assert!(ring[..=15].windows(2).all(|w| w[0] < w[1]));
    assert!(ring[15..].windows(2).all(|w| w[0] > w[1]));
    assert!(ring[29] > ring[0] && ring[29] - ring[0] <= 1.);
    assert_eq!(ring[1], ring[29]);
}

#[test]
fn a_cached_listen_speak_pair_is_replaced_only_when_idle() {
    let (home, key, spec) = fixture("pulse-upgrade");
    let dir = instance_dir(&home, &key).join("call-video");
    fs::create_dir_all(&dir).unwrap();
    let mut old = make(worker(&home), &key, spec).unwrap();
    let sum = digest(&old[32..], &key, spec, "vp8-384-10-v1");
    old[..32].copy_from_slice(&sum);
    fs::write(dir.join(FILE), &old).unwrap();
    let held = pause(&home);
    assert!(load(&home, &key, spec).is_none());
    assert_eq!(count(&home), 30);
    drop(held);
    drain(&home);
    assert_eq!(count(&home), 60);
    assert!(load(&home, &key, spec).is_some());
    assert_ne!(fs::read(dir.join(FILE)).unwrap(), old);
}

#[test]
fn every_pattern_fits_the_loop_budget() {
    let (home, key, spec) = fixture("glow-size");
    for pattern in crate::badge::space() {
        let spec = Spec { pattern, ..spec };
        let bytes = make(worker(&home), &key, spec).unwrap();
        assert!(bytes.len() <= 256 * 1024);
        let frames = parse(&bytes, &key, spec, VERSION).unwrap();
        let peak = frames.iter().step_by(10).map(|f| f.len()).max().unwrap();
        let rate = frames.iter().map(|f| f.len()).sum::<usize>() * 80 / frames.len();
        eprintln!("size {} {} {peak} {rate}", pattern.slot_name(), bytes.len());
    }
}

#[test]
fn an_incoming_call_interrupts_a_loop_between_frames() {
    let (home, key, spec) = fixture("glow-interrupt");
    let (tx, rx) = std::sync::mpsc::channel();
    let path = home.clone();
    *worker(&home).after_frame.lock().unwrap() = Some(Box::new(move || {
        tx.send(pause(&path)).unwrap();
    }));
    request(&home, &key, spec);
    let guard = rx.recv_timeout(Duration::from_secs(8)).unwrap();
    until("worker to pause mid-loop", || {
        worker(&home).waiting.load(Ordering::SeqCst) || count(&home) > 1
    });
    assert_eq!(count(&home), 1);
    assert!(!instance_dir(&home, &key)
        .join("call-video/pair.vp8")
        .exists());
    drop(guard);
    drain(&home);
    assert_eq!(count(&home), 30);
}

#[test]
fn a_call_pins_only_a_valid_loop_and_defers_repairs_until_idle() {
    let (home, key, spec) = fixture("glow-call");
    let path = instance_dir(&home, &key).join("call-video").join(FILE);
    let held = pause(&home);
    assert!(load(&home, &key, spec).is_none());
    assert_eq!(count(&home), 0);
    drop(held);
    drain(&home);
    let held = pause(&home);
    let pinned = load(&home, &key, spec).expect("idle repair of cold cache");
    assert_eq!(pinned.len(), 30);
    let mut corrupt = fs::read(&path).unwrap();
    corrupt[50] ^= 1;
    fs::write(&path, corrupt).unwrap();
    assert!(load(&home, &key, spec).is_none());
    assert_eq!(count(&home), 30);
    drop(held);
    drain(&home);
    assert_eq!(load(&home, &key, spec).unwrap(), pinned);
    let mut edited = spec;
    edited.effort += 1;
    let held = pause(&home);
    assert!(load(&home, &key, edited).is_none());
    assert_eq!(count(&home), 60);
    drop(held);
    drain(&home);
    assert_ne!(load(&home, &key, edited).unwrap(), pinned);
}
