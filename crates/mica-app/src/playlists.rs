//! Playlists that live only on this Mac, saving and removing single videos, and "Not
//! interested". Menus (`ui/ctxmenu.rs`), the video page and the Library all call these;
//! every change reads and writes the store off the main thread and answers with a line
//! that offers Undo for a removal.

use std::cell::RefCell;
use std::collections::HashSet;

use mica_store::{PlaylistRow, VideoRow, WATCH_LATER};
use mica_yt::feed::VideoItem;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSAccessibility, NSAlert, NSAlertFirstButtonReturn, NSTextField};
use objc2_foundation::NSString;

use crate::state;
use crate::ui::{Delegate, Entry, Route, rect};

thread_local! {
    static HIDDEN: RefCell<Option<HashSet<String>>> = const { RefCell::new(None) };
    static QUEUE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// A profile switch: the not-interested list and the queue belong to the profile left.
pub(crate) fn reset() {
    HIDDEN.with_borrow_mut(|h| *h = None);
    QUEUE.with_borrow_mut(Vec::clear);
}

#[cfg(test)]
pub(crate) fn test_fill() {
    HIDDEN.with_borrow_mut(|h| *h = Some(HashSet::from(["a".to_owned()])));
    QUEUE.with_borrow_mut(|q| q.push("a".into()));
}

#[cfg(test)]
pub(crate) fn test_holds() -> bool {
    HIDDEN.with_borrow(Option::is_some) || QUEUE.with_borrow(|q| !q.is_empty())
}

const FAILED: &str = "Couldn't save that. Try again.";

// ---- Not interested ----

fn with_hidden<R>(f: impl FnOnce(&mut HashSet<String>) -> R) -> R {
    HIDDEN.with_borrow_mut(|h| {
        let set = h.get_or_insert_with(|| {
            state::read_now(|s| s.hidden_videos())
                .unwrap_or_default()
                .into_iter()
                .collect()
        });
        f(set)
    })
}

/// Take the videos the person said they are not interested in, and those whose title has
/// one of their filter words, out of a list.
pub(crate) fn drop_hidden(items: &mut Vec<VideoItem>) {
    with_hidden(|h| {
        if !h.is_empty() {
            items.retain(|v| !h.contains(&v.id));
        }
    });
    let words = mica_core::words::Filter::parse(&state::get::<mica_core::settings::WordFilters>());
    if !words.is_empty() {
        items.retain(|v| !words.hides(&v.title));
    }
}

/// The same for Home's lists.
pub(crate) fn drop_hidden_home(i: &mut crate::home::Input) {
    for l in [&mut i.carry_on, &mut i.fresh, &mut i.mix, &mut i.shorts] {
        drop_hidden(l);
    }
    for t in i.topics.iter_mut().chain(i.more.iter_mut()) {
        drop_hidden(&mut t.1);
    }
    for p in &mut i.personal {
        drop_hidden(&mut p.3);
    }
}

pub(crate) fn not_interested(d: &Delegate, v: &VideoItem) {
    let id = v.id.clone();
    with_hidden(|h| h.insert(id.clone()));
    {
        let id = id.clone();
        state::write(move |s| s.hide_video(&id, true));
    }
    d.items_drop(&id);
    d.home_drop_video(&id);
    d.toast_undo(
        "We won't show this video again",
        Box::new(move || {
            with_hidden(|h| h.remove(&id));
            let id2 = id.clone();
            state::with_store(
                move |s| s.hide_video(&id2, false),
                |d, _| d.toast("This video can show up again"),
            );
        }),
    );
}

// ---- Playing a list in order ----

/// The videos a list on screen plays through, in order.
pub(crate) fn set_queue(ids: Vec<String>) {
    QUEUE.with_borrow_mut(|q| *q = ids);
}

/// What follows `id` in the list being played: `Some(next)` while `id` belongs to it
/// (`None` inside means it was the last), `None` for a video from anywhere else, which
/// also ends the list.
pub(crate) fn next_after(id: &str) -> Option<Option<String>> {
    QUEUE.with_borrow_mut(|q| match q.iter().position(|x| x == id) {
        Some(i) => Some(q.get(i + 1).cloned()),
        None => {
            q.clear();
            None
        }
    })
}

/// Opening a card on a saved list plays that list through.
pub(crate) fn note_open(d: &Delegate) {
    if !d.is_saved_list() {
        return;
    }
    let ids = d
        .ivars()
        .items
        .borrow()
        .iter()
        .filter(|v| !v.short)
        .map(|v| v.id.clone())
        .collect();
    set_queue(ids);
}

// ---- Saving ----

pub(crate) fn row_from_item(v: &VideoItem) -> VideoRow {
    VideoRow {
        id: v.id.clone(),
        title: v.title.clone(),
        channel_id: v.channel_id.clone(),
        channel_title: (!v.channel.is_empty()).then(|| v.channel.clone()),
        duration_s: v
            .length
            .as_deref()
            .and_then(crate::home::seconds)
            .map(i64::from),
        views: v.views.clone(),
        is_short: v.short,
        thumb_url: crate::images::thumb_url(&v.id),
        ..Default::default()
    }
}

/// Whether the video is in Watch later (a small indexed read).
pub(crate) fn is_saved(id: &str) -> bool {
    in_lists(id).iter().any(|p| p == WATCH_LATER)
}

fn in_lists(id: &str) -> Vec<String> {
    state::read_now(|s| s.playlists_with(id)).unwrap_or_default()
}

/// Watch later's button: save, or take back.
pub(crate) fn toggle_later(d: &Delegate, v: &VideoRow) {
    if is_saved(&v.id) {
        remove_from(d, WATCH_LATER, "Watch later", &v.id);
    } else {
        add_to(d, WATCH_LATER, "Watch later", v);
    }
}

pub(crate) fn add_to(d: &Delegate, playlist: &str, name: &str, v: &VideoRow) {
    let (pl, name, row) = (playlist.to_owned(), name.to_owned(), v.clone());
    let id = row.id.clone();
    state::with_store(
        move |s| s.add_to_playlist(&pl, &row),
        move |d, r| {
            if r.is_none() {
                return d.toast(FAILED);
            }
            d.toast(&if name == "Watch later" {
                "Saved to Watch later".to_owned()
            } else {
                format!("Added to {name}")
            });
            d.sync_save_pill(&id);
        },
    );
    let _ = d;
}

/// Take a video out of a list and offer to put it back where it was.
pub(crate) fn remove_from(d: &Delegate, playlist: &str, name: &str, video: &str) {
    let (pl, name, vid) = (playlist.to_owned(), name.to_owned(), video.to_owned());
    let (pl2, vid2) = (pl.clone(), vid.clone());
    state::with_store(
        move |s| {
            let at = s
                .playlist_items(&pl)?
                .into_iter()
                .find(|(v, _)| v.id == vid)
                .map_or(1.0, |x| x.1);
            s.remove_from_playlist(&pl, &vid)?;
            Ok(at)
        },
        move |d, r| {
            let Some(at) = r else { return d.toast(FAILED) };
            d.list_changed(&vid2);
            let text = if name == "Watch later" {
                "Removed from Watch later".to_owned()
            } else {
                format!("Removed from {name}")
            };
            d.toast_undo(
                &text,
                Box::new(move || {
                    let vid3 = vid2.clone();
                    state::with_store(
                        move |s| s.restore_to_playlist(&pl2, &vid2, at),
                        move |d, _| d.list_changed(&vid3),
                    );
                }),
            );
        },
    );
    let _ = d;
}

pub(crate) fn remove_from_history(d: &Delegate, video: &str) {
    let vid = video.to_owned();
    let _ = d;
    state::with_store(
        move |s| s.remove_history_video(&vid),
        move |d, r| {
            let Some(rows) = r else {
                return d.toast(FAILED);
            };
            d.history_changed();
            d.toast_undo(
                "Removed from History",
                Box::new(move || {
                    state::with_store(
                        move |s| s.restore_history(&rows),
                        |d, _| d.history_changed(),
                    );
                }),
            );
        },
    );
}

// ---- Making, renaming, deleting ----

/// A name from the person, in a small dialog. Nothing may be borrowed when this runs.
pub(crate) fn ask_name(
    mtm: MainThreadMarker,
    title: &str,
    ok: &str,
    initial: &str,
) -> Option<String> {
    let a = NSAlert::new(mtm);
    a.setMessageText(&NSString::from_str(title));
    a.addButtonWithTitle(&NSString::from_str(ok));
    a.addButtonWithTitle(&NSString::from_str("Cancel"));
    let f = NSTextField::new(mtm);
    f.setFrame(rect(0.0, 0.0, 280.0, 24.0));
    f.setStringValue(&NSString::from_str(initial));
    f.setPlaceholderString(Some(&NSString::from_str("Playlist name")));
    f.setAccessibilityLabel(Some(&NSString::from_str("Playlist name")));
    a.setAccessoryView(Some(&f));
    a.window().setInitialFirstResponder(Some(&f));
    if crate::settings::profiles_card::run_alert(&a) != NSAlertFirstButtonReturn {
        return None;
    }
    let name = f.stringValue().to_string();
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

fn confirm_delete(mtm: MainThreadMarker, name: &str) -> bool {
    let a = NSAlert::new(mtm);
    a.setMessageText(&NSString::from_str(&format!(
        "Delete the playlist \"{name}\"?"
    )));
    a.setInformativeText(&NSString::from_str(
        "The playlist goes. The videos in it stay in History and anywhere else you saved them.",
    ));
    a.addButtonWithTitle(&NSString::from_str("Delete playlist"));
    a.addButtonWithTitle(&NSString::from_str("Cancel"));
    crate::settings::profiles_card::run_alert(&a) == NSAlertFirstButtonReturn
}

/// Ask for a name, make the playlist, and put `first` in it if given.
pub(crate) fn new_playlist(d: &Delegate, first: Option<VideoRow>) {
    let Some(name) = ask_name(d.mtm(), "New playlist", "Create", "") else {
        return;
    };
    let n = name.clone();
    state::with_store(
        move |s| {
            let id = s.create_playlist(&n)?;
            if let Some(v) = &first {
                s.add_to_playlist(&id, v)?;
            }
            Ok((id, first.map(|v| v.id)))
        },
        move |d, r| match r {
            None => d.toast(FAILED),
            Some((_, video)) => {
                d.toast(&if video.is_some() {
                    format!("Added to {name}")
                } else {
                    format!("Made {name}")
                });
                if let Some(v) = video {
                    d.sync_save_pill(&v);
                }
                d.playlists_changed();
            }
        },
    );
}

pub(crate) fn title_of(id: &str) -> Option<String> {
    state::read_now(|s| s.playlists())?
        .into_iter()
        .find(|p| p.id == id)
        .map(|p| p.title)
}

pub(crate) fn rename(d: &Delegate, id: &str) {
    let Some(old) = title_of(id) else { return };
    let Some(name) = ask_name(d.mtm(), "Rename playlist", "Rename", &old) else {
        return;
    };
    let id = id.to_owned();
    state::with_store(
        move |s| s.rename_playlist(&id, &name),
        |d, r| match r {
            Some(()) => {
                d.toast("Renamed");
                d.playlists_changed();
            }
            None => d.toast(FAILED),
        },
    );
}

pub(crate) fn delete(d: &Delegate, id: &str) {
    let Some(name) = title_of(id) else { return };
    if !confirm_delete(d.mtm(), &name) {
        return;
    }
    let id = id.to_owned();
    state::with_store(
        move |s| s.delete_playlist(&id),
        move |d, r| match r {
            Some(()) => {
                d.toast(&format!("Deleted {name}"));
                if matches!(*d.ivars().route.borrow(), Route::Playlist(_)) {
                    d.go_named("Playlists");
                } else {
                    d.playlists_changed();
                }
            }
            None => d.toast(FAILED),
        },
    );
}

// ---- The "Add to playlist" menu ----

/// The person's playlists with a tick on the ones holding the video; choosing one
/// adds or removes it. Then "New playlist...".
pub(crate) fn playlist_entries(v: &VideoRow) -> Vec<Entry> {
    let lists: Vec<PlaylistRow> = state::read_now(|s| s.playlists())
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.id != WATCH_LATER)
        .collect();
    let holding = in_lists(&v.id);
    let mut out: Vec<Entry> = lists
        .into_iter()
        .map(|p| {
            let on = holding.contains(&p.id);
            let (v, id, title) = (v.clone(), p.id, p.title);
            Entry::item(title.clone(), on, move || {
                crate::with_app(|d| {
                    if on {
                        remove_from(d, &id, &title, &v.id);
                    } else {
                        add_to(d, &id, &title, &v);
                    }
                })
            })
        })
        .collect();
    if !out.is_empty() {
        out.push(Entry::Sep);
    }
    let v = v.clone();
    out.push(Entry::item("New playlist…".into(), false, move || {
        crate::with_app(|d| new_playlist(d, Some(v.clone())))
    }));
    out
}

/// Where a dragged item lands: the positions on both sides of the gap at `to`
/// (an index into the list before the item was lifted out).
pub(crate) fn neighbours(positions: &[f64], from: usize, to: usize) -> (Option<f64>, Option<f64>) {
    let mut rest: Vec<f64> = positions.to_vec();
    if from >= rest.len() {
        return (None, None);
    }
    rest.remove(from);
    let at = if to > from { to - 1 } else { to }.min(rest.len());
    (
        at.checked_sub(1).and_then(|i| rest.get(i).copied()),
        rest.get(at).copied(),
    )
}

/// Move the card at `from` to the gap `to` of the playlist on screen.
pub(crate) fn reorder(d: &Delegate, playlist: &str, from: usize, to: usize) {
    let Some(items) = state::read_now(|s| s.playlist_items(playlist)) else {
        return;
    };
    let Some(id) = items.get(from).map(|x| x.0.id.clone()) else {
        return;
    };
    let pos: Vec<f64> = items.iter().map(|x| x.1).collect();
    let (after, before) = neighbours(&pos, from, to);
    let pl = playlist.to_owned();
    state::write(move |s| s.move_in_playlist(&pl, &id, after, before));
    d.items_move(from, to);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drop_lands_between_its_neighbours() {
        let p = [1.0, 2.0, 3.0, 4.0];
        // First card dropped in the gap before the last: between 3 and 4.
        assert_eq!(neighbours(&p, 0, 3), (Some(3.0), Some(4.0)));
        // Last card to the top.
        assert_eq!(neighbours(&p, 3, 0), (None, Some(1.0)));
        // Dropped where it already was: between its old neighbours.
        assert_eq!(neighbours(&p, 1, 1), (Some(1.0), Some(3.0)));
        assert_eq!(neighbours(&p, 1, 2), (Some(1.0), Some(3.0)));
        // To the very end.
        assert_eq!(neighbours(&p, 0, 4), (Some(4.0), None));
        assert_eq!(neighbours(&[], 0, 0), (None, None));
    }

    #[test]
    fn a_list_plays_through_and_ends_when_another_video_opens() {
        set_queue(vec!["a".into(), "b".into(), "c".into()]);
        assert_eq!(next_after("a"), Some(Some("b".into())));
        assert_eq!(next_after("c"), Some(None));
        assert_eq!(next_after("z"), None);
        assert_eq!(next_after("a"), None, "a foreign video ended the list");
    }
}
