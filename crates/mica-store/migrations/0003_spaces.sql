-- The open spaces of the window (pages, history and where each video was), one row of
-- JSON that the database itself checks. Nothing of it is stored in a private session
-- or when remembering is off.
CREATE TABLE space_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    json TEXT NOT NULL CHECK (json_valid(json) AND length(json) <= 65536),
    saved_at INTEGER NOT NULL
);
