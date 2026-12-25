#[path = "../../scripts/build-stamp.rs"]
mod build_stamp;
#[path = "../../scripts/windows-resource.rs"]
mod windows_resource;

// Only the release workflow stamps a channel. Local, lab and debug binaries never start a checker.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    build_stamp::emit();
    windows_resource::embed("inbox", "Aplos Mail")?;
    for var in ["CRYPT_RELEASE_CHANNEL", "CRYPT_RELEASE_VERSION", "CRYPT_BUILD_NUMBER", "CRYPT_UPDATE_PUBLIC_KEY"] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    if std::env::var_os("CARGO_FEATURE_LAB").is_some() || std::env::var("PROFILE").as_deref() != Ok("release") {
        return Ok(());
    }
    let Ok(channel) = std::env::var("CRYPT_RELEASE_CHANNEL") else {
        return Ok(());
    };
    assert!(matches!(channel.as_str(), "stable" | "dev"), "unknown release channel");
    assert!(
        std::env::var("CRYPT_RELEASE_VERSION").is_ok_and(|v| !v.is_empty()),
        "missing release version"
    );
    assert!(
        std::env::var("CRYPT_UPDATE_PUBLIC_KEY").is_ok_and(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())),
        "missing Ed25519 public key"
    );
    println!("cargo:rustc-cfg=crypt_release");
    Ok(())
}
