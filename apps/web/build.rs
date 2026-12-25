//! For any target but the browser the library is empty (`inbox_web_host` turns lib.rs off).

#[path = "../../scripts/build-stamp.rs"]
mod build_stamp;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("wasm32") {
        println!("cargo:rustc-cfg=inbox_web_host");
    } else {
        // The desktop app's code reads the stamp here too. The empty library doesn't, so a commit leaves it alone.
        build_stamp::emit();
    }
}
