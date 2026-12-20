//! Subscriptions by date: each subscribed channel's public RSS file, at most 4 at once,
//! sent without the visitor id, conditional on the last answer, failures backed off by the
//! store. Videos land in `video` and `feed_item`; nothing here knows lengths.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mica_store::{Store, VideoRow};
use mica_yt::innertube::RssFetch;
use mica_yt::rss::RssFeed;

use crate::notify::Alert;
use crate::ui::Delegate;

const PARALLEL: usize = 4;
const BATCH: i64 = 200;

/// What a refresh found.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    /// Videos new and unseen since the last refresh.
    pub new_items: usize,
    /// Channels that could not be read this time.
    pub failed: usize,
}

static RUNNING: AtomicBool = AtomicBool::new(false);

pub(crate) fn rows(feed: &RssFeed) -> Vec<VideoRow> {
    feed.entries
        .iter()
        .map(|e| VideoRow {
            id: e.video_id.clone(),
            title: e.title.clone(),
            channel_id: Some(feed.channel_id.clone()),
            channel_title: Some(feed.channel_title.clone()).filter(|t| !t.is_empty()),
            published_at: Some(e.published.saturating_mul(1000)),
            is_short: e.is_short,
            ..VideoRow::default()
        })
        .collect()
}

/// Refresh every subscription that is due, then call `done` on the main thread. Does
/// nothing (and never calls `done`) if a refresh is already running.
pub fn refresh(done: impl FnOnce(&Delegate, Report) + Send + 'static) {
    let (Some(store), Some(yt)) = (crate::startup::store().cloned(), crate::yt()) else {
        return;
    };
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    crate::runtime().spawn(async move {
        let report = run(&store, &yt.yt).await;
        RUNNING.store(false, Ordering::Release);
        crate::on_main(move |d| done(d, report));
    });
}

async fn run(store: &Arc<Store>, yt: &'static mica_yt::Innertube) -> Report {
    let s = store.clone();
    let due = tokio::task::spawn_blocking(move || s.due_feeds(now_ms(), BATCH))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    let gate = Arc::new(tokio::sync::Semaphore::new(PARALLEL));
    let mut set = tokio::task::JoinSet::new();
    for d in due {
        let (gate, store) = (gate.clone(), store.clone());
        set.spawn(async move {
            let _slot = gate.acquire().await.ok();
            let r = yt
                .get_rss(&d.channel_id, d.etag.as_deref(), d.last_modified.as_deref())
                .await;
            let id = d.channel_id;
            tokio::task::spawn_blocking(move || match r {
                Ok(RssFetch::NotModified) => store.rss_unchanged(&id).map(|()| Some(Vec::new())),
                Ok(RssFetch::Fresh {
                    feed,
                    etag,
                    last_modified,
                }) if feed.channel_id == id => {
                    let rows = rows(&feed);
                    let new =
                        store.put_rss(&id, &rows, etag.as_deref(), last_modified.as_deref())?;
                    Ok(Some(alerts(&rows, &new)))
                }
                _ => store.rss_failed(&id).map(|()| None),
            })
            .await
        });
    }
    let mut report = Report::default();
    let mut found = Vec::new();
    while let Some(r) = set.join_next().await {
        match r {
            Ok(Ok(Ok(Some(new)))) => {
                report.new_items += new.len();
                found.extend(new);
            }
            _ => report.failed += 1,
        }
    }
    crate::notify::post(found);
    report
}

/// The new videos (by id) as alerts, in the feed's order.
fn alerts(rows: &[VideoRow], new: &[String]) -> Vec<Alert> {
    rows.iter()
        .filter(|r| new.contains(&r.id))
        .map(|r| Alert {
            video_id: r.id.clone(),
            channel_id: r.channel_id.clone().unwrap_or_default(),
            channel: r.channel_title.clone().unwrap_or_default(),
            title: r.title.clone(),
        })
        .collect()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mica_yt::rss::RssEntry;

    #[test]
    fn rows_carry_no_length_and_times_in_milliseconds() {
        let feed = RssFeed {
            channel_id: "UCabcdefghijklmnopqrstuv".into(),
            channel_title: "C".into(),
            entries: vec![RssEntry {
                video_id: "dQw4w9WgXcQ".into(),
                title: "T".into(),
                published: 1_797_413_400,
                is_short: true,
            }],
        };
        let r = rows(&feed);
        assert_eq!(r[0].duration_s, None);
        assert_eq!(r[0].published_at, Some(1_797_413_400_000));
        assert!(r[0].is_short);
    }
}
