//! Compile the locked Cargo source, offline, with the image's C toolchain.
//! Generic C is sufficient for a few offline frames and needs no assembler.
use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/codec.c");
    let src = hwcodec_libvpx_src::source_dir();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("vpx");
    fs::create_dir_all(&out).unwrap();
    let mut configure = Command::new("sh");
    configure
        .current_dir(&out)
        .arg(src.join("configure"))
        .args([
            "--target=generic-gnu",
            "--enable-pic",
            "--disable-vp9",
            "--disable-multithread",
            "--disable-examples",
            "--disable-tools",
            "--disable-docs",
            "--disable-unit-tests",
            "--disable-webm-io",
            "--disable-libyuv",
        ]);
    let mut shim = cc::Build::new();
    if cfg!(feature = "decode-tests") {
        shim.define("DECODE_TESTS", None);
    } else {
        configure.arg("--disable-vp8-decoder");
    }
    let cold = !out.join("libvpx.a").exists();
    let start = std::time::Instant::now();
    assert!(configure.status().unwrap().success(), "configure libvpx");
    assert!(
        Command::new("make")
            .current_dir(&out)
            .args(["-j4", "libvpx.a"])
            .status()
            .unwrap()
            .success(),
        "build libvpx"
    );
    // Cargo replays warnings on cached builds. Write only for a fresh
    // archive, outside the image builder's persistent target mount.
    if cold {
        if let Some(path) = env::var_os("VILAGO_VPX_TIMING") {
            fs::write(
                path,
                format!("libvpx cold build: {} ms\n", start.elapsed().as_millis()),
            )
            .unwrap();
        }
    }
    shim.include(src).file("src/codec.c").compile("call_vp8");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=vpx");
}
