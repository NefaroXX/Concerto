use super::*;
use concerto_core::types::{AgentCompletionStatus, TaskId};

#[test]
fn project_trust_rejects_new_prompts_and_follow_ups_after_revocation() {
    use concerto_config::project_trust::{set_approval, status};
    let dir = tempfile::tempdir().unwrap();
    let global = dir.path().join("config.toml");
    let project_dir = dir.path().join("project");
    std::fs::create_dir(&project_dir).unwrap();
    std::fs::write(project_dir.join(".concerto.toml"), "[project_context]\nenabled=true").unwrap();
    let current = status(&global, &project_dir).unwrap();
    set_approval(&global, &project_dir, current.revision.as_deref()).unwrap();
    let config = concerto_config::load_config(Some(&global), Some(&project_dir)).unwrap();
    set_approval(&global, &project_dir, None).unwrap();
    let options = ConversationOptions { project_dir, provider_id: None, model: None, fast: true };
    let mut controller = ConversationController::default();
    for active in [false, true] {
        let _turn = active.then(|| start(&mut controller, "existing turn"));
        let result = controller.submit_configured("private prompt".into(), &config, &options);
        assert!(matches!(result, Err(ref message) if message.contains("workspace trust status")));
        assert_eq!(controller.is_running(), active);
    }
}

#[test]
fn project_trust_keeps_follow_ups_on_the_original_settings_revision() {
    let dir = tempfile::tempdir().unwrap();
    let global = dir.path().join("config.toml");
    let options = ConversationOptions {
        project_dir: dir.path().into(),
        provider_id: None,
        model: None,
        fast: true,
    };
    let mut controller = ConversationController::default();
    let turn = start(&mut controller, "original");
    std::fs::write(dir.path().join(".concerto.toml"), "[display]\nreduced_motion=true").unwrap();
    let new_config = concerto_config::load_config(Some(&global), Some(dir.path())).unwrap();
    let result = controller.submit_configured("new private prompt".into(), &new_config, &options);
    assert!(matches!(result, Err(ref msg) if msg.contains("changed during this turn")));
    assert!(controller.settle(&completion(&turn, concerto_core::ids::new_id())));
    assert!(controller.active_project_source.is_none());
}

fn start(controller: &mut ConversationController, input: &str) -> ConversationTurn {
    match controller.submit(input.to_owned()) {
        Ok(Submission::Start(turn)) => turn,
        _ => panic!("expected a new turn"),
    }
}

fn completion(turn: &ConversationTurn, session_id: Ulid) -> ConversationCompletion {
    ConversationCompletion {
        turn_id: turn.id(),
        session_id: Some(session_id),
        reply_only: true,
        undelivered: Vec::new(),
        result: Ok(AgentOutput {
            task_id: TaskId::new(),
            session_id,
            final_message: "Hello".into(),
            files_modified: Vec::new(),
            tool_call_count: 0,
            eval_result: None,
            tool_events: Vec::new(),
            verification: Vec::new(),
            project_root: None,
            completion_status: AgentCompletionStatus::Completed,
            provider_metrics: Vec::new(),
            checkpoint_json: None,
            provider_error_class: None,
            recording_integrity: None,
        }),
    }
}

#[test]
fn interactive_inspection_parsing_preserves_the_task_and_rejects_empty_commands() {
    for input in ["/ask", "/PLAN\n ", "/read-only:", "/plan: "] {
        let mut state = ConversationController::default();
        assert!(state.submit(input.to_owned()).is_err());
        assert!(!state.is_running());
    }
    for (input, mode) in [
        (" /aSk   check", InspectionMode::ReadOnly),
        ("/read-only\ncheck", InspectionMode::ReadOnly),
        ("/PLAN:check", InspectionMode::Plan),
    ] {
        let mut state = ConversationController::default();
        let turn = start(&mut state, input);
        assert_eq!(turn.input, "check");
        assert_eq!(turn.inspection(), Some(mode));
        assert_eq!(state.inspection(), Some(mode));
    }
    for input in ["explain /plan", "/plan/archive", "/ask_user", "ordinary"] {
        let mut state = ConversationController::default();
        let turn = start(&mut state, input);
        assert_eq!(turn.input, input);
        assert_eq!(turn.inspection(), None);
        assert!(state.submit("/plan must be read-only".into()).is_err());
    }
}

