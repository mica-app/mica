//! Generates `tokens.rs` from `design/tokens.json` and fails the build when a token
//! breaks a rule (contrast below 4.5:1, a banned colour, a missing value).

#[path = "build/tokens.rs"]
mod tokens;

use std::path::{Path, PathBuf};
use std::process::Command;

/// Builds `swift/<file>.swift` into a static library with a C interface and links it, with
/// `framework` linked weakly (macOS 14 can still start the app; the Rust side asks the
/// library whether the system has the API). Without swiftc, or when the SDK lacks the
/// framework, the feature is simply absent (`cfg(<cfg>)` is not set).
fn swift_lib(out: &Path, file: &str, framework: &str, cfg: &str, what: &str) -> bool {
    println!("cargo::rustc-check-cfg=cfg({cfg})");
    println!("cargo::rerun-if-changed=swift/{file}.swift");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return false;
    }
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        _ => return false,
    };
    let name = format!("mica{file}");
    let lib = out.join(format!("lib{name}.a"));
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("swift/{file}.swift"));
    let built = Command::new("swiftc")
        .args([
            "-swift-version",
            "5",
            "-O",
            "-parse-as-library",
            "-emit-library",
            "-static",
        ])
        .args(["-target", &format!("{arch}-apple-macos14.0")])
        .args(["-module-name", &name])
        .args(["-Xfrontend", "-disable-autolink-framework"])
        .args(["-Xfrontend", framework])
        .arg(&src)
        .arg("-o")
        .arg(&lib)
        .status();
    if !built.is_ok_and(|s| s.success()) {
        println!("cargo::warning=swiftc failed: {what} is left out");
        return false;
    }
    println!("cargo::rustc-cfg={cfg}");
    println!("cargo::rustc-link-search=native={}", out.display());
    println!("cargo::rustc-link-lib=static={name}");
    println!("cargo::rustc-link-arg=-Wl,-weak_framework,{framework}");
    true
}

/// Where the Swift runtime is, once for every Swift library.
fn swift_runtime() {
    let sdk = Command::new("xcrun")
        .args(["--show-sdk-path"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    println!("cargo::rustc-link-search=native={sdk}/usr/lib/swift");
    println!("cargo::rustc-link-search=native=/usr/lib/swift");
    println!("cargo::rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}

fn main() {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../design/tokens.json");
    println!("cargo::rerun-if-changed={}", src.display());
    println!("cargo::rerun-if-changed=build/tokens.rs");
    let text = std::fs::read_to_string(&src)
        .unwrap_or_else(|e| panic!("design tokens: cannot read {}: {e}", src.display()));
    let t: serde_json::Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("design/tokens.json: {e}"));
    let problems = tokens::check(&t);
    if !problems.is_empty() {
        panic!(
            "design/tokens.json breaks the design rules:\n  {}",
            problems.join("\n  ")
        );
    }
    let rust = tokens::generate(&t).unwrap_or_else(|e| panic!("design/tokens.json: {e}"));
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(out.join("tokens.rs"), rust).expect("write tokens.rs to OUT_DIR");
    let speech = swift_lib(
        &out,
        "speech",
        "Speech",
        "mica_speech",
        "captions made on this Mac",
    );
    let translate = swift_lib(
        &out,
        "translate",
        "Translation",
        "mica_translate",
        "caption translation",
    );
    if speech || translate {
        swift_runtime();
    }
}
