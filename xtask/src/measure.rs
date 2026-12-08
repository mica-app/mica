//! Memory measurement for the RAM gates (§1): app plus *its own* VTDecoderXPCService.
//!
//! The harness is spawned with responsibility disclaimed (`responsibility_spawnattrs_setdisclaim`),
//! so it becomes its own "responsible process". VideoToolbox's decoder service inherits the client's
//! responsible pid, so a decoder is ours iff `responsibility_get_pid_responsible_for_pid(decoder)`
//! equals the harness pid. Other apps' decoders (Safari, a wallpaper extension, …) are ignored and
//! counted. Footprint is read with one `footprint` call per pid, every 0.25 s.
use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

unsafe extern "C" {
    fn responsibility_spawnattrs_setdisclaim(
        attrs: *mut libc::posix_spawnattr_t,
        disclaim: c_int,
    ) -> c_int;
    fn responsibility_get_pid_responsible_for_pid(pid: libc::pid_t) -> libc::pid_t;
}

#[derive(Debug, Default)]
pub struct Measurement {
    pub peak_app: u32,
    pub peak_decoder: u32,
    /// Last sample before the harness exited (with MICA_STOP_TAIL: after playback was stopped).
    pub last_app: u32,
    pub last_decoder: u32,
    /// Our decoder processes still running at the last sample.
    pub decoders_alive: usize,
    /// Decoder processes of other apps seen during the run (ignored).
    pub foreign_decoders: usize,
    pub status: String,
    pub log: String,
}

impl Measurement {
    pub fn total(&self) -> u32 {
        self.peak_app + self.peak_decoder
    }
    pub fn line(&self, label: &str) -> String {
        format!(
            "{label:<22} app {:4} MB  decoder {:4} MB  total {:4} MB  last {}+{} MB ({} decoder alive, {} foreign ignored) | {}",
            self.peak_app,
            self.peak_decoder,
            self.total(),
            self.last_app,
            self.last_decoder,
            self.decoders_alive,
            self.foreign_decoders,
            self.status
        )
    }
}

fn footprint_mb(pid: i32) -> Option<u32> {
    let out = Command::new("footprint")
        .args(["-f", "bytes"])
        .arg(pid.to_string())
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let rest = s.split("Footprint:").nth(1)?;
    let bytes: u64 = rest.split_whitespace().next()?.parse().ok()?;
    Some((bytes / 1_048_576) as u32)
}

fn decoder_pids() -> Vec<i32> {
    Command::new("pgrep")
        .args(["-f", "VTDecoderXPCService"])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| l.trim().parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Spawns `bin args` (stdout+stderr to `log`) as its own responsible process.
fn spawn_disclaimed(bin: &Path, args: &[String], log: &Path) -> i32 {
    let cstr = |s: &str| CString::new(s).expect("no NUL in argument");
    let path = cstr(bin.to_str().unwrap());
    let argv_c: Vec<CString> = std::iter::once(path.clone())
        .chain(args.iter().map(|a| cstr(a)))
        .collect();
    let mut argv: Vec<*mut c_char> = argv_c.iter().map(|c| c.as_ptr() as *mut c_char).collect();
    argv.push(std::ptr::null_mut());
    let env_c: Vec<CString> = std::env::vars()
        .map(|(k, v)| cstr(&format!("{k}={v}")))
        .collect();
    let mut envp: Vec<*mut c_char> = env_c.iter().map(|c| c.as_ptr() as *mut c_char).collect();
    envp.push(std::ptr::null_mut());
    let log_c = cstr(log.to_str().unwrap());
    unsafe {
        let mut attr: libc::posix_spawnattr_t = std::ptr::null_mut();
        let mut fa: libc::posix_spawn_file_actions_t = std::ptr::null_mut();
        assert_eq!(libc::posix_spawnattr_init(&mut attr), 0);
        assert_eq!(
            responsibility_spawnattrs_setdisclaim(&mut attr, 1),
            0,
            "disclaim"
        );
        assert_eq!(libc::posix_spawn_file_actions_init(&mut fa), 0);
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC;
        assert_eq!(
            libc::posix_spawn_file_actions_addopen(&mut fa, 1, log_c.as_ptr(), flags, 0o600),
            0
        );
        assert_eq!(libc::posix_spawn_file_actions_adddup2(&mut fa, 1, 2), 0);
        let mut pid = 0;
        let rc = libc::posix_spawn(
            &mut pid,
            path.as_ptr(),
            &fa,
            &attr,
            argv.as_ptr(),
            envp.as_ptr(),
        );
        libc::posix_spawn_file_actions_destroy(&mut fa);
        libc::posix_spawnattr_destroy(&mut attr);
        assert_eq!(
            rc,
            0,
            "posix_spawn {bin:?}: {}",
            std::io::Error::from_raw_os_error(rc)
        );
        pid
    }
}

fn exited(pid: i32) -> bool {
    let mut status = 0;
    unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) == pid }
}

