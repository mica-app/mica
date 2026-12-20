//! DeArrow titles and thumbnails (plan §10), only while "Clickbait filter" is on.
//! Cards ask for a video when they are configured (so only visible cards ask); asks are
//! collected for 150 ms and fetched together, 4 at a time. A card never waits: it shows
//! the original until branding arrives, and keeps it on any failure.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use mica_core::addons::{self, Branding};
use mica_core::settings::{ClickbaitFilter, ClickbaitThumbs};

use crate::state;

const BATCH: usize = 24;
const PARALLEL: usize = 4;
const DAY_MS: i64 = 24 * 3600 * 1000;

#[derive(Default)]
struct Book {
    known: HashMap<String, Branding>,
    queued: Vec<String>,
    inflight: HashSet<String>,
    scheduled: bool,
}

thread_local!(static BOOK: RefCell<Book> = RefCell::new(Book::default()));

/// A profile switch: what was asked for in the profile left (and what is queued) goes.
pub(crate) fn reset() {
    BOOK.with_borrow_mut(|b| *b = Book::default());
}

#[cfg(test)]
pub(crate) fn test_fill() {
    BOOK.with_borrow_mut(|b| b.queued.push("a".into()));
}

#[cfg(test)]
pub(crate) fn test_holds() -> bool {
    BOOK.with_borrow(|b| !b.queued.is_empty() || !b.known.is_empty())
}

fn enabled() -> bool {
    state::get::<ClickbaitFilter>()
}

fn known(id: &str) -> Option<Branding> {
    if !enabled() {
        return None;
    }
    BOOK.with_borrow(|b| b.known.get(id).cloned())
}

pub(crate) fn title(id: &str) -> Option<String> {
    known(id)?.title
}

/// Only while the pictures switch is on: it sends the full video id.
pub(crate) fn thumb_url(id: &str) -> Option<String> {
    if !state::get::<ClickbaitThumbs>() {
        return None;
    }
    addons::dearrow_thumb_url(id, known(id)?.thumb_time?)
}

/// The image-cache key for a card: its own when DeArrow has a thumbnail, so the original
/// and the replacement never overwrite each other.
pub(crate) fn thumb_key(id: &str) -> String {
    if thumb_url(id).is_some() {
        format!("da:{id}")
    } else {
        id.to_owned()
    }
}

/// A card for `id` is on screen: fetch its branding unless known or already asked for.
pub(crate) fn want(id: &str) {
    if !enabled() || !addons::valid_video_id(id) {
        return;
    }
    let schedule = BOOK.with_borrow_mut(|b| {
        if b.known.contains_key(id) || b.inflight.contains(id) || b.queued.iter().any(|q| q == id) {
            return false;
        }
        b.queued.push(id.to_owned());
        !std::mem::replace(&mut b.scheduled, true)
    });
    if schedule {
        crate::runtime().spawn(async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            crate::on_main(|_| flush());
        });
    }
}

fn flush() {
    let (ids, more) = BOOK.with_borrow_mut(|b| {
        let n = b.queued.len().min(BATCH);
        let ids: Vec<String> = b.queued.drain(..n).collect();
        b.inflight.extend(ids.iter().cloned());
        b.scheduled = !b.queued.is_empty();
        (ids, !b.queued.is_empty())
    });
    if ids.is_empty() || !enabled() {
        BOOK.with_borrow_mut(|b| {
            for id in &ids {
                b.inflight.remove(id);
            }
        });
        return;
    }
    if more {
        crate::runtime().spawn(async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            crate::on_main(|_| flush());
        });
    }
    crate::runtime().spawn(async move {
        let gate = Arc::new(tokio::sync::Semaphore::new(PARALLEL));
        let mut set = tokio::task::JoinSet::new();
        for id in ids.clone() {
            let gate = gate.clone();
            set.spawn(async move {
                let _p = gate.acquire().await.ok()?;
                let url = addons::branding_url(true, &id)?;
                let want = id.clone();
                let body = crate::sponsor::cached(&url, DAY_MS, move |b| {
                    addons::branding_to_json(&want, &addons::parse_branding(b, &want))
                })
                .await?;
                Some((id.clone(), addons::parse_branding(&body, &id)))
            });
        }
        let mut done = Vec::new();
        while let Some(r) = set.join_next().await {
            if let Ok(Some(x)) = r {
                done.push(x);
            }
        }
        crate::on_main(move |d| {
            let changed: Vec<String> = BOOK.with_borrow_mut(|b| {
                for id in &ids {
                    b.inflight.remove(id);
                }
                done.into_iter()
                    .filter(|(_, br)| *br != Branding::default())
                    .map(|(id, br)| {
                        b.known.insert(id.clone(), br);
                        id
                    })
                    .collect()
            });
            // Videos with nothing from DeArrow are asked about again next visit.
            #[cfg(feature = "test-hooks")]
            eprintln!("mica: dearrow branded {} of {}", changed.len(), ids.len());
            if !changed.is_empty() {
                d.apply_branding(&changed);
            }
        });
    });
}
