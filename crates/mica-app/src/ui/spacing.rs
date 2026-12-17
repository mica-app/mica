//! `spacing` test step: the gaps between neighbouring controls on the page now showing,
//! in points, in window coordinates. A row is every control that shares a line inside one
//! container; a column is every control of one size standing above the next. Gaps of
//! one row or column are siblings: when they differ by more than a point the line says
//! DIFF; only controls of one kind (text, button, switch) count as neighbours, and only
//! buttons form columns, since the rows of Settings differ in height by design. What counts as "ink": text is as wide as its words, a picture-only button as its
//! 10 pt picture centred in the button, anything else (pills, switches) its frame.

use super::*;

const TOL: f64 = 1.0;
/// Further apart than this, two controls are not neighbours but separate groups.
const NEAR: f64 = 60.0;
const PICTURE: f64 = 10.0;

struct Leaf {
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
    owner: usize,
    name: String,
    /// 0 text, 1 button, 2 switch: only controls of one kind are neighbours.
    kind: u8,
}

fn plain(v: &NSView) -> bool {
    v.class().name().to_string_lossy().contains("FlipView")
        && v.layer().and_then(|l| l.backgroundColor()).is_none()
}

fn owner_of(v: &NSView) -> usize {
    let mut cur = Some(v.retain());
    while let Some(c) = cur {
        // SAFETY: reading the view tree on the main thread.
        let up = unsafe { c.superview() };
        if let Some(u) = &up
            && !plain(u)
        {
            return &**u as *const NSView as usize;
        }
        cur = up;
    }
    0
}

fn leaf(v: &NSView, content: &NSView) -> Option<Leaf> {
    let b = v.bounds();
    let vr = v.visibleRect();
    if vr.size.width < b.size.width * 0.9 || vr.size.height < b.size.height * 0.9 {
        return None;
    }
    let r = v.convertRect_toView(b, None);
    let _ = content;
    let kind = if v.downcast_ref::<NSTextField>().is_some() {
        0
    } else if v.downcast_ref::<NSSwitch>().is_some() {
        2
    } else {
        1
    };
    let (x0, x1, name) = if let Some(t) = v.downcast_ref::<NSTextField>() {
        let s = t.stringValue().to_string();
        if s.is_empty() || (!t.isEditable() && t.drawsBackground() && s.len() < 3) {
            return None;
        }
        let w = t
            .attributedStringValue()
            .size()
            .width
            .ceil()
            .min(r.size.width);
        let x0 = match t.alignment() {
            NSTextAlignment::Center => r.origin.x + (r.size.width - w) / 2.0,
            NSTextAlignment::Right => r.origin.x + r.size.width - w,
            _ => r.origin.x,
        };
        (x0, x0 + w, s)
    } else if let Some(b) = v.downcast_ref::<NSButton>() {
        if b.isTransparent() && r.size.height < 40.0 {
            return None;
        }
        let title = b.attributedTitle().string().to_string();
        let name = if title.is_empty() {
            objc2_app_kit::NSAccessibility::accessibilityLabel(b)
                .map(|l| l.to_string())
                .unwrap_or_default()
        } else {
            title.clone()
        };
        let filled = b.layer().and_then(|l| l.backgroundColor()).is_some();
        if title.is_empty() && b.image().is_some() && r.size.width <= 40.0 {
            let mid = r.origin.x + r.size.width / 2.0;
            (mid - PICTURE / 2.0, mid + PICTURE / 2.0, name)
        } else if !title.is_empty() && !filled && b.bezelStyle() != NSBezelStyle::Automatic {
            (r.origin.x, r.origin.x + r.size.width, name)
        } else if !title.is_empty() && !filled {
            let w = b.attributedTitle().size().width.ceil().min(r.size.width);
            (r.origin.x, r.origin.x + w, name)
        } else {
            (r.origin.x, r.origin.x + r.size.width, name)
        }
    } else if v.downcast_ref::<NSSwitch>().is_some() {
        (r.origin.x, r.origin.x + r.size.width, "switch".to_owned())
    } else {
        return None;
    };
    Some(Leaf {
        x0,
        x1,
        y0: r.origin.y,
        y1: r.origin.y + r.size.height,
        owner: owner_of(v),
        name,
        kind,
    })
}

fn walk(v: &NSView, content: &NSView, out: &mut Vec<Leaf>) {
    for s in v.subviews().iter().filter(|s| !s.isHidden()) {
        if let Some(l) = leaf(&s, content) {
            out.push(l);
        }
        walk(&s, content, out);
    }
}

