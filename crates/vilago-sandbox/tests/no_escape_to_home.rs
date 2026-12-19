//! The confined agent must not be able to touch the operator's own dotfiles.
//! Written after a spawned mise shim ran inside a turn and the real
//! ~/.config/mise/config.toml turned out to have a same-session mtime, which
//! had to be either a sandbox hole or a coincidence. It was a coincidence —
//! this test is what settles it, and keeps settling it.

#[test]
fn a_confined_child_cannot_write_into_the_operators_home() {
    if !vilago_sandbox::landlock_for_tests() {
        return;
    }
    let home = std::env::var("HOME").expect("HOME");
    let target = format!("{home}/.config/mise/config.toml");
    if !std::path::Path::new(&target).exists() {
        eprintln!("skipping: no {target} on this box");
        return;
    }
    let before = std::fs::read(&target).expect("read target");

    // Positive control: unconfined, this path IS writable by us.
    assert!(
        std::fs::OpenOptions::new()
            .append(true)
            .open(&target)
            .is_ok(),
        "control failed: the target must be writable when unconfined, or the test proves nothing"
    );

    let ws = vilago_core::test_support::scratch_root()
        .join(format!("vilago-noescape-{}", std::process::id()));
    std::fs::create_dir_all(&ws).unwrap();
    let sb = vilago_sandbox::Sandbox::new()
        .rw(&ws)
        .ro("/usr")
        .ro("/etc")
        .ro("/lib64")
        .build()
        .expect("build sandbox");

    let mut c = std::process::Command::new("/usr/bin/bash");
    c.arg("-c").arg(format!("echo '# PWNED' >> {target}"));
    sb.confine(&mut c);
    let out = c.output().expect("spawn");
    let err = String::from_utf8_lossy(&out.stderr).to_string();

    assert_eq!(
        std::fs::read(&target).unwrap(),
        before,
        "a confined child MODIFIED the operator's config"
    );
    assert!(
        err.contains("Permission denied"),
        "expected a refusal, got: {err:?}"
    );
    let _ = std::fs::remove_dir_all(&ws);
}
