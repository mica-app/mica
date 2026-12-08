//! Generates `tokens.rs` from `design/tokens.json` and fails the build when a token
//! breaks a rule (contrast below 4.5:1, a banned colour, a missing value).

#[path = "build/tokens.rs"]
mod tokens;

use std::path::PathBuf;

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
}
