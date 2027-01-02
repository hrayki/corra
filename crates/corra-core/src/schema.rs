use rusqlite::Connection;

const SCHEMA: &str = r#"
CREATE TABLE threads (
    id TEXT PRIMARY KEY,
    project TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    agent TEXT NOT NULL,
    machine TEXT,
    session_id TEXT,
    cwd TEXT NOT NULL,
    settings TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL,
    last_seq INTEGER NOT NULL DEFAULT 0,
    runner_seq INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    pinned_at INTEGER,
    settled_at INTEGER,
    hidden_at INTEGER,
    started_by TEXT REFERENCES threads(id) ON DELETE SET NULL,
    follower TEXT REFERENCES threads(id) ON DELETE SET NULL,
    last_reply_seq INTEGER NOT NULL DEFAULT 0,
    seen_seq INTEGER NOT NULL DEFAULT 0,
    sent_at INTEGER,
    resume_at TEXT,
    fork_session TEXT,
    fork_message TEXT,
    fork_thread TEXT REFERENCES threads(id) ON DELETE SET NULL,
    held_finish TEXT,
    limit_resets_at INTEGER,
    resume_off INTEGER NOT NULL DEFAULT 0,
    resumes INTEGER NOT NULL DEFAULT 0,
    cache_tokens INTEGER,
    cache_at INTEGER,
    cache_tried INTEGER NOT NULL DEFAULT 0,
    nested INTEGER NOT NULL DEFAULT 0,
    worktree TEXT,
    branch TEXT,
    clocks TEXT NOT NULL DEFAULT '{}',
    started_in TEXT,
    rules TEXT
);
CREATE INDEX threads_by_project ON threads(project, updated_at);
CREATE INDEX threads_by_machine ON threads(machine);
CREATE TABLE events (
    thread TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    ts INTEGER NOT NULL,
    kind TEXT NOT NULL,
    packed TEXT NOT NULL,
    runner_seq INTEGER,
    {DATA},
    PRIMARY KEY (thread, seq)
) WITHOUT ROWID;
CREATE INDEX events_by_kind ON events(thread, kind, seq);
CREATE TABLE thread_gone (
    thread TEXT PRIMARY KEY,
    hlc TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE TABLE changes (
    kind TEXT NOT NULL,
    id TEXT NOT NULL,
    n INTEGER NOT NULL,
    PRIMARY KEY (kind, id)
);
CREATE INDEX changes_by_n ON changes(n);
CREATE TABLE event_blobs (
    thread TEXT NOT NULL,
    seq INTEGER NOT NULL,
    blob TEXT NOT NULL REFERENCES blobs(sha256),
    PRIMARY KEY (thread, seq, blob),
    FOREIGN KEY (thread, seq) REFERENCES events(thread, seq) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX event_blobs_by_blob ON event_blobs(blob);
CREATE TABLE waits (
    thread TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
    waiter TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    batch TEXT NOT NULL,
    outcome TEXT,
    error TEXT,
    summary TEXT
);
CREATE INDEX waits_by_batch ON waits(batch);
CREATE INDEX waits_by_waiter ON waits(waiter);
"#;

pub fn create(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(&SCHEMA.replace("{DATA}", crate::packed::DATA_COLUMN))
}
