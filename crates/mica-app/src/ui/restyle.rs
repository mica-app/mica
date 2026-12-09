//! Restyle the built views in place when the theme, light or dark, accent or text size
//! changes: every colour that equals a token of the old palette becomes the same token of
//! the new one, and every font is rebuilt at the new text size. No view is rebuilt.

use std::collections::HashSet;

use super::*;
use objc2_core_graphics::CGColor;
use objc2_quartz_core::{CALayer, CAShapeLayer, CATransaction};

struct Remap {
    old: Palette,
    new: Palette,
    old_scale: f64,
    mtm: MainThreadMarker,
    seen: HashSet<*const CALayer>,
}

fn tokens(p: &Palette) -> [u32; 8] {
    [p.bg, p.ink, p.mute, p.line, p.soft, p.hov, p.acc, p.on_acc]
}

impl Remap {
    fn colour(&self, c: &NSColor) -> Option<Retained<NSColor>> {
        let c = c.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())?;
        let ch = |v: f64| (v * 255.0).round() as u32;
        let hex = ch(c.redComponent()) << 16 | ch(c.greenComponent()) << 8 | ch(c.blueComponent());
        let i = tokens(&self.old).iter().position(|&t| t == hex)?;
        let new = tokens(&self.new)[i];
        (new != hex).then(|| color_a(new, c.alphaComponent()))
    }

    fn cg(&self, c: Option<Retained<CGColor>>) -> Option<Retained<CGColor>> {
        let ns = NSColor::colorWithCGColor(&*c?)?;
        self.colour(&ns).map(|n| n.CGColor())
    }

    fn font(&self, f: &NSFont) -> Option<Retained<NSFont>> {
        let scale = crate::fonts::scale();
        if (scale - self.old_scale).abs() < 1e-9 {
            return None;
        }
        let strong = NSFontManager::sharedFontManager(self.mtm).weightOfFont(f) >= 7;
        Some(crate::fonts::font(
            (f.pointSize() / self.old_scale).round(),
            strong,
        ))
    }

    fn attributed(&self, a: &NSAttributedString) -> Option<Retained<NSAttributedString>> {
        let len = a.length();
        if len == 0 {
            return None;
        }
        let m = NSMutableAttributedString::initWithAttributedString(
            NSMutableAttributedString::alloc(),
            a,
        );
        let all = NSRange::new(0, len);
        // SAFETY: framework constants, only read; the values are an NSColor and an NSFont.
        unsafe {
            if let Some(c) = a
                .attribute_atIndex_effectiveRange(
                    NSForegroundColorAttributeName,
                    0,
                    std::ptr::null_mut(),
                )
                .and_then(|o| o.downcast::<NSColor>().ok())
                .and_then(|c| self.colour(&c))
            {
                m.addAttribute_value_range(NSForegroundColorAttributeName, &c, all);
            }
            if let Some(f) = a
                .attribute_atIndex_effectiveRange(NSFontAttributeName, 0, std::ptr::null_mut())
                .and_then(|o| o.downcast::<NSFont>().ok())
                .and_then(|f| self.font(&f))
            {
                m.addAttribute_value_range(NSFontAttributeName, &f, all);
            }
        }
        Some(Retained::into_super(m))
    }

    fn layer(&mut self, l: &CALayer) {
        if !self.seen.insert(l as *const CALayer) {
            return;
        }
        if let Some(c) = self.cg(l.backgroundColor()) {
            l.setBackgroundColor(Some(&c));
        }
        if let Some(c) = self.cg(l.borderColor()) {
            l.setBorderColor(Some(&c));
        }
        if let Some(s) = l.downcast_ref::<CAShapeLayer>() {
            if let Some(c) = self.cg(s.strokeColor()) {
                s.setStrokeColor(Some(&c));
            }
            if let Some(c) = self.cg(s.fillColor()) {
                s.setFillColor(Some(&c));
            }
        }
        // SAFETY: read-only access to the layer tree on the main thread.
        if let Some(subs) = unsafe { l.sublayers() } {
            for s in subs.iter() {
                self.layer(&s);
            }
        }
    }

    fn view(&mut self, v: &NSView) {
        if let Some(l) = v.layer() {
            self.layer(&l);
        }
        // A search field's cell and button chrome must keep their built-in look.
        if v.isKindOfClass(NSSearchField::class()) {
            return;
        }
        if let Some(t) = v.downcast_ref::<NSTextField>() {
            if let Some(c) = t.textColor().and_then(|c| self.colour(&c)) {
                t.setTextColor(Some(&c));
            }
            if let Some(c) = t.backgroundColor().and_then(|c| self.colour(&c)) {
                t.setBackgroundColor(Some(&c));
            }
            if let Some(f) = t.font().and_then(|f| self.font(&f)) {
                t.setFont(Some(&f));
            }
            if let Some(p) = t
                .placeholderAttributedString()
                .and_then(|p| self.attributed(&p))
            {
                t.setPlaceholderAttributedString(Some(&p));
            }
        } else if let Some(b) = v.downcast_ref::<NSButton>() {
            if let Some(a) = self.attributed(&b.attributedTitle()) {
                b.setAttributedTitle(&a);
            }
        } else if let Some(s) = v.downcast_ref::<NSScrollView>() {
            if let Some(c) = self.colour(&s.backgroundColor()) {
                s.setBackgroundColor(&c);
            }
        } else if let Some(g) = v.downcast_ref::<NSCollectionView>()
            && let Some(cs) = g
                .backgroundColors()
                .iter()
                .map(|c| self.colour(&c))
                .collect::<Option<Vec<_>>>()
        {
            g.setBackgroundColors(Some(&NSArray::from_retained_slice(&cs)));
        }
        for s in v.subviews().iter() {
            self.view(&s);
        }
    }
}

/// Recolour and re-font `roots` from `old` (and `old_scale`) to the current palette and
/// text size.
pub(crate) fn restyle(mtm: MainThreadMarker, roots: &[&NSView], old: Palette, old_scale: f64) {
    let mut r = Remap {
        old,
        new: pal(),
        old_scale,
        mtm,
        seen: HashSet::new(),
    };
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    for v in roots {
        r.view(v);
    }
    CATransaction::commit();
}
