//! Background self-updater using GitHub Releases (`mica-app/mica`).
//!
//! At launch (outside tests), [`check_in_background`] fetches the latest release JSON over HTTPS
//! without blocking startup. When a strictly newer semver tag with a macOS `.dmg` asset exists,
//! it opens a calm Stone `WKWebView` window (`resources/updater/update.html`) with a
//! non-persistent data store and file-only content rules, streams the download with progress,
//! verifies SHA-256 when `SHA256SUMS.txt` is present, mounts the `.dmg` via `hdiutil attach
//! -nobrowse -quiet`, stages `Mica.app` beside the running bundle, atomically swaps, and
//! relaunches. Any error or user Skip cleans up temporary state and falls back to normal launch.

use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::Value;

/// The designated requirement of every Mica release: the "Mica Release" self-signed
/// certificate (SHA-1 of the leaf), which never changes for the life of the app.
pub const MICA_REQUIREMENT: &str = r#"identifier "app.mica.Mica" and certificate leaf = H"a7d25213d739f44de7e76f28be57eccfde3f5f21""#;

pub const LATEST_RELEASE_URL: &str = "https://api.github.com/repos/mica-app/mica/releases/latest";

const MAX_API_BYTES: usize = 512 * 1024;
const MAX_SUMS_BYTES: usize = 64 * 1024;
const MAX_DMG_BYTES: u64 = 128 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum UpdateError {
    #[error("untrusted update url")]
    UntrustedUrl,
    #[error("too many redirects")]
    TooManyRedirects,
    #[error("network request failed: {0}")]
    Network(String),
    #[error("http status {0}")]
    HttpStatus(u16),
    #[error("response exceeded size limit")]
    TooLarge,
    #[error("invalid release metadata")]
    InvalidMetadata,
    #[error("SHA256SUMS.txt missing entry for {0}")]
    MissingChecksum(String),
    #[error("SHA-256 verification failed")]
    ChecksumMismatch,
    #[error("cancelled by user")]
    Cancelled,
    #[error("not running from a .app bundle")]
    NotBundled,
    #[error("mount or copy failed: {0}")]
    Install(String),
    #[error("io error: {0}")]
    Io(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PreId {
    Num(u64),
    Str(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (PreId::Num(a), PreId::Num(b)) => a.cmp(b),
            (PreId::Num(_), PreId::Str(_)) => Ordering::Less,
            (PreId::Str(_), PreId::Num(_)) => Ordering::Greater,
            (PreId::Str(a), PreId::Str(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pre: Option<Vec<PreId>>,
}

impl SemVer {
    /// Parse a SemVer 2.0.0 string with optional leading `v`/`V` and optional `+build` metadata.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let stripped = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let without_build = match stripped.split_once('+') {
            Some((before, build)) => {
                if build.is_empty() {
                    return None;
                }
                before
            }
            None => stripped,
        };
        let (core, pre_str) = match without_build.split_once('-') {
            Some((c, p)) => {
                if p.is_empty() {
                    return None;
                }
                (c, Some(p))
            }
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parse_num(parts.next()?)?;
        let minor = parse_num(parts.next()?)?;
        let patch = parse_num(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        let pre = match pre_str {
            Some(p) => {
                let mut ids = Vec::new();
                for seg in p.split('.') {
                    if seg.is_empty() {
                        return None;
                    }
                    if seg.bytes().all(|b| b.is_ascii_digit()) {
                        ids.push(PreId::Num(parse_num(seg)?));
                    } else if seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                        ids.push(PreId::Str(seg.to_owned()));
                    } else {
                        return None;
                    }
                }
                Some(ids)
            }
            None => None,
        };
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }

    pub fn is_prerelease(&self) -> bool {
        self.pre.is_some()
    }
}

fn parse_num(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if s.len() > 1 && s.starts_with('0') {
        return None;
    }
    s.parse().ok()
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// True when `latest` parses as a valid SemVer strictly greater than `current`.
#[cfg(test)]
pub fn is_newer_version(latest: &str, current: &str) -> bool {
    match (SemVer::parse(latest), SemVer::parse(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

/// True only for `https://` URLs targeting GitHub Releases or GitHub release-asset CDNs,
/// without userinfo, explicit ports, or backslashes.
pub fn is_trusted_release_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains(':')
        || authority.contains('\\')
    {
        return false;
    }
    let host = authority.to_ascii_lowercase();
    if host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return false;
    }
    let path = &rest[end..];
    match host.as_str() {
        "api.github.com" => path.starts_with("/repos/mica-app/mica/"),
        "github.com" => path.starts_with("/mica-app/mica/"),
        _ => host
            .strip_suffix(".githubusercontent.com")
            .is_some_and(|sub| !sub.is_empty() && sub.split('.').all(|l| !l.is_empty())),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version_tag: String,
    pub version: SemVer,
    pub dmg: ReleaseAsset,
    pub sha256_sums: Option<ReleaseAsset>,
}

fn asset_arch_score(name: &str, host_arch: &str) -> Option<u8> {
    let lower = name.to_ascii_lowercase();
    if !lower.ends_with(".dmg") {
        return None;
    }
    let has_arm64 = lower.contains("arm64") || lower.contains("aarch64");
    let has_x86 = lower.contains("x86_64") || lower.contains("amd64") || lower.contains("intel");
    let has_universal = lower.contains("universal");
    match host_arch {
        "aarch64" => {
            if has_arm64 {
                Some(3)
            } else if has_universal {
                Some(2)
            } else if !has_x86 {
                Some(1)
            } else {
                None
            }
        }
        "x86_64" => {
            if has_x86 {
                Some(3)
            } else if has_universal {
                Some(2)
            } else if !has_arm64 {
                Some(1)
            } else {
                None
            }
        }
        _ => {
            if !has_arm64 && !has_x86 {
                Some(1)
            } else {
                None
            }
        }
    }
}

/// Select the best `.dmg` asset for `host_arch` (`"aarch64"` or `"x86_64"`).
pub fn select_dmg_asset<'a>(
    assets: &'a [ReleaseAsset],
    host_arch: &str,
) -> Option<&'a ReleaseAsset> {
    assets
        .iter()
        .filter_map(|a| asset_arch_score(&a.name, host_arch).map(|score| (score, a)))
        .max_by_key(|(score, _)| *score)
        .map(|(_, a)| a)
}

/// Parse GitHub `/releases/latest` JSON and return `Some(ReleaseInfo)` only when the release is
/// published (non-draft, non-prerelease), strictly newer than `current_version`, and contains a
/// trusted `.dmg` asset (plus optional `SHA256SUMS.txt`).
pub fn parse_latest_release(
    json: &[u8],
    current_version: &str,
    host_arch: &str,
) -> Result<Option<ReleaseInfo>, UpdateError> {
    let root: Value = serde_json::from_slice(json).map_err(|_| UpdateError::InvalidMetadata)?;
    if root.get("draft").and_then(Value::as_bool) == Some(true)
        || root.get("prerelease").and_then(Value::as_bool) == Some(true)
    {
        return Ok(None);
    }
    let Some(tag) = root.get("tag_name").and_then(Value::as_str) else {
        return Err(UpdateError::InvalidMetadata);
    };
    let Some(latest_ver) = SemVer::parse(tag) else {
        return Ok(None);
    };
    if latest_ver.is_prerelease() {
        return Ok(None);
    }
    let Some(current_ver) = SemVer::parse(current_version) else {
        return Ok(None);
    };
    if latest_ver <= current_ver {
        return Ok(None);
    }

    let Some(raw_assets) = root.get("assets").and_then(Value::as_array) else {
        return Ok(None);
    };
    let mut assets = Vec::new();
    let mut sha256_sums = None;
    for item in raw_assets {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(url) = item.get("browser_download_url").and_then(Value::as_str) else {
            continue;
        };
        if !is_trusted_release_url(url) {
            continue;
        }
        let size = item.get("size").and_then(Value::as_u64);
        let asset = ReleaseAsset {
            name: name.to_owned(),
            download_url: url.to_owned(),
            size,
        };
        if name.eq_ignore_ascii_case("sha256sums.txt") {
            sha256_sums = Some(asset);
        } else if name.to_ascii_lowercase().ends_with(".dmg") {
            assets.push(asset);
        }
    }

    let Some(dmg) = select_dmg_asset(&assets, host_arch).cloned() else {
        return Ok(None);
    };
    let display_tag = format!(
        "v{}.{}.{}",
        latest_ver.major, latest_ver.minor, latest_ver.patch
    );
    Ok(Some(ReleaseInfo {
        version_tag: display_tag,
        version: latest_ver,
        dmg,
        sha256_sums,
    }))
}

/// Extract the lowercased 64-char SHA-256 hex digest for `target_filename` from `SHA256SUMS.txt`.
pub fn parse_sha256_sums(text: &str, target_filename: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(split_at) = line.find(char::is_whitespace) else {
            continue;
        };
        let (digest_raw, rest) = line.split_at(split_at);
        if digest_raw.len() != 64 || !digest_raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let file_part = rest.trim_start().trim_start_matches('*');
        if file_part.is_empty() {
            continue;
        }
        let base = Path::new(file_part)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(file_part);
        if file_part == target_filename || base == target_filename {
            return Some(digest_raw.to_ascii_lowercase());
        }
    }
    None
}

/// Compute lowercase hex SHA-256 digest of `path` using macOS `CommonCrypto`.
#[cfg(target_os = "macos")]
pub fn sha256_file(path: &Path) -> Result<String, UpdateError> {
    #[repr(C)]
    struct CcSha256Ctx {
        count: [u32; 2],
        hash: [u32; 8],
        wbuf: [u32; 16],
    }

    unsafe extern "C" {
        fn CC_SHA256_Init(c: *mut CcSha256Ctx) -> std::ffi::c_int;
        fn CC_SHA256_Update(
            c: *mut CcSha256Ctx,
            data: *const std::ffi::c_void,
            len: u32,
        ) -> std::ffi::c_int;
        fn CC_SHA256_Final(md: *mut u8, c: *mut CcSha256Ctx) -> std::ffi::c_int;
    }

    let mut file = File::open(path).map_err(|e| UpdateError::Io(e.to_string()))?;
    let mut ctx = std::mem::MaybeUninit::<CcSha256Ctx>::uninit();
    // SAFETY: `ctx` is stack-allocated for `CC_SHA256_Init` to initialize before use.
    unsafe { CC_SHA256_Init(ctx.as_mut_ptr()) };
    // SAFETY: `CC_SHA256_Init` initialized all fields of `CcSha256Ctx`.
    let mut ctx = unsafe { ctx.assume_init() };

    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| UpdateError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        let len = u32::try_from(n).map_err(|_| UpdateError::TooLarge)?;
        // SAFETY: `ctx` is initialized and `buf[..n]` is valid for `len` bytes.
        unsafe { CC_SHA256_Update(&mut ctx, buf.as_ptr().cast(), len) };
    }

    let mut out = [0u8; 32];
    // SAFETY: `out` has 32 bytes (`CC_SHA256_DIGEST_LENGTH`) and `ctx` is valid.
    unsafe { CC_SHA256_Final(out.as_mut_ptr(), &mut ctx) };
    let mut hex = String::with_capacity(64);
    for b in out {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}

#[cfg(target_os = "macos")]
pub fn verify_sha256_file(path: &Path, expected_hex: &str) -> Result<(), UpdateError> {
    let actual = sha256_file(path)?;
    if actual.eq_ignore_ascii_case(expected_hex.trim()) {
        Ok(())
    } else {
        Err(UpdateError::ChecksumMismatch)
    }
}

/// Derive `.../<Name>.app` from an executable path `.../<Name>.app/Contents/MacOS/<bin>`.
pub fn bundle_path_from_exe(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    if macos.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let app = contents.parent()?;
    let name = app.file_name()?.to_str()?;
    if name.ends_with(".app") {
        Some(app.to_path_buf())
    } else {
        None
    }
}

pub fn current_bundle_path() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| bundle_path_from_exe(&p))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagingPaths {
    pub current_bundle: PathBuf,
    pub staged_bundle: PathBuf,
    pub backup_bundle: PathBuf,
}

/// Compute same-directory staging and backup bundle paths so `rename` is atomic on APFS/HFS+.
pub fn plan_staging_paths(current_bundle: &Path, pid: u32) -> Result<StagingPaths, UpdateError> {
    let Some(parent) = current_bundle.parent() else {
        return Err(UpdateError::NotBundled);
    };
    let Some(name) = current_bundle.file_name().and_then(|n| n.to_str()) else {
        return Err(UpdateError::NotBundled);
    };
    if !name.ends_with(".app") {
        return Err(UpdateError::NotBundled);
    }
    Ok(StagingPaths {
        current_bundle: current_bundle.to_path_buf(),
        staged_bundle: parent.join(format!(".{name}.staging-{pid}")),
        backup_bundle: parent.join(format!(".{name}.backup-{pid}")),
    })
}

/// Atomically swap `paths.current_bundle` with `paths.staged_bundle`, rolling back if the
/// replacement rename fails.
pub fn swap_bundles(paths: &StagingPaths) -> Result<(), UpdateError> {
    swap_bundles_with(paths, |from, to| fs::rename(from, to))
}

fn swap_bundles_with(
    paths: &StagingPaths,
    mut rename_fn: impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), UpdateError> {
    if !paths.staged_bundle.is_dir() || !paths.staged_bundle.join("Contents/MacOS/mica").is_file() {
        return Err(UpdateError::Install("staged bundle is incomplete".into()));
    }
    if !paths.current_bundle.exists() {
        return Err(UpdateError::Install("current bundle not found".into()));
    }
    if paths.backup_bundle.exists() {
        let _ = fs::remove_dir_all(&paths.backup_bundle);
    }

    rename_fn(&paths.current_bundle, &paths.backup_bundle)
        .map_err(|e| UpdateError::Install(format!("move current bundle aside: {e}")))?;

    if let Err(e) = rename_fn(&paths.staged_bundle, &paths.current_bundle) {
        let _ = fs::rename(&paths.backup_bundle, &paths.current_bundle);
        return Err(UpdateError::Install(format!(
            "move staged bundle into place: {e}"
        )));
    }

    let _ = fs::remove_dir_all(&paths.backup_bundle);
    Ok(())
}

/// Temporary staging workspace that detaches any mounted `.dmg` and cleans up on drop.
#[cfg(target_os = "macos")]
struct WorkDir {
    root: PathBuf,
    mount_point: Option<PathBuf>,
    staged_bundle: Option<PathBuf>,
}

#[cfg(target_os = "macos")]
impl WorkDir {
    fn new(tag: &str) -> Result<Self, UpdateError> {
        use std::os::unix::fs::PermissionsExt;
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "mica-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, AtomicOrdering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).map_err(|e| UpdateError::Io(e.to_string()))?;
        let _ = fs::set_permissions(&root, fs::Permissions::from_mode(0o700));
        Ok(Self {
            root,
            mount_point: None,
            staged_bundle: None,
        })
    }

    fn detach(&mut self) {
        if let Some(mnt) = self.mount_point.take() {
            let ok = std::process::Command::new("/usr/bin/hdiutil")
                .args(["detach", "-quiet"])
                .arg(&mnt)
                .stdin(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if !ok {
                let _ = std::process::Command::new("/usr/bin/hdiutil")
                    .args(["detach", "-force", "-quiet"])
                    .arg(&mnt)
                    .stdin(std::process::Stdio::null())
                    .status();
            }
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for WorkDir {
    fn drop(&mut self) {
        self.detach();
        if let Some(staged) = self.staged_bundle.take() {
            let _ = fs::remove_dir_all(staged);
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Verify optional SHA-256, attach `.dmg`, copy `Mica.app` to staging beside `bundle_path`,
/// and atomically swap.
#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
fn stage_and_swap_dmg(
    work: &mut WorkDir,
    dmg_path: &Path,
    expected_sha256: Option<&str>,
    bundle_path: &Path,
    version: &str,
    requirement: &str,
    cancel: &AtomicBool,
    push_ui: &impl Fn(&str, Option<&str>, Option<u32>, &str, Option<&str>),
) -> Result<(), UpdateError> {
    if let Some(expected) = expected_sha256 {
        push_ui(
            "verifying",
            Some(version),
            Some(94),
            "Verifying SHA-256 checksum…",
            Some("Checking integrity so everything stays clean and safe."),
        );
        verify_sha256_file(dmg_path, expected)?;
    }

    if cancel.load(AtomicOrdering::Acquire) {
        return Err(UpdateError::Cancelled);
    }

    push_ui(
        "verifying",
        Some(version),
        Some(96),
        "Mounting update image…",
        Some("Opening the update package…"),
    );
    let mount_dir = work.root.join("mnt");
    fs::create_dir_all(&mount_dir).map_err(|e| UpdateError::Io(e.to_string()))?;
    let attach = std::process::Command::new("/usr/bin/hdiutil")
        .args(["attach", "-nobrowse", "-quiet", "-readonly", "-mountpoint"])
        .arg(&mount_dir)
        .arg(dmg_path)
        .stdin(std::process::Stdio::null())
        .status()
        .map_err(|e| UpdateError::Install(format!("hdiutil attach: {e}")))?;
    if !attach.success() {
        return Err(UpdateError::Install("could not mount update image".into()));
    }
    work.mount_point = Some(mount_dir.clone());

    let mounted_app = mount_dir.join("Mica.app");
    let meta = fs::symlink_metadata(&mounted_app)
        .map_err(|_| UpdateError::Install("Mica.app missing from disk image".into()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(UpdateError::Install(
            "invalid Mica.app inside disk image".into(),
        ));
    }
    if !mounted_app.join("Contents/MacOS/mica").is_file() {
        return Err(UpdateError::Install(
            "Mica executable missing inside image".into(),
        ));
    }

    // Only a bundle signed with Mica's own certificate may replace this one: a validly sealed
    // bundle signed by anyone else (an ad-hoc CI build, a stranger) is refused.
    let codesign_ok = std::process::Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(format!("-R={requirement}"))
        .arg(&mounted_app)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| UpdateError::Install(format!("codesign verify: {e}")))?
        .success();
    if !codesign_ok {
        return Err(UpdateError::Install(
            "code signature verification failed".into(),
        ));
    }

    if cancel.load(AtomicOrdering::Acquire) {
        return Err(UpdateError::Cancelled);
    }

    let paths = plan_staging_paths(bundle_path, std::process::id())?;
    if paths.staged_bundle.exists() {
        let _ = fs::remove_dir_all(&paths.staged_bundle);
    }
    work.staged_bundle = Some(paths.staged_bundle.clone());

    push_ui(
        "verifying",
        Some(version),
        Some(98),
        "Staging updated Mica…",
        Some("Replacing the app bundle cleanly…"),
    );
    let copy_status = std::process::Command::new("/usr/bin/ditto")
        .arg(&mounted_app)
        .arg(&paths.staged_bundle)
        .stdin(std::process::Stdio::null())
        .status()
        .map_err(|e| UpdateError::Install(format!("ditto: {e}")))?;
    if !copy_status.success() {
        return Err(UpdateError::Install("failed to copy updated app".into()));
    }

    if cancel.load(AtomicOrdering::Acquire) {
        return Err(UpdateError::Cancelled);
    }

    swap_bundles(&paths)?;
    work.staged_bundle = None;
    work.detach();
    Ok(())
}

/// Format `(percent, bytes_text)` for `window.__micaUpdateState`.
pub fn format_progress_bytes(done: u64, total: Option<u64>) -> (u32, String) {
    const MB: f64 = 1024.0 * 1024.0;
    match total.filter(|&t| t > 0) {
        Some(t) => {
            let pct = ((done.saturating_mul(100)) / t).min(100) as u32;
            let got_mb = done as f64 / MB;
            let tot_mb = t as f64 / MB;
            (pct, format!("{got_mb:.1} MB of {tot_mb:.1} MB"))
        }
        None => {
            let got_mb = done as f64 / MB;
            (0, format!("{got_mb:.1} MB downloaded"))
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum UiMessage {
    Skip,
    OpenNow,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MessageError {
    #[error("message is not valid JSON")]
    Json,
    #[error("message has no known type")]
    UnknownType,
}

pub fn parse_message(json: &str) -> Result<UiMessage, MessageError> {
    let v: Value = serde_json::from_str(json).map_err(|_| MessageError::Json)?;
    match v.get("type").and_then(Value::as_str) {
        Some("skip") => Ok(UiMessage::Skip),
        Some("openNow") => Ok(UiMessage::OpenNow),
        _ => Err(MessageError::UnknownType),
    }
}

/// Skip the network check in unit tests and hidden test-window runs.
pub fn should_skip_check() -> bool {
    cfg!(test)
        || (std::env::var_os("MICA_TEST_WINDOW").is_some() && test_tag().is_none())
        || std::env::var_os("MICA_SKIP_UPDATER").is_some()
}

/// Test builds only: `MICA_UPDATE_TAG=<tag>` checks that one release of this repo, even a
/// pre-release, so the whole update can be tried without anyone else's Mica seeing it.
fn test_tag() -> Option<String> {
    if !cfg!(feature = "test-hooks") {
        return None;
    }
    std::env::var("MICA_UPDATE_TAG").ok().filter(|t| {
        !t.is_empty()
            && t.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    })
}

/// Trigger a non-blocking GitHub Releases check at launch.
pub fn check_in_background() {
    if should_skip_check() {
        return;
    }
    #[cfg(target_os = "macos")]
    mac::check_in_background();
}

/// WebKit content blocker JSON: deny all network loads, re-allow `file:` only.
const BLOCK_ALL_BUT_FILE: &str = r#"[{"trigger":{"url-filter":".*"},"action":{"type":"block"}},{"trigger":{"url-filter":"^file:"},"action":{"type":"ignore-previous-rules"}}]"#;

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::ptr::NonNull;

    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2::{
        AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    };
    use objc2_app_kit::{
        NSApplication, NSBackingStoreType, NSWindow, NSWindowDelegate, NSWindowStyleMask,
        NSWindowTitleVisibility,
    };
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_foundation::{
        NSBundle, NSData, NSDictionary, NSError, NSHTTPURLResponse, NSMutableURLRequest,
        NSNotification, NSObject, NSObjectProtocol, NSString, NSTimer, NSURL, NSURLRequest,
        NSURLRequestCachePolicy, NSURLSession, NSURLSessionConfiguration, NSURLSessionDataDelegate,
        NSURLSessionDataTask, NSURLSessionDelegate, NSURLSessionDownloadDelegate,
        NSURLSessionDownloadTask, NSURLSessionTask, NSURLSessionTaskDelegate,
    };
    use objc2_web_kit::{
        WKContentRuleList, WKContentRuleListStore, WKNavigation, WKNavigationAction,
        WKNavigationActionPolicy, WKNavigationDelegate, WKScriptMessage, WKScriptMessageHandler,
        WKUserContentController, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
    };

    const HANDLER_NAME: &str = "micaUpdater";

    static CHECKED: AtomicBool = AtomicBool::new(false);

    pub(super) fn check_in_background() {
        if CHECKED.swap(true, AtomicOrdering::AcqRel) {
            return;
        }
        let Some(bundle_path) = current_bundle_path() else {
            return;
        };
        crate::runtime().spawn(async move {
            let release = match fetch_latest_release().await {
                Ok(Some(r)) => r,
                Ok(None) => return,
                Err(e) => {
                    eprintln!("mica: updater check skipped ({e})");
                    return;
                }
            };
            let cancel = Arc::new(AtomicBool::new(false));
            crate::on_main(move |_d| {
                let Some(mtm) = MainThreadMarker::new() else {
                    return;
                };
                start_update_window(mtm, release, bundle_path, cancel);
            });
        });
    }

    async fn fetch_latest_release() -> Result<Option<ReleaseInfo>, UpdateError> {
        let tag = test_tag();
        let url = tag.as_ref().map_or_else(
            || LATEST_RELEASE_URL.to_string(),
            |t| format!("https://api.github.com/repos/mica-app/mica/releases/tags/{t}"),
        );
        let mut bytes =
            tokio::task::spawn_blocking(move || http_get_bytes(&url, MAX_API_BYTES, true))
                .await
                .map_err(|e| UpdateError::Network(e.to_string()))??;
        if tag.is_some() {
            // The test release is a GitHub pre-release; treat it as published.
            let mut v: Value =
                serde_json::from_slice(&bytes).map_err(|_| UpdateError::InvalidMetadata)?;
            v["prerelease"] = Value::Bool(false);
            bytes = serde_json::to_vec(&v).map_err(|_| UpdateError::InvalidMetadata)?;
        }
        parse_latest_release(&bytes, env!("CARGO_PKG_VERSION"), std::env::consts::ARCH)
    }

    // ---- NSURLSession HTTP helper (memory & streaming download) ----

    type ProgressCallback = Box<dyn Fn(u64, Option<u64>) + Send + Sync>;
    type DoneSender = mpsc::Sender<Result<Vec<u8>, UpdateError>>;

    struct SessionIvars {
        max_bytes: usize,
        cancel: Option<Arc<AtomicBool>>,
        download_dest: Option<PathBuf>,
        on_progress: Option<ProgressCallback>,
        state: Mutex<SessionState>,
        done_tx: Mutex<Option<DoneSender>>,
    }

    #[derive(Default)]
    struct SessionState {
        buf: Vec<u8>,
        redirects: usize,
        untrusted_redirect: bool,
        too_many_redirects: bool,
        too_large: bool,
        move_err: Option<String>,
        bad_status: Option<u16>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "MicaUpdaterSessionDelegate"]
        #[ivars = SessionIvars]
        struct SessionDelegate;

        unsafe impl NSObjectProtocol for SessionDelegate {}

        unsafe impl NSURLSessionDelegate for SessionDelegate {}

        unsafe impl NSURLSessionTaskDelegate for SessionDelegate {
            #[unsafe(method(URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:))]
            unsafe fn will_redirect(
                &self,
                _session: &NSURLSession,
                _task: &NSURLSessionTask,
                _response: &NSHTTPURLResponse,
                request: &NSURLRequest,
                completion_handler: &DynBlock<dyn Fn(*mut NSURLRequest)>,
            ) {
                let allowed_url = request
                    .URL()
                    .and_then(|u| u.absoluteString())
                    .is_some_and(|s| is_trusted_release_url(&s.to_string()));
                let mut st = self.ivars().state.lock().unwrap_or_else(|p| p.into_inner());
                if !allowed_url || st.redirects >= MAX_REDIRECTS {
                    st.untrusted_redirect = !allowed_url;
                    st.too_many_redirects = allowed_url;
                    drop(st);
                    completion_handler.call((std::ptr::null_mut(),));
                } else {
                    st.redirects += 1;
                    drop(st);
                    let ptr = (request as *const NSURLRequest).cast_mut();
                    completion_handler.call((ptr,));
                }
            }

            #[unsafe(method(URLSession:task:didCompleteWithError:))]
            fn did_complete(
                &self,
                _session: &NSURLSession,
                task: &NSURLSessionTask,
                error: Option<&NSError>,
            ) {
                let res = self.finish_result(task, error);
                if let Some(tx) = self
                    .ivars()
                    .done_tx
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .take()
                {
                    let _ = tx.send(res);
                }
            }
        }

        unsafe impl NSURLSessionDataDelegate for SessionDelegate {
            #[unsafe(method(URLSession:dataTask:didReceiveData:))]
            fn did_receive_data(
                &self,
                _session: &NSURLSession,
                data_task: &NSURLSessionDataTask,
                data: &NSData,
            ) {
                if self
                    .ivars()
                    .cancel
                    .as_ref()
                    .is_some_and(|c| c.load(AtomicOrdering::Acquire))
                {
                    data_task.cancel();
                    return;
                }
                let bytes = data.to_vec();
                let mut st = self.ivars().state.lock().unwrap_or_else(|p| p.into_inner());
                if st.buf.len() + bytes.len() > self.ivars().max_bytes {
                    st.too_large = true;
                    drop(st);
                    data_task.cancel();
                    return;
                }
                st.buf.extend_from_slice(&bytes);
            }
        }

        unsafe impl NSURLSessionDownloadDelegate for SessionDelegate {
            #[unsafe(method(URLSession:downloadTask:didWriteData:totalBytesWritten:totalBytesExpectedToWrite:))]
            fn did_write_data(
                &self,
                _session: &NSURLSession,
                download_task: &NSURLSessionDownloadTask,
                _bytes_written: i64,
                total_bytes_written: i64,
                total_bytes_expected_to_write: i64,
            ) {
                if self
                    .ivars()
                    .cancel
                    .as_ref()
                    .is_some_and(|c| c.load(AtomicOrdering::Acquire))
                {
                    download_task.cancel();
                    return;
                }
                let written = u64::try_from(total_bytes_written).unwrap_or(0);
                if written > MAX_DMG_BYTES
                    || (total_bytes_expected_to_write > 0
                        && (total_bytes_expected_to_write as u64) > MAX_DMG_BYTES)
                {
                    self.ivars()
                        .state
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .too_large = true;
                    download_task.cancel();
                    return;
                }
                let expected = u64::try_from(total_bytes_expected_to_write)
                    .ok()
                    .filter(|&n| n > 0);
                if let Some(cb) = self.ivars().on_progress.as_ref() {
                    cb(written, expected);
                }
            }

            #[unsafe(method(URLSession:downloadTask:didFinishDownloadingToURL:))]
            fn did_finish_downloading(
                &self,
                _session: &NSURLSession,
                download_task: &NSURLSessionDownloadTask,
                location: &NSURL,
            ) {
                let status = download_task
                    .response()
                    .and_then(|r| r.downcast::<NSHTTPURLResponse>().ok())
                    .map(|h| h.statusCode());
                if let Some(code) = status
                    && !(200..=299).contains(&code)
                {
                    self.ivars()
                        .state
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .bad_status = Some(code as u16);
                    return;
                }
                let Some(dest) = self.ivars().download_dest.as_ref() else {
                    return;
                };
                let Some(src) = location.path().map(|p| PathBuf::from(p.to_string())) else {
                    self.ivars()
                        .state
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .move_err = Some("missing temporary download path".into());
                    return;
                };
                let _ = fs::remove_file(dest);
                if let Err(e) = fs::rename(&src, dest).or_else(|_| fs::copy(&src, dest).map(drop)) {
                    self.ivars()
                        .state
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .move_err = Some(e.to_string());
                }
            }
        }
    );

    impl SessionDelegate {
        fn finish_result(
            &self,
            task: &NSURLSessionTask,
            error: Option<&NSError>,
        ) -> Result<Vec<u8>, UpdateError> {
            let mut st = self.ivars().state.lock().unwrap_or_else(|p| p.into_inner());
            if st.untrusted_redirect {
                return Err(UpdateError::UntrustedUrl);
            }
            if st.too_many_redirects {
                return Err(UpdateError::TooManyRedirects);
            }
            if self
                .ivars()
                .cancel
                .as_ref()
                .is_some_and(|c| c.load(AtomicOrdering::Acquire))
            {
                return Err(UpdateError::Cancelled);
            }
            if st.too_large {
                return Err(UpdateError::TooLarge);
            }
            if let Some(code) = st.bad_status {
                return Err(UpdateError::HttpStatus(code));
            }
            if let Some(err) = st.move_err.take() {
                return Err(UpdateError::Io(err));
            }
            if let Some(err) = error {
                return Err(UpdateError::Network(err.localizedDescription().to_string()));
            }
            if let Some(resp) = task.response()
                && let Ok(http) = resp.downcast::<NSHTTPURLResponse>()
            {
                let code = http.statusCode();
                if !(200..=299).contains(&code) {
                    return Err(UpdateError::HttpStatus(code as u16));
                }
            }
            Ok(std::mem::take(&mut st.buf))
        }
    }

    fn build_request(
        url: &str,
        accept_json: bool,
    ) -> Result<Retained<NSMutableURLRequest>, UpdateError> {
        if !is_trusted_release_url(url) {
            return Err(UpdateError::UntrustedUrl);
        }
        let Some(ns_url) = NSURL::URLWithString(&NSString::from_str(url)) else {
            return Err(UpdateError::UntrustedUrl);
        };
        let req = NSMutableURLRequest::requestWithURL_cachePolicy_timeoutInterval(
            &ns_url,
            NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
            15.0,
        );
        let ua = format!("Mica/{}", env!("CARGO_PKG_VERSION"));
        req.setValue_forHTTPHeaderField(
            Some(&NSString::from_str(&ua)),
            &NSString::from_str("User-Agent"),
        );
        if accept_json {
            req.setValue_forHTTPHeaderField(
                Some(&NSString::from_str("application/vnd.github+json")),
                &NSString::from_str("Accept"),
            );
        }
        Ok(req)
    }

    fn http_get_bytes(
        url: &str,
        max_bytes: usize,
        accept_json: bool,
    ) -> Result<Vec<u8>, UpdateError> {
        let req = build_request(url, accept_json)?;
        let (tx, rx) = mpsc::channel();
        let this = SessionDelegate::alloc().set_ivars(SessionIvars {
            max_bytes,
            cancel: None,
            download_dest: None,
            on_progress: None,
            state: Mutex::new(SessionState::default()),
            done_tx: Mutex::new(Some(tx)),
        });
        let delegate: Retained<SessionDelegate> = unsafe { msg_send![super(this), init] };
        let cfg = NSURLSessionConfiguration::ephemeralSessionConfiguration();
        cfg.setTimeoutIntervalForRequest(15.0);
        cfg.setTimeoutIntervalForResource(30.0);
        cfg.setRequestCachePolicy(NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData);
        let session = unsafe {
            NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
                &cfg,
                Some(ProtocolObject::from_ref(&*delegate)),
                None,
            )
        };
        let task = session.dataTaskWithRequest(&req);
        task.resume();
        let res = rx
            .recv_timeout(Duration::from_secs(35))
            .unwrap_or_else(|_| Err(UpdateError::Network("request timed out".into())));
        session.finishTasksAndInvalidate();
        res
    }

    fn http_download_file(
        url: &str,
        dest: &Path,
        cancel: Arc<AtomicBool>,
        on_progress: impl Fn(u64, Option<u64>) + Send + Sync + 'static,
    ) -> Result<(), UpdateError> {
        if cancel.load(AtomicOrdering::Acquire) {
            return Err(UpdateError::Cancelled);
        }
        let req = build_request(url, false)?;
        let (tx, rx) = mpsc::channel();
        let this = SessionDelegate::alloc().set_ivars(SessionIvars {
            max_bytes: 0,
            cancel: Some(cancel.clone()),
            download_dest: Some(dest.to_path_buf()),
            on_progress: Some(Box::new(on_progress)),
            state: Mutex::new(SessionState::default()),
            done_tx: Mutex::new(Some(tx)),
        });
        let delegate: Retained<SessionDelegate> = unsafe { msg_send![super(this), init] };
        let cfg = NSURLSessionConfiguration::ephemeralSessionConfiguration();
        cfg.setTimeoutIntervalForRequest(20.0);
        cfg.setTimeoutIntervalForResource(300.0);
        cfg.setRequestCachePolicy(NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData);
        let session = unsafe {
            NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
                &cfg,
                Some(ProtocolObject::from_ref(&*delegate)),
                None,
            )
        };
        let task = session.downloadTaskWithRequest(&req);
        task.resume();

        loop {
            if cancel.load(AtomicOrdering::Acquire) {
                task.cancel();
                session.invalidateAndCancel();
                break Err(UpdateError::Cancelled);
            }
            match rx.recv_timeout(Duration::from_millis(150)) {
                Ok(r) => {
                    session.finishTasksAndInvalidate();
                    break r.map(drop);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    session.invalidateAndCancel();
                    break Err(UpdateError::Network("download interrupted".into()));
                }
            }
        }
    }

    fn install_from_dmg(
        release: &ReleaseInfo,
        bundle_path: &Path,
        cancel: &Arc<AtomicBool>,
        push_ui: &(impl Fn(&str, Option<&str>, Option<u32>, &str, Option<&str>) + Send + Sync),
    ) -> Result<(), UpdateError> {
        let mut work = WorkDir::new("update")?;
        let version = release.version_tag.as_str();

        // Fetch SHA256SUMS.txt first when present so missing entries fail before downloading .dmg.
        let expected_sha256 = if let Some(sums_asset) = &release.sha256_sums {
            let sums_bytes = http_get_bytes(&sums_asset.download_url, MAX_SUMS_BYTES, false)?;
            let sums_text =
                String::from_utf8(sums_bytes).map_err(|_| UpdateError::InvalidMetadata)?;
            let digest = parse_sha256_sums(&sums_text, &release.dmg.name)
                .ok_or_else(|| UpdateError::MissingChecksum(release.dmg.name.clone()))?;
            Some(digest)
        } else {
            // A release without checksums is never installed.
            return Err(UpdateError::MissingChecksum(release.dmg.name.clone()));
        };

        if cancel.load(AtomicOrdering::Acquire) {
            return Err(UpdateError::Cancelled);
        }

        let dmg_path = work.root.join("update.dmg");
        let last_emit = Mutex::new((Instant::now() - Duration::from_secs(1), u32::MAX));
        let dmg_size_hint = release.dmg.size;
        let ver_owned = version.to_owned();
        http_download_file(
            &release.dmg.download_url,
            &dmg_path,
            cancel.clone(),
            move |done, expected| {
                let total = expected.or(dmg_size_hint);
                let (pct, text) = format_progress_bytes(done, total);
                let mut guard = last_emit.lock().unwrap_or_else(|p| p.into_inner());
                if pct != guard.1 || guard.0.elapsed() >= Duration::from_millis(120) {
                    *guard = (Instant::now(), pct);
                    drop(guard);
                    let text_owned = text;
                    let v = ver_owned.clone();
                    crate::on_main(move |_| {
                        set_ui_state("downloading", Some(&v), Some(pct), &text_owned, None);
                    });
                }
            },
        )?;

        if cancel.load(AtomicOrdering::Acquire) {
            return Err(UpdateError::Cancelled);
        }

        stage_and_swap_dmg(
            &mut work,
            &dmg_path,
            expected_sha256.as_deref(),
            bundle_path,
            version,
            MICA_REQUIREMENT,
            cancel,
            push_ui,
        )
    }

    // ---- WKWebView calm update window ----

    #[derive(Clone)]
    struct UiPayload {
        state: String,
        version: Option<String>,
        pct: Option<u32>,
        bytes_text: String,
        message: Option<String>,
    }

    struct WindowIvars {
        window: RefCell<Option<Retained<NSWindow>>>,
        webview: RefCell<Option<Retained<WKWebView>>>,
        cancel: Arc<AtomicBool>,
        loaded: Cell<bool>,
        ready_bundle: RefCell<Option<PathBuf>>,
        pending_ui: RefCell<Option<UiPayload>>,
        auto_timer: RefCell<Option<Retained<NSTimer>>>,
        closed: Cell<bool>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "MicaUpdaterDelegate"]
        #[ivars = WindowIvars]
        struct WindowDelegate;

        unsafe impl NSObjectProtocol for WindowDelegate {}

        unsafe impl WKScriptMessageHandler for WindowDelegate {
            #[unsafe(method(userContentController:didReceiveScriptMessage:))]
            fn did_receive(&self, _c: &WKUserContentController, message: &WKScriptMessage) {
                let body = unsafe { message.body() };
                if let Some(json) = body.downcast_ref::<NSString>() {
                    self.handle_message(&json.to_string());
                } else if let Some(dict) = body.downcast_ref::<NSDictionary>() {
                    let key = NSString::from_str("type");
                    if let Some(val) = dict.objectForKey(&key)
                        && let Some(kind) = val.downcast_ref::<NSString>()
                    {
                        match kind.to_string().as_str() {
                            "skip" => self.handle_skip(),
                            "openNow" => self.handle_open_now(),
                            _ => {}
                        }
                    }
                }
            }
        }

        unsafe impl WKNavigationDelegate for WindowDelegate {
            #[unsafe(method(webView:didFinishNavigation:))]
            unsafe fn did_finish(&self, _w: &WKWebView, _n: Option<&WKNavigation>) {
                self.ivars().loaded.set(true);
                if let Some(payload) = self.ivars().pending_ui.borrow().clone() {
                    self.eval_state(&payload);
                }
            }

            #[unsafe(method(webView:didFailNavigation:withError:))]
            fn did_fail(&self, _w: &WKWebView, _n: Option<&WKNavigation>, error: &NSError) {
                eprintln!(
                    "updater: page load failed: {}",
                    error.localizedDescription()
                );
                self.handle_skip();
            }

            #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
            fn did_fail_provisional(
                &self,
                _w: &WKWebView,
                _n: Option<&WKNavigation>,
                error: &NSError,
            ) {
                eprintln!(
                    "updater: page load failed: {}",
                    error.localizedDescription()
                );
                self.handle_skip();
            }

            #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
            fn decide(
                &self,
                _web_view: &WKWebView,
                action: &WKNavigationAction,
                handler: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
            ) {
                let is_file = unsafe { action.request().URL() }
                    .and_then(|u| u.scheme())
                    .is_some_and(|s| s.to_string() == "file");
                handler.call((if is_file {
                    WKNavigationActionPolicy::Allow
                } else {
                    WKNavigationActionPolicy::Cancel
                },));
            }
        }

        unsafe impl NSWindowDelegate for WindowDelegate {
            #[unsafe(method(windowWillClose:))]
            fn will_close(&self, _n: &NSNotification) {
                if !self.ivars().closed.get() {
                    self.ivars().cancel.store(true, AtomicOrdering::Release);
                    self.ivars().closed.set(true);
                    schedule_teardown();
                }
            }
        }
    );

    impl WindowDelegate {
        fn handle_message(&self, json: &str) {
            match parse_message(json) {
                Ok(UiMessage::Skip) => self.handle_skip(),
                Ok(UiMessage::OpenNow) => self.handle_open_now(),
                Err(_) => {}
            }
        }

        fn handle_skip(&self) {
            self.ivars().cancel.store(true, AtomicOrdering::Release);
            if self.ivars().closed.replace(true) {
                return;
            }
            if let Some(t) = self.ivars().auto_timer.borrow_mut().take() {
                t.invalidate();
            }
            schedule_teardown();
        }

        fn handle_open_now(&self) {
            if self.ivars().closed.replace(true) {
                return;
            }
            if let Some(t) = self.ivars().auto_timer.borrow_mut().take() {
                t.invalidate();
            }
            if let Some(bundle) = self.ivars().ready_bundle.borrow().clone() {
                let mtm = self.mtm();
                // Defer teardown/relaunch outside `userContentController:didReceiveScriptMessage:`.
                let block = RcBlock::new(move |_t: NonNull<NSTimer>| {
                    relaunch_and_quit(mtm, &bundle);
                });
                unsafe {
                    NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.05, false, &block)
                };
            } else {
                schedule_teardown();
            }
        }

        fn eval_state(&self, p: &UiPayload) {
            let Some(web) = self.ivars().webview.borrow().clone() else {
                return;
            };
            let state_js =
                serde_json::to_string(&p.state).unwrap_or_else(|_| "\"downloading\"".into());
            let ver_js = serde_json::to_string(&p.version).unwrap_or_else(|_| "null".into());
            let pct_js = p.pct.map_or_else(|| "null".into(), |n| n.to_string());
            let bytes_js = serde_json::to_string(&p.bytes_text).unwrap_or_else(|_| "\"\"".into());
            let msg_js = serde_json::to_string(&p.message).unwrap_or_else(|_| "null".into());
            let script = format!(
                "window.__micaUpdateState && window.__micaUpdateState({state_js},{ver_js},{pct_js},{bytes_js},{msg_js});"
            );
            unsafe { web.evaluateJavaScript_completionHandler(&NSString::from_str(&script), None) };
        }
    }

    struct LiveWindow {
        delegate: Retained<WindowDelegate>,
        window: Retained<NSWindow>,
        web: Retained<WKWebView>,
    }

    thread_local! {
        static LIVE: RefCell<Option<LiveWindow>> = const { RefCell::new(None) };
    }

    fn resource_dir() -> Option<PathBuf> {
        let bundled = NSBundle::mainBundle()
            .resourcePath()
            .map(|p| PathBuf::from(p.to_string()).join("updater"));
        #[cfg(debug_assertions)]
        let dev = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/updater"));
        #[cfg(not(debug_assertions))]
        let dev: Option<PathBuf> = None;
        [bundled, dev]
            .into_iter()
            .flatten()
            .find(|d| d.join("update.html").is_file())
    }

    fn set_ui_state(
        state: &str,
        version: Option<&str>,
        pct: Option<u32>,
        bytes_text: &str,
        message: Option<&str>,
    ) {
        let payload = UiPayload {
            state: state.to_owned(),
            version: version.map(str::to_owned),
            pct,
            bytes_text: bytes_text.to_owned(),
            message: message.map(str::to_owned),
        };
        LIVE.with(|l| {
            if let Some(live) = l.borrow().as_ref() {
                *live.delegate.ivars().pending_ui.borrow_mut() = Some(payload.clone());
                if live.delegate.ivars().loaded.get() {
                    live.delegate.eval_state(&payload);
                }
            }
        });
    }

    fn start_update_window(
        mtm: MainThreadMarker,
        release: ReleaseInfo,
        bundle_path: PathBuf,
        cancel: Arc<AtomicBool>,
    ) {
        if LIVE.with(|l| l.borrow().is_some()) {
            return;
        }
        let Some(dir) = resource_dir() else {
            eprintln!("updater: update.html resource not found; continuing normal launch");
            return;
        };

        let frame = CGRect::new(CGPoint::ZERO, CGSize::new(520.0, 480.0));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                frame,
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str("Updating Mica"));
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setBackgroundColor(Some(&crate::theme::color(0x0B0B0B)));

        let config = unsafe { WKWebViewConfiguration::new(mtm) };
        unsafe {
            config.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
        }
        let controller = unsafe { config.userContentController() };

        let initial = UiPayload {
            state: "downloading".into(),
            version: Some(release.version_tag.clone()),
            pct: Some(0),
            bytes_text: "Preparing download…".into(),
            message: None,
        };
        let this = mtm.alloc::<WindowDelegate>().set_ivars(WindowIvars {
            window: RefCell::new(None),
            webview: RefCell::new(None),
            cancel: cancel.clone(),
            loaded: Cell::new(false),
            ready_bundle: RefCell::new(None),
            pending_ui: RefCell::new(Some(initial)),
            auto_timer: RefCell::new(None),
            closed: Cell::new(false),
        });
        let delegate: Retained<WindowDelegate> = unsafe { msg_send![super(this), init] };
        unsafe {
            controller.addScriptMessageHandler_name(
                ProtocolObject::from_ref(&*delegate),
                &NSString::from_str(HANDLER_NAME),
            );
        }

        let web = unsafe { WKWebView::initWithFrame_configuration(mtm.alloc(), frame, &config) };
        unsafe {
            let no = objc2_foundation::NSNumber::new_bool(false);
            let _: () =
                msg_send![&*web, setValue: &*no, forKey: &*NSString::from_str("drawsBackground")];
            web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        }

        window.setContentView(Some(&web));
        window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        *delegate.ivars().window.borrow_mut() = Some(window.clone());
        *delegate.ivars().webview.borrow_mut() = Some(web.clone());
        window.center();
        if std::env::var_os("MICA_TEST_WINDOW").is_some() {
            window.setLevel(crate::TEST_LEVEL);
            window.setIgnoresMouseEvents(true);
            window.orderBack(None);
        } else {
            window.makeKeyAndOrderFront(None);
        }

        let load_web = web.clone();
        let load_controller = controller.clone();
        let load_dir = dir.clone();
        let handler = RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
            let still_live = LIVE.with(|l| {
                l.borrow().as_ref().is_some_and(|live| {
                    !live.delegate.ivars().closed.get()
                        && Retained::as_ptr(&live.web) == Retained::as_ptr(&load_web)
                })
            });
            if !still_live {
                return;
            }
            let Some(list) = NonNull::new(list) else {
                let why = unsafe { error.as_ref() }
                    .map(|e| e.localizedDescription().to_string())
                    .unwrap_or_default();
                eprintln!("updater: could not compile file-only rule list ({why})");
                schedule_teardown();
                return;
            };
            unsafe {
                load_controller.addContentRuleList(list.as_ref());
                let page = NSURL::fileURLWithPath(&NSString::from_str(
                    &load_dir.join("update.html").to_string_lossy(),
                ));
                let root = NSURL::fileURLWithPath(&NSString::from_str(&load_dir.to_string_lossy()));
                load_web.loadFileURL_allowingReadAccessToURL(&page, &root);
            }
        });

        LIVE.with(|l| {
            *l.borrow_mut() = Some(LiveWindow {
                delegate,
                window,
                web,
            });
        });

        let Some(store) = (unsafe { WKContentRuleListStore::defaultStore(mtm) }) else {
            eprintln!("updater: no content rule list store; continuing normal launch");
            schedule_teardown();
            return;
        };
        unsafe {
            store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                Some(&NSString::from_str("mica-updater-file-only")),
                Some(&NSString::from_str(BLOCK_ALL_BUT_FILE)),
                Some(&handler),
            );
        }

        // Start the download, verification, staging, and atomic swap off the main thread.
        crate::runtime().spawn(async move {
            let bundle_for_worker = bundle_path.clone();
            let cancel_for_worker = cancel.clone();
            let ver = release.version_tag.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                install_from_dmg(&release, &bundle_for_worker, &cancel_for_worker, &|s, v, p, b, m| {
                    let s = s.to_owned();
                    let v = v.map(str::to_owned);
                    let b = b.to_owned();
                    let m = m.map(str::to_owned);
                    crate::on_main(move |_| {
                        set_ui_state(&s, v.as_deref(), p, &b, m.as_deref());
                    });
                })
            })
            .await;

            match outcome {
                Ok(Ok(())) => {
                    crate::on_main(move |_| {
                        let Some(mtm) = MainThreadMarker::new() else {
                            return;
                        };
                        let bytes = format!("Updated to {ver}");
                        set_ui_state(
                            "ready",
                            Some(&ver),
                            Some(100),
                            &bytes,
                            Some("Open it now, or keep going: the new version starts next time."),
                        );
                        // Never quit on its own: a video or download may be running. Only a
                        // test run, which has nobody to click, reopens by itself.
                        if test_tag().is_none() {
                            LIVE.with(|l| {
                                if let Some(live) = l.borrow().as_ref() {
                                    *live.delegate.ivars().ready_bundle.borrow_mut() =
                                        Some(bundle_path.clone());
                                }
                            });
                            return;
                        }
                        let bundle_for_timer = bundle_path.clone();
                        LIVE.with(|l| {
                            if let Some(live) = l.borrow().as_ref() {
                                *live.delegate.ivars().ready_bundle.borrow_mut() =
                                    Some(bundle_path);
                                let b = bundle_for_timer.clone();
                                let block = RcBlock::new(move |_t: NonNull<NSTimer>| {
                                    relaunch_and_quit(mtm, &b);
                                });
                                let timer = unsafe {
                                    NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                                        1.6, false, &block,
                                    )
                                };
                                *live.delegate.ivars().auto_timer.borrow_mut() = Some(timer);
                            }
                        });
                    });
                }
                Ok(Err(UpdateError::Cancelled)) => {
                    crate::on_main(|_| teardown());
                }
                Ok(Err(err)) => {
                    eprintln!("mica: update failed ({err}); continuing current version");
                    let msg = match err {
                        UpdateError::Network(_) => {
                            "You seem offline right now. Mica will check again next time."
                        }
                        UpdateError::TooManyRedirects | UpdateError::UntrustedUrl => {
                            "Update download hit an unexpected redirect. Continuing with your current version."
                        }
                        _ => {
                            "Update couldn't be completed cleanly. Continuing with your current version."
                        }
                    };
                    crate::on_main(move |_| {
                        set_ui_state(
                            "offline",
                            None,
                            Some(0),
                            "Starting your installed version instead",
                            Some(msg),
                        );
                        LIVE.with(|l| {
                            if let Some(live) = l.borrow().as_ref() {
                                let block = RcBlock::new(|_t: NonNull<NSTimer>| teardown());
                                let timer = unsafe {
                                    NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                                        4.0, false, &block,
                                    )
                                };
                                *live.delegate.ivars().auto_timer.borrow_mut() = Some(timer);
                            }
                        });
                    });
                }
                Err(_) => {
                    crate::on_main(|_| teardown());
                }
            }
        });
    }

    fn relaunch_and_quit(mtm: MainThreadMarker, bundle: &Path) {
        teardown();
        if test_tag().is_some() {
            // A test run only swaps the bundle; reopening would show a visible window.
            eprintln!("mica: update installed at {}, quitting", bundle.display());
            NSApplication::sharedApplication(mtm).terminate(None);
            return;
        }
        let _ = std::process::Command::new("/usr/bin/open")
            .arg("-n")
            .arg(bundle)
            .spawn();
        NSApplication::sharedApplication(mtm).terminate(None);
    }

    fn schedule_teardown() {
        let block = RcBlock::new(|_t: NonNull<NSTimer>| teardown());
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.05, false, &block) };
    }

    fn teardown() {
        let Some(live) = LIVE.with(|l| l.borrow_mut().take()) else {
            return;
        };
        let LiveWindow {
            delegate,
            window,
            web,
        } = live;
        if let Some(t) = delegate.ivars().auto_timer.borrow_mut().take() {
            t.invalidate();
        }
        delegate.ivars().cancel.store(true, AtomicOrdering::Release);
        let config = unsafe { web.configuration() };
        #[allow(deprecated)]
        let pool = unsafe { config.processPool() };
        let store = unsafe { config.websiteDataStore() };
        unsafe {
            web.stopLoading();
            let c = config.userContentController();
            c.removeScriptMessageHandlerForName(&NSString::from_str(HANDLER_NAME));
            c.removeAllUserScripts();
            c.removeAllContentRuleLists();
            web.setNavigationDelegate(None);
        }
        window.setDelegate(None);
        delegate.ivars().closed.set(true);
        *delegate.ivars().window.borrow_mut() = None;
        *delegate.ivars().webview.borrow_mut() = None;
        window.setContentView(None);
        window.orderOut(None);
        window.close();

        if !crate::intro::is_open() {
            let pool_sel = objc2::sel!(_terminateAllWebContentProcesses);
            if pool.class().responds_to(pool_sel) {
                let _: () = unsafe { msg_send![&*pool, _terminateAllWebContentProcesses] };
            }
            let net_sel = objc2::sel!(_terminateNetworkProcess);
            if store.class().responds_to(net_sel) {
                let _: () = unsafe { msg_send![&*store, _terminateNetworkProcess] };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn tmp_dir(tag: &str) -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "mica-updater-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, AtomicOrdering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn semver_parsing_and_comparison() {
        assert!(is_newer_version("v1.0.1", "1.0.0"));
        assert!(is_newer_version("1.2.0", "1.1.9"));
        assert!(is_newer_version("2.0.0", "1.99.99"));
        assert!(is_newer_version("V0.1.1", "0.1.0"));
        assert!(is_newer_version("1.0.0", "1.0.0-rc.1"));
        assert!(is_newer_version("1.0.0-beta.2", "1.0.0-beta.1"));
        assert!(is_newer_version("1.0.0-beta", "1.0.0-alpha.1"));
        assert!(is_newer_version("1.0.0-10", "1.0.0-2"));
        assert!(is_newer_version("1.0.0-alpha", "1.0.0-1"));

        assert!(!is_newer_version("1.0.0", "1.0.0"));
        assert!(!is_newer_version("v1.0.0+20261219", "1.0.0+1"));
        assert!(!is_newer_version("0.0.9", "0.1.0"));
        assert!(!is_newer_version("1.0.0-rc.1", "1.0.0"));

        for bad in [
            "", "v", "1.0", "1.0.x", "1.0.0-", "1.0.0+", "01.0.0", "1.0.0.1",
        ] {
            assert_eq!(SemVer::parse(bad), None, "should reject {bad:?}");
        }
    }

    #[test]
    fn trusted_release_urls_allow_only_github_https() {
        for ok in [
            LATEST_RELEASE_URL,
            "https://github.com/mica-app/mica/releases/download/v1.0.1/Mica.dmg",
            "https://objects.githubusercontent.com/github-production-release-asset/123",
            "https://release-assets.githubusercontent.com/asset.dmg",
        ] {
            assert!(is_trusted_release_url(ok), "expected allowed: {ok}");
        }
        for bad in [
            "http://api.github.com/repos/mica-app/mica/releases/latest",
            "https://api.github.com/repos/other/repo/releases/latest",
            "https://github.com/other/repo/releases/download/v1.0.1/Mica.dmg",
            "https://github.com/mica-app/mica-other/releases/download/v1.0.1/Mica.dmg",
            "https://github.com:8443/mica-app/mica/releases/latest",
            "https://user@github.com/mica-app/mica/releases/latest",
            "https://github.com.evil.example/mica-app/mica/Mica.dmg",
            "https://githubusercontent.com.evil.example/Mica.dmg",
            "https://notgithub.com/mica-app/mica/Mica.dmg",
            "https://github.com\\@evil.example/mica-app/mica/",
            "file:///tmp/Mica.dmg",
            "",
        ] {
            assert!(!is_trusted_release_url(bad), "expected rejected: {bad}");
        }
    }

    #[test]
    fn parses_release_assets_and_prefers_arch() {
        let json = br#"{
          "tag_name": "v1.2.0",
          "draft": false,
          "prerelease": false,
          "assets": [
            {
              "name": "Mica-1.2.0-x86_64.dmg",
              "browser_download_url": "https://github.com/mica-app/mica/releases/download/v1.2.0/Mica-1.2.0-x86_64.dmg",
              "size": 7000000
            },
            {
              "name": "Mica-1.2.0-arm64.dmg",
              "browser_download_url": "https://github.com/mica-app/mica/releases/download/v1.2.0/Mica-1.2.0-arm64.dmg",
              "size": 6800000
            },
            {
              "name": "SHA256SUMS.txt",
              "browser_download_url": "https://github.com/mica-app/mica/releases/download/v1.2.0/SHA256SUMS.txt",
              "size": 180
            }
          ]
        }"#;
        let arm = parse_latest_release(json, "0.1.0", "aarch64")
            .unwrap()
            .expect("arm release");
        assert_eq!(arm.version_tag, "v1.2.0");
        assert_eq!(arm.dmg.name, "Mica-1.2.0-arm64.dmg");
        assert_eq!(arm.dmg.size, Some(6_800_000));
        assert_eq!(
            arm.sha256_sums.as_ref().map(|a| a.name.as_str()),
            Some("SHA256SUMS.txt")
        );

        let intel = parse_latest_release(json, "0.1.0", "x86_64")
            .unwrap()
            .expect("intel release");
        assert_eq!(intel.dmg.name, "Mica-1.2.0-x86_64.dmg");

        // Same or older version yields None.
        assert_eq!(
            parse_latest_release(json, "1.2.0", "aarch64").unwrap(),
            None
        );
        assert_eq!(
            parse_latest_release(json, "1.3.0", "aarch64").unwrap(),
            None
        );
    }

    #[test]
    fn skips_draft_prerelease_or_untrusted_releases() {
        let prerelease = br#"{
          "tag_name": "v2.0.0-rc.1",
          "draft": false,
          "prerelease": true,
          "assets": [
            {"name": "Mica.dmg", "browser_download_url": "https://github.com/mica-app/mica/releases/download/v2.0.0-rc.1/Mica.dmg"}
          ]
        }"#;
        assert_eq!(
            parse_latest_release(prerelease, "1.0.0", "aarch64").unwrap(),
            None
        );

        let untrusted = br#"{
          "tag_name": "v2.0.0",
          "draft": false,
          "prerelease": false,
          "assets": [
            {"name": "Mica.dmg", "browser_download_url": "https://evil.example/Mica.dmg"}
          ]
        }"#;
        assert_eq!(
            parse_latest_release(untrusted, "1.0.0", "aarch64").unwrap(),
            None
        );

        let no_sums = br#"{
          "tag_name": "v2.0.0",
          "draft": false,
          "prerelease": false,
          "assets": [
            {"name": "Mica-universal.dmg", "browser_download_url": "https://github.com/mica-app/mica/releases/download/v2.0.0/Mica-universal.dmg"}
          ]
        }"#;
        let info = parse_latest_release(no_sums, "1.0.0", "aarch64")
            .unwrap()
            .expect("universal dmg without SHA256SUMS");
        assert_eq!(info.dmg.name, "Mica-universal.dmg");
        assert!(info.sha256_sums.is_none());
    }

    #[test]
    fn parses_sha256sums_and_verifies_file() {
        let sums = "\
# Checksums for Mica v1.2.0
malformed-line-without-whitespace
BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD *./Mica-1.2.0-arm64.dmg
e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  empty.dmg
not-a-valid-hash  Mica-bad.dmg
";
        assert_eq!(
            parse_sha256_sums(sums, "Mica-1.2.0-arm64.dmg").as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert_eq!(
            parse_sha256_sums(sums, "empty.dmg").as_deref(),
            Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        );
        assert_eq!(parse_sha256_sums(sums, "Mica-bad.dmg"), None);
        assert_eq!(parse_sha256_sums(sums, "other.dmg"), None);

        let dir = tmp_dir("sha");
        let file = dir.join("Mica-1.2.0-arm64.dmg");
        fs::write(&file, b"abc").unwrap();
        assert!(
            verify_sha256_file(
                &file,
                "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"
            )
            .is_ok()
        );
        assert_eq!(
            verify_sha256_file(
                &file,
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
            ),
            Err(UpdateError::ChecksumMismatch)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_bundle_and_plans_same_dir_staging() {
        assert_eq!(
            bundle_path_from_exe(Path::new("/Applications/Mica.app/Contents/MacOS/mica")),
            Some(PathBuf::from("/Applications/Mica.app"))
        );
        assert_eq!(
            bundle_path_from_exe(Path::new("/tmp/target/debug/mica")),
            None
        );

        let paths = plan_staging_paths(Path::new("/Applications/Mica.app"), 4242).unwrap();
        assert_eq!(
            paths.current_bundle,
            PathBuf::from("/Applications/Mica.app")
        );
        assert_eq!(
            paths.staged_bundle,
            PathBuf::from("/Applications/.Mica.app.staging-4242")
        );
        assert_eq!(
            paths.backup_bundle,
            PathBuf::from("/Applications/.Mica.app.backup-4242")
        );
        assert_eq!(paths.staged_bundle.parent(), paths.current_bundle.parent());
        assert_eq!(
            plan_staging_paths(Path::new("/Applications/Mica"), 1),
            Err(UpdateError::NotBundled)
        );
    }

    #[test]
    fn swap_bundles_atomically_replaces_and_rejects_incomplete_staging() {
        let dir = tmp_dir("swap");
        let app = dir.join("Mica.app");
        let make_bundle = |root: &Path, marker: &str| {
            let macos = root.join("Contents/MacOS");
            fs::create_dir_all(&macos).unwrap();
            fs::write(macos.join("mica"), marker).unwrap();
        };
        make_bundle(&app, "v1");

        let paths = plan_staging_paths(&app, 77).unwrap();
        // Incomplete staging (missing Contents/MacOS/mica) leaves current bundle untouched.
        fs::create_dir_all(&paths.staged_bundle).unwrap();
        assert!(matches!(swap_bundles(&paths), Err(UpdateError::Install(_))));
        assert_eq!(
            fs::read_to_string(app.join("Contents/MacOS/mica")).unwrap(),
            "v1"
        );

        // Complete staging swaps cleanly and removes backup.
        make_bundle(&paths.staged_bundle, "v2");
        swap_bundles(&paths).unwrap();
        assert_eq!(
            fs::read_to_string(app.join("Contents/MacOS/mica")).unwrap(),
            "v2"
        );
        assert!(!paths.staged_bundle.exists());
        assert!(!paths.backup_bundle.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_bundles_rolls_back_on_second_rename_failure() {
        let dir = tmp_dir("rollback");
        let app = dir.join("Mica.app");
        let make_bundle = |root: &Path, marker: &str| {
            let macos = root.join("Contents/MacOS");
            fs::create_dir_all(&macos).unwrap();
            fs::write(macos.join("mica"), marker).unwrap();
        };
        make_bundle(&app, "v1");
        let paths = plan_staging_paths(&app, 88).unwrap();
        make_bundle(&paths.staged_bundle, "v2");

        let mut calls = 0usize;
        let res = swap_bundles_with(&paths, |from, to| {
            calls += 1;
            if calls == 1 {
                fs::rename(from, to)
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "simulated rename failure",
                ))
            }
        });
        assert!(matches!(res, Err(UpdateError::Install(_))));
        assert_eq!(
            fs::read_to_string(app.join("Contents/MacOS/mica")).unwrap(),
            "v1"
        );
        assert!(!paths.backup_bundle.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    /// Any validly sealed bundle: the test bundles are ad hoc, not signed with Mica's certificate.
    const TEST_REQ: &str = "always";

    #[test]
    fn dmg_mount_verify_stage_and_swap_dry_run() {
        let dir = tmp_dir("dmg-dry-run");
        let src_folder = dir.join("dmg-src");
        let new_app = src_folder.join("Mica.app");
        fs::create_dir_all(new_app.join("Contents/MacOS")).unwrap();
        fs::create_dir_all(new_app.join("Contents/Resources")).unwrap();
        fs::copy("/usr/bin/true", new_app.join("Contents/MacOS/mica")).unwrap();
        fs::write(
            new_app.join("Contents/Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>mica</string>
<key>CFBundleIdentifier</key><string>app.mica.Mica</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>"#,
        )
        .unwrap();
        fs::write(new_app.join("Contents/Resources/marker.txt"), "v2-marker").unwrap();

        let sign = std::process::Command::new("/usr/bin/codesign")
            .args([
                "--force",
                "--options",
                "runtime",
                "--timestamp=none",
                "-s",
                "-",
            ])
            .arg(&new_app)
            .status()
            .expect("codesign test app");
        assert!(sign.success(), "codesign test bundle must succeed");

        let dmg_path = dir.join("Mica-1.2.0-arm64.dmg");
        let create = std::process::Command::new("/usr/bin/hdiutil")
            .args(["create", "-quiet", "-volname", "MicaTest", "-srcfolder"])
            .arg(&src_folder)
            .args(["-ov", "-format", "UDZO"])
            .arg(&dmg_path)
            .status()
            .expect("hdiutil create");
        assert!(create.success(), "hdiutil create must succeed");

        let digest = sha256_file(&dmg_path).unwrap();
        let installed_dir = dir.join("Applications");
        let installed_app = installed_dir.join("Mica.app");
        fs::create_dir_all(installed_app.join("Contents/MacOS")).unwrap();
        fs::write(installed_app.join("Contents/MacOS/mica"), "v1-binary").unwrap();

        let mut refused = WorkDir::new("dry-run-refused").unwrap();
        let refused_res = stage_and_swap_dmg(
            &mut refused,
            &dmg_path,
            Some(&digest),
            &installed_app,
            "v1.2.0",
            MICA_REQUIREMENT,
            &AtomicBool::new(false),
            &|_, _, _, _, _| {},
        );
        assert!(
            matches!(refused_res, Err(UpdateError::Install(_))),
            "an app not signed with Mica's certificate must be refused"
        );
        drop(refused); // detaches its image
        assert_eq!(
            fs::read_to_string(installed_app.join("Contents/MacOS/mica")).unwrap(),
            "v1-binary"
        );

        let mut work = WorkDir::new("dry-run").unwrap();
        let cancel = AtomicBool::new(false);
        stage_and_swap_dmg(
            &mut work,
            &dmg_path,
            Some(&digest),
            &installed_app,
            "v1.2.0",
            TEST_REQ,
            &cancel,
            &|_, _, _, _, _| {},
        )
        .unwrap();

        assert_eq!(
            fs::read_to_string(installed_app.join("Contents/Resources/marker.txt")).unwrap(),
            "v2-marker"
        );
        assert!(installed_app.join("Contents/Info.plist").is_file());
        drop(work);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn dmg_rejects_unsigned_app_bundle() {
        let dir = tmp_dir("dmg-unsigned");
        let src_folder = dir.join("dmg-src");
        let new_app = src_folder.join("Mica.app");
        fs::create_dir_all(new_app.join("Contents/MacOS")).unwrap();
        fs::write(new_app.join("Contents/MacOS/mica"), "unsigned-v2").unwrap();

        let dmg_path = dir.join("Mica-1.2.0-unsigned.dmg");
        let create = std::process::Command::new("/usr/bin/hdiutil")
            .args(["create", "-quiet", "-volname", "MicaUnsigned", "-srcfolder"])
            .arg(&src_folder)
            .args(["-ov", "-format", "UDZO"])
            .arg(&dmg_path)
            .status()
            .expect("hdiutil create");
        assert!(create.success());

        let installed_app = dir.join("Applications/Mica.app");
        fs::create_dir_all(installed_app.join("Contents/MacOS")).unwrap();
        fs::write(installed_app.join("Contents/MacOS/mica"), "v1-binary").unwrap();

        let mut work = WorkDir::new("unsigned").unwrap();
        let cancel = AtomicBool::new(false);
        let res = stage_and_swap_dmg(
            &mut work,
            &dmg_path,
            None,
            &installed_app,
            "v1.2.0",
            TEST_REQ,
            &cancel,
            &|_, _, _, _, _| {},
        );
        assert!(matches!(res, Err(UpdateError::Install(_))));
        assert_eq!(
            fs::read_to_string(installed_app.join("Contents/MacOS/mica")).unwrap(),
            "v1-binary"
        );
        drop(work);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ui_message_and_progress_helpers() {
        assert_eq!(parse_message(r#"{"type":"skip"}"#), Ok(UiMessage::Skip));
        assert_eq!(
            parse_message(r#"{"type":"openNow"}"#),
            Ok(UiMessage::OpenNow)
        );
        assert_eq!(parse_message("bad"), Err(MessageError::Json));
        assert_eq!(
            parse_message(r#"{"type":"other"}"#),
            Err(MessageError::UnknownType)
        );

        assert_eq!(
            format_progress_bytes(3 * 1024 * 1024, Some(6 * 1024 * 1024)),
            (50, "3.0 MB of 6.0 MB".into())
        );
        assert_eq!(
            format_progress_bytes(2 * 1024 * 1024, None),
            (0, "2.0 MB downloaded".into())
        );
        assert!(should_skip_check(), "tests must never hit GitHub");
    }

    #[test]
    fn block_list_is_valid_json_with_file_exception() {
        let v: Value = serde_json::from_str(BLOCK_ALL_BUT_FILE).unwrap();
        assert_eq!(v[0]["action"]["type"], "block");
        assert_eq!(v[1]["action"]["type"], "ignore-previous-rules");
    }
}
