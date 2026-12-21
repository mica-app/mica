//! The Viewing time tab of Library: today and this week, a bar per day for the last 14
//! days (long videos and Shorts), and the channels watched most. Built from `stats`.

use std::cell::RefCell;

use mica_store::DayTotal;
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::{NSDate, NSDateFormatter, NSString, NSTimeZone};

use crate::state;
use crate::stats::{day_of, duration_text, limit_minutes};
use crate::theme::*;
use crate::ui::{Delegate, FlipView, flip, label, rect, text_height, wrapping};

const DAYS: i64 = 14;
const CHANNELS: i64 = 8;
const COLUMN_MAX: f64 = 720.0;
const CHART_H: f64 = 150.0;

/// What the page shows, already merged with seconds not yet written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Data {
    pub today: i64,
    pub days: Vec<DayTotal>,
    pub channels: Vec<(String, i64)>,
}

impl Data {
    pub(crate) fn total(&self, f: impl Fn(&DayTotal) -> i64) -> i64 {
        self.days.iter().map(f).sum()
    }
    fn week(&self) -> i64 {
        self.days
            .iter()
            .filter(|d| d.day > self.today - 7)
            .map(|d| d.long_s + d.short_s)
            .sum()
    }
}

/// One entry for each of the `DAYS` days ending today, with zeros where nothing was watched.
pub(crate) fn series(stored: &[DayTotal], today: i64) -> Vec<DayTotal> {
    (today - DAYS + 1..=today)
        .map(|day| {
            stored
                .iter()
                .find(|d| d.day == day)
                .copied()
                .unwrap_or(DayTotal {
                    day,
                    long_s: 0,
                    short_s: 0,
                })
        })
        .collect()
}

/// Add seconds not yet written to the stored totals.
pub(crate) fn merge(
    mut data: Data,
    unwritten: &[(i64, String, bool, i64)],
    first_day: i64,
) -> Data {
    for (day, channel, short, secs) in unwritten {
        if *day < first_day || *day > data.today {
            continue;
        }
        if let Some(d) = data.days.iter_mut().find(|d| d.day == *day) {
            if *short {
                d.short_s += secs;
            } else {
                d.long_s += secs;
            }
        }
        if channel.is_empty() {
            continue;
        }
        match data.channels.iter_mut().find(|c| c.0 == *channel) {
            Some(c) => c.1 += secs,
            None => data.channels.push((channel.clone(), *secs)),
        }
    }
    data.channels
        .sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    data.channels.truncate(CHANNELS as usize);
    data
}

/// A chart top that is a round amount: the next half hour above the tallest day.
pub(crate) fn chart_top(max_secs: i64) -> i64 {
    (max_secs.max(1) + 1799) / 1800 * 1800
}

thread_local! {
    static PAGE: RefCell<Option<(Retained<FlipView>, Data)>> = const { RefCell::new(None) };
}

fn day_text(day: i64, format: &str) -> String {
    let f = NSDateFormatter::new();
    f.setTimeZone(Some(&NSTimeZone::timeZoneForSecondsFromGMT(0)));
    f.setDateFormat(Some(&NSString::from_str(format)));
    let d = NSDate::dateWithTimeIntervalSince1970((day * 86_400 + 43_200) as f64);
    f.stringFromDate(&d).to_string()
}

impl Delegate {
    /// Load and show Viewing time.
    pub(crate) fn show_stats(&self) {
        let generation = self.ivars().generation.get();
        let today = day_of(crate::lockin::now_ms(), crate::lockin::tz_offset_min());
        let first = today - DAYS + 1;
        let waiting = crate::stats::unwritten();
        state::with_store(
            move |s| {
                Ok((
                    s.watch_days(first, today)?,
                    s.top_channels(first, today, CHANNELS)?,
                ))
            },
            move |d, r| {
                if generation != d.ivars().generation.get() {
                    return;
                }
                let Some((days, channels)) = r else {
                    return d.show_status("Couldn't read your viewing time. Try again.", true);
                };
                let data = Data {
                    today,
                    days: series(&days, today),
                    channels,
                };
                d.build_stats(merge(data, &waiting, first));
            },
        );
    }

    fn build_stats(&self, data: Data) {
        let doc = flip(self.mtm(), Some(pal().bg), 0.0);
        let v = self.views();
        v.scroll.setHidden(true);
        v.watch_scroll.setDocumentView(Some(&doc));
        v.watch_scroll.setHidden(false);
        PAGE.with_borrow_mut(|p| *p = Some((doc, data)));
        self.show_status("", false);
        self.layout_stats();
    }

