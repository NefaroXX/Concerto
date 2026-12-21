use super::*;
use crate::SessionStore;
use concerto_core::{
    provider_replay::GeminiReplay,
    types::{Message, ToolCall, ToolResult},
};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn message(role: Role, content: &str) -> Message {
    Message {
        role,
        content: content.into(),
        tool_calls: None,
        tool_results: None,
        reasoning_content: None,
        gemini_replay: None,
        tokens_in: None,
        tokens_out: None,
    }
}

fn transcript() -> Result<Vec<Message>, concerto_core::error::ProviderError> {
    let mut assistant = message(Role::Assistant, "checking");
    let calls = vec![ToolCall {
        id: "call-1".into(),
        name: "read".into(),
        arguments: json!({"path":"private.txt"}),
        thought_signature: Some("native-signature".into()),
    }];
    assistant.reasoning_content = Some("private thinking".into());
    assistant.gemini_replay = Some(GeminiReplay::capture(
        vec![
            json!({"text":"checking"}),
            json!({"functionCall":{"name":"read","args":{"path":"private.txt"}},
                   "thoughtSignature":"native-signature"}),
        ],
        &assistant.content,
        assistant.reasoning_content.as_deref(),
        &calls,
    )?);
    assistant.tool_calls = Some(calls);
    assistant.tokens_in = Some(101);
    assistant.tokens_out = Some(17);
    let mut result = message(Role::Tool, "");
    result.tool_results = Some(vec![ToolResult {
        id: "call-1".into(),
        name: "read".into(),
        content: json!({"text":"private result"}),
    }]);
    Ok(vec![
        message(Role::User, "inspect"),
        assistant,
        result,
        message(Role::Assistant, "later reply"),
    ])
}

#[tokio::test]
async fn fork_preserves_exact_provider_history_and_starts_independent_state() -> TestResult {
    let store = SqliteSessionStore::connect_in_memory().await?;
    let project = Utf8Path::new("fork-a");
    let cancel = CancellationToken::new();
    let source = store.create_session(project, "p", "m", cancel.clone()).await?.id;
    store.set_active_session_for_project(project, source, cancel.clone()).await?;
    let original = transcript()?;
    store.append_messages(source, &original, cancel.clone()).await?;
    store.append_agent_messages(source, "child", &original, cancel.clone()).await?;
    sqlx::query(
        "UPDATE sessions SET total_cost_usd = 5.5, total_tokens_in = 101, total_tokens_out = 17",
    )
    .execute(&store.pool)
    .await?;
    let fork = store.fork_session(project, source, Some(3), cancel.clone()).await?;
    assert_ne!(source, fork.session_id);
    let id = fork.session_id;
    assert_eq!(fork.message_count, 3);
    assert_eq!(fork.source_session_id, source);
    assert_eq!(store.get_active_session_for_project(project, cancel.clone()).await?, Some(source));
    let session = store.load_session(id, cancel.clone()).await?.ok_or("fork missing")?;
    assert_eq!((session.provider.as_str(), session.model.as_str()), ("p", "m"));
    assert_eq!(
        (session.total_tokens_in, session.total_tokens_out, session.total_cost_usd),
        (0, 0, 0.0)
    );
    assert!(store.load_agent_messages(id, "child", cancel.clone()).await?.is_empty());
    let copied = store.load_messages(id, cancel.clone()).await?;
    assert_eq!(json!(copied), json!(&original[..3]));
    assert!(copied[1]
        .gemini_replay
        .as_ref()
        .and_then(|replay| replay.parts_for(&copied[1]))
        .is_some());
    let protected = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM gate_read_legacy_sessions WHERE session_id = ?",
    )
    .bind(id.to_string())
    .fetch_one(&store.pool)
    .await?;
    assert_eq!(protected, 1);

    store.append_messages(id, &[message(Role::User, "fork only")], cancel.clone()).await?;
    assert_eq!(json!(store.load_messages(source, cancel.clone()).await?), json!(original));
    assert!(store.delete_session(source, cancel.clone()).await?);
    assert_eq!(store.load_messages(id, cancel.clone()).await?[3].content, "fork only");
    assert_eq!(store.fork_origin(id, cancel.clone()).await?, Some(fork));
    assert!(store.delete_session(id, cancel.clone()).await?);
    assert_eq!(store.fork_origin(id, cancel).await?, None);
    Ok(())
}

