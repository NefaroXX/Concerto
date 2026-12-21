//! Project-scoped navigation and independent conversation forks.
//!
//! Keep raw provider payloads inside SQLite. A fork changes row identities,
//! retains message evidence, and starts with its own empty runtime state.

use crate::{check_cancel, normalize_project_dir, SessionError, SqliteSessionStore};
use camino::Utf8Path;
use concerto_core::{ids::Ulid, types::Role, CancellationToken};
use sqlx::{Row, SqliteConnection};

/// Upper bound on the number of snippets returned by one search.
pub const MAX_MATCHES: usize = 200;
const COPY_BATCH: i64 = 128;

/// A visible user or assistant message. The ordinal includes every role,
/// matching the one-based position in `sessions show`.
#[derive(Debug)]
pub struct HistoryMatch {
    pub session_id: Ulid,
    pub message_number: usize,
    pub role: Role,
    pub excerpt: String,
}

/// Matches in newest session and latest message order.
#[derive(Debug)]
pub struct HistorySearch {
    pub matches: Vec<HistoryMatch>,
    pub has_more: bool,
}

/// Historical lineage survives independent pruning of the source.
#[derive(Debug, PartialEq, Eq)]
pub struct SessionFork {
    pub session_id: Ulid,
    pub source_session_id: Ulid,
    pub message_count: usize,
}

impl SqliteSessionStore {
    /// Search visible text literally with SQLite's ASCII case folding. Never
    /// search or export native replay, reasoning or structured tool fields.
    pub async fn search_history(
        &self,
        project: &Utf8Path,
        query: &str,
        limit: usize,
        cancel: CancellationToken,
    ) -> Result<HistorySearch, SessionError> {
        check_cancel(&cancel)?;
        if query.trim().is_empty() || query.contains('\0') || query.chars().count() > 160 {
            return Err(SessionError::Validation(
                "search requires 1–160 characters of nonblank text without NUL".into(),
            ));
        }
        if !(1..=MAX_MATCHES).contains(&limit) {
            return Err(SessionError::Validation(format!("limit must be 1–{MAX_MATCHES}")));
        }
        let rows = sqlx::query(
            "WITH hits AS MATERIALIZED (
                 SELECT s.id, s.created_at, m.sequence_num, m.role,
                        substr(m.content, max(1, instr(lower(m.content), lower(?1)) - 40), 240) AS excerpt
                 FROM sessions s JOIN messages m ON m.session_id = s.id
                 WHERE s.project_dir = ?2 AND m.role IN ('user','assistant')
                     AND instr(lower(m.content), lower(?1)) > 0
                 ORDER BY s.created_at DESC, s.id DESC, m.sequence_num DESC LIMIT ?3
             )
             SELECT id, role, excerpt,
                    (SELECT COUNT(*) FROM messages x
                     WHERE x.session_id = hits.id AND x.sequence_num <= hits.sequence_num) AS ordinal
             FROM hits ORDER BY created_at DESC, id DESC, sequence_num DESC",
        )
        .bind(query)
        .bind(normalize_project_dir(project).as_str())
        .bind((limit + 1) as i64)
        .fetch_all(&self.pool)
        .await?;
        check_cancel(&cancel)?;
        let has_more = rows.len() > limit;
        let mut matches = Vec::with_capacity(rows.len().min(limit));
        for row in rows.into_iter().take(limit) {
            check_cancel(&cancel)?;
            matches.push(HistoryMatch {
                session_id: parse_id(row.try_get("id")?)?,
                message_number: count_usize(row.try_get("ordinal")?)?,
                role: match row.try_get::<&str, _>("role")? {
                    "user" => Role::User,
                    "assistant" => Role::Assistant,
                    _ => {
                        return Err(SessionError::Serialization(
                            "invalid search result role".into(),
                        ))
                    }
                },
                excerpt: row.try_get("excerpt")?,
            });
        }
        Ok(HistorySearch { matches, has_more })
    }

    /// Copy the first `through` root messages, or the entire history when
    /// omitted. Start with a write so the source, bound and copies all see
    /// the same SQLite snapshot, even during a concurrent append or prune.
    pub async fn fork_session(
        &self,
        project: &Utf8Path,
        source_session_id: Ulid,
        through: Option<usize>,
        cancel: CancellationToken,
    ) -> Result<SessionFork, SessionError> {
        check_cancel(&cancel)?;
        let session_id = Ulid::new();
        let child = session_id.to_string();
        let source = source_session_id.to_string();
        let mut tx = self.pool.begin().await?;
        check_cancel(&cancel)?;
        let inserted = sqlx::query(
            "INSERT INTO sessions (id, created_at, project_dir, provider, model)
             SELECT ?, ?, project_dir, provider, model FROM sessions
             WHERE id = ? AND project_dir = ?",
        )
        .bind(&child)
        .bind(time::OffsetDateTime::now_utc().unix_timestamp())
        .bind(&source)
        .bind(normalize_project_dir(project).as_str())
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() != 1 {
            return Err(SessionError::NotFound(source));
        }

        check_cancel(&cancel)?;
        let available =
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM messages WHERE session_id = ?")
                .bind(&source)
                .fetch_one(&mut *tx)
                .await?;
        let count = count_usize(available)?;
        let message_count = through.unwrap_or(count);
        if through == Some(0) || message_count > count {
            return Err(SessionError::Validation(format!(
                "--through requires a positive message number within the {count} saved messages"
            )));
        }
        if message_count != 0 {
            copy_history(&mut tx, &source, &child, message_count as i64, &cancel).await?;
            // A prefix can contain a file read without later edits. The
            // source's most recent claims cannot authorize writes here.
            check_cancel(&cancel)?;
            sqlx::query("INSERT INTO gate_read_legacy_sessions (session_id) VALUES (?)")
                .bind(&child)
                .execute(&mut *tx)
                .await?;
        }
        check_cancel(&cancel)?;
        sqlx::query(
            "INSERT INTO session_forks (session_id, source_session_id, message_count) VALUES (?, ?, ?)",
        )
        .bind(&child)
        .bind(&source)
        .bind(message_count as i64)
        .execute(&mut *tx)
        .await?;
        check_cancel(&cancel)?;
        tx.commit().await?;
        Ok(SessionFork { session_id, source_session_id, message_count })
    }

    /// Return the immutable fork point, even after later turns or source pruning.
    pub async fn fork_origin(
        &self,
        session_id: Ulid,
        cancel: CancellationToken,
    ) -> Result<Option<SessionFork>, SessionError> {
        check_cancel(&cancel)?;
        let row = sqlx::query(
            "SELECT source_session_id, message_count FROM session_forks WHERE session_id = ?",
        )
        .bind(session_id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        check_cancel(&cancel)?;
        row.map(|row| {
            Ok(SessionFork {
                session_id,
                source_session_id: parse_id(row.try_get("source_session_id")?)?,
                message_count: count_usize(row.try_get("message_count")?)?,
            })
        })
        .transpose()
    }
}

