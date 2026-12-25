fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The microphone library names two CoreAudio functions that came with macOS 14.2.
    // Weakly linked, the helper still starts on an older one.
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos") {
        println!("cargo:rustc-link-arg-bins=-Wl,-weak_framework,CoreAudio");
    }
}
