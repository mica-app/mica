//! Developer commands: bundle, dmg, sign, appcast, gate ram|size|start|contrast (docs/technical-plan.md §2, §12).
mod measure;

use std::path::{Path, PathBuf};
use std::process::{Command, exit};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["gate", "ram"] => exit(gate_ram()),
        ["measure", rest @ ..] => exit(measure::cli(
            &rest.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )),
        _ => {
            eprintln!("xtask: '{}' not implemented yet", args.join(" "));
            exit(2);
        }
    }
}

fn run(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap_or_else(|e| panic!("{cmd:?}: {e}"));
    if !out.status.success() {
        panic!("{cmd:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    }
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// RAM gates (§1) with the spike player (crates/mica-media/examples/spike_player.rs) and
/// spikes/measure_hls.sh: app + newly spawned VTDecoderXPCService, peak over 60 s, real YouTube HLS.
/// Needs yt-dlp and network. shortcut: measures the spike player, not the Mica app; switch to the app
/// binary once Watch exists (Phase 2).
fn gate_ram() -> i32 {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let work = root.join("target/gate-ram");
    std::fs::create_dir_all(work.join("thumbs")).unwrap();
    run(Command::new("cargo")
        .args([
            "build",
            "--release",
            "-j",
            "4",
            "-p",
            "mica-media",
            "--example",
            "spike_player",
        ])
        .current_dir(&root));

    let video = std::env::var("MICA_GATE_VIDEO").unwrap_or_else(|_| "kJQP7kiw5Fk".into());
    let json = run(Command::new("yt-dlp").args([
        "--extractor-args",
        "youtube:player_client=visionos",
        "-J",
        &format!("https://www.youtube.com/watch?v={video}"),
    ]));
    let key = "\"manifest_url\": \"";
    let Some(start) = json.find(key).map(|i| i + key.len()) else {
        eprintln!("gate ram: no HLS manifest_url from yt-dlp (visionos client)");
        return 1;
    };
    let url = &json[start..start + json[start..].find('"').unwrap()];
    let master = work.join("master.m3u8");
    run(Command::new("curl")
        .args(["-sf", "-o"])
        .arg(&master)
        .arg(url));
    fetch_thumbs(&work.join("thumbs"));

    let buf = std::env::var("MICA_GATE_BUFFER").unwrap_or_else(|_| "3".into());
    let m = master.to_str().unwrap();
    // (label, args, budget MB)
    let runs: [(&str, [&str; 5], u32); 4] = [
        ("idle", ["none", "60", "0", "0", "idle"], 35),
        ("1080p30", [m, "60", "1080", &buf, "video"], 90),
        ("720p30", [m, "60", "720", &buf, "video"], 45),
        ("audio", [m, "60", "1080", &buf, "audio"], 25),
    ];
    let mut failed = false;
    let mut idle = 0;
    // The harness reads these from its environment (spawned with ours).
    // SAFETY: single-threaded at this point.
    unsafe {
        std::env::set_var("MICA_THUMBS", work.join("thumbs"));
        std::env::set_var("MICA_STOP_TAIL", "10");
    }
    let bin = root.join("target/release/examples/spike_player");
    for (label, args, budget) in runs {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let m = measure::measure(&bin, &args, &work.join(format!("gate_{label}.log")));
        println!("{}", m.line(label));
        let total = m.total();
        let ok = total <= budget;
        print!(
            "{}  {label}: {total} MB (budget {budget})",
            if ok { "pass" } else { "FAIL" }
        );
        failed |= !ok;
        if label == "idle" {
            idle = total;
        } else {
            // §7 Releasing memory: 10 s after leaving Watch the decoder process has exited and
            // the app is back within 5 MB of idle.
            let ok = m.decoders_alive == 0 && m.last_app <= idle + 5;
            print!(
                "; 10 s after stop app {} MB, {} decoder alive ({})",
                m.last_app,
                m.decoders_alive,
                if ok { "pass" } else { "FAIL" }
            );
            failed |= !ok;
        }
        println!();
    }
    i32::from(failed)
}

/// 24 real 16:9 thumbnails (maxresdefault, decoded at 1.5x card size by the player), cached.
fn fetch_thumbs(dir: &Path) {
    if std::fs::read_dir(dir).map(|d| d.count()).unwrap_or(0) >= 24 {
        return;
    }
    let ids = run(Command::new("yt-dlp").args([
        "--flat-playlist",
        "--print",
        "id",
        "ytsearch40:music video",
    ]));
    let mut n = 0;
    for id in ids.lines() {
        let ok = Command::new("curl")
            .args(["-sf", "-o"])
            .arg(dir.join(format!("{id}.jpg")))
            .arg(format!("https://i.ytimg.com/vi/{id}/maxresdefault.jpg"))
            .status()
            .is_ok_and(|s| s.success());
        n += usize::from(ok);
        if n == 24 {
            break;
        }
    }
}