#[test]
fn interactive_inspection_keeps_the_original_checkpoint_and_limits_modes_to_a_turn() {
    let mut state = ConversationController::default();
    let session = Ulid::new();
    state.select_session(Some(session));
    state.checkpoint_json = Some("pending-work".into());
    let turn = start(&mut state, "/plan investigate");
    assert!(state.submit("/ask change mode".into()).is_err());
    assert!(matches!(state.submit("more detail".into()), Ok(Submission::Delivered)));
    assert!(state.settle(&completion(&turn, session)));
    assert_eq!(state.inspection(), None);
    let next = start(&mut state, "Continue");
    assert_eq!(next.inspection(), None);
    assert_eq!(next.checkpoint_json.as_deref(), Some("pending-work"));
}

#[tokio::test]
async fn interactive_inspection_preserves_restricted_retries_on_failure() {
    use crate::harness_service::DenyApprovalSink;
    use crate::services::ServicesBuilder;
    use concerto_sessions::SqliteSessionStore;
    let root = tempfile::tempdir().unwrap();
    let store = SqliteSessionStore::connect_path(&root.path().join("sessions.db")).await.unwrap();
    let services =
        ServicesBuilder::new(EventBus::new(32), Default::default(), Arc::new(DenyApprovalSink))
            .with_session_manager(Arc::new(ProjectSessionManager::from_store(Arc::new(store))))
            .build_for(Some(InspectionMode::Plan));
    let mut state = ConversationController::default();
    state.checkpoint_json = Some("pending".into());
    let turn = start(&mut state, "/plan missing provider");
    state.submit("describe edits".into()).unwrap();
    let options = ConversationOptions {
        provider_id: Some("missing".into()),
        model: None,
        project_dir: root.path().into(),
        fast: false,
    };
    let outcome = turn.execute(options, services).await;
    assert!(outcome.result.is_err());
    assert_eq!(outcome.undelivered, ["/plan describe edits"]);
    assert!(state.settle(&outcome));
    assert_eq!(state.checkpoint_json.as_deref(), Some("pending"));
    assert!(!root.path().join(".git").exists());
}

#[tokio::test]
async fn interactive_turn_rejects_a_foreign_session_before_loading_history() {
    use crate::harness_service::DenyApprovalSink;
    use crate::services::ServicesBuilder;
    use concerto_sessions::SqliteSessionStore;

    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let db = root.path().join("test.db");
    let store = Arc::new(SqliteSessionStore::connect_path(&db).await.unwrap());
    let dir = camino::Utf8Path::from_path(root.path()).unwrap();
    let token = CancellationToken::new();
    let foreign = store.create_session(dir, "test", "model", token.clone()).await.unwrap();
    // Broken history makes the order observable. A read before validation
    // would report a serialization failure instead of a project mismatch.
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(&db);
    let pool = sqlx::SqlitePool::connect_with(options).await.unwrap();
    sqlx::query(
        "INSERT INTO messages (id, session_id, sequence_num, role, content, tool_calls)
         VALUES (?, ?, 1, 'assistant', 'unrelated', 'invalid json')",
    )
    .bind(Ulid::new().to_string())
    .bind(foreign.id.to_string())
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;
    assert!(store.load_messages(foreign.id, token).await.is_err());
    let services =
        ServicesBuilder::new(EventBus::new(32), Default::default(), Arc::new(DenyApprovalSink))
            .with_session_manager(Arc::new(ProjectSessionManager::from_store(store)))
            .build();
    let mut controller = ConversationController::default();
    controller.select_session(Some(foreign.id));
    let turn = start(&mut controller, "Continue");
    let options = ConversationOptions {
        project_dir: project.clone(),
        provider_id: None,
        model: None,
        fast: true,
    };
    let completion = turn.execute(options, services).await;
    let failure = completion.result.unwrap_err();
    assert!(failure.dev_details.contains("different project"), "{failure:?}");
    assert!(!project.join(".git").exists());
}

#[tokio::test]
async fn conversation_accepts_followups_without_starting_another_run() {
    let mut controller = ConversationController::default();
    let turn = start(&mut controller, "Fix the bug");
    assert!(matches!(controller.submit("What did you find?".into()), Ok(Submission::Delivered)));
    assert!(matches!(controller.submit("Keep the public API".into()), Ok(Submission::Delivered)));
    let messages = turn.inbox.receive(None, None, Ulid::new(), &turn.cancel).await.unwrap();
    assert_eq!(
        messages.iter().map(|message| message.content.as_str()).collect::<Vec<_>>(),
        ["What did you find?", "Keep the public API"]
    );
    assert!(!turn.inbox.has_pending());
    assert_eq!(controller.active_turn, Some(turn.id()));
    assert_eq!(controller.status, RunStatus::Running);
}

