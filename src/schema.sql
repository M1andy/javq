CREATE TABLE IF NOT EXISTS jobs(
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    src_path    TEXT NOT NULL,
    src_key     TEXT NOT NULL UNIQUE,
    src_size    INTEGER,
    src_mtime   REAL,
    out_path    TEXT,
    out_size    INTEGER,
    custom_output_key TEXT,
    queue_order INTEGER,
    status      TEXT NOT NULL DEFAULT 'pending'
                CHECK(status IN ('pending','running','done','failed','skipped')),
    attempts    INTEGER NOT NULL DEFAULT 0,
    progress    REAL NOT NULL DEFAULT 0,
    error       TEXT,
    exit_code   INTEGER,
    added_at    REAL,
    started_at  REAL,
    finished_at REAL,
    stage       TEXT,
    stage_pct   REAL,
    stage_timings TEXT,
    last_line   TEXT
);
CREATE INDEX IF NOT EXISTS idx_jobs_status ON jobs(status);
CREATE INDEX IF NOT EXISTS idx_jobs_finished ON jobs(status,finished_at DESC,id DESC);
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT);