fn verdict(gaps: &[f64]) -> &'static str {
    let (lo, hi) = gaps
        .iter()
        .fold((f64::MAX, f64::MIN), |(l, h), g| (l.min(*g), h.max(*g)));
    if hi - lo > TOL { "DIFF" } else { "ok" }
}

impl Delegate {
    pub(crate) fn test_spacing(&self) {
        let Some(content) = self.ivars().window.get().and_then(|w| w.contentView()) else {
            return;
        };
        let mut all = Vec::new();
        walk(&content, &content, &mut all);
        let route = self.ivars().route.borrow().clone();
        let size = content.bounds().size;
        let (mut rows, mut cols, mut diffs) = (0, 0, 0);
        let owners: HashSet<usize> = all.iter().map(|l| l.owner).collect();
        for o in owners {
            let mine: Vec<&Leaf> = all.iter().filter(|l| l.owner == o).collect();
            // Rows: the same line, left to right.
            let mut used = vec![false; mine.len()];
            for i in 0..mine.len() {
                if used[i] {
                    continue;
                }
                let mid = (mine[i].y0 + mine[i].y1) / 2.0;
                let mut line: Vec<&Leaf> = Vec::new();
                for (j, l) in mine.iter().enumerate() {
                    if !used[j] && (((l.y0 + l.y1) / 2.0) - mid).abs() <= 6.0 {
                        used[j] = true;
                        line.push(l);
                    }
                }
                line.sort_by(|a, b| a.x0.total_cmp(&b.x0));
                let pairs: Vec<(u8, f64)> = line
                    .windows(2)
                    .filter(|w| w[0].kind == w[1].kind)
                    .map(|w| (w[0].kind, w[1].x0 - w[0].x1))
                    .filter(|(_, g)| (0.0..=NEAR).contains(g))
                    .collect();
                let gaps: Vec<f64> = pairs.iter().map(|p| p.1).collect();
                if gaps.len() < 2 {
                    continue;
                }
                rows += 1;
                // Each kind of neighbour is compared with its own kind; a long row (a
                // heading, its buttons, its arrows) leaves out its first and last gap.
                let differs = (0..3).any(|k| {
                    let g: Vec<f64> = pairs.iter().filter(|p| p.0 == k).map(|p| p.1).collect();
                    let inner = if g.len() >= 4 {
                        &g[1..g.len() - 1]
                    } else {
                        &g[..]
                    };
                    g.len() >= 2 && verdict(inner) == "DIFF"
                });
                let v = if differs { "DIFF" } else { "ok" };
                diffs += usize::from(differs);
                if v == "DIFF" || std::env::var_os("MICA_TEST_SPACING_ALL").is_some() {
                    let names: Vec<String> = line
                        .iter()
                        .map(|l| l.name.chars().take(14).collect())
                        .collect();
                    eprintln!(
                        "spacing: {v} row y={:.0} {:?} gaps {:.1?}",
                        size.height - mid,
                        names,
                        gaps
                    );
                }
            }
            // Columns: controls of one size and left edge, top to bottom.
            let mut used = vec![false; mine.len()];
            for i in 0..mine.len() {
                if used[i] {
                    continue;
                }
                let (w, h, x) = (mine[i].x1 - mine[i].x0, mine[i].y1 - mine[i].y0, mine[i].x0);
                let mut col: Vec<&Leaf> = Vec::new();
                for (j, l) in mine.iter().enumerate() {
                    if !used[j]
                        && l.kind == 1
                        && (l.x0 - x).abs() <= 2.0
                        && ((l.x1 - l.x0) - w).abs() <= 2.0
                        && ((l.y1 - l.y0) - h).abs() <= 2.0
                    {
                        used[j] = true;
                        col.push(l);
                    }
                }
                // Window y grows upwards: highest first.
                col.sort_by(|a, b| b.y1.total_cmp(&a.y1));
                let gaps: Vec<f64> = col
                    .windows(2)
                    .map(|w| w[0].y0 - w[1].y1)
                    // The bar's rule is a deliberate 13 pt step between its items.
                    .filter(|g| (0.0..=NEAR).contains(g) && (*g - 13.0).abs() > 0.1)
                    .collect();
                if gaps.len() < 2 {
                    continue;
                }
                cols += 1;
                let v = verdict(&gaps);
                diffs += usize::from(v == "DIFF");
                if v == "DIFF" || std::env::var_os("MICA_TEST_SPACING_ALL").is_some() {
                    eprintln!(
                        "spacing: {v} column x={x:.0} {w:.0}x{h:.0} n={} gaps {gaps:.1?}",
                        col.len()
                    );
                }
            }
        }
        eprintln!(
            "spacing: {route:?} {:.0}x{:.0}: {rows} rows, {cols} columns, {diffs} differ",
            size.width, size.height
        );
    }
}
