//! Precompute one three-second VP8 loop per agent (#2266). The icon's
//! green ring pulses steadily for the duration of the video call.
//! One idle thread per install, with one pending spec per agent. No call
//! owns an encoder. Its pause covers negotiation through teardown.
use crate::badge::Spec;
use anyhow::{ensure, Result};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Condvar, Mutex, MutexGuard};
use vilago_core::{atomic, install::Install, InstanceKey};

mod render;
#[cfg(test)]
mod tests;

// Keep the v1 path so a single rename retires the old listen/speak pair.
const FILE: &str = "pair.vp8";
const LIMIT: usize = 256 * 1024;
// Bump for any drawing, encoding or layout change.
const VERSION: &str = "vp8-384-10-v2";

#[derive(Default)]
struct Worker {
    queue: Mutex<Queue>,
    calls: Mutex<usize>,
    quiet: Condvar,
    #[cfg(test)]
    frames: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    waiting: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    after_frame: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

fn worker(home: &Path) -> &'static Worker {
    Install::of(home).get()
}

pub(crate) struct Pause(&'static Worker);

pub(crate) fn pause(home: &Path) -> Pause {
    let w = worker(home);
    *w.calls.lock().unwrap_or_else(|e| e.into_inner()) += 1;
    Pause(w)
}

impl Drop for Pause {
    fn drop(&mut self) {
        let mut n = self.0.calls.lock().unwrap_or_else(|e| e.into_inner());
        *n -= 1;
        if *n == 0 {
            self.0.quiet.notify_one();
        }
    }
}

impl Worker {
    // The same lock admits a call and guards each native operation. A
    // call can wait for one frame in flight, never the rest of the loop.
    // No file access, drawing or await under this lock.
    fn idle(&self) -> MutexGuard<'_, usize> {
        let n = self.calls.lock().unwrap_or_else(|e| e.into_inner());
        self.quiet
            .wait_while(n, |n| {
                #[cfg(test)]
                self.waiting
                    .store(*n != 0, std::sync::atomic::Ordering::SeqCst);
                *n != 0
            })
            .unwrap_or_else(|e| e.into_inner())
    }
}

// A cheap hint for the badge tick only. The actual reader always verifies
// the loop, including on the first reconciliation after a restart.
type Stamp = (u64, i64, i64);
fn stamp(file: &std::fs::File) -> Option<Stamp> {
    let m = file.metadata().ok()?;
    Some((m.ino(), m.ctime(), m.ctime_nsec()))
}

#[derive(Default)]
struct Queue {
    running: bool,
    pending: BTreeMap<InstanceKey, Spec>,
    checked: BTreeMap<InstanceKey, (Spec, Stamp)>,
}

pub(crate) fn reconcile(home: &Path, key: &InstanceKey, spec: Spec) {
    // A new agent without a definition may have no directory yet. Make
    // it on the owner's reconciliation lane, never from the idle queue.
    if crate::paused::is_being_removed(home, key) {
        return;
    }
    let path = key.path();
    if let Err(e) = atomic::make_dirs_beneath(home, Path::new(&path)) {
        crate::once::say_once(
            home,
            format!("vilago: cannot prepare {key}'s call icon directory: {e}"),
        );
        return;
    }
    request(home, key, spec);
}

fn request(home: &Path, key: &InstanceKey, spec: Spec) {
    let path = Path::new(&key.path()).join("call-video").join(FILE);
    let current = atomic::open_regular_beneath(home, &path)
        .ok()
        .and_then(|f| stamp(&f));
    let w = worker(home);
    let mut q = w.queue.lock().unwrap_or_else(|e| e.into_inner());
    if current.is_some_and(|s| q.checked.get(key) == Some(&(spec, s))) {
        return;
    }
    q.checked.remove(key);
    q.pending.insert(key.clone(), spec);
    if q.running {
        return;
    }
    let home = Install::of(home).home();
    match std::thread::Builder::new()
        .name("call-video".into())
        .spawn(move || run(home, w))
    {
        Ok(_) => q.running = true,
        Err(e) => crate::once::say_once(
            home,
            format!("vilago: cannot start the call icon worker: {e}"),
        ),
    }
}

fn run(home: &Path, w: &Worker) {
    // SAFETY: Linux priority of this thread only, no pointers.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
    loop {
        // Pick the newest request after a pause, including edits made while
        // a call was in progress.
        drop(w.idle());
        let job = {
            let mut q = w.queue.lock().unwrap_or_else(|e| e.into_inner());
            let Some(job) = q.pending.pop_first() else {
                q.running = false;
                return;
            };
            job
        };
        let (key, spec) = job;
        match prepare(home, w, &key, spec) {
            Ok(Some(s)) => {
                let mut q = w.queue.lock().unwrap_or_else(|e| e.into_inner());
                if !q.pending.contains_key(&key) {
                    q.checked.insert(key, (spec, s));
                }
            }
            Ok(None) => {}
            Err(e) => crate::once::say_once(
                home,
                format!("vilago: {key}'s call icon was not cached: {e:#}"),
            ),
        }
    }
}

