//! Links the Moonshine Voice static library when the `moonshine` feature is on.
//! With default features this script does nothing.

fn main() {
    println!("cargo:rerun-if-env-changed=MOONSHINE_DIR");
    if std::env::var_os("CARGO_FEATURE_MOONSHINE").is_none() {
        return;
    }
    let dir = std::env::var("MOONSHINE_DIR").unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap_or_default();
        format!("{home}/Library/Caches/Reflex/src/moonshine-voice/moonshine-voice-macos-arm64")
    });
    let lib = std::path::Path::new(&dir).join("lib");
    if !lib.join("libmoonshine.a").exists() {
        panic!(
            "feature `moonshine` needs libmoonshine.a in {}/lib. Set MOONSHINE_DIR to the \
             extracted moonshine-voice-macos-arm64 release (see crates/reflex-voice/README.md).",
            dir
        );
    }
    println!(
        "cargo:rerun-if-changed={}",
        lib.join("libmoonshine.a").display()
    );
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=static=moonshine");
    println!("cargo:rustc-link-lib=c++");
    println!("cargo:rustc-link-lib=objc");
    for fw in ["Foundation", "CoreML", "Accelerate"] {
        println!("cargo:rustc-link-lib=framework={fw}");
    }
}