fn parse_id(value: &str) -> Result<Ulid, SessionError> {
    Ulid::from_string(value).map_err(|_| SessionError::Serialization("invalid session ID".into()))
}

fn count_usize(value: i64) -> Result<usize, SessionError> {
    usize::try_from(value).map_err(|_| SessionError::Serialization("invalid message count".into()))
}

async fn copy_history(
    connection: &mut SqliteConnection,
    source: &str,
    child: &str,
    count: i64,
    cancel: &CancellationToken,
) -> Result<(), SessionError> {
    // Seek the unique per-session sequence index in pages. Only sequence
    // numbers enter Rust, regardless of the size of each message.
    let mut copied = 0;
    let mut cursor = i64::MIN;
    while copied < count {
        check_cancel(cancel)?;
        let numbers = sqlx::query_scalar::<_, i64>(
            "SELECT sequence_num FROM messages WHERE session_id = ? AND sequence_num >= ?
             ORDER BY sequence_num LIMIT ?",
        )
        .bind(source)
        .bind(cursor)
        .bind(COPY_BATCH.min(count - copied))
        .fetch_all(&mut *connection)
        .await?;
        if numbers.is_empty() {
            return Err(SessionError::Database("missing source rows during fork".into()));
        }
        for number in numbers {
            check_cancel(cancel)?;
            let inserted = sqlx::query(
                "INSERT INTO messages (id, session_id, sequence_num, role, content, tool_calls,
                                       tool_results, reasoning_content, tokens_in, tokens_out, gemini_replay)
                 SELECT ?, ?, ?, role, content, tool_calls, tool_results, reasoning_content,
                        tokens_in, tokens_out, gemini_replay FROM messages
                 WHERE session_id = ? AND sequence_num = ?",
            )
            .bind(Ulid::new().to_string())
            .bind(child)
            .bind(copied + 1)
            .bind(source)
            .bind(number)
            .execute(&mut *connection)
            .await?;
            if inserted.rows_affected() != 1 {
                return Err(SessionError::Database("incomplete message copy during fork".into()));
            }
            cursor = number.saturating_add(1);
            copied += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