fn prepare(home: &Path, w: &Worker, key: &InstanceKey, spec: Spec) -> Result<Option<Stamp>> {
    // Only the foreground reconciliation creates an instance directory.
    // Never resurrect an agent removed while the job waited.
    let agent = atomic::open_dir_beneath(home, Path::new(&key.path()))?;
    let dir = agent.open_dir("call-video")?;
    if let Ok(f) = dir.open_read(FILE) {
        let mut bytes = Vec::new();
        let before = stamp(&f);
        if (&f).take(LIMIT as u64 + 1).read_to_end(&mut bytes).is_ok()
            && parse(&bytes, key, spec, VERSION).is_some()
        {
            return Ok(before);
        }
    }
    let bytes = make(w, key, spec)?;
    // Publish a complete loop atomically. A call can keep its own copy.
    dir.replace(FILE, &bytes, 0o600)?;
    Ok(stamp(&dir.open_read(FILE)?))
}

// The first 32 bytes bind the version, owner, full drawn spec and payload.
// Next are 30 length-prefixed VP8 frames (little-endian u32 then data).
// Each tick is 100 ms, with keyframes at 0, 10 and 20.
fn digest(body: &[u8], key: &InstanceKey, spec: Spec, version: &str) -> [u8; 32] {
    let header = serde_json::to_vec(&(
        version,
        key,
        spec.pair.solid.hex(),
        spec.pair.partner.hex(),
        spec.pattern,
        spec.effort,
    ))
    .expect("serializable badge fields");
    Sha256::new()
        .chain_update(header)
        .chain_update(body)
        .finalize()
        .into()
}

fn parse<'a>(
    bytes: &'a [u8],
    key: &InstanceKey,
    spec: Spec,
    version: &str,
) -> Option<Vec<&'a [u8]>> {
    if bytes.len() > LIMIT {
        return None;
    }
    let (sum, mut rest) = bytes.split_at_checked(32)?;
    if sum != digest(rest, key, spec, version) {
        return None;
    }
    let mut frames = Vec::with_capacity(30);
    for i in 0..30 {
        let (size, data) = rest.split_at_checked(4)?;
        let len = u32::from_le_bytes(size.try_into().ok()?) as usize;
        let (frame, tail) = data.split_at_checked(len)?;
        // VP8 frame tag: visible, first partition fits, keyframe exactly
        // every second. Reject scaled or differently sized keyframes.
        let tag = u32::from_le_bytes([*frame.first()?, *frame.get(1)?, *frame.get(2)?, 0]);
        let keyframe = tag & 1 == 0;
        let header = if keyframe { 10 } else { 3 };
        if tag & 16 == 0
            || keyframe != (i % 10 == 0)
            || tag >> 5 == 0
            || header + (tag >> 5) as usize > len
            || (keyframe && frame.get(3..10)? != [0x9d, 1, 0x2a, 128, 1, 128, 1])
        {
            return None;
        }
        frames.push(frame);
        rest = tail;
    }
    rest.is_empty().then_some(frames)
}

fn make(w: &Worker, key: &InstanceKey, spec: Spec) -> Result<Vec<u8>> {
    drop(w.idle());
    let icon = render::Icon::new(spec);
    let mut bytes = vec![0; 32];
    let mut encoder = {
        let _idle = w.idle();
        vilago_vp8::Encoder::new()?
    };
    let result = (|| -> Result<()> {
        for tick in 0..30 {
            drop(w.idle());
            let mut pixels = icon.frame(tick);
            let frame = {
                let _idle = w.idle();
                #[cfg(test)]
                w.frames.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                encoder.encode(&mut pixels)?
            };
            #[cfg(test)]
            if let Some(action) = w.after_frame.lock().unwrap().take() {
                action();
            }
            ensure!(
                bytes.len() + 4 + frame.len() <= LIMIT,
                "VP8 loop over budget"
            );
            bytes.extend_from_slice(&(frame.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&frame);
        }
        Ok(())
    })();
    {
        let _idle = w.idle();
        drop(encoder);
    }
    result?;
    let sum = digest(&bytes[32..], key, spec, VERSION);
    bytes[..32].copy_from_slice(&sum);
    ensure!(
        parse(&bytes, key, spec, VERSION).is_some(),
        "invalid VP8 loop"
    );
    Ok(bytes)
}

#[cfg(test)]
pub(crate) fn paused(home: &Path) -> bool {
    *worker(home).calls.lock().unwrap() != 0
}
#[cfg(test)]
pub(crate) fn wait_for_test(home: &Path) {
    tests::drain(home)
}

/// Take one bounded snapshot under the call pause. On a miss, leave the
/// repair to the idle worker. Never wait for an icon to answer the phone.
fn load(home: &Path, key: &InstanceKey, spec: Spec) -> Option<[Vec<u8>; 30]> {
    let path = Path::new(&key.path()).join("call-video").join(FILE);
    let read = || {
        let file = atomic::open_regular_beneath(home, &path).ok()?;
        let mut bytes = Vec::new();
        file.take(LIMIT as u64 + 1).read_to_end(&mut bytes).ok()?;
        let frames = parse(&bytes, key, spec, VERSION)?;
        Some(std::array::from_fn(|i| frames[i].to_vec()))
    };
    let frames = read();
    if frames.is_none() && !crate::paused::is_being_removed(home, key) {
        request(home, key, spec);
    }
    frames
}

pub(crate) fn for_call(
    home: &Path,
    cfg: &crate::config::Config,
    st: &crate::state::State,
    key: &InstanceKey,
    vendor: vilago_calls::Realtime,
    initial_video: bool,
) -> vilago_calls::Realtime {
    if !vendor.supports_video() {
        return vendor;
    }
    let spec = crate::badge::call_spec(home, cfg, st, key);
    match load(home, key, spec) {
        Some(frames) => vendor.with_glow(std::sync::Arc::new(vilago_calls::Glow::new(
            frames,
            initial_video,
        ))),
        None => vendor,
    }
}