    /// Draw the page again for the width it has (also after a palette change).
    pub(crate) fn layout_stats(&self) {
        let on_page = matches!(
            &*self.ivars().route.borrow(),
            crate::ui::Route::Page(i) if crate::ui::SIDE[*i] == "Viewing time"
        );
        if !on_page {
            return;
        }
        let Some((doc, data)) = PAGE.with_borrow(Clone::clone) else {
            return;
        };
        let mtm = self.mtm();
        for s in doc.subviews().iter() {
            s.removeFromSuperview();
        }
        let p = pal();
        let width = self.views().watch_scroll.contentSize().width;
        let cw = (width - 2.0 * PAD).clamp(280.0, COLUMN_MAX);
        let mut y = 16.0;

        // Today, the week, the daily average.
        let busy = data
            .days
            .iter()
            .filter(|d| d.long_s + d.short_s > 0)
            .count()
            .max(1) as i64;
        let all = data.total(|d| d.long_s + d.short_s);
        let today_s = data
            .days
            .iter()
            .find(|d| d.day == data.today)
            .map_or(0, |d| d.long_s + d.short_s);
        let cell = cw / 3.0;
        for (i, (big, small)) in [
            (duration_text(today_s), "Today"),
            (duration_text(data.week()), "Last 7 days"),
            (duration_text(all / busy), "A day, on days you watched"),
        ]
        .iter()
        .enumerate()
        {
            let x = PAD + cell * i as f64;
            let b = label(mtm, big, 22.0, true, p.ink);
            b.setFrame(rect(x, y, cell - 8.0, 30.0));
            let s = label(mtm, small, 13.0, false, p.mute);
            s.setFrame(rect(x, y + 32.0, cell - 8.0, 18.0));
            doc.addSubview(&b);
            doc.addSubview(&s);
        }
        y += 66.0;

        // The limit, if there is one.
        let limit_line = match limit_minutes() {
            Some(m) => {
                let left = i64::from(m) * 60 - today_s;
                let how = if state::get::<mica_core::settings::DailyLimitStop>() {
                    "Mica locks until tomorrow when it is reached."
                } else {
                    "You get a reminder when it is reached."
                };
                if left > 0 {
                    format!(
                        "Daily limit {}: {} left today. {how}",
                        duration_text(i64::from(m) * 60),
                        duration_text(left)
                    )
                } else {
                    format!(
                        "Daily limit {} reached today. {how}",
                        duration_text(i64::from(m) * 60)
                    )
                }
            }
            None => "No daily limit. You can choose one in Settings, under General.".into(),
        };
        let l = wrapping(mtm, &limit_line, 13.0, false, p.mute, 0);
        let h = text_height(&l, cw);
        l.setFrame(rect(PAD, y, cw, h));
        doc.addSubview(&l);
        y += h + 28.0;

        // Bars.
        let head = label(mtm, "Last 14 days", 18.0, true, p.ink);
        head.setFrame(rect(PAD, y, cw, 26.0));
        doc.addSubview(&head);
        y += 40.0;
        let max = data
            .days
            .iter()
            .map(|d| d.long_s + d.short_s)
            .max()
            .unwrap_or(0);
        let top = chart_top(max);
        let top_label = label(mtm, &duration_text(top), 11.0, false, p.mute);
        top_label.setFrame(rect(PAD, y - 16.0, 120.0, 14.0));
        doc.addSubview(&top_label);
        let base = flip(mtm, Some(p.line), 0.0);
        base.setFrame(rect(PAD, y + CHART_H, cw, 1.0));
        doc.addSubview(&base);
        let slot = cw / DAYS as f64;
        let bar_w = (slot * 0.6).floor();
        for (i, d) in data.days.iter().enumerate() {
            let x = PAD + slot * i as f64 + (slot - bar_w) / 2.0;
            let scale = CHART_H / top as f64;
            let (long_h, short_h) = (d.long_s as f64 * scale, d.short_s as f64 * scale);
            let tip = format!(
                "{}: {}",
                day_text(d.day, "EEEE d MMMM"),
                duration_text(d.long_s + d.short_s)
            );
            let total_h = long_h + short_h;
            let host = flip(mtm, None, 0.0);
            host.setFrame(rect(
                x,
                y + CHART_H - total_h.max(2.0),
                bar_w,
                total_h.max(2.0),
            ));
            host.setToolTip(Some(&NSString::from_str(&tip)));
            host.setAccessibilityElement(true);
            host.setAccessibilityLabel(Some(&NSString::from_str(&tip)));
            if total_h < 1.0 {
                let stub = flip(mtm, Some(p.line), 0.0);
                stub.setFrame(rect(0.0, 0.0, bar_w, 2.0));
                host.addSubview(&stub);
            } else {
                let shorts = flip(mtm, Some(p.mute), 0.0);
                shorts.setFrame(rect(0.0, 0.0, bar_w, short_h));
                let long = flip(mtm, Some(p.acc), 0.0);
                long.setFrame(rect(0.0, short_h, bar_w, long_h));
                host.addSubview(&shorts);
                host.addSubview(&long);
            }
            doc.addSubview(&host);
            let today = d.day == data.today;
            for (row, text) in [(0.0, day_text(d.day, "EEE")), (14.0, day_text(d.day, "d"))] {
                let t = label(mtm, &text, 11.0, today, if today { p.ink } else { p.mute });
                t.setAlignment(NSTextAlignment::Center);
                t.setFrame(rect(
                    PAD + slot * i as f64,
                    y + CHART_H + 6.0 + row,
                    slot,
                    14.0,
                ));
                doc.addSubview(&t);
            }
        }
        y += CHART_H + 44.0;

        // Shorts against long videos.
        let (long, short) = (data.total(|d| d.long_s), data.total(|d| d.short_s));
        let long_share = if long + short == 0 {
            0
        } else {
            long * 100 / (long + short)
        };
        let share = |is_long: bool| {
            if is_long {
                long_share
            } else {
                100 - long_share
            }
        };
        for (i, (color, name, secs)) in [(p.acc, "Long videos", long), (p.mute, "Shorts", short)]
            .into_iter()
            .enumerate()
        {
            let x = PAD + (cw / 2.0) * i as f64;
            let dot = flip(mtm, Some(color), 2.0);
            dot.setFrame(rect(x, y + 3.0, 10.0, 10.0));
            let t = label(
                mtm,
                &format!(
                    "{name}  {}  ({}%)",
                    duration_text(secs),
                    share(name == "Long videos")
                ),
                13.0,
                false,
                p.ink,
            );
            t.setFrame(rect(x + 18.0, y, cw / 2.0 - 24.0, 18.0));
            doc.addSubview(&dot);
            doc.addSubview(&t);
        }
        y += 44.0;

        // Channels.
        let head = label(mtm, "Channels you watched most", 18.0, true, p.ink);
        head.setFrame(rect(PAD, y, cw, 26.0));
        doc.addSubview(&head);
        y += 36.0;
        if data.channels.is_empty() {
            let t = label(
                mtm,
                "Channels appear here once you have watched some.",
                14.0,
                false,
                p.mute,
            );
            t.setFrame(rect(PAD, y, cw, 20.0));
            doc.addSubview(&t);
            y += 28.0;
        }
        let most = data.channels.first().map_or(1, |c| c.1).max(1);
        for (name, secs) in &data.channels {
            let n = label(mtm, name, 14.0, false, p.ink);
            n.setFrame(rect(PAD, y, cw * 0.4, 20.0));
            let t = label(mtm, &duration_text(*secs), 14.0, false, p.mute);
            t.setAlignment(NSTextAlignment::Right);
            t.setFrame(rect(PAD + cw - 90.0, y, 90.0, 20.0));
            let track = cw * 0.4 + 12.0;
            let room = cw - track - 100.0;
            let bar = flip(mtm, Some(p.acc), 3.0);
            bar.setFrame(rect(
                PAD + track,
                y + 6.0,
                (room * *secs as f64 / most as f64).max(3.0),
                8.0,
            ));
            for v in [&*n as &NSView, &t, &bar] {
                doc.addSubview(v);
            }
            y += 30.0;
        }
        y += 24.0;

        let note = wrapping(
            mtm,
            "Time is counted while a video or a Short plays, on this Mac. Nothing is counted in Incognito or while history is paused.",
            13.0,
            false,
            p.mute,
            0,
        );
        let h = text_height(&note, cw);
        note.setFrame(rect(PAD, y, cw, h));
        doc.addSubview(&note);
        y += h + 40.0;
        doc.setFrame(rect(0.0, 0.0, width, y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(day: i64, long_s: i64, short_s: i64) -> DayTotal {
        DayTotal {
            day,
            long_s,
            short_s,
        }
    }

    #[test]
    fn the_series_has_fourteen_days_ending_today() {
        let s = series(&[d(98, 60, 0), d(100, 10, 5), d(50, 1, 1)], 100);
        assert_eq!(s.len(), 14);
        assert_eq!((s[0].day, s[13].day), (87, 100));
        assert_eq!((s[11].long_s, s[12].long_s, s[13].short_s), (60, 0, 5));
    }

    #[test]
    fn unwritten_seconds_join_the_totals_and_channels() {
        let data = Data {
            today: 10,
            days: series(&[d(10, 100, 0)], 10),
            channels: vec![("A".into(), 100)],
        };
        let m = merge(
            data,
            &[
                (10, "A".into(), false, 20),
                (10, "B".into(), true, 200),
                (10, String::new(), false, 5),
                (-50, "Z".into(), false, 99),
            ],
            -3,
        );
        assert_eq!((m.days[13].long_s, m.days[13].short_s), (125, 200));
        assert_eq!(m.channels, [("B".to_string(), 200), ("A".to_string(), 120)]);
    }

    #[test]
    fn the_chart_top_is_a_half_hour_step() {
        assert_eq!(chart_top(0), 1800);
        assert_eq!(chart_top(1800), 1800);
        assert_eq!(chart_top(1801), 3600);
    }
}
