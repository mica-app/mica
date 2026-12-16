//! The glass search bar (`.gsb` of docs/design/ui-build-2.html): a pill at the top of the
//! page in the same place everywhere. On Home it opens the ⌘K bar; on the pages that list
//! videos it filters them (see `filter`). Glass is drawn like the nav bar's: translucent
//! fill, light top edge, hairline, soft shadow; no live blur.

use super::*;

pub(crate) const WIDTH: f64 = 560.0;
pub(crate) const HEIGHT: f64 = 46.0;
/// Space the bar takes at the top of a page that has it as a strip (Library tabs, channels).
pub(crate) const STRIP: f64 = 74.0;
const TOP: f64 = 18.0;

pub(crate) struct SearchBar {
    pub(crate) root: Retained<FlipView>,
    pub(crate) field: Retained<NSTextField>,
    pub(crate) clear: Retained<NSButton>,
    go: Retained<NSButton>,
    hint: Retained<NSTextField>,
}

/// Glass from the palette's own tokens, so a change of surface or light recolours it in
/// place: the page's ground at 62 %, the text colour as the light edge and the shadow.
pub(crate) fn glass_layer(v: &NSView, radius: f64) {
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        let p = pal();
        l.setBackgroundColor(Some(
            &color_a(p.bg, if p.dark { 0.62 } else { 0.8 }).CGColor(),
        ));
        l.setCornerRadius(radius);
        l.setBorderWidth(1.0);
        l.setBorderColor(Some(&color_a(p.ink, 0.16).CGColor()));
        l.setMasksToBounds(false);
        l.setShadowColor(Some(&color(p.bg).CGColor()));
        l.setShadowOpacity(if p.dark { 0.7 } else { 0.25 });
        l.setShadowRadius(16.0);
        l.setShadowOffset(NSSize::new(0.0, -8.0));
    }
}

/// `launcher`: the whole pill is one button that calls `action` (Home); otherwise it holds
/// an editable field that calls `action` as the text changes, and a clear button.
pub(crate) fn build(
    mtm: MainThreadMarker,
    target: Option<&AnyObject>,
    launcher: Option<Sel>,
    placeholder: &str,
) -> SearchBar {
    let root = flip(mtm, None, 0.0);
    glass_layer(&root, HEIGHT / 2.0);
    let ink = pal().ink;
    let icon = icons::view(mtm, icons::SEARCH, 20.0, &color_a(ink, 0.85).CGColor());
    icon.setFrameOrigin(NSPoint::new(18.0, 13.0));
    root.addSubview(&icon);
    let field = NSTextField::new(mtm);
    field.setPlaceholderAttributedString(Some(&attributed(placeholder, 15.0, false, ink)));
    field.setAccessibilityLabel(Some(&NSString::from_str(placeholder)));
    field.setFont(Some(&font(15.0, false)));
    field.setTextColor(Some(&color(ink)));
    field.setBordered(false);
    field.setDrawsBackground(false);
    field.setFocusRingType(NSFocusRingType::None);
    field.setEditable(launcher.is_none());
    field.setSelectable(launcher.is_none());
    field.setFrame(rect(48.0, 13.0, WIDTH - 130.0, 20.0));
    root.addSubview(&field);
    let hint = label(mtm, "⌘K", 12.0, false, pal().mute);
    hint.setAlignment(NSTextAlignment::Right);
    hint.setHidden(launcher.is_none());
    root.addSubview(&hint);
    let clear = text_button(mtm, "", target, sel!(searchClear:));
    clear.setImage(
        NSImage::imageWithSystemSymbolName_accessibilityDescription(
            ns_string!("xmark.circle.fill"),
            Some(ns_string!("Clear")),
        )
        .as_deref(),
    );
    clear.setContentTintColor(Some(&color_a(ink, 0.8)));
    clear.setAccessibilityLabel(Some(ns_string!("Clear")));
    clear.setHidden(true);
    root.addSubview(&clear);
    if let Some(sel) = launcher {
        let hit = text_button(mtm, "", target, sel);
        hit.setTransparent(true);
        hit.setFrame(rect(0.0, 0.0, WIDTH, HEIGHT));
        hit.setAccessibilityLabel(Some(&NSString::from_str(placeholder)));
        hit.setToolTip(Some(ns_string!("Search (⌘K)")));
        root.addSubview(&hit);
        field.setAccessibilityElement(false);
    }
    let go = text_button(mtm, "", None, sel!(searchGo:));
    go.setImage(
        NSImage::imageWithSystemSymbolName_accessibilityDescription(
            ns_string!("magnifyingglass"),
            Some(ns_string!("Search")),
        )
        .as_deref(),
    );
    go.setContentTintColor(Some(&color_a(ink, 0.85)));
    go.setAccessibilityLabel(Some(ns_string!("Search")));
    go.setHidden(true);
    root.addSubview(&go);
    SearchBar {
        root,
        field,
        clear,
        go,
        hint,
    }
}

impl SearchBar {
    /// Centre the bar in a page `w` wide whose left edge is at `x`.
    pub(crate) fn place(&self, x: f64, w: f64) {
        let bw = WIDTH.min(w - 2.0 * PAD).max(240.0);
        self.root
            .setFrame(rect(x + (w - bw) / 2.0, TOP, bw, HEIGHT));
        let end = if self.go.isHidden() { 44.0 } else { 78.0 };
        self.field
            .setFrame(rect(48.0, 13.0, bw - 48.0 - end - 8.0, 20.0));
        self.clear.setFrame(rect(bw - end, 8.0, 30.0, 30.0));
        self.go.setFrame(rect(bw - 44.0, 6.0, 34.0, 34.0));
        self.hint.setFrame(rect(bw - 70.0, 14.0, 52.0, 18.0));
    }

    /// A search button at the bar's end, for a bar that searches YouTube.
    pub(crate) fn enable_go(&self, target: Option<&AnyObject>) {
        // SAFETY: the target outlives the bar (it is kept for the whole run).
        unsafe { self.go.setTarget(target) };
        self.go.setHidden(false);
    }

    pub(crate) fn text(&self) -> String {
        self.field.stringValue().to_string()
    }

    pub(crate) fn set_clear_visible(&self, on: bool) {
        self.clear.setHidden(!on);
    }
}
