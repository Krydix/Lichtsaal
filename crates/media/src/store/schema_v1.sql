CREATE TABLE media_requests (
    id TEXT PRIMARY KEY,
    media_source TEXT NOT NULL,
    media_type TEXT NOT NULL,
    media_id TEXT NOT NULL,
    external_ids TEXT NOT NULL DEFAULT '{}',
    title TEXT NOT NULL,
    scope_kind TEXT NOT NULL,
    season INTEGER,
    episode INTEGER,
    quality_profile TEXT NOT NULL,
    status TEXT NOT NULL,
    requested_by TEXT NOT NULL,
    idempotency_key TEXT,
    correlation_id TEXT,
    selected_release_id TEXT,
    error TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE UNIQUE INDEX media_requests_idempotency_key
    ON media_requests(idempotency_key) WHERE idempotency_key IS NOT NULL AND idempotency_key <> '';
CREATE INDEX media_requests_status_updated ON media_requests(status, updated_at DESC);

CREATE TABLE outbox_events (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    type TEXT NOT NULL,
    aggregate_id TEXT NOT NULL,
    correlation_id TEXT,
    actor_id TEXT,
    occurred_at TEXT NOT NULL,
    payload TEXT NOT NULL
);
CREATE INDEX outbox_events_aggregate ON outbox_events(aggregate_id, sequence);

CREATE TABLE app_settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE indexer_configurations (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
    type TEXT NOT NULL,
    base_url TEXT NOT NULL,
    api_key TEXT NOT NULL DEFAULT '',
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE release_searches (
    id TEXT PRIMARY KEY,
    request_id TEXT NOT NULL REFERENCES media_requests(id) ON DELETE CASCADE,
    indexer_statuses TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX release_searches_request_created ON release_searches(request_id, created_at DESC);

CREATE TABLE release_candidates (
    id TEXT PRIMARY KEY,
    search_id TEXT NOT NULL REFERENCES release_searches(id) ON DELETE CASCADE,
    request_id TEXT NOT NULL REFERENCES media_requests(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    indexer_id TEXT NOT NULL,
    indexer_name TEXT NOT NULL,
    provider_id TEXT NOT NULL DEFAULT '',
    guid TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL,
    info_hash TEXT NOT NULL DEFAULT '',
    size INTEGER NOT NULL DEFAULT 0,
    seeders INTEGER NOT NULL DEFAULT 0,
    peers INTEGER NOT NULL DEFAULT 0,
    published_at TEXT,
    parsed TEXT NOT NULL,
    decision TEXT NOT NULL,
    link TEXT NOT NULL DEFAULT '',
    download_url TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);
CREATE INDEX release_candidates_search_position ON release_candidates(search_id, position);

CREATE TABLE jobs (
    id TEXT PRIMARY KEY,
    type TEXT NOT NULL,
    aggregate_id TEXT NOT NULL REFERENCES media_requests(id) ON DELETE CASCADE,
    dedup_key TEXT NOT NULL UNIQUE,
    payload TEXT NOT NULL,
    status TEXT NOT NULL,
    priority INTEGER NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 5,
    available_at TEXT NOT NULL,
    lease_owner TEXT,
    lease_expires_at TEXT,
    last_error TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    updated_at TEXT NOT NULL
);
CREATE INDEX jobs_claimable ON jobs(status, available_at, priority DESC, created_at);
CREATE INDEX jobs_aggregate_created ON jobs(aggregate_id, created_at DESC);

CREATE TABLE downloads (
    id TEXT PRIMARY KEY,
    request_id TEXT NOT NULL UNIQUE REFERENCES media_requests(id) ON DELETE CASCADE,
    candidate_id TEXT NOT NULL REFERENCES release_candidates(id) ON DELETE RESTRICT,
    engine TEXT NOT NULL,
    state TEXT NOT NULL,
    info_hash TEXT NOT NULL DEFAULT '',
    name TEXT NOT NULL DEFAULT '',
    total_bytes INTEGER NOT NULL DEFAULT 0,
    completed_bytes INTEGER NOT NULL DEFAULT 0,
    download_rate INTEGER NOT NULL DEFAULT 0,
    upload_rate INTEGER NOT NULL DEFAULT 0,
    peers INTEGER NOT NULL DEFAULT 0,
    seeders INTEGER NOT NULL DEFAULT 0,
    error TEXT NOT NULL DEFAULT '',
    download_path TEXT NOT NULL DEFAULT '',
    metainfo TEXT NOT NULL DEFAULT '',
    added_at TEXT NOT NULL,
    started_at TEXT,
    completed_at TEXT,
    updated_at TEXT NOT NULL
);
CREATE INDEX downloads_state_updated ON downloads(state, updated_at);

CREATE TABLE download_files (
    id TEXT PRIMARY KEY,
    download_id TEXT NOT NULL REFERENCES downloads(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    length INTEGER NOT NULL,
    completed_bytes INTEGER NOT NULL DEFAULT 0,
    selected INTEGER NOT NULL DEFAULT 1,
    UNIQUE(download_id, path)
);
CREATE INDEX download_files_download ON download_files(download_id, path);

CREATE TABLE media_imports (
    id TEXT PRIMARY KEY,
    request_id TEXT NOT NULL UNIQUE REFERENCES media_requests(id) ON DELETE CASCADE,
    download_id TEXT NOT NULL UNIQUE REFERENCES downloads(id) ON DELETE CASCADE,
    state TEXT NOT NULL,
    mode TEXT NOT NULL,
    error TEXT NOT NULL DEFAULT '',
    library_root TEXT NOT NULL,
    created_at TEXT NOT NULL,
    completed_at TEXT,
    updated_at TEXT NOT NULL
);
CREATE INDEX media_imports_state_updated ON media_imports(state, updated_at);

CREATE TABLE media_import_files (
    id TEXT PRIMARY KEY,
    import_id TEXT NOT NULL REFERENCES media_imports(id) ON DELETE CASCADE,
    download_file_id TEXT NOT NULL REFERENCES download_files(id) ON DELETE RESTRICT,
    relative_path TEXT NOT NULL,
    source_path TEXT NOT NULL,
    destination_path TEXT NOT NULL,
    length INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    verified INTEGER NOT NULL DEFAULT 0,
    linked INTEGER NOT NULL DEFAULT 0,
    transfer_mode TEXT NOT NULL,
    UNIQUE(import_id, relative_path),
    UNIQUE(import_id, download_file_id)
);
CREATE INDEX media_import_files_import ON media_import_files(import_id, relative_path);

CREATE TABLE kodi_scans (
    id TEXT PRIMARY KEY,
    request_id TEXT NOT NULL UNIQUE REFERENCES media_requests(id) ON DELETE CASCADE,
    import_id TEXT NOT NULL UNIQUE REFERENCES media_imports(id) ON DELETE CASCADE,
    state TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    available_at TEXT NOT NULL,
    lease_owner TEXT,
    lease_expires_at TEXT,
    last_error TEXT NOT NULL DEFAULT '',
    kodi_item_type TEXT NOT NULL DEFAULT '',
    kodi_item_id INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    scan_started_at TEXT,
    completed_at TEXT,
    updated_at TEXT NOT NULL
);
CREATE INDEX kodi_scans_claimable ON kodi_scans(state, available_at, created_at);
