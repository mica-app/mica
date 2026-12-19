//! Persistent download queue and progress records.

use rusqlite::params;

use crate::{Result, Store};

/// One row of the `download` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadRow {
    pub id: String,
    pub video_id: String,
    pub playlist_id: Option<String>,
    pub state: String,
    pub quality: String,
    pub audio_only: bool,
    pub bytes_total: i64,
    pub bytes_done: i64,
    pub part_paths: Option<String>,
    pub file_bookmark: Option<Vec<u8>>,
    pub error: Option<String>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
}

const DL_COLS: &str = "id, video_id, playlist_id, state, quality, audio_only, bytes_total, bytes_done, part_paths, file_bookmark, error, created_at, finished_at";

fn row_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<DownloadRow> {
    Ok(DownloadRow {
        id: r.get(0)?,
        video_id: r.get(1)?,
        playlist_id: r.get(2)?,
        state: r.get(3)?,
        quality: r.get(4)?,
        audio_only: r.get::<_, i64>(5)? != 0,
        bytes_total: r.get(6)?,
        bytes_done: r.get(7)?,
        part_paths: r.get(8)?,
        file_bookmark: r.get(9)?,
        error: r.get(10)?,
        created_at: r.get(11)?,
        finished_at: r.get(12)?,
    })
}

