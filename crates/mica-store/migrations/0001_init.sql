-- UI build 1 schema (technical plan §5). Times are unix milliseconds. Tables a user owns
-- carry updated_at and a deleted tombstone so 1.1 sync can merge without a schema change.

CREATE TABLE setting (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,            -- JSON
    updated_at INTEGER NOT NULL
);

CREATE TABLE shortcut (
    command_id TEXT PRIMARY KEY,
    keys TEXT NOT NULL,             -- JSON array of chords; only rebinds are stored
    updated_at INTEGER NOT NULL
);

CREATE TABLE channel (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    handle TEXT,
    avatar_url TEXT,
    subscribers TEXT,
    fetched_at INTEGER NOT NULL
);

CREATE TABLE subscription (
    channel_id TEXT PRIMARY KEY REFERENCES channel(id),
    added_at INTEGER NOT NULL,
    source TEXT NOT NULL,           -- takeout / opml / freetube / newpipe / manual / mica
    notify INTEGER NOT NULL DEFAULT 0,
    last_rss_at INTEGER,
    next_rss_at INTEGER,
    etag TEXT,
    last_modified TEXT,
    fail_count INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_sub_next ON subscription(next_rss_at);

CREATE TABLE video (
    id TEXT PRIMARY KEY,
    channel_id TEXT,
    title TEXT NOT NULL,
    channel_title TEXT,
    duration_s INTEGER,
    published_at INTEGER,
    views TEXT,
    is_short INTEGER NOT NULL DEFAULT 0,
    is_live INTEGER NOT NULL DEFAULT 0,
    thumb_url TEXT,
    fetched_at INTEGER NOT NULL
);
CREATE INDEX idx_video_channel_pub ON video(channel_id, published_at DESC);

CREATE TABLE feed_item (
    video_id TEXT PRIMARY KEY REFERENCES video(id),
    channel_id TEXT NOT NULL,
    published_at INTEGER NOT NULL,
    seen INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_feed_pub ON feed_item(published_at DESC);

CREATE TABLE progress (
    video_id TEXT PRIMARY KEY,
    position_s REAL NOT NULL,
    duration_s REAL,
    finished INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_progress_recent ON progress(updated_at DESC) WHERE finished = 0;

CREATE TABLE history (
    id INTEGER PRIMARY KEY,
    video_id TEXT NOT NULL,
    title TEXT NOT NULL,
    channel TEXT NOT NULL,
    watched_at INTEGER NOT NULL,
    seconds_watched REAL NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_history_time ON history(watched_at DESC);

-- History search; kept in step with history by triggers (external content table).
CREATE VIRTUAL TABLE history_fts USING fts5(
    title, channel, content='history', content_rowid='id'
);
CREATE TRIGGER history_ai AFTER INSERT ON history BEGIN
    INSERT INTO history_fts(rowid, title, channel) VALUES (new.id, new.title, new.channel);
END;
CREATE TRIGGER history_ad AFTER DELETE ON history BEGIN
    INSERT INTO history_fts(history_fts, rowid, title, channel)
        VALUES ('delete', old.id, old.title, old.channel);
END;
CREATE TRIGGER history_au AFTER UPDATE OF title, channel ON history BEGIN
    INSERT INTO history_fts(history_fts, rowid, title, channel)
        VALUES ('delete', old.id, old.title, old.channel);
    INSERT INTO history_fts(rowid, title, channel) VALUES (new.id, new.title, new.channel);
END;

CREATE TABLE playlist (
    id TEXT PRIMARY KEY,            -- UUIDv7 text, or 'watch_later'
    kind TEXT NOT NULL,             -- local / saved_remote / watch_later
    title TEXT NOT NULL,
    remote_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE playlist_item (
    playlist_id TEXT NOT NULL REFERENCES playlist(id),
    video_id TEXT NOT NULL,
    position REAL NOT NULL,
    added_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (playlist_id, video_id)
);
CREATE INDEX idx_pl_pos ON playlist_item(playlist_id, position);

CREATE TABLE queue_item (
    position REAL PRIMARY KEY,
    video_id TEXT NOT NULL,
    added_at INTEGER NOT NULL
);

CREATE TABLE blocked_channel (
    channel_id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    added_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE hidden_video (
    video_id TEXT PRIMARY KEY,
    reason TEXT NOT NULL,           -- not_interested
    added_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE search_history (
    query TEXT PRIMARY KEY,
    last_used_at INTEGER NOT NULL,
    count INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE http_cache (
    url_hash TEXT PRIMARY KEY,
    body BLOB NOT NULL,
    etag TEXT,
    expires_at INTEGER NOT NULL,
    stored_at INTEGER NOT NULL
);
CREATE INDEX idx_http_cache_stored ON http_cache(stored_at);

CREATE TABLE error_log (
    id INTEGER PRIMARY KEY,
    at INTEGER NOT NULL,
    kind TEXT NOT NULL,
    route TEXT,
    video_id TEXT,
    detail TEXT
);

-- Watch later is one playlist row (§5).
INSERT INTO playlist (id, kind, title, created_at, updated_at)
    VALUES ('watch_later', 'watch_later', 'Watch later', 0, 0);
