//! Mica's own icon set (DESIGN.md §4: 24-unit grid, 1.6 stroke, round caps and joins),
//! drawn as CGPaths in a CAShapeLayer. SF Symbols are not used: they load CoreSVG and
//! cost about 3 MB of live allocations (review O-6).
//!
//! The markup is copied from `design/mica.html` (`const I` and the inline top-bar icons).
//! Only the SVG subset those icons use is understood: `path` (M L H V C A Z, absolute
//! and relative, circular arcs), `rect` (with `rx`) and `circle`.

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::NSView;
use objc2_core_foundation::{CFRetained, CGAffineTransform, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGMutablePath};
use objc2_quartz_core::{CAShapeLayer, kCALineCapRound, kCALineJoinRound};

pub const HOME: &str = r#"<path d="M4 11l8-7 8 7v9h-5v-6H9v6H4z"/>"#;
pub const SHORTS: &str =
    r#"<rect x="7" y="3" width="10" height="18" rx="3"/><path d="M11 9.5v5l4-2.5z"/>"#;
pub const SUBS: &str = r#"<rect x="3" y="7" width="18" height="13" rx="2"/><path d="M7 4h10"/>"#;
pub const HISTORY: &str = r#"<circle cx="12" cy="12" r="8"/><path d="M12 8v4l3 2"/>"#;
pub const PLAYLISTS: &str = r#"<path d="M4 6h12M4 11h12M4 16h7M16 14v6l5-3z"/>"#;
pub const WATCH_LATER: &str = r#"<circle cx="12" cy="12" r="8"/><path d="M12 8v4h3"/>"#;
pub const DOWNLOADS: &str = r#"<path d="M12 4v11M7 10l5 5 5-5M5 20h14"/>"#;
pub const TRENDING: &str =
    r#"<path d="M12 3c2 4 6 5 6 10a6 6 0 01-12 0c0-3 2-4 2-6 2 1 3 3 4 4 0-3-1-5 0-8z"/>"#;
pub const MUSIC: &str =
    r#"<path d="M9 18V6l10-2v12"/><circle cx="6" cy="18" r="3"/><circle cx="16" cy="16" r="3"/>"#;
pub const GAMING: &str = r#"<rect x="3" y="8" width="18" height="10" rx="4"/><path d="M8 11v4M6 13h4M15 12h.01M17 14h.01"/>"#;
pub const NEWS: &str =
    r#"<rect x="4" y="5" width="16" height="14" rx="2"/><path d="M8 9h8M8 13h8M8 17h5"/>"#;
pub const SETTINGS: &str = r#"<circle cx="12" cy="12" r="3"/><path d="M12 3v2M12 19v2M3 12h2M19 12h2M5.6 5.6l1.4 1.4M17 17l1.4 1.4M5.6 18.4L7 17M17 7l1.4-1.4"/>"#;
/// Not in the prototype's set; drawn to the same grid and stroke.
pub const HELP: &str = r#"<circle cx="12" cy="12" r="8"/><path d="M9.5 9.5a2.5 2.5 0 015 0c0 1.5-2.5 2-2.5 3.5M12 16.5h.01"/>"#;
pub const MENU: &str = r#"<path d="M4 7h16M4 12h16M4 17h16"/>"#;
pub const LIBRARY: &str = r#"<rect x="4" y="4" width="4" height="16" rx="1"/><rect x="10" y="4" width="4" height="16" rx="1"/><path d="M16.5 5.5l3.5 14"/>"#;
pub const REFRESH: &str = r#"<path d="M20 12a8 8 0 1 1-2.6-5.9M20 4v5h-5"/>"#;
pub const PLUS: &str = r#"<path d="M12 5v14M5 12h14"/>"#;
pub const BACK: &str = r#"<path d="M15 5l-7 7 7 7"/>"#;
pub const SEARCH: &str = r#"<circle cx="11" cy="11" r="6"/><path d="M20 20l-4.5-4.5"/>"#;
pub const CUSTOMIZE: &str = r#"<path d="M4 7h10M18 7h2M4 17h4M12 17h8"/><circle cx="16" cy="7" r="2"/><circle cx="10" cy="17" r="2"/>"#;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Move(f64, f64),
    Line(f64, f64),
    Curve(f64, f64, f64, f64, f64, f64),
    /// Circular arc: centre, radius, start and end angle (radians, y down), and
    /// whether the angle increases (SVG sweep flag 1).
    Arc {
        cx: f64,
        cy: f64,
        r: f64,
        a0: f64,
        a1: f64,
        increasing: bool,
    },
    RoundRect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        r: f64,
    },
    Circle {
        cx: f64,
        cy: f64,
        r: f64,
    },
    Close,
}

