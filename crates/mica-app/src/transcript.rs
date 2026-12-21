//! The transcript: the caption lines of the video with their times, in a panel of the
//! video page's side column (a tab beside Up next). A search field filters the lines and
//! marks the words; a click on a line seeks there; the line at the playhead is marked and
//! kept in view unless the person scrolled away a moment ago.
//!
//! The lines come from what the captions show (YouTube's track or the ones made on this
//! Mac), else from the best track the video offers, fetched when the panel opens. Nothing
//! exists until the panel is first opened, and it is dropped when the page is left.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::time::{Duration, Instant};

use mica_yt::timedtext::Cue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::guard;
use crate::theme::*;
use crate::ui::{attributed, flip, pill_button, rect};

const TITLE: &str = "Transcript";
const FIELD_H: f64 = 28.0;
const PAD_X: f64 = 10.0;
const PAD_Y: f64 = 5.0;
/// The panel stops following the playhead this long after the person last scrolled.
const FOLLOW_AFTER: Duration = Duration::from_secs(6);

struct Panel {
    root: Retained<NSView>,
    #[cfg(feature = "test-hooks")]
    field: Retained<NSSearchField>,
    table: Retained<NSTableView>,
    scroll: Retained<NSScrollView>,
    note: Retained<NSTextField>,
    make: Retained<NSButton>,
    _target: Retained<Target>,
    timer: Retained<NSTimer>,
    lines: Vec<Cue>,
    /// The lines the search lets through (all of them without a search), as indexes.
    rows: Vec<usize>,
    heights: Vec<f64>,
    heights_for: f64,
    words: Vec<String>,
    /// The line at the playhead.
    current: Option<usize>,
    /// What [`captions_yt::source_key`] said when the lines were taken, if they came from it.
    key: Option<(Option<usize>, bool, bool)>,
    /// The video, and whether its track was asked for already.
    video: String,
    fetched: bool,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
    static USER_SCROLL: Cell<Option<Instant>> = const { Cell::new(None) };
    static OBSERVER: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>> =
        const { RefCell::new(None) };
    /// Bumped when the panel goes, so a late answer is dropped.
    static EPOCH: Cell<u32> = const { Cell::new(0) };
}

// MARK: logic

/// The line at `t_ms`: the last one that has started.
fn current_index(lines: &[Cue], t_ms: u32) -> Option<usize> {
    lines.partition_point(|c| c.start_ms <= t_ms).checked_sub(1)
}

fn query_words(q: &str) -> Vec<String> {
    q.split_whitespace().map(str::to_owned).collect()
}

/// Where every word of `words` is in `text` (ignoring case and accents); `None` when one
/// is missing.
fn matches(text: &str, words: &[String]) -> Option<Vec<NSRange>> {
    let ns = NSString::from_str(text);
    let len = ns.length();
    let mut out = Vec::new();
    for w in words {
        let w = NSString::from_str(w);
        let mut from = 0;
        let mut found = false;
        while from < len {
            let r = ns.rangeOfString_options_range(
                &w,
                NSStringCompareOptions::CaseInsensitiveSearch
                    | NSStringCompareOptions::DiacriticInsensitiveSearch,
                NSRange::new(from, len - from),
            );
            if r.location == NSNotFound as usize {
                break;
            }
            found = true;
            out.push(r);
            from = r.location + r.length.max(1);
        }
        if !found {
            return None;
        }
    }
    Some(out)
}

fn row_text(c: &Cue, ranges: &[NSRange], current: bool) -> Retained<NSAttributedString> {
    let time = crate::watch::clock(u64::from(c.start_ms / 1000));
    let head = format!("{time}  ");
    let m = NSMutableAttributedString::initWithAttributedString(
        NSMutableAttributedString::alloc(),
        &attributed(
            &format!("{head}{}", c.text.replace('\n', " ")),
            14.0,
            current,
            pal().ink,
        ),
    );
    let offset = head.encode_utf16().count();
    // SAFETY: every range lies inside the string (the text follows the head).
    unsafe {
        m.addAttribute_value_range(
            NSForegroundColorAttributeName,
            &color(pal().acc),
            NSRange::new(0, time.encode_utf16().count()),
        );
        for r in ranges {
            let at = NSRange::new(r.location + offset, r.length);
            m.addAttribute_value_range(NSBackgroundColorAttributeName, &color(pal().acc), at);
            m.addAttribute_value_range(NSForegroundColorAttributeName, &color(pal().on_acc), at);
        }
    }
    Retained::into_super(m)
}

