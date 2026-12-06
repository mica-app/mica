//! Developer commands: bundle, dmg, sign, appcast, gate ram|size|start|contrast (docs/technical-plan.md §2, §12).
fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    eprintln!("xtask: '{cmd}' not implemented yet");
    std::process::exit(2);
}
