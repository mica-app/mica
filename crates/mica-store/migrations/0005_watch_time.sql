-- Seconds actually watched, per local day, channel and kind (from playback, not history).
CREATE TABLE watch_time (
    day INTEGER NOT NULL,           -- local days since 1970-01-01
    channel TEXT NOT NULL,          -- channel title ('' when unknown)
    short INTEGER NOT NULL,         -- 1 for Shorts
    seconds INTEGER NOT NULL,
    PRIMARY KEY (day, channel, short)
) WITHOUT ROWID;
