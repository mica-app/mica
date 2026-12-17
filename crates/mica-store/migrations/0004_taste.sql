-- Imported YouTube data and what Home learned from it. Everything here stays on this Mac and
-- goes when watch history is cleared.

-- A second import of the same file must add nothing: a watch is told apart by video and time.
CREATE INDEX idx_history_vid_time ON history(video_id, watched_at);

-- YouTube Music entries: they count for taste (less) but never show in History.
CREATE TABLE music_watch (
    video_id TEXT NOT NULL,
    watched_at INTEGER NOT NULL,
    title TEXT NOT NULL,
    channel TEXT NOT NULL,
    PRIMARY KEY (video_id, watched_at)
) WITHOUT ROWID;

-- Every imported search (the suggestion list keeps only the newest 200 of them).
CREATE TABLE import_search (
    query TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (query, at)
) WITHOUT ROWID;

-- The taste profile: one small row of JSON that the database itself checks.
CREATE TABLE taste (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    json TEXT NOT NULL CHECK (json_valid(json) AND length(json) <= 524288),
    built_at INTEGER NOT NULL
);