/// Parse the icon markup into drawing operations in 24-unit grid coordinates.
pub fn parse(svg: &str) -> Vec<Op> {
    let mut ops = Vec::new();
    for el in svg.split('<').filter(|e| !e.trim().is_empty()) {
        let name = el.split_whitespace().next().unwrap_or("");
        let num = |k: &str| {
            attr(el, k)
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        match name {
            "path" => path_ops(attr(el, "d").unwrap_or(""), &mut ops),
            "rect" => ops.push(Op::RoundRect {
                x: num("x"),
                y: num("y"),
                w: num("width"),
                h: num("height"),
                r: num("rx"),
            }),
            "circle" => ops.push(Op::Circle {
                cx: num("cx"),
                cy: num("cy"),
                r: num("r"),
            }),
            _ => {}
        }
    }
    ops
}

fn attr<'a>(el: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!(" {key}=\"");
    let start = el.find(&pat)? + pat.len();
    let len = el[start..].find('"')?;
    Some(&el[start..start + len])
}

struct Tokens<'a> {
    s: &'a [u8],
    i: usize,
}

impl Tokens<'_> {
    fn skip_sep(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b',' | b'\n' | b'\t') {
            self.i += 1;
        }
    }

    fn command(&mut self) -> Option<u8> {
        self.skip_sep();
        let c = *self.s.get(self.i)?;
        if c.is_ascii_alphabetic() {
            self.i += 1;
            Some(c)
        } else {
            None
        }
    }

    fn at_number(&mut self) -> bool {
        self.skip_sep();
        self.s
            .get(self.i)
            .is_some_and(|c| c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.'))
    }

    fn number(&mut self) -> f64 {
        self.skip_sep();
        let start = self.i;
        if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
            self.i += 1;
        }
        let mut dot = false;
        while let Some(&c) = self.s.get(self.i) {
            if c.is_ascii_digit() || (c == b'.' && !dot) {
                dot |= c == b'.';
                self.i += 1;
            } else {
                break;
            }
        }
        std::str::from_utf8(&self.s[start..self.i])
            .ok()
            .and_then(|t| t.parse().ok())
            .unwrap_or(0.0)
    }

    /// Arc flags are single digits that may touch the next number ("01-12").
    fn flag(&mut self) -> bool {
        self.skip_sep();
        let f = self.s.get(self.i) == Some(&b'1');
        self.i += 1;
        f
    }
}

