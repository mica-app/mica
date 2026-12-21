//! YouTube's own caption tracks (the ones in the player response, automatic and manual),
//! drawn by `captions.rs` from our own timed text instead of AVFoundation. Nothing is
//! fetched until a track is picked; with captions off there is no timer.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};

use mica_yt::innertube::CaptionTrack;
use mica_yt::timedtext::{Cue, text_at};
use objc2::rc::Retained;
use objc2_foundation::{NSLocale, NSTimer};

use crate::data;

/// Tracks kept for the last few videos, so a video that comes back from another space
/// still has its list.
const KEEP: usize = 4;
/// How often the line on screen is looked up (a seek shows its line within this).
const TICK_SECS: f64 = 0.1;
/// How long a line of our own ("no sound to caption") stays.
const NOTICE_MS: u32 = 4_000;

thread_local! {
    static OFFERED: RefCell<Vec<(String, Vec<CaptionTrack>)>> = const { RefCell::new(Vec::new()) };
    /// The tracks of the video on screen, in menu order.
    static TRACKS: RefCell<Vec<CaptionTrack>> = const { RefCell::new(Vec::new()) };
    static SELECTED: Cell<Option<usize>> = const { Cell::new(None) };
    static CUES: RefCell<Vec<Cue>> = const { RefCell::new(Vec::new()) };
    /// Lines somebody else keeps adding to (captions made on this Mac, a notice).
    static SHARED: RefCell<Option<Arc<Mutex<Vec<Cue>>>>> = const { RefCell::new(None) };
    static MAC: Cell<bool> = const { Cell::new(false) };
    /// The lines in SHARED are one of our own notices, drawn as they are.
    static NOTICE: Cell<bool> = const { Cell::new(false) };
    static TIMER: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };
    /// Bumped on every pick and on leaving, so a late answer is dropped.
    static EPOCH: Cell<u32> = const { Cell::new(0) };
}

/// The player response of video `id` came in.
pub(crate) fn offer(id: &str, tracks: Vec<CaptionTrack>) {
    OFFERED.with_borrow_mut(|o| {
        o.retain(|(i, _)| i != id);
        o.push((id.to_owned(), tracks));
        if o.len() > KEEP {
            o.remove(0);
        }
    });
}

/// "English, auto": short, because it is also the closed menu's title. The track's own
/// name without YouTube's "(auto-generated)".
fn label(t: &CaptionTrack) -> String {
    let base = t
        .name
        .replace("(auto-generated)", "")
        .trim()
        .trim_end_matches('-')
        .trim()
        .to_owned();
    let base = if base.is_empty() {
        t.language_code.clone()
    } else {
        base
    };
    if t.auto {
        format!("{base}, auto")
    } else {
        base
    }
}

fn preferred_languages() -> Vec<String> {
    NSLocale::preferredLanguages()
        .iter()
        .map(|l| l.to_string().split('-').next().unwrap_or("").to_lowercase())
        .collect()
}

/// Order: the person's languages first, manual before automatic, else as sent.
fn ordered(mut tracks: Vec<CaptionTrack>, prefer: &[String]) -> Vec<CaptionTrack> {
    tracks.sort_by_key(|t| {
        let lang = t
            .language_code
            .split('-')
            .next()
            .unwrap_or("")
            .to_lowercase();
        (!prefer.contains(&lang), t.auto)
    });
    tracks
}

/// The menu entries for video `id` after the `has_stream_tracks` the stream has itself:
/// when it has some, only the automatic ones are added (the stream's cover the manual ones).
pub(crate) fn menu_for(id: &str, has_stream_tracks: bool) -> Vec<String> {
    let offered = OFFERED
        .with_borrow(|o| o.iter().find(|(i, _)| i == id).map(|(_, t)| t.clone()))
        .unwrap_or_default();
    let tracks: Vec<CaptionTrack> = offered
        .into_iter()
        .filter(|t| t.auto || !has_stream_tracks)
        .collect();
    let tracks = ordered(tracks, &preferred_languages());
    let names = tracks.iter().map(label).collect();
    TRACKS.set(tracks);
    names
}

