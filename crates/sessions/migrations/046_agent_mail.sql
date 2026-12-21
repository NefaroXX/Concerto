-- Advisory peer messages are distinct from provider turns and evidence.
CREATE TABLE agent_mail (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL,
    sender TEXT NOT NULL,
    recipient TEXT NOT NULL,
    task_id TEXT NOT NULL,
    topic TEXT NOT NULL,
    position TEXT NOT NULL CHECK(position IN ('note', 'support', 'object')),
    body TEXT NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE(session_id, run_id, recipient, sender, task_id, topic, position, body)
);
CREATE INDEX agent_mail_inbox ON agent_mail(session_id, run_id, recipient, sequence);