/// The width rows are laid out in.
fn column_width(t: &NSTableView) -> f64 {
    t.tableColumns()
        .iter()
        .next()
        .map_or_else(|| t.bounds().size.width, |c| c.width())
}

fn row_height(c: &Cue, width: f64) -> f64 {
    let s = row_text(c, &[], false);
    let b = s.boundingRectWithSize_options(
        NSSize::new((width - 2.0 * PAD_X).max(40.0), 100_000.0),
        NSStringDrawingOptions::UsesLineFragmentOrigin,
    );
    (b.size.height.ceil() + 2.0 * PAD_Y).max(28.0)
}

// MARK: the view

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaTranscript"]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    unsafe impl NSTableViewDataSource for Target {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, _t: &NSTableView) -> isize {
            PANEL.with_borrow(|p| p.as_ref().map_or(0, |p| p.rows.len())) as isize
        }
    }

    unsafe impl NSControlTextEditingDelegate for Target {}

    unsafe impl NSTableViewDelegate for Target {
        #[unsafe(method(tableView:heightOfRow:))]
        fn height_of_row(&self, t: &NSTableView, row: isize) -> f64 {
            let w = column_width(t);
            PANEL.with_borrow_mut(|p| {
                let Some(p) = p else { return 28.0 };
                if (p.heights_for - w).abs() > 0.5 || p.heights.len() != p.rows.len() {
                    p.heights = p.rows.iter().map(|&i| row_height(&p.lines[i], w)).collect();
                    p.heights_for = w;
                }
                p.heights.get(row as usize).copied().unwrap_or(28.0)
            })
        }

        #[unsafe(method(tableView:viewForTableColumn:row:))]
        fn view_for_row(
            &self,
            t: &NSTableView,
            _c: Option<&NSTableColumn>,
            row: isize,
        ) -> *mut NSView {
            let w = column_width(t);
            let Some((text, current)) = PANEL.with_borrow(|p| {
                let p = p.as_ref()?;
                let i = *p.rows.get(row as usize)?;
                let ranges = matches(&p.lines[i].text, &p.words).unwrap_or_default();
                let cur = p.current == Some(i);
                Some((row_text(&p.lines[i], &ranges, cur), cur))
            }) else {
                return std::ptr::null_mut();
            };
            let mtm = self.mtm();
            let h = t.rectOfRow(row).size.height;
            let cell = flip(mtm, current.then(|| pal().hov), 8.0);
            cell.setFrame(rect(0.0, 0.0, w, h));
            let label = NSTextField::wrappingLabelWithString(ns_string!(""), mtm);
            label.setAttributedStringValue(&text);
            label.setFrame(rect(PAD_X, PAD_Y, (w - 2.0 * PAD_X).max(40.0), h - 2.0 * PAD_Y));
            cell.addSubview(&label);
            Retained::autorelease_ptr(Retained::into_super(cell))
        }
    }

    impl Target {
        #[unsafe(method(searchChanged:))]
        fn search_changed(&self, f: Option<&NSSearchField>) {
            guard(|| {
                if let Some(f) = f {
                    search(&f.stringValue().to_string());
                }
            })
        }

        #[unsafe(method(lineClicked:))]
        fn line_clicked(&self, t: Option<&NSTableView>) {
            guard(|| {
                if let Some(t) = t {
                    click(t.clickedRow());
                }
            })
        }

        #[unsafe(method(makeCaptions:))]
        fn make_captions(&self, _s: Option<&AnyObject>) {
            guard(|| {
                crate::macsub::start();
                crate::playback::show_captions();
            })
        }
    }
);

