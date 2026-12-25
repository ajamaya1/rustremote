//! Gives the Windows programs their icon and version details.

include!("src/name.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/name.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("assets/icon.ico").set("ProductName", NAME).set("FileDescription", NAME);
        r.compile().expect("adding the icon (needs the Windows SDK)");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        enclave();
    }
}

/// Compiles the small Swift file that talks to the Secure Enclave. (Xcode does
/// that for the iPad app, which it is part of.)
fn enclave() {
    let src = "src/enclave.swift";
    println!("cargo:rerun-if-changed={src}");
    let out = std::env::var("OUT_DIR").unwrap();
    let arch = if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64") { "x86_64" } else { "arm64" };
    let ok = std::process::Command::new("xcrun")
        .args(["swiftc", "-O", "-parse-as-library", "-emit-library", "-static", "-module-name", "enclave", "-target"])
        .args([&format!("{arch}-apple-macos12.0"), src, "-o", &format!("{out}/librrenclave.a")])
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "swiftc could not compile {src} (is Xcode installed?)");
    let ask = |args: &[&str]| {
        let o = std::process::Command::new("xcrun").args(args).output().expect("xcrun");
        std::path::PathBuf::from(String::from_utf8_lossy(&o.stdout).trim())
    };
    let sdk = ask(&["--show-sdk-path"]).join("usr/lib/swift");
    let toolchain = ask(&["--find", "swiftc"]).join("../../lib/swift/macosx");
    println!("cargo:rustc-link-search=native={out}");
    println!("cargo:rustc-link-lib=static=rrenclave");
    // Swift's own libraries, which that one asks for.
    println!("cargo:rustc-link-search=native={}", sdk.display());
    println!("cargo:rustc-link-search=native={}", toolchain.display());
}
