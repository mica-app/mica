//! Access to the store and settings opened by `startup`, and the network policy
//! (mica-core). Store calls run on the blocking pool, never on the main thread (plan §3),
//! except the tiny reads in [`read_now`].

use std::sync::OnceLock;

use mica_core::settings::Setting;
use mica_core::{Http, Settings};
use mica_store::{Store, StoreError};

use crate::ui::Delegate;

static HTTP: OnceLock<Option<Http>> = OnceLock::new();

/// Re-read the opt-in hosts after a settings change (only if the client exists).
pub fn follow_settings() {
    if let Some(Some(h)) = HTTP.get() {
        h.policy().follow(&settings());
    }
}

pub fn settings() -> std::sync::Arc<Settings> {
    crate::startup::settings()
}

/// The registry's keys with the user's changes on top.
pub fn keymap() -> mica_core::commands::Keymap {
    mica_core::commands::Keymap::from_json(&get::<mica_core::settings::ShortcutOverrides>())
}

pub fn save_keymap(m: &mica_core::commands::Keymap) {
    settings().set::<mica_core::settings::ShortcutOverrides>(m.to_json());
}

/// Whether anything about what the user watches may be stored (see `mica_core::privacy`).
pub fn may_remember() -> bool {
    mica_core::privacy::may_remember(&settings())
}

pub fn get<S: Setting>() -> S::Value {
    settings().get::<S>()
}

/// The network client for everything outside mica-yt (online search suggestions),
/// made on first use so it costs nothing until then; its host policy follows the
/// settings.
pub fn http() -> Option<&'static Http> {
    if crate::lockin::app_locked() {
        return None;
    }
    HTTP.get_or_init(|| {
        let h = Http::new()
            .inspect_err(|_| eprintln!("mica: network client did not start"))
            .ok()?;
        h.policy().follow(&settings());
        Some(h)
    })
    .as_ref()
}

fn store_kind(e: &StoreError) -> &'static str {
    match e {
        StoreError::NewerVersion { .. } => "made by a newer Mica",
        _ => "query failed",
    }
}

/// Run `f` against the store on the blocking pool, then `done` on the main thread with
/// its result (`None` if there is no store or it failed; failures are logged).
pub fn with_store<R: Send + 'static>(
    f: impl FnOnce(&Store) -> Result<R, StoreError> + Send + 'static,
    done: impl FnOnce(&Delegate, Option<R>) + Send + 'static,
) {
    let Some(s) = crate::startup::store() else {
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
            Err(_) => {
                eprintln!("mica: database task failed");
                None
            }
        };
        crate::on_main(move |d| done(d, r));
    });
}

/// Fire-and-forget store write.
pub fn write(f: impl FnOnce(&Store) -> Result<(), StoreError> + Send + 'static) {
    with_store(
        move |s| {
            let r = f(s);
            crate::spotlight::changed();
            r
        },
        |_, _| {},
    );
}

/// Read synchronously on the calling thread: only for small indexed lookups that must
/// answer before the next keystroke (search suggestions). Store reads use their own
/// connection and do not wait for queued writes.
pub fn read_now<R>(f: impl FnOnce(&Store) -> Result<R, StoreError>) -> Option<R> {
    let s = crate::startup::store()?;
    f(&s)
        .inspect_err(|e| eprintln!("mica: database: {}", store_kind(e)))
        .ok()
}