fn build(mtm: MainThreadMarker) {
    // SAFETY: `init` on a freshly allocated object.
    let target: Retained<Target> = unsafe { msg_send![Target::alloc(mtm), init] };
    let t: &AnyObject = &target;
    let root = flip(mtm, None, 0.0);
    root.setFrame(rect(0.0, 0.0, 352.0, 400.0));
    root.setAccessibilityLabel(Some(ns_string!("Transcript")));

    let field = NSSearchField::new(mtm);
    field.setFrame(rect(0.0, 0.0, 352.0, FIELD_H));
    field.setPlaceholderString(Some(ns_string!("Search the transcript")));
    field.setAccessibilityLabel(Some(ns_string!("Search the transcript")));
    field.setSendsSearchStringImmediately(true);
    field.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    // SAFETY: the target is kept by the panel as long as the field exists.
    unsafe {
        field.setTarget(Some(t));
        field.setAction(Some(sel!(searchChanged:)));
    }

    let table = NSTableView::new(mtm);
    let col = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), ns_string!("line"));
    col.setResizingMask(NSTableColumnResizingOptions::AutoresizingMask);
    table.addTableColumn(&col);
    table.setHeaderView(None);
    table.setBackgroundColor(&NSColor::clearColor());
    table.setSelectionHighlightStyle(NSTableViewSelectionHighlightStyle::None);
    table.setIntercellSpacing(NSSize::new(0.0, 0.0));
    table.setColumnAutoresizingStyle(
        NSTableViewColumnAutoresizingStyle::UniformColumnAutoresizingStyle,
    );
    table.setAccessibilityLabel(Some(ns_string!("Transcript lines")));
    // SAFETY: the target is kept by the panel as long as the table exists.
    unsafe {
        table.setDataSource(Some(ProtocolObject::from_ref(&*target)));
        table.setDelegate(Some(ProtocolObject::from_ref(&*target)));
        table.setTarget(Some(t));
        table.setAction(Some(sel!(lineClicked:)));
    }
    let scroll = NSScrollView::new(mtm);
    scroll.setFrame(rect(0.0, FIELD_H + 8.0, 352.0, 360.0));
    scroll.setHasVerticalScroller(true);
    scroll.setDrawsBackground(false);
    scroll.setAutohidesScrollers(true);
    scroll.setBorderType(NSBorderType::NoBorder);
    scroll.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    scroll.setDocumentView(Some(&table));

    let note = NSTextField::wrappingLabelWithString(ns_string!(""), mtm);
    note.setAlignment(NSTextAlignment::Center);
    note.setFrame(rect(20.0, 90.0, 312.0, 60.0));
    note.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    note.setHidden(true);
    let make = pill_button(
        mtm,
        "Make captions on this Mac",
        Some(t),
        sel!(makeCaptions:),
        false,
    );
    make.setFrame(rect(76.0, 160.0, 200.0, 36.0));
    make.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMaxXMargin,
    );
    make.setHidden(true);
    for v in [&*field as &NSView, &scroll, &note, &make] {
        root.addSubview(v);
    }

    let block = block2::RcBlock::new(|_t: NonNull<NSTimer>| guard(poll));
    // SAFETY: the block only touches main-thread state.
    let timer =
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.25, true, &block) };
    let live =
        block2::RcBlock::new(|_n: NonNull<NSNotification>| USER_SCROLL.set(Some(Instant::now())));
    // SAFETY: the block only sets a main-thread cell.
    let token = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSScrollViewDidLiveScrollNotification),
            Some(&scroll),
            None,
            &live,
        )
    };
    OBSERVER.set(Some(token));
    PANEL.set(Some(Panel {
        root: Retained::into_super(root.clone()),
        #[cfg(feature = "test-hooks")]
        field,
        table,
        scroll,
        note,
        make,
        _target: target,
        timer,
        lines: Vec::new(),
        rows: Vec::new(),
        heights: Vec::new(),
        heights_for: 0.0,
        words: Vec::new(),
        current: None,
        key: None,
        video: crate::playback::video_id().unwrap_or_default(),
        fetched: false,
    }));
    crate::watchside::add_panel(mtm, TITLE, &root);
    resized();
}

// MARK: use

/// The Transcript command: show the panel, or go back to Up next when it is showing.
pub(crate) fn toggle(mtm: MainThreadMarker) {
    if !crate::watchside::exists() {
        return;
    }
    if crate::watchside::panel_shown(TITLE) {
        crate::watchside::show_up_next();
        return;
    }
    if PANEL.with_borrow(Option::is_none) {
        build(mtm);
    }
    crate::watchside::show_panel(TITLE);
    take_lines();
    poll();
}

/// The page is left: the panel and everything in it go.
pub(crate) fn clear() {
    EPOCH.set(EPOCH.get().wrapping_add(1));
    USER_SCROLL.take();
    if let Some(t) = OBSERVER.take() {
        // SAFETY: the token came from `addObserverForName`.
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(t.as_ref()) };
    }
    if let Some(p) = PANEL.take() {
        p.timer.invalidate();
        // SAFETY: removing the target the panel kept alive until now.
        unsafe {
            p.table.setDataSource(None);
            p.table.setDelegate(None);
        }
        crate::watchside::remove_panel(TITLE);
    }
}

