//! **What the harness's child processes share** (#1615, #1575 step 7.0):
//! the registry of every spawned CLI's process group, which Claude Code's,
//! Codex's and the other spawners' processes join, and the short random
//! names their paths take. Moved from `claude_code.rs` as they were;
//! `claude_code` re-exports them, so its callers are unchanged. In
//! `vilago-core` since #1633, so the integrations' mail holds its groups
//! here too; vilago re-exports it as `crate::children`. Still one `SPAWNED`.

/// **Every spawned CLI's process group, while its `Live` is alive** (#434).
///
/// The held-agents map is not this set: `ask` removes a `Live` from the map
/// for the length of a turn, so a turn in flight -- the process most worth
/// reaching on a stop -- is not in the map. A `Hold` on the `Live` itself is,
/// for as long as the `Live` exists, in the map or on a turn's stack. One
/// holder per group: each spawned CLI leads its own group (`process_group(0)`
/// in `command`), so the group id is the child pid and is unique.
pub static SPAWNED: crate::held::Held<i32> = crate::held::Held::new();

/// Eight hex characters, for a path that must be unique and short.
pub fn short_nonce() -> String {
    let mut b = [0u8; 4];
    getrandom(&mut b);
    crate::hex::encode(&b)
}

pub fn getrandom(buf: &mut [u8]) {
    use std::io::Read;
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(buf);
    }
}
