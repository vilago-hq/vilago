//! **`deploy/mxr-move.sh`, mail's move to the fixed mxr** (#2041): its
//! helper's own tests, on made-up stores, and that the script parses. That
//! the harness reads the hold and the record the helper writes is tested in
//! `toolupdate.rs` (`the_mail_moves_hold_and_record_read_as_the_harness_own`).
//! The move itself needs Docker, an install and a real mailbox, so it was
//! proved on a copy of build's mailbox (#2041), not here.
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR is crates/vilago.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/vilago has two ancestors")
        .to_path_buf()
}

/// Needs python3 3.11 or later, for `tomllib`.
#[test]
fn the_moves_helper_passes_its_own_tests() {
    let out = Command::new("python3")
        .args(["-I", "deploy/mxr_move_test.py"])
        .current_dir(repo_root())
        .output()
        .expect("python3 runs");
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn the_move_script_parses() {
    let out = Command::new("bash")
        .args(["-n", "deploy/mxr-move.sh"])
        .current_dir(repo_root())
        .output()
        .expect("bash runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