/// The column was resized: rows wrap differently.
pub(crate) fn resized() {
    let t = PANEL.with_borrow(|p| p.as_ref().map(|p| p.table.clone()));
    if let Some(t) = t {
        let w = column_width(&t);
        let stale =
            PANEL.with_borrow(|p| p.as_ref().is_some_and(|p| (p.heights_for - w).abs() > 0.5));
        if stale {
            t.sizeLastColumnToFit();
            t.reloadData();
        }
    }
}

/// Put `lines` in the panel (what the captions show, or a fetched track).
fn set_lines(lines: Vec<Cue>, key: Option<(Option<usize>, bool, bool)>) {
    let table = PANEL.with_borrow_mut(|p| {
        let p = p.as_mut()?;
        p.lines = lines;
        p.key = key;
        p.current = None;
        p.heights.clear();
        p.rows = filter(&p.lines, &p.words);
        Some(p.table.clone())
    });
    if let Some(t) = table {
        t.reloadData();
    }
    show_note();
}

fn filter(lines: &[Cue], words: &[String]) -> Vec<usize> {
    (0..lines.len())
        .filter(|&i| matches(&lines[i].text, words).is_some())
        .collect()
}

/// The note (and the offer to make captions) when there is nothing to list.
fn show_note() {
    let shown = PANEL.with_borrow(|p| {
        let p = p.as_ref()?;
        let (text, offer) = if !p.words.is_empty() && p.rows.is_empty() {
            ("No line has all of these words.", false)
        } else if !p.lines.is_empty() || !p.fetched {
            ("", false)
        } else if crate::macsub::supported() {
            (
                "This video has no captions. This Mac can make them from the sound.",
                true,
            )
        } else {
            ("This video has no captions.", false)
        };
        Some((p.note.clone(), p.make.clone(), text, offer))
    });
    if let Some((note, make, text, offer)) = shown {
        note.setStringValue(&NSString::from_str(text));
        note.setHidden(text.is_empty());
        make.setHidden(!offer);
    }
}

fn search(q: &str) {
    let table = PANEL.with_borrow_mut(|p| {
        let p = p.as_mut()?;
        p.words = query_words(q);
        p.heights.clear();
        p.rows = filter(&p.lines, &p.words);
        Some(p.table.clone())
    });
    if let Some(t) = table {
        t.reloadData();
        t.scrollRowToVisible(0);
    }
    show_note();
}

fn click(row: isize) {
    let at = PANEL.with_borrow(|p| {
        let p = p.as_ref()?;
        let i = *p.rows.get(usize::try_from(row).ok()?)?;
        Some(p.lines[i].start_ms)
    });
    if let Some(ms) = at {
        USER_SCROLL.take();
        crate::playback::seek_to(f64::from(ms) / 1000.0);
    }
}

/// Take the lines from what the captions show; with none on, ask for the video's best track.
fn take_lines() {
    if let Some(lines) = crate::captions_yt::lines() {
        set_lines(lines, Some(crate::captions_yt::source_key()));
        return;
    }
    let Some((id, fetched)) =
        PANEL.with_borrow(|p| p.as_ref().map(|p| (p.video.clone(), p.fetched)))
    else {
        return;
    };
    if fetched {
        return;
    }
    PANEL.with_borrow_mut(|p| {
        if let Some(p) = p {
            p.fetched = true;
        }
    });
    let Some(track) = crate::captions_yt::transcript_track(&id) else {
        show_note();
        return;
    };
    let epoch = EPOCH.get();
    crate::runtime().spawn(async move {
        let r = crate::data::caption_cues(&track).await;
        crate::on_main(move |_| {
            if EPOCH.get() != epoch {
                return;
            }
            let empty = PANEL.with_borrow(|p| p.as_ref().is_some_and(|p| p.lines.is_empty()));
            match r {
                Ok(c) if empty => set_lines(c, None),
                Ok(_) => {}
                Err(_) => show_note(),
            }
        });
    });
}