fn path_ops(d: &str, ops: &mut Vec<Op>) {
    let mut t = Tokens {
        s: d.as_bytes(),
        i: 0,
    };
    let (mut x, mut y, mut sx, mut sy) = (0.0, 0.0, 0.0, 0.0);
    let mut cmd = b'M';
    loop {
        if let Some(c) = t.command() {
            cmd = c;
        } else if !t.at_number() {
            break;
        }
        let rel = cmd.is_ascii_lowercase();
        let (ox, oy) = if rel { (x, y) } else { (0.0, 0.0) };
        match cmd.to_ascii_uppercase() {
            b'M' => {
                (x, y) = (ox + t.number(), oy + t.number());
                (sx, sy) = (x, y);
                ops.push(Op::Move(x, y));
                cmd = if rel { b'l' } else { b'L' }; // further pairs are lines
            }
            b'L' => {
                (x, y) = (ox + t.number(), oy + t.number());
                ops.push(Op::Line(x, y));
            }
            b'H' => {
                x = ox + t.number();
                ops.push(Op::Line(x, y));
            }
            b'V' => {
                y = oy + t.number();
                ops.push(Op::Line(x, y));
            }
            b'C' => {
                let c = [
                    t.number(),
                    t.number(),
                    t.number(),
                    t.number(),
                    t.number(),
                    t.number(),
                ];
                ops.push(Op::Curve(
                    ox + c[0],
                    oy + c[1],
                    ox + c[2],
                    oy + c[3],
                    ox + c[4],
                    oy + c[5],
                ));
                (x, y) = (ox + c[4], oy + c[5]);
            }
            b'A' => {
                let (rx, _ry, _rot) = (t.number(), t.number(), t.number());
                let (large, sweep) = (t.flag(), t.flag());
                let (nx, ny) = (ox + t.number(), oy + t.number());
                ops.push(arc(x, y, nx, ny, rx, large, sweep));
                (x, y) = (nx, ny);
            }
            b'Z' => {
                ops.push(Op::Close);
                (x, y) = (sx, sy);
                if !t.at_number() {
                    continue;
                }
            }
            _ => break,
        }
    }
}

/// SVG endpoint arc to centre form, for circles (rx = ry, no rotation): SVG spec F.6.5.
fn arc(x0: f64, y0: f64, x1: f64, y1: f64, r: f64, large: bool, sweep: bool) -> Op {
    let (hx, hy) = ((x0 - x1) / 2.0, (y0 - y1) / 2.0);
    let d2 = hx * hx + hy * hy;
    let r = r.abs().max(d2.sqrt()); // too small a radius is scaled up (F.6.6)
    let sign = if large == sweep { -1.0 } else { 1.0 };
    let coef = sign * ((r * r - d2).max(0.0) / d2.max(f64::EPSILON)).sqrt();
    let (cxp, cyp) = (coef * hy, -coef * hx);
    Op::Arc {
        cx: cxp + (x0 + x1) / 2.0,
        cy: cyp + (y0 + y1) / 2.0,
        r,
        a0: (hy - cyp).atan2(hx - cxp),
        a1: (-hy - cyp).atan2(-hx - cxp),
        increasing: sweep,
    }
}

/// Build the path scaled from the 24-unit grid to `size` points.
pub fn cg_path(ops: &[Op], size: f64) -> CFRetained<CGMutablePath> {
    let p = CGMutablePath::new();
    let k = size / 24.0;
    let m = CGAffineTransform {
        a: k,
        b: 0.0,
        c: 0.0,
        d: k,
        tx: 0.0,
        ty: 0.0,
    };
    let m = &m as *const CGAffineTransform;
    // SAFETY: `m` points at a live transform for every call below.
    unsafe {
        for op in ops {
            match *op {
                Op::Move(x, y) => CGMutablePath::move_to_point(Some(&p), m, x, y),
                Op::Line(x, y) => CGMutablePath::add_line_to_point(Some(&p), m, x, y),
                Op::Curve(a, b, c, d, e, f) => {
                    CGMutablePath::add_curve_to_point(Some(&p), m, a, b, c, d, e, f)
                }
                Op::Arc {
                    cx,
                    cy,
                    r,
                    a0,
                    a1,
                    increasing,
                } => CGMutablePath::add_arc(Some(&p), m, cx, cy, r, a0, a1, !increasing),
                Op::RoundRect { x, y, w, h, r } => {
                    let rect = CGRect::new(CGPoint::new(x, y), CGSize::new(w, h));
                    let r = r.min(w / 2.0).min(h / 2.0);
                    CGMutablePath::add_rounded_rect(Some(&p), m, rect, r, r)
                }
                Op::Circle { cx, cy, r } => {
                    let rect =
                        CGRect::new(CGPoint::new(cx - r, cy - r), CGSize::new(2.0 * r, 2.0 * r));
                    CGMutablePath::add_ellipse_in_rect(Some(&p), m, rect)
                }
                Op::Close => CGMutablePath::close_subpath(Some(&p)),
            }
        }
    }
    p
}

