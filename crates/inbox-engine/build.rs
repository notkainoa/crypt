#![allow(clippy::unwrap_used, clippy::expect_used, reason = "a build script stops the build with its message")]
use std::{env, path::PathBuf, process::Command};
fn main() {
    println!("cargo:rerun-if-changed=platform/network-path.c");
    println!("cargo:rerun-if-changed=platform/apple-ai.swift");
    // The helper ships inside the app: it must run on the app's oldest macOS, whatever this
    // Mac is (clang would otherwise target the running system), and be rebuilt when that
    // changes, since every build of the profile shares its copy in target/<profile>.
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    let minimum = env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "13.0".to_owned());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("inbox-network-path");
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        _ => return,
    };
    let status = Command::new("xcrun")
        .args([
            "--sdk",
            "macosx",
            "clang",
            "-Os",
            "-fblocks",
            "-arch",
            arch,
            &format!("-mmacosx-version-min={minimum}"),
            "platform/network-path.c",
            "-framework",
            "Network",
            "-framework",
            "IOKit",
            "-o",
        ])
        .arg(&out)
        .status()
        .expect("macOS SDK for path monitor");
    assert!(status.success());
    let profile = out
        .parent()
        .and_then(|p| p.ancestors().nth(3))
        .expect("Cargo profile directory");
    std::fs::copy(&out, profile.join("inbox-network-path")).expect("install Cargo network helper");
    println!("cargo:rustc-env=INBOX_DEV_PATH_MONITOR={}", out.display());
    apple_ai(&profile.join("inbox-apple-ai"), arch, &minimum);
}
/// The helper that asks Apple Intelligence. A Mac without the Swift tools still builds the app:
/// Settings then says this build doesn't have it.
fn apple_ai(installed: &std::path::Path, arch: &str, minimum: &str) {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("inbox-apple-ai");
    // Built again with another Xcode: a newer one may have what this one lacks.
    let sdk = sdk();
    if let Some(sdk) = &sdk {
        println!("cargo:rerun-if-changed={}", sdk.join("SDKSettings.json").display());
    }
    let built = Command::new("xcrun")
        .args(["--sdk", "macosx", "swiftc", "-O", "-swift-version", "5", "-target", &format!("{arch}-apple-macos{minimum}")])
        // Weakly: it has to start on a macOS that doesn't have the framework, and say so. An SDK
        // without it builds the helper that only says so.
        .args(if sdk.is_some_and(|sdk| sdk.join("System/Library/Frameworks/FoundationModels.framework").exists()) { &["-Xlinker", "-weak_framework", "-Xlinker", "FoundationModels"][..] } else { &[] })
        .args(["platform/apple-ai.swift", "-o"])
        .arg(&out)
        .status();
    if built.is_ok_and(|s| s.success()) {
        std::fs::copy(&out, installed).expect("install the Apple Intelligence helper");
        println!("cargo:rustc-env=INBOX_DEV_APPLE_AI={}", out.display());
    } else {
        // Not the one an earlier build left there.
        let _none = std::fs::remove_file(installed);
        println!("cargo:warning=built without Apple Intelligence: swiftc could not build platform/apple-ai.swift");
    }
}
fn sdk() -> Option<PathBuf> {
    Command::new("xcrun")
        .args(["--sdk", "macosx", "--show-sdk-path"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|sdk| PathBuf::from(sdk.trim()))
}