/// Every 250 ms while the panel exists: follow the captions' lines and the playhead.
fn poll() {
    let visible = PANEL.with_borrow(|p| {
        p.as_ref()
            .is_some_and(|p| !p.root.isHiddenOrHasHiddenAncestor())
    });
    if !visible {
        return;
    }
    if let Some(lines) = crate::captions_yt::lines() {
        let key = crate::captions_yt::source_key();
        let changed = PANEL.with_borrow(|p| {
            p.as_ref()
                .is_some_and(|p| p.key != Some(key) || p.lines.len() != lines.len())
        });
        if changed {
            set_lines(lines, Some(key));
        }
    }
    let Some(pos) = crate::playback::position() else {
        return;
    };
    let ms = (pos * 1000.0) as u32;
    let moved = PANEL.with_borrow_mut(|p| {
        let p = p.as_mut()?;
        let now = current_index(&p.lines, ms);
        if now == p.current {
            return None;
        }
        let old = std::mem::replace(&mut p.current, now);
        let at = |l: Option<usize>| l.and_then(|l| p.rows.iter().position(|&i| i == l));
        Some((
            p.table.clone(),
            p.scroll.clone(),
            at(old),
            at(now),
            p.words.is_empty(),
        ))
    });
    let Some((table, scroll, old, new, follow)) = moved else {
        return;
    };
    let rows = NSMutableIndexSet::new();
    for r in [old, new].into_iter().flatten() {
        rows.addIndex(r);
    }
    table.reloadDataForRowIndexes_columnIndexes(&rows, &NSIndexSet::indexSetWithIndex(0));
    let idle = USER_SCROLL.get().is_none_or(|t| t.elapsed() > FOLLOW_AFTER);
    if let (Some(r), true, true) = (new, follow, idle) {
        let line = table.rectOfRow(r as isize);
        let clip = scroll.contentView();
        let view_h = clip.bounds().size.height;
        let max = (table.frame().size.height - view_h).max(0.0);
        let y = (line.origin.y + line.size.height / 2.0 - view_h / 2.0).clamp(0.0, max);
        NSAnimationContext::beginGrouping();
        NSAnimationContext::currentContext().setDuration(0.25);
        clip.animator().setBoundsOrigin(NSPoint::new(0.0, y));
        NSAnimationContext::endGrouping();
        scroll.reflectScrolledClipView(&clip);
    }
}

/// Test-window steps: `trans:open`, `trans:search:<words>`, `trans:click:<row>`, `trans:state`.
#[cfg(feature = "test-hooks")]
pub(crate) fn test_step(mtm: MainThreadMarker, step: &str) {
    let mut it = step.splitn(3, ':');
    match (it.next(), it.next(), it.next()) {
        (_, Some("open"), _) => toggle(mtm),
        (_, Some("search"), Some(q)) => {
            if let Some(f) = PANEL.with_borrow(|p| p.as_ref().map(|p| p.field.clone())) {
                f.setStringValue(&NSString::from_str(q));
            }
            search(q);
        }
        (_, Some("click"), Some(n)) => click(n.parse().unwrap_or(0)),
        (_, Some("state"), _) => PANEL.with_borrow(|p| match p {
            Some(p) => eprintln!(
                "transcript: lines={} rows={} current={:?} first={:?} shown={}",
                p.lines.len(),
                p.rows.len(),
                p.current,
                p.rows.first().map(|&i| &p.lines[i].text),
                crate::watchside::panel_shown(TITLE)
            ),
            None => eprintln!("transcript: none"),
        }),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(start_ms: u32, text: &str) -> Cue {
        Cue {
            start_ms,
            end_ms: start_ms + 1_000,
            text: text.into(),
        }
    }

    #[test]
    fn the_current_line_is_the_last_one_started() {
        let l = [cue(1_000, "a"), cue(4_000, "b"), cue(9_000, "c")];
        assert_eq!(current_index(&l, 0), None);
        assert_eq!(current_index(&l, 1_000), Some(0));
        assert_eq!(current_index(&l, 8_999), Some(1));
        assert_eq!(current_index(&l, 60_000), Some(2));
        assert_eq!(current_index(&[], 5), None);
    }

    #[test]
    fn every_word_must_match_and_case_and_accents_do_not_matter() {
        let w = query_words("  CAFE   rain ");
        assert_eq!(w, ["CAFE", "rain"]);
        let r = matches("A café in the Rain, rain", &w).unwrap();
        assert_eq!(r.len(), 3);
        assert!(matches("A café", &w).is_none());
        assert_eq!(matches("anything", &[]).unwrap().len(), 0);
    }

    #[test]
    fn filtering_keeps_the_order_of_the_lines() {
        let l = [cue(0, "one two"), cue(1, "two"), cue(2, "three two")];
        assert_eq!(filter(&l, &query_words("two")), [0, 1, 2]);
        assert_eq!(filter(&l, &query_words("two three")), [2]);
        assert!(filter(&l, &query_words("four")).is_empty());
    }
}
