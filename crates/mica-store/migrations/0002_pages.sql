-- Stored pages: our own small item lists (not YouTube's raw pages), shown at once when a
-- screen is opened again and then refreshed. Cleared with watch history.
CREATE TABLE page_store (
    route TEXT PRIMARY KEY,
    items TEXT NOT NULL,            -- JSON array of video rows
    stored_at INTEGER NOT NULL
);
