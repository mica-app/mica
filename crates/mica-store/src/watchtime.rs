//! Seconds watched per local day, channel and kind (Shorts or long videos), counted from
//! playback. History's `seconds_watched` is a position, which a seek changes, so it is not
//! used for totals.

use rusqlite::params;

use crate::data::collect;
use crate::{Result, Store};

/// One day's total, split into long videos and Shorts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayTotal {
    pub day: i64,
    pub long_s: i64,
    pub short_s: i64,
}

impl Store {
    /// Add watched seconds to a day. Counts are whole seconds; zero is ignored.
    pub fn add_watch_time(&self, day: i64, channel: &str, short: bool, seconds: i64) -> Result<()> {
        if seconds <= 0 {
            return Ok(());
        }
        let channel = channel.to_owned();
        self.write(move |c| {
            c.execute(
                "INSERT INTO watch_time (day, channel, short, seconds) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(day, channel, short) DO UPDATE SET seconds = seconds + ?4",
                params![day, channel, short, seconds],
            )?;
            Ok(())
        })
    }

    /// Totals for the days `from..=to` that have any watching, oldest first.
    pub fn watch_days(&self, from: i64, to: i64) -> Result<Vec<DayTotal>> {
        self.read(|c| {
            let mut s = c.prepare(
                "SELECT day, SUM(CASE WHEN short = 0 THEN seconds ELSE 0 END),
                        SUM(CASE WHEN short = 1 THEN seconds ELSE 0 END)
                 FROM watch_time WHERE day BETWEEN ?1 AND ?2 GROUP BY day ORDER BY day",
            )?;
            collect(s.query_map(params![from, to], |r| {
                Ok(DayTotal {
                    day: r.get(0)?,
                    long_s: r.get(1)?,
                    short_s: r.get(2)?,
                })
            })?)
        })
    }

    /// The channels watched most in `from..=to`, most seconds first. Unknown channels
    /// (empty title) are left out.
    pub fn top_channels(&self, from: i64, to: i64, limit: i64) -> Result<Vec<(String, i64)>> {
        self.read(|c| {
            let mut s = c.prepare(
                "SELECT channel, SUM(seconds) AS t FROM watch_time
                 WHERE day BETWEEN ?1 AND ?2 AND channel != ''
                 GROUP BY channel ORDER BY t DESC, channel LIMIT ?3",
            )?;
            collect(s.query_map(params![from, to, limit.clamp(1, 50)], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?)
        })
    }

    pub fn clear_watch_time(&self) -> Result<()> {
        self.write(|c| {
            c.execute("DELETE FROM watch_time", [])?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::Store;
    use crate::testing::TempDb;

    #[test]
    fn adds_up_per_day_and_channel() {
        let t = TempDb::new("watchtime");
        let s = Store::open(&t.path()).unwrap();
        s.add_watch_time(100, "A", false, 60).unwrap();
        s.add_watch_time(100, "A", false, 30).unwrap();
        s.add_watch_time(100, "B", true, 20).unwrap();
        s.add_watch_time(101, "A", false, 10).unwrap();
        s.add_watch_time(101, "", false, 500).unwrap();
        s.add_watch_time(101, "A", false, 0).unwrap();
        let d = s.watch_days(100, 101).unwrap();
        assert_eq!((d[0].long_s, d[0].short_s), (90, 20));
        assert_eq!((d[1].long_s, d[1].short_s), (510, 0));
        assert_eq!(s.watch_days(102, 110).unwrap(), []);
        let top = s.top_channels(100, 101, 5).unwrap();
        assert_eq!(top, [("A".to_string(), 100), ("B".to_string(), 20)]);
        s.clear_watch_time().unwrap();
        assert!(s.watch_days(0, 1000).unwrap().is_empty());
    }

    #[test]
    fn clearing_all_history_clears_watch_time() {
        let t = TempDb::new("watchtime-history");
        let s = Store::open(&t.path()).unwrap();
        s.add_watch_time(5, "A", false, 60).unwrap();
        s.delete_history(Some(1)).unwrap();
        assert_eq!(s.watch_days(0, 10).unwrap().len(), 1);
        s.delete_history(None).unwrap();
        assert!(s.watch_days(0, 10).unwrap().is_empty());
    }
}
