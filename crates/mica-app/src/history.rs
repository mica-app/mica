//! History as the prototype draws it: videos grouped under day headings, with a 320 pt
//! side panel to search, pause and clear (DESIGN.md §4 layout, plan §4 `HistoryVC`).

use mica_store::HistoryRow;
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly, sel};
use objc2_app_kit::*;
use objc2_foundation::{NSDate, NSDateFormatter, NSString, NSTimeZone};

use crate::state;
use crate::theme::*;
use crate::ui::{Delegate, FlipView, flip, label, pill_button, rect, wrapping};

const PANEL_W: f64 = 320.0;

pub(crate) struct HistoryViews {
    doc: Retained<FlipView>,
    /// Day headings and rows, in order; `true` marks a heading.
    list: Vec<(bool, Retained<NSView>)>,
    panel: Vec<Retained<NSView>>,
}

/// Days since 1970 in local time, for grouping.
fn local_day(ms: i64, offset_s: i64) -> i64 {
    (ms / 1000 + offset_s).div_euclid(86_400)
}

fn heading(day: i64, today: i64, ms: i64) -> String {
    match today - day {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => {
            let f = NSDateFormatter::new();
            f.setDateFormat(Some(&NSString::from_str("EEEE d MMMM")));
            let d = NSDate::dateWithTimeIntervalSince1970(ms as f64 / 1000.0);
            f.stringFromDate(&d).to_string()
        }
    }
}

impl Delegate {
    /// Load and show History; `query` searches titles and channels.
    pub(crate) fn show_history(&self, query: Option<String>) {
        let generation = self.ivars().generation.get();
        state::with_store(
            move |s| match &query {
                Some(q) if !q.trim().is_empty() => s.search_history_entries(q, 300),
                _ => s.history(300),
            },
            move |d, r| {
                if generation != d.ivars().generation.get() {
                    return;
                }
                match r {
                    Some(rows) => d.build_history(rows),
                    None => d.show_status("Couldn't read your history. Try again.", true),
                }
            },
        );
    }

    fn build_history(&self, rows: Vec<HistoryRow>) {
        let mtm = self.mtm();
        let t = self.target();
        let doc = flip(mtm, Some(pal().bg), 0.0);
        let mut list: Vec<(bool, Retained<NSView>)> = Vec::new();
        let offset = NSTimeZone::localTimeZone().secondsFromGMT() as i64;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let today = local_day(now, offset);
        let mut last_day = None;
        for h in &rows {
            let day = local_day(h.watched_at, offset);
            if last_day != Some(day) {
                last_day = Some(day);
                let l = label(
                    mtm,
                    &heading(day, today, h.watched_at),
                    18.0,
                    true,
                    pal().ink,
                );
                list.push((true, crate::ui::retained_view(&l)));
            }
            let row = self.up_next_row(&crate::pages::item_from_history(h));
            list.push((false, crate::ui::retained_view(&row)));
        }
        let paused = state::get::<mica_core::settings::HistoryPaused>();
        let title = label(mtm, "History", 24.0, true, pal().ink);
        let search = NSSearchField::new(mtm);
        search.setPlaceholderString(Some(&NSString::from_str("Search watch history")));
        search.setAccessibilityLabel(Some(&NSString::from_str("Search watch history")));
        // SAFETY: the delegate outlives the field; `historySearch:` is one of its methods.
        unsafe {
            search.setTarget(t);
            search.setAction(Some(sel!(historySearch:)));
        }
        let pause = pill_button(
            mtm,
            if paused {
                "Turn history on"
            } else {
                "Pause history"
            },
            t,
            sel!(toggleHistoryPause:),
            false,
        );
        let clear = pill_button(
            mtm,
            "Clear all watch history",
            t,
            sel!(clearHistory:),
            false,
        );
        let note = wrapping(
            mtm,
            if paused {
                "History is paused: videos you open are not saved."
            } else if rows.is_empty() {
                "Videos you open appear here."
            } else {
                "History stays on this Mac."
            },
            13.0,
            false,
            pal().mute,
            0,
        );
        let panel: Vec<Retained<NSView>> = vec![
            crate::ui::retained_view(&title),
            crate::ui::retained_view(&search),
            crate::ui::retained_view(&pause),
            crate::ui::retained_view(&clear),
            crate::ui::retained_view(&note),
        ];
        for (_, v) in &list {
            doc.addSubview(v);
        }
        for v in &panel {
            doc.addSubview(v);
        }
        let v = self.views();
        v.scroll.setHidden(true);
        v.watch_scroll.setDocumentView(Some(&doc));
        v.watch_scroll.setHidden(false);
        *self.ivars().history.borrow_mut() = Some(HistoryViews { doc, list, panel });
        self.layout_history();
        self.show_status("", false);
    }

    pub(crate) fn layout_history(&self) {
        let guard = self.ivars().history.borrow();
        let Some(h) = guard.as_ref() else { return };
        let width = self.views().watch_scroll.contentSize().width;
        let two = width >= 900.0;
        let list_w = if two {
            width - 3.0 * PAD - PANEL_W
        } else {
            width - 2.0 * PAD
        };
        let (px, mut py) = if two {
            (width - PAD - PANEL_W, 24.0)
        } else {
            (PAD, 24.0)
        };
        let pw = if two { PANEL_W } else { list_w };
        for (i, v) in h.panel.iter().enumerate() {
            let hgt = match i {
                0 => 32.0,
                1 => 28.0,
                2 | 3 => 36.0,
                _ => crate::ui::text_height(v, pw).max(18.0),
            };
            let w = if matches!(i, 2 | 3) {
                v.downcast_ref::<NSButton>()
                    .map_or(pw, |b| b.attributedTitle().size().width.ceil() + 32.0)
            } else {
                pw
            };
            v.setFrame(rect(px, py, w, hgt));
            py += hgt + 12.0;
        }
        let mut y = if two { 24.0 } else { py + 16.0 };
        for (is_head, v) in &h.list {
            if *is_head {
                y += 8.0;
                v.setFrame(rect(PAD, y, list_w, 26.0));
                y += 34.0;
            } else {
                let hgt = crate::watch::layout_up_next_row(v, list_w.min(720.0));
                v.setFrame(rect(PAD, y, list_w.min(720.0), hgt));
                y += hgt + 12.0;
            }
        }
        h.doc.setFrame(rect(0.0, 0.0, width, y.max(py) + 40.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_split_at_local_midnight() {
        let ist = 19_800; // UTC+5:30
        let just_before = (86_400 - ist - 1) * 1000; // 23:59:59 local on day 0
        let just_after = (86_400 - ist) * 1000; // 00:00 local on day 1
        assert_eq!(local_day(just_before, ist), 0);
        assert_eq!(local_day(just_after, ist), 1);
    }
}