impl Store {
    /// Insert a new download row into the queue.
    pub fn enqueue_download(&self, row: &DownloadRow) -> Result<()> {
        let row = row.clone();
        self.write(move |c| {
            c.execute(
                &format!(
                    "INSERT INTO download ({DL_COLS})
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)"
                ),
                params![
                    row.id,
                    row.video_id,
                    row.playlist_id,
                    row.state,
                    row.quality,
                    i64::from(row.audio_only),
                    row.bytes_total,
                    row.bytes_done,
                    row.part_paths,
                    row.file_bookmark,
                    row.error,
                    row.created_at,
                    row.finished_at,
                ],
            )?;
            Ok(())
        })
    }

    /// Upsert video metadata and enqueue its download row in one transaction.
    pub fn enqueue_video_download(
        &self,
        video: &crate::data::VideoRow,
        row: &DownloadRow,
    ) -> Result<()> {
        let video = video.clone();
        let row = row.clone();
        self.write(move |c| {
            let t = c.transaction()?;
            crate::data::upsert_video(&t, &video, row.created_at)?;
            t.execute(
                &format!(
                    "INSERT INTO download ({DL_COLS})
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)"
                ),
                params![
                    row.id,
                    row.video_id,
                    row.playlist_id,
                    row.state,
                    row.quality,
                    i64::from(row.audio_only),
                    row.bytes_total,
                    row.bytes_done,
                    row.part_paths,
                    row.file_bookmark,
                    row.error,
                    row.created_at,
                    row.finished_at,
                ],
            )?;
            t.commit()?;
            Ok(())
        })
    }

    /// Update the stored quality label and saved path (`part_paths`) for a download.
    pub fn set_download_path(&self, id: &str, quality: &str, path: &str) -> Result<()> {
        let id = id.to_owned();
        let quality = quality.to_owned();
        let path = path.to_owned();
        self.write(move |c| {
            c.execute(
                "UPDATE download SET quality = ?2, part_paths = ?3 WHERE id = ?1",
                params![id, quality, path],
            )?;
            Ok(())
        })
    }

    /// List all downloads paired with their stored video metadata, newest first.
    pub fn list_downloads_with_videos(
        &self,
    ) -> Result<Vec<(DownloadRow, Option<crate::data::VideoRow>)>> {
        let d_cols = "d.id, d.video_id, d.playlist_id, d.state, d.quality, d.audio_only, \
                      d.bytes_total, d.bytes_done, d.part_paths, d.file_bookmark, d.error, \
                      d.created_at, d.finished_at";
        let v_cols = crate::data::VIDEO_COLS;
        self.read(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {d_cols}, {v_cols} FROM download d
                 LEFT JOIN video v ON v.id = d.video_id
                 ORDER BY d.created_at DESC"
            ))?;
            let rows = stmt
                .query_map([], |r| {
                    let dl = row_from(r)?;
                    let vid_id: Option<String> = r.get(13)?;
                    let video = vid_id.map(|_| crate::data::video_from(r, 13)).transpose()?;
                    Ok((dl, video))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    /// List all downloads, newest first (`created_at DESC`).
    pub fn list_downloads(&self) -> Result<Vec<DownloadRow>> {
        self.read(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {DL_COLS} FROM download ORDER BY created_at DESC"
            ))?;
            let rows = stmt
                .query_map([], row_from)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    /// Update the transferred and total byte counts for a download.
    pub fn update_download_progress(
        &self,
        id: &str,
        bytes_done: i64,
        bytes_total: i64,
    ) -> Result<()> {
        let id = id.to_owned();
        self.write(move |c| {
            c.execute(
                "UPDATE download SET bytes_done = ?2, bytes_total = ?3 WHERE id = ?1",
                params![id, bytes_done, bytes_total],
            )?;
            Ok(())
        })
    }

    /// Transition a download's state, optional error message, and optional finish timestamp.
    pub fn set_download_state(
        &self,
        id: &str,
        state: &str,
        error: Option<&str>,
        finished_at: Option<i64>,
    ) -> Result<()> {
        let id = id.to_owned();
        let state = state.to_owned();
        let error = error.map(str::to_owned);
        self.write(move |c| {
            c.execute(
                "UPDATE download SET state = ?2, error = ?3, finished_at = ?4 WHERE id = ?1",
                params![id, state, error, finished_at],
            )?;
            Ok(())
        })
    }

    /// Remove a download row by id.
    pub fn remove_download(&self, id: &str) -> Result<()> {
        let id = id.to_owned();
        self.write(move |c| {
            c.execute("DELETE FROM download WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    /// Bytes accounted for across all downloads: `bytes_total` when `done`, otherwise the
    /// `bytes_done` already on disk (failed and paused rows keep their parts for resuming).
    pub fn total_download_bytes(&self) -> Result<i64> {
        self.total_download_bytes_excluding("")
    }

    /// As [`Self::total_download_bytes`], leaving out the row `id`.
    pub fn total_download_bytes_excluding(&self, id: &str) -> Result<i64> {
        let id = id.to_owned();
        self.read(move |c| {
            Ok(c.query_row(
                "SELECT COALESCE(SUM(CASE WHEN state = 'done' THEN bytes_total ELSE bytes_done END), 0)
                 FROM download
                 WHERE id != ?1",
                [id],
                |r| r.get(0),
            )?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDb;
    use crate::{SCHEMA_VERSION, user_version};

    fn sample(id: &str, video_id: &str, created_at: i64) -> DownloadRow {
        DownloadRow {
            id: id.into(),
            video_id: video_id.into(),
            playlist_id: None,
            state: "queued".into(),
            quality: "1080p".into(),
            audio_only: false,
            bytes_total: 0,
            bytes_done: 0,
            part_paths: None,
            file_bookmark: None,
            error: None,
            created_at,
            finished_at: None,
        }
    }

    #[test]
    fn migration_v4_creates_download_table_and_index() {
        let t = TempDb::new("dl-v4");
        let s = Store::open(&t.path()).unwrap();
        s.read(|c| {
            assert_eq!(user_version(c)?, 4);
            assert_eq!(SCHEMA_VERSION, 4);
            let idx: i64 = c.query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_dl_state'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(idx, 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn enqueue_list_order_and_round_trip() {
        let t = TempDb::new("dl-list");
        let s = Store::open(&t.path()).unwrap();
        assert_eq!(s.list_downloads().unwrap(), vec![]);
        assert_eq!(s.total_download_bytes().unwrap(), 0);

        let mut d1 = sample("d1", "vid1", 1000);
        d1.playlist_id = Some("pl1".into());
        d1.audio_only = true;
        d1.part_paths = Some("[\"a.part\"]".into());
        d1.file_bookmark = Some(vec![1, 2, 3, 4]);

        let d2 = sample("d2", "vid2", 2000);
        s.enqueue_download(&d1).unwrap();
        s.enqueue_download(&d2).unwrap();

        let listed = s.list_downloads().unwrap();
        assert_eq!(listed, vec![d2, d1]);
    }

    #[test]
    fn progress_state_total_bytes_and_remove() {
        let t = TempDb::new("dl-ops");
        let s = Store::open(&t.path()).unwrap();
        s.enqueue_download(&sample("d1", "vid1", 100)).unwrap();
        s.enqueue_download(&sample("d2", "vid2", 200)).unwrap();

        s.update_download_progress("d1", 400, 1000).unwrap();
        s.update_download_progress("d2", 250, 500).unwrap();
        assert_eq!(s.total_download_bytes().unwrap(), 650);

        s.set_download_state("d1", "done", None, Some(1500))
            .unwrap();
        // d1 counts bytes_total (1000) because state == 'done'; d2 counts bytes_done (250).
        assert_eq!(s.total_download_bytes().unwrap(), 1250);

        s.set_download_state("d2", "failed", Some("network timeout"), None)
            .unwrap();
        // A failed row keeps its parts for resuming, so its bytes still count.
        assert_eq!(s.total_download_bytes().unwrap(), 1250);
        assert_eq!(s.total_download_bytes_excluding("d2").unwrap(), 1000);
        let listed = s.list_downloads().unwrap();
        assert_eq!(listed[0].id, "d2");
        assert_eq!(listed[0].state, "failed");
        assert_eq!(listed[0].error.as_deref(), Some("network timeout"));
        assert_eq!(listed[0].finished_at, None);
        assert_eq!(listed[1].id, "d1");
        assert_eq!(listed[1].state, "done");
        assert_eq!(listed[1].error, None);
        assert_eq!(listed[1].finished_at, Some(1500));

        s.remove_download("d1").unwrap();
        assert_eq!(s.total_download_bytes().unwrap(), 250);
        assert_eq!(s.list_downloads().unwrap().len(), 1);
    }
}