/// Runs the harness and samples it until it exits. `args[4]` is the mode (`idle` measures from
/// launch; otherwise, when a Home is shown first, sampling starts when playback starts).
pub fn measure(bin: &Path, args: &[String], log: &Path) -> Measurement {
    let pre: Vec<i32> = decoder_pids();
    let pid = spawn_disclaimed(bin, args, log);
    let idle = args.get(4).is_some_and(|m| m == "idle");
    let mut ours: HashMap<i32, bool> = HashMap::new();
    let mut m = Measurement::default();
    let trace = std::env::var("MICA_TRACE").is_ok(); // one stderr line per sample
    let start = std::time::Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(250));
        if exited(pid) {
            break;
        }
        let text = std::fs::read_to_string(log).unwrap_or_default();
        let watching = text.lines().filter(|l| l.starts_with("watch:")).count();
        if !idle && text.contains("\nhome:") && watching < 4 {
            continue; // Home is up; Watch has not started yet
        }
        let Some(app) = footprint_mb(pid) else {
            continue;
        };
        let mut dec = 0;
        let mut alive = 0;
        for d in decoder_pids() {
            let mine = *ours.entry(d).or_insert_with(|| {
                let r = unsafe { responsibility_get_pid_responsible_for_pid(d) };
                if r != pid && !pre.contains(&d) {
                    m.foreign_decoders += 1;
                }
                r == pid
            });
            if mine && let Some(f) = footprint_mb(d) {
                dec += f;
                alive += 1;
            }
        }
        m.peak_app = m.peak_app.max(app);
        m.peak_decoder = m.peak_decoder.max(dec);
        (m.last_app, m.last_decoder, m.decoders_alive) = (app, dec, alive);
        if trace {
            let last = text.lines().last().unwrap_or("");
            eprintln!("trace {:.1}s app {app} MB decoder {dec} MB ({alive} alive) | {last:.60}", start.elapsed().as_secs_f64());
        }
    }
    let text = std::fs::read_to_string(log).unwrap_or_default();
    m.status = text
        .lines()
        .rfind(|l| l.starts_with("t=") || l.starts_with("error"))
        .unwrap_or("")
        .to_string();
    m.log = log.display().to_string();
    m
}

/// `cargo xtask measure <label> <bin> <src> <seconds> <maxHeight> <buffer> [mode]`; env is passed on.
pub fn cli(args: &[String]) -> i32 {
    let [label, bin, rest @ ..] = args else {
        eprintln!(
            "usage: cargo xtask measure <label> <bin> <src> <seconds> <maxHeight> <buffer> [video|audio|idle|spike2]"
        );
        return 2;
    };
    let dir = std::env::temp_dir().join(format!("mica-measure.{}.{label}", std::process::id()));
    std::fs::create_dir(&dir).expect("create fresh log dir");
    let m = measure(Path::new(bin), rest, &dir.join(format!("{label}.log")));
    println!("{}\nlog: {}", m.line(label), m.log);
    0
}
