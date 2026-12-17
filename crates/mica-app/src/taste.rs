//! What Home learned from the watch history, kept on this Mac only: the profile (a few
//! hundred KB at most) lives in the database, is rebuilt in the background after an import or
//! at start when it is missing, and moves with every video watched. With "Home follows what
//! you watch" off, in a private session, or with history paused, nothing is computed and
//! nothing is used; clearing history clears it.

use std::sync::{Arc, Mutex};

use mica_core::taste::{self, Builder, Cand, Scorer, Taste};
use mica_store::{Store, VideoRow};
use mica_yt::feed::VideoItem;

use crate::state;

pub(crate) struct Loaded {
    pub taste: Taste,
    pub scorer: Scorer,
}

static CACHE: Mutex<Option<Arc<Loaded>>> = Mutex::new(None);
/// One build or update at a time.
static WORK: Mutex<()> = Mutex::new(());

/// Watches read when the profile is built from scratch (the newest of them).
const BUILD_FROM: usize = 40_000;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub(crate) fn enabled() -> bool {
    state::get::<mica_core::settings::HomeFollows>() && state::may_remember()
}

fn set(t: Option<Taste>) {
    let loaded = t.map(|taste| {
        let scorer = Scorer::new(&taste);
        Arc::new(Loaded { taste, scorer })
    });
    *CACHE.lock().unwrap_or_else(|p| p.into_inner()) = loaded;
}

/// The profile to use now, or `None` (switched off, private, paused, or too little history).
pub(crate) fn current() -> Option<Arc<Loaded>> {
    if !enabled() {
        return None;
    }
    CACHE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .filter(|l| l.taste.is_usable())
}

fn build(store: &Store) -> Result<Taste, mica_store::StoreError> {
    let b = std::cell::RefCell::new(Builder::new(now_ms()));
    store.taste_inputs(
        BUILD_FROM,
        |w| {
            b.borrow_mut().watch(
                &w.video_id,
                &w.channel,
                &w.title,
                w.at,
                taste::watch_weight(w.seconds_watched, w.duration_s, w.music),
            );
            true
        },
        |q, at| b.borrow_mut().search(&q, at),
    )?;
    Ok(b.into_inner().finish())
}

/// Rebuild from the database in the background; `done` runs on the main thread after.
pub(crate) fn rebuild(done: impl FnOnce(&crate::ui::Delegate) + Send + 'static) {
    if !enabled() {
        return;
    }
    let Some(store) = crate::startup::store().cloned() else {
        return;
    };
    crate::runtime().spawn(async move {
        let t = tokio::task::spawn_blocking(move || {
            let _w = WORK.lock().unwrap_or_else(|p| p.into_inner());
            let t = build(&store)
                .inspect_err(|e| eprintln!("mica: taste: {e}"))
                .ok()?;
            store.taste_save(&t.to_json()).ok()?;
            Some(t)
        })
        .await
        .ok()
        .flatten();
        if let Some(t) = t {
            set(Some(t));
            crate::on_main(done);
        }
    });
}

/// At start: read the stored profile; with none, build one if there is history.
pub(crate) fn load_at_start() {
    let Some(store) = crate::startup::store().cloned() else {
        return;
    };
    if !state::get::<mica_core::settings::HomeFollows>() {
        // Off means nothing is kept.
        crate::runtime().spawn_blocking(move || {
            let _ = store.taste_clear();
        });
        return;
    }
    crate::runtime().spawn(async move {
        let stored = tokio::task::spawn_blocking({
            let store = store.clone();
            move || store.taste_load().ok().flatten()
        })
        .await
        .ok()
        .flatten()
        .and_then(|j| Taste::from_json(&j));
        match stored {
            Some(t) => {
                set(Some(t));
                crate::on_main(|d| d.home_taste_changed());
            }
            None => crate::on_main(|_| rebuild(|d| d.home_taste_changed())),
        }
    });
}

/// A video was opened: count it now.
pub(crate) fn watched(row: &VideoRow) {
    if !enabled() {
        return;
    }
    let Some(store) = crate::startup::store().cloned() else {
        return;
    };
    let (id, channel, title) = (
        row.id.clone(),
        row.channel_title.clone().unwrap_or_default(),
        row.title.clone(),
    );
    crate::runtime().spawn_blocking(move || {
        let _w = WORK.lock().unwrap_or_else(|p| p.into_inner());
        let Some(cur) = CACHE.lock().unwrap_or_else(|p| p.into_inner()).clone() else {
            return;
        };
        let mut t = cur.taste.clone();
        t.add_watch(&id, &channel, &title, now_ms(), 1.0);
        if store.taste_save(&t.to_json()).is_ok() {
            set(Some(t));
        }
    });
}

/// "Home follows what you watch" went off, or history was cleared: forget it.
pub(crate) fn forget() {
    set(None);
    if let Some(store) = crate::startup::store().cloned() {
        crate::runtime().spawn_blocking(move || {
            let _ = store.taste_clear();
        });
    }
}

fn cand(v: &VideoItem) -> Cand {
    Cand {
        id: v.id.clone(),
        title: v.title.clone(),
        channel: v.channel.clone(),
    }
}

/// `items` in the order the person's taste suggests, with variety; what was just watched
/// is left out. Unchanged when there is no profile.
pub(crate) fn rank_items(items: Vec<VideoItem>) -> Vec<VideoItem> {
    let Some(l) = current() else {
        return items;
    };
    rank_with(&l.scorer, items)
}

pub(crate) fn rank_with(s: &Scorer, items: Vec<VideoItem>) -> Vec<VideoItem> {
    // Placeholders (skeleton cards) and Shorts' empty titles keep their order.
    if items.iter().any(|v| v.id.starts_with("ph:")) {
        return items;
    }
    let c: Vec<Cand> = items.iter().map(cand).collect();
    let order = taste::rank(&c, s);
    let mut slots: Vec<Option<VideoItem>> = items.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| slots[i].take()).collect()
}

/// Category names for Settings > Home, from what the person watches.
pub(crate) fn proposals(have: &[String], never: &[String]) -> Vec<String> {
    current().map_or_else(Vec::new, |l| taste::propose(&l.taste, have, never))
}
