//! The app's persistent state: the SQLite store (mica-store), typed settings and the
//! network policy (mica-core). Opened once at launch; store calls run on the blocking
//! pool, never on the main thread (plan §3).

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use mica_core::settings::{MemoryBackend, Setting};
use mica_core::{Http, Settings};
use mica_store::{Store, StoreError, StoreSettings};

use crate::ui::Delegate;

static STORE: OnceLock<Option<Arc<Store>>> = OnceLock::new();
static SETTINGS: OnceLock<Settings> = OnceLock::new();
static HTTP: OnceLock<Option<Http>> = OnceLock::new();

/// `~/Library/Application Support/Mica` (the sandbox container's copy once sandboxed).
fn data_dir() -> Option<PathBuf> {
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    if let Some(d) = std::env::var_os("MICA_DATA_DIR") {
        return Some(PathBuf::from(d));
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/Mica"))
}

/// Open the store and settings. Without a store Mica still runs, with settings in
/// memory and nothing saved; the reason is logged once.
pub fn init() {
    let store = STORE.get_or_init(|| {
        let dir = data_dir()?;
        if let Err(e) = std::fs::create_dir_all(&dir) {
            eprintln!("mica: data folder: {}", e.kind());
            return None;
        }
        Store::open(&dir.join("mica.sqlite"))
            .inspect_err(|e| eprintln!("mica: database: {}", store_kind(e)))
            .ok()
            .map(Arc::new)
    });
    SETTINGS.get_or_init(|| match store {
        Some(s) => Settings::new(StoreSettings(s.clone())),
        None => Settings::new(MemoryBackend::default()),
    });
    if let Some(h) = http() {
        h.policy().follow(settings());
    }
}

pub fn settings() -> &'static Settings {
    SETTINGS.get_or_init(|| Settings::new(MemoryBackend::default()))
}

pub fn get<S: Setting>() -> S::Value {
    settings().get::<S>()
}

/// The network client for everything outside mica-yt (online search suggestions);
/// its host policy follows the settings.
pub fn http() -> Option<&'static Http> {
    HTTP.get_or_init(|| {
        Http::new()
            .inspect_err(|_| eprintln!("mica: network client did not start"))
            .ok()
    })
    .as_ref()
}

fn store_kind(e: &StoreError) -> &'static str {
    match e {
        StoreError::NewerVersion { .. } => "made by a newer Mica",
        _ => "could not be opened",
    }
}

/// Run `f` against the store on the blocking pool, then `done` on the main thread with
/// its result (`None` if there is no store or it failed; failures are logged).
pub fn with_store<R: Send + 'static>(
    f: impl FnOnce(&Store) -> Result<R, StoreError> + Send + 'static,
    done: impl FnOnce(&Delegate, Option<R>) + Send + 'static,
) {
    let Some(s) = STORE.get().and_then(Option::as_ref).cloned() else {
        crate::on_main(move |d| done(d, None));
        return;
    };
    crate::runtime().spawn(async move {
        let r = tokio::task::spawn_blocking(move || f(&s)).await;
        let r = match r {
            Ok(Ok(v)) => Some(v),
            Ok(Err(e)) => {
                eprintln!("mica: database: {}", store_kind(&e));
                None
            }
            Err(_) => None,
        };
        crate::on_main(move |d| done(d, r));
    });
}

/// Fire-and-forget store write.
pub fn write(f: impl FnOnce(&Store) -> Result<(), StoreError> + Send + 'static) {
    with_store(f, |_, _| {});
}

/// Read synchronously on the calling thread: only for small indexed lookups that must
/// answer before the next keystroke (search suggestions). Store reads use their own
/// connection and do not wait for queued writes.
pub fn read_now<R>(f: impl FnOnce(&Store) -> Result<R, StoreError>) -> Option<R> {
    let s = STORE.get().and_then(Option::as_ref)?;
    f(s).ok()
}