#[tokio::test]
async fn fork_and_search_use_visible_ordinals_across_sequence_gaps_and_pages() -> TestResult {
    let store = SqliteSessionStore::connect_in_memory().await?;
    let cancel = CancellationToken::new();
    let project = Utf8Path::new("fork-pages");
    let source = store.create_session(project, "p", "m", cancel.clone()).await?.id;
    let empty = store.fork_session(project, source, None, cancel.clone()).await?;
    assert_eq!(empty.message_count, 0);
    let rows =
        (0..COPY_BATCH + 5).map(|n| message(Role::User, &format!("entry {n}"))).collect::<Vec<_>>();
    store.append_messages(source, &rows, cancel.clone()).await?;
    sqlx::query("DELETE FROM messages WHERE sequence_num = 2").execute(&store.pool).await?;
    let hits = store.search_history(project, "ENTRY", 2, cancel.clone()).await?;
    assert!(hits.has_more);
    let expected = rows.len() - 1;
    assert_eq!(hits.matches.len(), 2);
    assert_eq!(hits.matches[0].message_number, expected);
    assert_eq!(hits.matches[1].message_number, expected - 1);
    let complete = store.fork_session(project, source, None, cancel.clone()).await?;
    assert_eq!(complete.message_count, expected);
    let source_rows = store.load_messages(source, cancel.clone()).await?;
    let fork_rows = store.load_messages(complete.session_id, cancel).await?;
    assert_eq!(json!(source_rows), json!(fork_rows));
    Ok(())
}

#[tokio::test]
async fn fork_rejection_or_mid_copy_failure_rolls_back_every_row() -> TestResult {
    let store = SqliteSessionStore::connect_in_memory().await?;
    let project = Utf8Path::new("fork-reject");
    let cancel = CancellationToken::new();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let source = store.create_session(project, "p", "m", cancel.clone()).await?.id;
    store.append_messages(source, &transcript()?, cancel.clone()).await?;
    for through in [0, 5, usize::MAX] {
        assert!(matches!(
            store.fork_session(project, source, Some(through), cancel.clone()).await,
            Err(SessionError::Validation(_))
        ));
    }
    assert!(matches!(
        store.fork_session(Utf8Path::new("other"), source, None, cancel.clone()).await,
        Err(SessionError::NotFound(_))
    ));
    assert!(matches!(
        store.fork_session(project, Ulid::new(), None, cancel.clone()).await,
        Err(SessionError::NotFound(_))
    ));
    assert!(store.fork_session(project, source, None, cancelled).await.is_err());
    sqlx::query(
        "CREATE TRIGGER fail_second BEFORE INSERT ON messages WHEN NEW.sequence_num = 2
                 BEGIN SELECT RAISE(ABORT, 'simulated copy failure'); END",
    )
    .execute(&store.pool)
    .await?;
    let error = store.fork_session(project, source, None, cancel.clone()).await.unwrap_err();
    assert!(error.to_string().contains("simulated copy failure"), "{error}");
    let counts: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM sessions), (SELECT COUNT(*) FROM messages),
                (SELECT COUNT(*) FROM session_forks), (SELECT COUNT(*) FROM gate_read_legacy_sessions)",
    ).fetch_one(&store.pool).await?;
    assert_eq!(counts, (1, 4, 0, 0));
    Ok(())
}

#[tokio::test]
async fn search_is_literal_bounded_and_scoped_to_visible_project_text() -> TestResult {
    let store = SqliteSessionStore::connect_in_memory().await?;
    let project = Utf8Path::new("search-here");
    let other = Utf8Path::new("elsewhere");
    let cancel = CancellationToken::new();
    let source = store.create_session(project, "p", "m", cancel.clone()).await?.id;
    let foreign = store.create_session(other, "p", "m", cancel.clone()).await?.id;
    store.append_messages(source, &transcript()?, cancel.clone()).await?;
    store
        .append_messages(foreign, &[message(Role::User, "private %_世界")], cancel.clone())
        .await?;
    let visible = format!("{}use %_世界{}", "a".repeat(400), "🦀".repeat(400));
    let extra = [
        message(Role::Tool, "private %_世界"),
        message(Role::System, "private %_世界"),
        message(Role::User, &visible),
    ];
    store.append_messages(source, &extra, cancel.clone()).await?;
    assert!(store.search_history(project, "private", 10, cancel.clone()).await?.matches.is_empty());
    let result = store.search_history(project, "%_世界", 10, cancel.clone()).await?;
    assert!(!result.has_more);
    assert_eq!(result.matches.len(), 1);
    let hit = &result.matches[0];
    assert_eq!(hit.session_id, source);
    assert_eq!(hit.message_number, 7);
    assert_eq!(hit.role, Role::User);
    assert!(hit.excerpt.contains("use %_世界"));
    assert_eq!(hit.excerpt.chars().count(), 240);
    for query in ["", " ", "a\0b", &"b".repeat(161)] {
        assert!(store.search_history(project, query, 1, cancel.clone()).await.is_err());
    }
    for limit in [0, MAX_MATCHES + 1, usize::MAX] {
        assert!(store.search_history(project, "ok", limit, cancel.clone()).await.is_err());
    }
    cancel.cancel();
    assert!(store.search_history(project, "ok", 1, cancel).await.is_err());
    Ok(())
}