pub(crate) fn count() -> usize {
    TRACKS.with_borrow(Vec::len)
}

pub(crate) fn selected() -> Option<usize> {
    SELECTED.get()
}

/// Show YouTube's track `i` (`None`: stop showing one).
pub(crate) fn pick(i: Option<usize>) {
    stop();
    let Some(track) = i.and_then(|i| TRACKS.with_borrow(|t| t.get(i).cloned())) else {
        return;
    };
    SELECTED.set(i);
    let epoch = EPOCH.get();
    crate::runtime().spawn(async move {
        let r = data::caption_cues(&track).await;
        crate::on_main(move |_| {
            apply_cues(epoch, r);
        });
    });
}

fn apply_cues(epoch: u32, r: Result<Vec<Cue>, mica_yt::YtError>) {
    if EPOCH.get() != epoch || SELECTED.get().is_none() {
        return;
    }
    match r {
        Ok(c) => {
            CUES.set(c);
            start_timer();
            tick();
        }
        Err(_) => {
            eprintln!("mica: captions could not be loaded");
            stop();
            crate::playback::show_captions();
        }
    }
}

/// A short line of our own over the picture ("could not load"), gone after a few seconds.
pub(crate) fn notice(text: &str) {
    let now = (crate::playback::position().unwrap_or(0.0) * 1000.0) as u32;
    let cue = Cue {
        start_ms: now,
        end_ms: now + NOTICE_MS,
        text: text.into(),
    };
    SELECTED.set(None);
    CUES.take();
    SHARED.set(Some(Arc::new(Mutex::new(vec![cue]))));
    MAC.set(false);
    NOTICE.set(true);
    start_timer();
    tick();
}

/// Draw the lines in `cues`, which the caller goes on filling. `mac`: they come from
/// `macsub`, which wants the playhead.
pub(crate) fn show_shared(cues: Arc<Mutex<Vec<Cue>>>, mac: bool) {
    stop();
    SHARED.set(Some(cues));
    MAC.set(mac);
    start_timer();
    tick();
}

/// `macsub` is done with its lines.
pub(crate) fn release_shared() {
    if SELECTED.get().is_none() {
        stop();
    } else {
        SHARED.take();
        MAC.set(false);
    }
}

/// The language the video's own automatic captions were made from: what is spoken in it.
pub(crate) fn spoken_language(id: &str) -> Option<String> {
    OFFERED.with_borrow(|o| {
        o.iter()
            .find(|(i, _)| i == id)?
            .1
            .iter()
            .find(|t| t.auto)
            .map(|t| t.language_code.clone())
    })
}

fn start_timer() {
    if TIMER.with_borrow(Option::is_some) {
        return;
    }
    let block = block2::RcBlock::new(|_t: NonNull<NSTimer>| crate::guard(tick));
    // SAFETY: the block only touches main-thread state.
    let t =
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(TICK_SECS, true, &block) };
    TIMER.set(Some(t));
}

fn tick() {
    let shared = SHARED.with_borrow(Clone::clone);
    if SELECTED.get().is_none() && shared.is_none() {
        stop();
        return;
    }
    let Some(pos) = crate::playback::position() else {
        return;
    };
    let t = (pos * 1000.0) as u32;
    let text = match shared {
        Some(c) => {
            let c = c.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            crate::translate::ahead(&c, t);
            text_at(&c, t)
        }
        None => CUES.with_borrow(|c| {
            crate::translate::ahead(c, t);
            text_at(c, t)
        }),
    };
    if MAC.get() {
        crate::macsub::position(pos);
    }
    #[cfg(feature = "test-hooks")]
    if std::env::var_os("MICA_TEST_CAPLOG").is_some() {
        thread_local!(static LAST: RefCell<String> = const { RefCell::new(String::new()) });
        LAST.with_borrow_mut(|l| {
            if *l != text {
                eprintln!("captions at {pos:.1}s: {}", text.replace('\n', " | "));
                l.clone_from(&text);
            }
        });
    }
    if NOTICE.get() {
        crate::captions::set_text_raw(text);
    } else {
        crate::captions::set_text(text);
    }
}

