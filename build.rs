use std::path::PathBuf;
use std::process::Command;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => panic!("unsupported macOS target architecture: {other:?}"),
    };
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let source = "src/platform/tray_macos.m";
    let object = out.join("tray_macos.o");
    let archive = out.join("libseparately_tray.a");

    let status = Command::new("cc")
        .args([
            "-fobjc-arc",
            "-arch",
            arch,
            "-mmacosx-version-min=11.0",
            "-c",
            source,
            "-o",
        ])
        .arg(&object)
        .status()
        .expect("run cc for the macOS tray helper");
    assert!(status.success(), "cc failed to compile {source}");
    let status = Command::new("ar")
        .arg("rcs")
        .arg(&archive)
        .arg(&object)
        .status()
        .expect("run ar for the macOS tray helper");
    assert!(
        status.success(),
        "ar failed to archive the macOS tray helper"
    );

    println!("cargo:rerun-if-changed={source}");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_ARCH");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=separately_tray");
    println!("cargo:rustc-link-lib=objc");
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rustc-link-lib=framework=Foundation");
}
