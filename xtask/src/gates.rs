//! `cargo xtask gate size` and `gate start` (technical plan §1, §12).

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Plan §1: the signed `.dmg` is at most 15 MB.
const DMG_MAX_BYTES: u64 = 15 * 1024 * 1024;
/// Plan §1: process start to Home content ready, warm database.
const START_MAX_MS: u64 = 500;
const START_RUNS: usize = 10;
/// The app writes its start time here (milliseconds from process start to Home content
/// ready) when the variable is set; see `startup.rs`.
pub const START_FILE_ENV: &str = "MICA_GATE_START_FILE";

/// Pack the bundle the way a release `.dmg` is packed (compressed, read-only) and compare
/// its size with the budget. The image is deleted afterwards.
pub fn size(app: &Path, target: &Path) -> Result<(), String> {
    let dmg = target.join("Mica-gate.dmg");
    let _ = std::fs::remove_file(&dmg);
    let st = Command::new("/usr/bin/hdiutil")
        .args([
            "create",
            "-quiet",
            "-volname",
            "Mica",
            "-format",
            "ULFO",
            "-ov",
            "-srcfolder",
        ])
        .arg(app)
        .arg(&dmg)
        .status()
        .map_err(|e| format!("hdiutil: {e}"))?;
    if !st.success() {
        return Err(format!("hdiutil create failed ({st})"));
    }
    let bytes = std::fs::metadata(&dmg)
        .map_err(|e| format!("{}: {e}", dmg.display()))?
        .len();
    let _ = std::fs::remove_file(&dmg);
    let mb = |b: u64| b as f64 / 1024.0 / 1024.0;
    if bytes > DMG_MAX_BYTES {
        return Err(format!(
            "gate size failed: .dmg {:.2} MB, budget {:.0} MB",
            mb(bytes),
            mb(DMG_MAX_BYTES)
        ));
    }
    println!(
        "gate size: ok (.dmg {:.2} MB of {:.0} MB)",
        mb(bytes),
        mb(DMG_MAX_BYTES)
    );
    Ok(())
}

pub fn median(mut v: Vec<u64>) -> Option<u64> {
    v.sort_unstable();
    let n = v.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(v[n / 2]),
        _ => Some((v[n / 2 - 1] + v[n / 2]) / 2),
    }
}

/// Launch the app `START_RUNS` times in a hidden test window against a temporary data
/// folder (warm after the first run), read the start time it reports, and compare the
/// median of the warm runs with the budget.
pub fn start(app: &Path, target: &Path) -> Result<(), String> {
    let exe = app.join("Contents/MacOS/mica");
    let data = target.join("gate-start-data");
    let report = target.join("gate-start.txt");
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).map_err(|e| format!("{}: {e}", data.display()))?;
    let mut times = vec![];
    for run in 0..=START_RUNS {
        let _ = std::fs::remove_file(&report);
        let mut child = Command::new(&exe)
            .arg("--data-dir")
            .arg(&data)
            .env("MICA_TEST_WINDOW", "1")
            .env("MallocSpaceEfficient", "1")
            .env(START_FILE_ENV, &report)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("{}: {e}", exe.display()))?;
        let deadline = Instant::now() + Duration::from_secs(15);
        let ms = loop {
            if let Some(ms) = std::fs::read_to_string(&report)
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
            {
                break Some(ms);
            }
            if Instant::now() > deadline || child.try_wait().ok().flatten().is_some() {
                break None;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let _ = child.kill();
        let _ = child.wait();
        let Some(ms) = ms else {
            let _ = std::fs::remove_dir_all(&data);
            return Err(format!(
                "gate start: the app did not report readiness within 15 s (run {run}); it must write \
                 milliseconds from process start to Home content ready to ${START_FILE_ENV}"
            ));
        };
        // Run 0 creates and migrates the database: the budget is for a warm database.
        if run > 0 {
            times.push(ms);
        }
    }
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_file(&report);
    let m = median(times.clone()).unwrap_or(u64::MAX);
    let all = times
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    if m > START_MAX_MS {
        return Err(format!(
            "gate start failed: median {m} ms (runs {all}), budget {START_MAX_MS} ms"
        ));
    }
    println!("gate start: ok (median {m} ms of {START_MAX_MS} ms; runs {all})");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_of_odd_even_and_empty() {
        assert_eq!(median(vec![5, 1, 3]), Some(3));
        assert_eq!(median(vec![4, 1, 3, 2]), Some(2));
        assert_eq!(median(vec![]), None);
    }
}