/// The lines now behind the captions (YouTube's track or the ones made on this Mac).
pub(crate) fn lines() -> Option<Vec<Cue>> {
    if NOTICE.get() {
        return None;
    }
    if let Some(c) = SHARED.with_borrow(Clone::clone) {
        return Some(
            c.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        );
    }
    SELECTED.get().map(|_| CUES.with_borrow(Clone::clone))
}

/// Which lines [`lines`] gives: changes when the person picks other captions.
pub(crate) fn source_key() -> (Option<usize>, bool, bool) {
    (
        SELECTED.get(),
        MAC.get(),
        SHARED.with_borrow(Option::is_some),
    )
}

/// The language of the captions on screen (YouTube's track, or the one made on this Mac).
pub(crate) fn shown_language() -> Option<String> {
    if MAC.get() {
        return crate::macsub::language();
    }
    let i = SELECTED.get()?;
    TRACKS.with_borrow(|t| t.get(i).map(|t| t.language_code.clone()))
}

/// The track a transcript is made from when no captions are on: the best of what the video
/// offers (the person's language first, manual before automatic).
pub(crate) fn transcript_track(id: &str) -> Option<CaptionTrack> {
    let offered = OFFERED
        .with_borrow(|o| o.iter().find(|(i, _)| i == id).map(|(_, t)| t.clone()))
        .unwrap_or_default();
    ordered(offered, &preferred_languages()).into_iter().next()
}

/// Timer, lines and pick gone; the tracks stay for the menu.
fn stop() {
    EPOCH.set(EPOCH.get().wrapping_add(1));
    SELECTED.set(None);
    CUES.take();
    SHARED.take();
    MAC.set(false);
    NOTICE.set(false);
    if let Some(t) = TIMER.take() {
        t.invalidate();
    }
    crate::captions::set_text(String::new());
}

/// Leaving the video.
pub(crate) fn clear() {
    stop();
    TRACKS.take();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(lang: &str, name: &str, auto: bool) -> CaptionTrack {
        CaptionTrack {
            base_url: String::new(),
            language_code: lang.into(),
            name: name.into(),
            auto,
        }
    }

    #[test]
    fn automatic_tracks_are_marked_and_named_plainly() {
        assert_eq!(
            label(&t("en", "English (auto-generated)", true)),
            "English, auto"
        );
        assert_eq!(label(&t("ko", "Korean - ", true)), "Korean, auto");
        assert_eq!(label(&t("de-DE", "German", false)), "German");
        assert_eq!(label(&t("hi", "", false)), "hi");
    }

    #[test]
    fn the_persons_language_comes_first_and_manual_before_automatic() {
        let v = ordered(
            vec![
                t("ja", "J", false),
                t("en", "E auto", true),
                t("en", "E", false),
                t("hi-IN", "H", false),
            ],
            &["en".to_string()],
        );
        let langs: Vec<_> = v
            .iter()
            .map(|x| (x.language_code.as_str(), x.auto))
            .collect();
        assert_eq!(
            langs,
            [("en", false), ("en", true), ("ja", false), ("hi-IN", false)]
        );
    }

    #[test]
    fn failed_load_clears_selection_and_leaves_no_error_cue() {
        crate::captions::set_text("Old caption".into());
        let epoch = EPOCH.get();
        SELECTED.set(Some(0));
        apply_cues(epoch, Err(mica_yt::YtError::Http(403)));
        assert_eq!(selected(), None);
        assert!(CUES.with_borrow(Vec::is_empty));
        assert!(crate::captions::is_text_empty_for_test());
    }

    #[test]
    fn stop_clears_text_even_without_active_timer() {
        TIMER.take();
        SELECTED.set(Some(1));
        CUES.set(vec![Cue {
            start_ms: 0,
            end_ms: 5000,
            text: "Lingering".into(),
        }]);
        crate::captions::set_text("Lingering".into());
        stop();
        assert_eq!(selected(), None);
        assert!(CUES.with_borrow(Vec::is_empty));
        assert!(crate::captions::is_text_empty_for_test());
    }
}
