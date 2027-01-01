CREATE TABLE release_monitors (
    id TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    media_type TEXT NOT NULL,
    media_id TEXT NOT NULL,
    season INTEGER NOT NULL,
    data TEXT NOT NULL,
    UNIQUE (source, media_type, media_id, season)
);