#[test]
fn chat_work_chat_keeps_the_same_session() {
    let mut controller = ConversationController::default();
    let id = Ulid::new();
    for input in ["Let's discuss the design", "Go ahead and implement it", "Explain the change"] {
        let turn = start(&mut controller, input);
        assert!(controller.settle(&completion(&turn, id)));
        assert_eq!(controller.session_id, Some(id));
        assert_eq!(controller.status, RunStatus::Idle);
    }
}

#[test]
fn recording_warning_is_visible_in_reply_only_and_work_completion() {
    use concerto_core::recording::{RecorderKind, RecorderOutcome, RecordingIntegrity};

    let mut controller = ConversationController::default();
    let turn = start(&mut controller, "Hello");
    let mut completion = completion(&turn, Ulid::new());
    let outcome = |recorder| RecorderOutcome {
        recording_id: Ulid::new(),
        recorder,
        dropped_events: 0,
        failed_writes: 0,
        recorder_failed: false,
        report_persisted: true,
    };
    let mut health = RecordingIntegrity {
        event_log: outcome(RecorderKind::EventLog),
        transcript: outcome(RecorderKind::Transcript),
    };
    completion.result.as_mut().unwrap().recording_integrity = Some(health.clone());
    assert_eq!(completion.display_message(), "Hello");
    health.transcript.dropped_events = 7;
    completion.result.as_mut().unwrap().recording_integrity = Some(health);
    for reply_only in [true, false] {
        completion.reply_only = reply_only;
        let display = completion.display_message();
        assert!(display.contains("Hello"));
        assert!(display.contains("Recording incomplete: transcript (lost 7 events)."));
        let output = completion.result.as_ref().unwrap();
        assert_eq!(output.final_message, "Hello", "presentation must preserve provider history");
        assert_eq!(output.completion_status, AgentCompletionStatus::Completed);
    }
}

#[test]
fn late_completion_cannot_replace_another_session_or_finish_its_run() {
    let mut controller = ConversationController::default();
    let old_turn = start(&mut controller, "Old work");
    let current = Ulid::new();
    controller.select_session(Some(current));
    assert!(old_turn.cancel.is_cancelled());
    let new_turn = start(&mut controller, "New work");
    assert!(!controller.settle(&completion(&old_turn, Ulid::new())));
    assert_eq!(controller.session_id, Some(current));
    assert_eq!(controller.active_turn, Some(new_turn.id()));
    assert_eq!(controller.status, RunStatus::Running);
}

#[test]
fn stopping_preserves_undelivered_messages_and_rejects_more_input() {
    let mut controller = ConversationController::default();
    let turn = start(&mut controller, "Work");
    assert!(matches!(controller.submit("A follow-up".into()), Ok(Submission::Delivered)));
    controller.cancel();
    assert!(turn.cancel.is_cancelled());
    assert_eq!(controller.status, RunStatus::Cancelling);
    assert!(controller.submit("Another".into()).is_err());
    assert_eq!(turn.inbox.close(), ["A follow-up"]);
}

#[test]
fn full_inbox_rejects_input_without_discarding_accepted_messages() {
    let mut controller = ConversationController::default();
    let turn = start(&mut controller, "Work");
    for n in 0..MAX_PENDING_MESSAGES {
        assert!(matches!(controller.submit(format!("Message {n}")), Ok(Submission::Delivered)));
    }
    assert!(controller.submit("Overflow".into()).is_err());
    assert_eq!(turn.inbox.close().len(), MAX_PENDING_MESSAGES);
}

#[test]
fn completion_race_preserves_the_draft_instead_of_accepting_into_a_closed_inbox() {
    let mut controller = ConversationController::default();
    let turn = start(&mut controller, "Work");
    turn.inbox.close();
    assert!(controller.submit("Follow-up".into()).is_err());
    assert!(controller.settle(&completion(&turn, Ulid::new())));
    assert!(matches!(controller.submit("Follow-up".into()), Ok(Submission::Start(_))));
}

