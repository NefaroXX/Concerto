-- Deleting a source must leave its independent descendants usable. Only the
-- child owns this record. A source_session_id is historical provenance.
CREATE TABLE session_forks (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    source_session_id TEXT NOT NULL,
    message_count INTEGER NOT NULL CHECK (message_count >= 0)
);

CREATE INDEX sessions_project_order ON sessions(project_dir, created_at DESC, id DESC);