/// A `size`-point icon view whose stroke colour is `ink`. The view must be flipped so
/// the y-down grid draws upright.
pub fn view(mtm: MainThreadMarker, svg: &str, size: CGFloat, ink: &CGColor) -> Retained<NSView> {
    let v = crate::ui::icon_host(mtm);
    v.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(size, size)));
    v.setWantsLayer(true);
    let shape = CAShapeLayer::new();
    shape.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(size, size)));
    shape.setPath(Some(&cg_path(&parse(svg), size)));
    shape.setFillColor(None);
    shape.setStrokeColor(Some(ink));
    shape.setLineWidth(1.6 * size / 24.0);
    // SAFETY: framework constants, only read.
    unsafe {
        shape.setLineCap(kCALineCapRound);
        shape.setLineJoin(kCALineJoinRound);
    }
    if let Some(l) = v.layer() {
        l.addSublayer(&shape);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_graphics::CGPath;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn relative_lines_and_implicit_repeats() {
        let ops = parse(r#"<path d="M4 11l8-7 8 7v9h-5z"/>"#);
        assert_eq!(
            ops,
            vec![
                Op::Move(4.0, 11.0),
                Op::Line(12.0, 4.0),
                Op::Line(20.0, 11.0),
                Op::Line(20.0, 20.0),
                Op::Line(15.0, 20.0),
                Op::Close,
            ]
        );
    }

    #[test]
    fn decimals_and_touching_numbers() {
        let ops = parse(r#"<path d="M5.6 5.6l1.4 1.4M15 12h.01M17 7l1.4-1.4"/>"#);
        assert_eq!(ops[1], Op::Line(7.0, 7.0));
        assert_eq!(ops[3], Op::Line(15.01, 12.0));
        assert!(matches!(ops[5], Op::Line(x, y) if close(x, 18.4) && close(y, 5.6)));
    }

    #[test]
    fn arc_flags_without_separators() {
        // Lower half of a circle centred at (12, 13): "a6 6 0 01-12 0" from (18, 13).
        let ops = parse(r#"<path d="M18 13a6 6 0 01-12 0"/>"#);
        let Op::Arc {
            cx,
            cy,
            r,
            a0,
            a1,
            increasing,
        } = ops[1]
        else {
            panic!("{ops:?}")
        };
        assert!(
            close(cx, 12.0) && close(cy, 13.0) && close(r, 6.0),
            "{ops:?}"
        );
        assert!(close(a0, 0.0) && close(a1.abs(), std::f64::consts::PI));
        assert!(increasing);
    }

    #[test]
    fn rect_and_circle() {
        let ops = parse(
            r#"<rect x="7" y="3" width="10" height="18" rx="3"/><circle cx="6" cy="18" r="3"/>"#,
        );
        assert_eq!(
            ops[0],
            Op::RoundRect {
                x: 7.0,
                y: 3.0,
                w: 10.0,
                h: 18.0,
                r: 3.0
            }
        );
        assert_eq!(
            ops[1],
            Op::Circle {
                cx: 6.0,
                cy: 18.0,
                r: 3.0
            }
        );
    }

    #[test]
    fn every_icon_parses_and_stays_on_the_grid() {
        for svg in [
            HOME,
            SHORTS,
            SUBS,
            HISTORY,
            PLAYLISTS,
            WATCH_LATER,
            DOWNLOADS,
            TRENDING,
            MUSIC,
            GAMING,
            NEWS,
            SETTINGS,
            HELP,
            MENU,
            SEARCH,
            CUSTOMIZE,
        ] {
            let ops = parse(svg);
            assert!(!ops.is_empty(), "{svg}");
            let b = CGPath::bounding_box(Some(&cg_path(&ops, 24.0)));
            assert!(b.origin.x >= 0.0 && b.origin.y >= 0.0, "{svg}: {b:?}");
            assert!(
                b.origin.x + b.size.width <= 24.0 && b.origin.y + b.size.height <= 24.0,
                "{svg}: {b:?}"
            );
        }
    }
}
