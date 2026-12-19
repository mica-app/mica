CREATE TABLE download (
    id TEXT PRIMARY KEY,
    video_id TEXT NOT NULL,
    playlist_id TEXT,
    state TEXT NOT NULL,
    quality TEXT NOT NULL,
    audio_only INTEGER NOT NULL DEFAULT 0,
    bytes_total INTEGER NOT NULL DEFAULT 0,
    bytes_done INTEGER NOT NULL DEFAULT 0,
    part_paths TEXT,
    file_bookmark BLOB,
    error TEXT,
    created_at INTEGER NOT NULL,
    finished_at INTEGER
);
CREATE INDEX idx_dl_state ON download(state);