#[test]
fn queued_input_crosses_a_graph_boundary_before_the_inbox_closes() {
    let mut controller = ConversationController::default();
    let turn = start(&mut controller, "Work");
    controller.submit("Discuss the result".into()).ok();
    turn.inbox.yield_to_input();
    assert!(turn.inbox.is_handoff());
    assert_eq!(turn.inbox.next_turn_or_close().as_deref(), Some("Discuss the result"));
    assert!(!turn.inbox.is_handoff());
    assert!(matches!(controller.submit("One more detail".into()), Ok(Submission::Delivered)));
    assert_eq!(turn.inbox.next_turn_or_close().as_deref(), Some("One more detail"));
    assert!(turn.inbox.next_turn_or_close().is_none());
    assert!(controller.submit("Too late".into()).is_err());
}

#[tokio::test]
async fn status_reply_is_persisted_and_visible_without_closing_the_inbox() {
    let store: Arc<dyn SessionStore> =
        Arc::new(concerto_sessions::SqliteSessionStore::connect_in_memory().await.unwrap());
    let cancel = CancellationToken::new();
    let session = store
        .create_session(camino::Utf8Path::new("/project"), "test", "test", cancel.clone())
        .await
        .unwrap();
    let bus = EventBus::new(16);
    let mut events = bus.subscribe();
    let recorder = crate::runtime_runner_impl::start_transcript_recorder(
        &bus,
        store.clone(),
        session.id,
        Default::default(),
    );
    let task = concerto_core::types::AgentTask::new_coordinator_decides(session.id, "Work");
    let result =
        reply_to_user(&serde_json::json!({"message": "Tests are running"}), &bus, &task, &cancel)
            .await;
    assert_eq!(result["continue_work"], true);
    assert!(
        matches!(&events.try_recv().unwrap().kind, EventKind::AssistantMessage { content, .. } if content == "Tests are running")
    );
    recorder.stop().await;
    let transcript = store.load_transcript(session.id, cancel.clone()).await.unwrap();
    assert_eq!(transcript.len(), 1);
    assert!(
        matches!(&transcript[0], TranscriptEntry::Assistant { content } if content == "Tests are running")
    );
    let history = store.load_messages(session.id, cancel.clone()).await.unwrap();
    assert!(history.is_empty(), "display must not add a second canonical assistant turn");
    cancel.cancel();
    let rejected =
        reply_to_user(&serde_json::json!({"message": "Cancelled reply"}), &bus, &task, &cancel)
            .await;
    assert!(rejected.get("error").is_some());
    assert!(events.try_recv().is_err());
}

#[test]
fn invalid_input_never_starts_work() {
    let mut controller = ConversationController::default();
    assert!(controller.submit(" \n".into()).is_err());
    assert!(controller.submit("x".repeat(MAX_MESSAGE_BYTES + 1)).is_err());
    assert_eq!(controller.status, RunStatus::Idle);
}

#[tokio::test]
async fn delivered_input_is_persisted_once_for_history_and_replay() {
    let store: Arc<dyn SessionStore> =
        Arc::new(concerto_sessions::SqliteSessionStore::connect_in_memory().await.unwrap());
    let cancel = CancellationToken::new();
    let session = store
        .create_session(camino::Utf8Path::new("/project"), "test", "test", cancel.clone())
        .await
        .unwrap();
    let inbox = ConversationInbox::default();
    inbox.send("Keep the API stable".into()).unwrap();
    let messages = inbox.receive(Some(&store), None, session.id, &cancel).await.unwrap();
    assert_eq!(messages.len(), 1);
    assert!(inbox.receive(Some(&store), None, session.id, &cancel).await.unwrap().is_empty());
    let manager = ProjectSessionManager::from_store(store.clone());
    assert_eq!(manager.load_recent_messages(session.id, cancel.clone()).await.unwrap().len(), 1);
    assert_eq!(
        store.load_transcript(session.id, cancel).await.unwrap(),
        [TranscriptEntry::User { content: "Keep the API stable".into() }]
    );
}

#[tokio::test]
async fn cancelled_persistence_returns_accepted_input_to_recovery_queue() {
    let store: Arc<dyn SessionStore> =
        Arc::new(concerto_sessions::SqliteSessionStore::connect_in_memory().await.unwrap());
    let cancel = CancellationToken::new();
    let inbox = ConversationInbox::default();
    inbox.send("Keep me".into()).unwrap();
    cancel.cancel();
    assert!(inbox.receive(Some(&store), None, Ulid::new(), &cancel).await.is_err());
    assert_eq!(inbox.close(), ["Keep me"]);
}
