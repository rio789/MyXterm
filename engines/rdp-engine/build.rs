//! Link FreeRDP only into the optional macOS compatibility helper.
use std::path::PathBuf;
use std::process::Command;

fn flags(option: &str) -> Vec<String> {
    let output = Command::new("pkg-config")
        .args([option, "freerdp3", "winpr3"])
        .output()
        .expect("pkg-config is required for the FreeRDP compatibility helper");
    assert!(
        output.status.success(),
        "FreeRDP SDK: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("UTF-8 pkg-config output")
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

fn main() {
    if std::env::var_os("CARGO_FEATURE_FREERDP_LEGACY").is_none() {
        return;
    }
    assert_eq!(std::env::var("CARGO_CFG_TARGET_OS").as_deref(), Ok("macos"));
    println!("cargo:rerun-if-changed=freerdp/legacy.c");
    println!("cargo:rerun-if-changed=freerdp/legacy.h");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    let target = std::env::var("TARGET").expect("Cargo target");
    let object = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output")).join("legacy.o");
    let status = Command::new("clang")
        .args([
            "-target",
            &target,
            "-O2",
            "-std=c11",
            "-c",
            "freerdp/legacy.c",
            "-o",
        ])
        .arg(&object)
        .args(flags("--cflags"))
        .status()
        .expect("run clang for FreeRDP compatibility helper");
    assert!(status.success(), "unable to compile FreeRDP bridge");
    println!(
        "cargo:rustc-link-arg-bin=jettyterm-rdp-legacy-engine={}",
        object.display()
    );
    for flag in flags("--libs") {
        println!("cargo:rustc-link-arg-bin=jettyterm-rdp-legacy-engine={flag}");
    }
}
