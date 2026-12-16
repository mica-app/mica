//! `cargo xtask gate ram` (technical plan §1): memory on Home, while playing and after
//! leaving a video, in a hidden, muted test window with throwaway data.

use std::collections::HashSet;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const IDLE_MAX_MB: f64 = 50.0;
const PLAY_MAX_MB: f64 = 130.0;
const AFTER_MAX_MB: f64 = 55.0;
const SETTLE: Duration = Duration::from_secs(60);
/// `MICA_GATE_VIDEO` picks another; a 30 fps video is expected.
const VIDEO: &str = "A_5xGnBny0k";
const DECODER: &str = "VTDecoderXPCService";

/// Kills the test app on every way out, so no copy is left running.
struct App(Child);

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn gate(app: &Path) -> Result<(), String> {
    let tmp = std::env::temp_dir().join(format!("mica-gate-ram-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let r = measure(&app.join("Contents/MacOS/mica"), &tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    let results = r?;
    let mut over = vec![];
    for (name, mb, max) in results {
        println!("gate ram: {name} {mb:.1} MB of {max:.0} MB");
        if mb > max {
            over.push(name);
        }
    }
    if over.is_empty() {
        Ok(())
    } else {
        Err(format!("gate ram failed: {}", over.join(", ")))
    }
}

/// Make the throwaway data look like a normal user's: a first launch creates it, then the
/// intro counts as seen. Otherwise the intro's web page is measured along with Home.
fn warm_up(exe: &Path, tmp: &Path) -> Result<(), String> {
    let a = launch(exe, tmp, &[])?;
    std::thread::sleep(Duration::from_secs(8));
    drop(a);
    let db = std::fs::read_dir(tmp.join("data"))
        .map_err(|e| format!("data folder: {e}"))?
        .filter_map(|f| Some(f.ok()?.path()))
        .find(|p| p.extension().is_some_and(|x| x == "sqlite" || x == "db"))
        .ok_or("gate ram: the first launch made no database")?;
    let st = Command::new("/usr/bin/sqlite3")
        .arg(&db)
        .arg("INSERT INTO setting (key, value, updated_at) VALUES ('intro_done', 'true', 0) ON CONFLICT(key) DO UPDATE SET value = 'true'")
        .status()
        .map_err(|e| format!("sqlite3: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("gate ram: could not mark the intro as seen ({st})"))
    }
}

fn measure(exe: &Path, tmp: &Path) -> Result<Vec<(&'static str, f64, f64)>, String> {
    warm_up(exe, tmp)?;
    let before = pids(DECODER);
    let idle = {
        let a = launch(exe, tmp, &[])?;
        std::thread::sleep(SETTLE);
        dump_detail(a.0.id(), "idle");
        footprint_mb(a.0.id())?
    };
    let video = std::env::var("MICA_GATE_VIDEO").unwrap_or_else(|_| VIDEO.into());
    let route = format!("watch:{video}");
    let a = launch(
        exe,
        tmp,
        &[
            ("MICA_TEST_ROUTE", &route),
            ("MICA_PLAY_LOG", "1"),
            ("MICA_PLAY_LEAVE_AFTER", "70"),
        ],
    )?;
    wait_for(tmp, "play t=60 ", Duration::from_secs(120))?;
    let mut playing = footprint_mb(a.0.id())?;
    for p in pids(DECODER).difference(&before) {
        playing += footprint_mb(*p)?;
    }
    wait_for(tmp, "play leaving", Duration::from_secs(60))?;
    std::thread::sleep(Duration::from_secs(10));
    let after = footprint_mb(a.0.id())?;
    dump_detail(a.0.id(), "after");
    Ok(vec![
        ("idle on Home", idle, IDLE_MAX_MB),
        ("playing, with its decoder", playing, PLAY_MAX_MB),
        ("10 s after leaving the video", after, AFTER_MAX_MB),
    ])
}

/// `MICA_GATE_DUMP=<folder>` keeps the full `footprint` and `vmmap -summary` of a reading, to
/// see which category holds the memory.
fn dump_detail(pid: u32, name: &str) {
    let Some(dir) = std::env::var_os("MICA_GATE_DUMP") else {
        return;
    };
    for (tool, args, ext) in [
        ("/usr/bin/footprint", vec![pid.to_string()], "footprint"),
        (
            "/usr/bin/vmmap",
            vec!["-summary".into(), pid.to_string()],
            "vmmap",
        ),
    ] {
        if let Ok(o) = Command::new(tool).args(&args).output() {
            let _ = std::fs::write(Path::new(&dir).join(format!("{name}.{ext}")), o.stdout);
        }
    }
}

fn launch(exe: &Path, tmp: &Path, env: &[(&str, &str)]) -> Result<App, String> {
    let log = std::fs::File::create(tmp.join("log")).map_err(|e| format!("log: {e}"))?;
    Command::new(exe)
        .arg("--data-dir")
        .arg(tmp.join("data"))
        .env("MICA_TEST_WINDOW", "1")
        // The bundle sets this through LSEnvironment; a direct start needs it too.
        .env("MallocSpaceEfficient", "1")
        .env("MICA_TEST_MUTE", "1")
        .env("MICA_TEST_SIZE", "1440x900")
        .envs(env.iter().copied())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .map(App)
        .map_err(|e| format!("{}: {e}", exe.display()))
}

fn wait_for(tmp: &Path, text: &str, limit: Duration) -> Result<(), String> {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if std::fs::read_to_string(tmp.join("log")).is_ok_and(|l| l.contains(text)) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(format!(
        "gate ram: no \"{text}\" in the app log; did the video play?"
    ))
}

fn pids(name: &str) -> HashSet<u32> {
    Command::new("/usr/bin/pgrep")
        .args(["-f", name])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| l.trim().parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

fn footprint_mb(pid: u32) -> Result<f64, String> {
    let out = Command::new("/usr/bin/footprint")
        .args(["-f", "bytes", &pid.to_string()])
        .output()
        .map_err(|e| format!("footprint: {e}"))?;
    parse_footprint(&String::from_utf8_lossy(&out.stdout))
        .map(|b| b as f64 / 1024.0 / 1024.0)
        .ok_or_else(|| format!("footprint: no reading for process {pid}; did it quit?"))
}

fn parse_footprint(s: &str) -> Option<u64> {
    s.split_once("Footprint:")?
        .1
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::parse_footprint;

    #[test]
    fn footprint_reads_the_total() {
        let s = "mica [42]: 64-bit    Footprint: 51380224 B (16384 bytes per page)\n";
        assert_eq!(parse_footprint(s), Some(51_380_224));
        assert_eq!(parse_footprint("no such process"), None);
    }
}
