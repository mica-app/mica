//! YouTube's storyboard: small pictures of a video, tiled into sheets, described by one
//! spec string in the player response. Pure parsing and arithmetic; fetching is the app's.

/// One quality level of a storyboard.
#[derive(Debug, Clone, PartialEq)]
pub struct Level {
    pub width: u32,
    pub height: u32,
    /// Frames in the whole video at this level.
    pub frames: u32,
    pub cols: u32,
    pub rows: u32,
    /// Milliseconds between frames; 0 means the frames spread over the whole video.
    pub interval_ms: u64,
    name: String,
    sigh: String,
    /// The URL with `$L` already replaced and `$N` still in it.
    template: String,
    pub index: usize,
}

/// Where a moment is on the sheets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub sheet: u32,
    pub col: u32,
    pub row: u32,
}

/// All levels of a spec; empty when it is malformed. Only i.ytimg.com addresses are kept.
pub fn parse(spec: &str) -> Vec<Level> {
    let mut parts = spec.split('|');
    let Some(base) = parts.next() else {
        return Vec::new();
    };
    if !base.starts_with("https://i.ytimg.com/") {
        return Vec::new();
    }
    parts
        .enumerate()
        .filter_map(|(i, p)| {
            let f: Vec<&str> = p.split('#').collect();
            if f.len() < 8 {
                return None;
            }
            let n = |k: usize| f[k].parse::<u32>().ok();
            let level = Level {
                width: n(0)?,
                height: n(1)?,
                frames: n(2)?,
                cols: n(3)?.max(1),
                rows: n(4)?.max(1),
                interval_ms: f[5].parse().ok()?,
                name: f[6].to_owned(),
                sigh: f[7].to_owned(),
                template: base.replace("$L", &i.to_string()),
                index: i,
            };
            (level.width > 0 && level.height > 0 && level.frames > 0).then_some(level)
        })
        .collect()
}

/// The level to show on a timeline: the smallest one at least `min_width` wide, else the
/// largest.
pub fn pick(levels: &[Level], min_width: u32) -> Option<&Level> {
    levels
        .iter()
        .filter(|l| l.width >= min_width)
        .min_by_key(|l| l.width)
        .or_else(|| levels.iter().max_by_key(|l| l.width))
}

impl Level {
    fn per_sheet(&self) -> u32 {
        self.cols * self.rows
    }

    pub fn sheets(&self) -> u32 {
        self.frames.div_ceil(self.per_sheet())
    }

    /// The sheet, column and row showing second `t` of a video `duration` seconds long.
    pub fn cell(&self, t: f64, duration: f64) -> Cell {
        let frame = if self.interval_ms > 0 {
            (t.max(0.0) * 1000.0 / self.interval_ms as f64) as u32
        } else if duration > 0.0 {
            (t.max(0.0) / duration * f64::from(self.frames)) as u32
        } else {
            0
        }
        .min(self.frames - 1);
        let in_sheet = frame % self.per_sheet();
        Cell {
            sheet: frame / self.per_sheet(),
            col: in_sheet % self.cols,
            row: in_sheet / self.cols,
        }
    }

    /// The address of sheet number `sheet`.
    pub fn url(&self, sheet: u32) -> String {
        let name = self.name.replace("$M", &sheet.to_string());
        let sep = if self.template.contains('?') {
            '&'
        } else {
            '?'
        };
        format!(
            "{}{sep}sigh={}",
            self.template.replace("$N", &name),
            self.sigh
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = "https://i.ytimg.com/sb/ABC/storyboard3_L$L/$N.jpg?sqp=xyz|48#27#100#10#10#0#default#rs$AAA|160#90#101#5#5#2000#M$M#rs$BBB";

    #[test]
    fn levels_parse_and_other_hosts_are_refused() {
        let l = parse(SPEC);
        assert_eq!(l.len(), 2);
        assert_eq!(
            (l[1].width, l[1].cols, l[1].rows, l[1].interval_ms),
            (160, 5, 5, 2000)
        );
        assert!(parse("https://evil.example/x|1#1#1#1#1#0#a#b").is_empty());
        assert!(parse("garbage").is_empty());
    }

    #[test]
    fn the_wanted_level_is_the_smallest_big_enough() {
        let l = parse(SPEC);
        assert_eq!(pick(&l, 100).map(|x| x.width), Some(160));
        assert_eq!(pick(&l, 40).map(|x| x.width), Some(48));
        assert_eq!(pick(&l, 500).map(|x| x.width), Some(160));
    }

    #[test]
    fn a_moment_maps_to_a_sheet_column_and_row() {
        let l = parse(SPEC);
        let c = l[1].cell(0.0, 200.0);
        assert_eq!(
            c,
            Cell {
                sheet: 0,
                col: 0,
                row: 0
            }
        );
        // 2 s per frame, 25 frames a sheet: second 50 is frame 25, the first of sheet 1.
        assert_eq!(
            l[1].cell(50.0, 200.0),
            Cell {
                sheet: 1,
                col: 0,
                row: 0
            }
        );
        // Past the end stays on the last frame (100 of 0..=100).
        assert_eq!(l[1].cell(9999.0, 200.0).sheet, 4);
        // Interval 0: frames spread over the duration.
        assert_eq!(
            l[0].cell(100.0, 200.0),
            Cell {
                sheet: 0,
                col: 0,
                row: 5
            }
        );
        assert_eq!(l[1].sheets(), 5);
    }

    #[test]
    fn sheet_addresses_carry_the_level_name_and_signature() {
        let l = parse(SPEC);
        assert_eq!(
            l[1].url(3),
            "https://i.ytimg.com/sb/ABC/storyboard3_L1/M3.jpg?sqp=xyz&sigh=rs$BBB"
        );
        assert!(l[0].url(0).contains("/default.jpg?sqp=xyz&sigh=rs$AAA"));
    }
}
