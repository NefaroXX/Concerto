//! ADR-60 S5 end-to-end: the real agent process behind the supervisor.
//!
//! Spawns the production child binary `orchestrator-agent-process` — an
//! [`AgentLoop`] wired to the gate-proxy backend — under the *real*
//! supervisor loop, with the write gate, whiteboard pool and memory spine
//! attached. This proves the vertical slice over the wire:
//!
//! - D2 handshake + the `list-tools` registry fetch at child startup (the
//!   tool registry comes from the supervisor's gate, the single source of
//!   truth);
//! - the loop's tool calls ride `execute-tool` through the single gate:
//!   policy evaluation, WAL + pre-image capture, real `FilesystemTool`
//!   execution on disk, and the persisted `WriteApplied` row with
//!   attribution bound to the registered agent (never the wire value);
//! - the child publishes its terminal `subtask-completed` event through the
//!   same log (shared `gate_seq` order);
//! - per-iteration `retrieve-memory` reaches the memory spine;
//! - a denied write fails the tool call back to the agent without
//!   persisting anything, and the agent still completes cleanly.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use concerto_core::error::{MemoryError, PolicyError};
use concerto_core::executor::ToolExecutor;
use concerto_core::memory::{
    ChunkType, MemoryChunk, MemoryEntry, MemoryId, MemoryNamespace, MemoryQuery, ProjectId,
};
use concerto_core::policy::SimplePolicyEngine;
use concerto_core::traits::approval::{ApprovalDecision, ApprovalSink};
use concerto_core::traits::memory::MemoryStore;
use concerto_core::traits::policy::AuditLog;
use concerto_core::types::{Condition, Message, PolicyRule, Role, ToolCall, ToolRegistry};
use concerto_core::CancellationToken;
use concerto_orchestrator::gate::{FilePreImageReader, WriteGate};
use concerto_orchestrator::subscriptions::SubscriptionManager;
use concerto_orchestrator::supervisor::{
    AgentState, RunSummary, Supervisor, SupervisorConfig, SupervisorServices,
};
use concerto_sessions::whiteboard::{
    load_whiteboard_events, WhiteboardEvent, WhiteboardKind, WhiteboardLoadOpts,
};
use concerto_tools::filesystem::FilesystemTool;
use serde_json::json;
use sqlx::pool::PoolOptions;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous};
use tempfile::TempDir;

/// No-op audit log (mirrors `supervisor_gate.rs`).
struct TestAudit;

#[async_trait]
impl AuditLog for TestAudit {
    async fn record(
        &self,
        _entry: concerto_core::traits::policy::AuditEntry,
        _cancel: CancellationToken,
    ) -> Result<(), PolicyError> {
        Ok(())
    }
}

/// A policy engine that allows (or denies) everything.
fn engine(rules: Vec<PolicyRule>) -> Arc<SimplePolicyEngine> {
    Arc::new(SimplePolicyEngine::new(rules, Arc::new(TestAudit)))
}

/// A gate whose executor is the REAL `FilesystemTool` rooted at `root`.
fn fs_gate(
    policy: Arc<SimplePolicyEngine>,
    pool: sqlx::SqlitePool,
    root: PathBuf,
) -> Arc<WriteGate> {
    let mut registry = ToolRegistry::default();
    registry.register(Box::new(FilesystemTool::new(
        camino::Utf8PathBuf::from_path_buf(root.clone()).expect("tempdir is utf-8"),
    )));
    let executor = Arc::new(ToolExecutor::new(Arc::new(registry), policy.clone()));
    Arc::new(WriteGate::new(
        policy,
        executor,
        pool,
        Arc::new(FilePreImageReader::new(root.clone())),
        root,
        1,
    ))
}

/// The real agent-process binary with the ADR-60 S5 environment contract.
fn agent_process(root: &std::path::Path, script: serde_json::Value) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_orchestrator-agent-process"));
    command
        .env("CONCERTO_AGENT_ID", "agent-a")
        .env("CONCERTO_PROJECT_ROOT", root.display().to_string())
        .env(
            "CONCERTO_TASK_DESCRIPTION",
            "write a file named hello.txt containing the text hello from agent",
        )
        .env("CONCERTO_MAX_ITERATIONS", "20")
        .env("CONCERTO_PROVIDER", "mock")
        .env("CONCERTO_MOCK_SCRIPT_JSON", script.to_string());
    command
}

/// A one-write script: turn 0 calls `write_file`, turn 1 completes.
fn one_write_script() -> serde_json::Value {
    json!([
        [
            {
                "delta": "",
                "reasoning": null,
                "tool_call": {
                    "id": "call-1",
                    "name": "filesystem",
                    "arguments": {
                        "operation": "write",
                        "path": "hello.txt",
                        "content": "hello from agent"
                    }
                },
                "is_final": false,
                "usage": null
            },
            { "delta": "", "reasoning": null, "tool_call": null, "is_final": true, "usage": null }
        ],
        [
            { "delta": "done", "reasoning": null, "tool_call": null, "is_final": true, "usage": null }
        ]
    ])
}

/// Memory spine stub that counts retrievals (mirrors `supervisor_gate.rs`).
struct CountingMemoryStore {
    retrievals: AtomicUsize,
}
impl CountingMemoryStore {
    fn new() -> Self {
        Self { retrievals: AtomicUsize::new(0) }
    }

    fn retrieval_count(&self) -> usize {
        self.retrievals.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl MemoryStore for CountingMemoryStore {
    async fn retrieve(
        &self,
        _query: &MemoryQuery,
        _cancel: CancellationToken,
    ) -> Result<Vec<MemoryChunk>, MemoryError> {
        self.retrievals.fetch_add(1, Ordering::SeqCst);
        Ok(vec![MemoryChunk {
            id: "chunk-1".to_owned(),
            project_id: ProjectId("proj-s5".to_owned()),
            namespace: MemoryNamespace::Project(ProjectId("proj-s5".to_owned())),
            content: "a remembered fact".to_owned(),
            file_path: None,
            start_line: None,
            end_line: None,
            chunk_type: ChunkType::Test,
            score: 0.9,
            model_id: "test-model".to_owned(),
            model_version: "0".to_owned(),
            stale: false,
        }])
    }

    async fn store(
        &self,
        _entry: MemoryEntry,
        _cancel: CancellationToken,
    ) -> Result<MemoryId, MemoryError> {
        Ok(MemoryId(concerto_core::ids::Ulid::new()))
    }

    async fn invalidate(
        &self,
        _id: MemoryId,
        _cancel: CancellationToken,
    ) -> Result<(), MemoryError> {
        Ok(())
    }
}

/// A SQLite pool over the whiteboard schema in a temporary directory.
/// Each test closes the pool before dropping the directory and its Tokio runtime.
async fn whiteboard_pool(max_connections: u32) -> (TempDir, sqlx::SqlitePool) {
    let dir = tempfile::tempdir().expect("tempdir created");
    let path = dir.path().join("supervisor_agent_process.db");
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5))
        .foreign_keys(true)
        .synchronous(SqliteSynchronous::Normal);
    let pool = PoolOptions::new()
        .max_connections(max_connections)
        .connect_with(options)
        .await
        .expect("test pool connects");
    sqlx::migrate!("../sessions/migrations").run(&pool).await.expect("migrations apply");
    (dir, pool)
}

/// Run the supervisor loop for `run_for`, then return the summary.
async fn run_supervisor(
    mut supervisor: Supervisor,
    services: SupervisorServices,
    run_for: Duration,
) -> RunSummary {
    supervisor = supervisor.with_services(services);
    let shutdown = CancellationToken::new();
    let guard = shutdown.clone();
    let handle = tokio::spawn(async move { supervisor.run(shutdown).await });
    tokio::time::sleep(run_for).await;
    guard.cancel();
    handle.await.expect("loop task completes")
}

/// All whiteboard rows in gate_seq order.
async fn all_events(pool: &sqlx::SqlitePool) -> Vec<WhiteboardEvent> {
    load_whiteboard_events(pool, &WhiteboardLoadOpts::default()).await.expect("load events")
}

/// Poll `all_events` until `predicate` holds or the timeout expires.
async fn wait_for_events<F>(
    pool: &sqlx::SqlitePool,
    timeout: Duration,
    predicate: F,
) -> Vec<WhiteboardEvent>
where
    F: Fn(&[WhiteboardEvent]) -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let events = all_events(pool).await;
        if predicate(&events) {
            return events;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for whiteboard events");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Give the child's read-only Git history check a committed revision.
fn git_commit_all(dir: &std::path::Path) {
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .expect("git available in test environment");
        assert!(status.success(), "git {args:?} should succeed");
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "agent-process-test@invalid"]);
    git(&["config", "user.name", "Agent Process Test"]);
    std::fs::write(dir.join(".gitkeep"), "").expect("seed file written");
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "initial"]);
}

#[tokio::test]
async fn real_agent_process_gated_write_completes_end_to_end() {
    let root_dir = tempfile::tempdir().expect("tempdir");
    git_commit_all(root_dir.path());
    let (_pool_dir, pool) = whiteboard_pool(2).await;

    let memory = Arc::new(CountingMemoryStore::new());
    let services = SupervisorServices {
        gate: fs_gate(
            engine(vec![PolicyRule::AutoApprove(Condition::Always)]),
            pool.clone(),
            root_dir.path().to_path_buf(),
        ),
        whiteboard_pool: pool.clone(),
        subscriptions: SubscriptionManager::new(pool.clone()),
        consolidation: None,
        // ADR-60 S5: fail-closed default (no approval sink, no audit bus) for this test.
        approval_sink: None,
        bus: None,
        memory: memory.clone(),
        project_id: ProjectId("proj-s5".to_owned()),
    };

    let mut supervisor = Supervisor::new(SupervisorConfig::default());
    use concerto_orchestrator::supervised_history::{AssignmentResult, ASSIGNMENT_ENV, RESULT_ENV};
    let assigned = concerto_core::types::SubTask::new(
        concerto_core::ids::Ulid::new(),
        concerto_core::types::AgentId::new("agent-a"),
        "Write hello.txt containing hello from agent",
    );
    let input = _pool_dir.path().join("assignment.json");
    let output = _pool_dir.path().join("result.json");
    std::fs::write(&input, serde_json::to_vec(&assigned).unwrap()).unwrap();
    let mut command = agent_process(root_dir.path(), one_write_script());
    command.env(ASSIGNMENT_ENV, input).env(RESULT_ENV, &output);
    supervisor.spawn_agent(&mut command, "agent-a").expect("spawn agent process");

    let summary = run_supervisor(supervisor, services, Duration::from_secs(6)).await;
    assert!(summary.failed.is_empty(), "no agent may fail: {:?}", summary.failed);
    let agent = summary
        .agents
        .iter()
        .find(|meta| meta.agent_id == "agent-a")
        .expect("agent-a registered in the snapshot");
    assert_eq!(
        agent.state,
        AgentState::Completed,
        "the child's exit 0 is the terminal completed state"
    );
    assert_eq!(agent.restart_count, 0, "no restarts on the happy path");

    let report: AssignmentResult = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
    assert_eq!(report.task_id, assigned.id);
    assert!(report.completed, "{}", report.summary);
    assert!(!report.verification_failed);
    assert!(report.files.iter().any(|file| file.ends_with("hello.txt")));
    assert!(report.tool_calls >= 1);

    // The gated write materialized on disk through the real FilesystemTool.
    let written = root_dir.path().join("hello.txt");
    assert_eq!(
        std::fs::read_to_string(&written).expect("hello.txt exists"),
        "hello from agent",
        "the write must land on disk via the supervisor's gate"
    );

    // The whiteboard log carries WriteApplied before the terminal event,
    // with attribution bound to the registered agent id.
    let events = wait_for_events(&pool, Duration::from_secs(8), |events| {
        events.iter().any(|e| e.kind == WhiteboardKind::SubtaskCompleted)
    })
    .await;

    let applied: Vec<&WhiteboardEvent> =
        events.iter().filter(|e| e.kind == WhiteboardKind::WriteApplied).collect();
    assert_eq!(applied.len(), 1, "exactly one gated write");
    let applied = applied[0];
    assert_eq!(applied.event_id, "call-1", "WAL keys on the loop's call id");
    assert_eq!(applied.agent_id, "agent-a", "wire agent_id is never trusted");
    assert_eq!(applied.scope, "fs");
    assert_eq!(applied.payload["tool"], json!("filesystem"));
    assert_eq!(applied.payload["input"]["path"], json!("hello.txt"));
    assert_eq!(applied.payload["policy_verdict"], json!("allow"));

    let completed: Vec<&WhiteboardEvent> =
        events.iter().filter(|e| e.kind == WhiteboardKind::SubtaskCompleted).collect();
    assert_eq!(completed.len(), 1, "the child publishes its terminal event");
    assert_eq!(completed[0].agent_id, "agent-a");
    assert_eq!(completed[0].session_id, Some(assigned.session_id.to_string()));
    assert_eq!(completed[0].payload["task_id"], assigned.id.to_string());
    assert!(
        applied.gate_seq < completed[0].gate_seq,
        "the write precedes the terminal event in one global order"
    );
    assert_eq!(applied.agent_seq, 1, "per-agent sequence starts at the write");
    assert_eq!(completed[0].agent_seq, 2);

    // Each loop iteration retrieves working memory through the spine.
    assert!(
        memory.retrieval_count() >= 1,
        "the child's `retrieve-memory` requests must reach the supervisor spine"
    );
    pool.close().await;
}

#[tokio::test]
async fn denied_write_fails_the_tool_call_but_the_agent_completes() {
    let root_dir = tempfile::tempdir().expect("tempdir");
    git_commit_all(root_dir.path());
    let (_pool_dir, pool) = whiteboard_pool(2).await;

    let services = SupervisorServices {
        gate: fs_gate(
            engine(vec![PolicyRule::AutoDeny(Condition::Always)]),
            pool.clone(),
            root_dir.path().to_path_buf(),
        ),
        whiteboard_pool: pool.clone(),
        subscriptions: SubscriptionManager::new(pool.clone()),
        consolidation: None,
        // ADR-60 S5: fail-closed default (no approval sink, no audit bus) for this test.
        approval_sink: None,
        bus: None,
        memory: Arc::new(CountingMemoryStore::new()),
        project_id: ProjectId("proj-s5".to_owned()),
    };

    let mut supervisor = Supervisor::new(SupervisorConfig::default());
    supervisor
        .spawn_agent(&mut agent_process(root_dir.path(), one_write_script()), "agent-a")
        .expect("spawn agent process");

    let summary = run_supervisor(supervisor, services, Duration::from_secs(6)).await;
    assert!(summary.failed.is_empty(), "no agent may fail: {:?}", summary.failed);
    let agent = summary
        .agents
        .iter()
        .find(|meta| meta.agent_id == "agent-a")
        .expect("agent-a registered in the snapshot");
    assert_eq!(
        agent.state,
        AgentState::Completed,
        "the child still completes after a denied write (the denial was a tool result)"
    );

    // Fail-closed: nothing materialized, nothing persisted.
    assert!(!root_dir.path().join("hello.txt").exists(), "a denied write must never reach disk");
    let events = wait_for_events(&pool, Duration::from_secs(8), |events| {
        events.iter().any(|e| e.kind == WhiteboardKind::SubtaskCompleted)
    })
    .await;
    // The denial itself is persisted (auditability), but the tool never ran.
    assert!(
        !events.iter().any(|e| e.kind == WhiteboardKind::WriteApplied),
        "a denied write must persist no WriteApplied row"
    );
    assert_eq!(events.len(), 2, "WriteRejected then the terminal event");
    assert_eq!(events[0].kind, WhiteboardKind::WriteRejected);
    assert_eq!(events[0].agent_id, "agent-a", "wire agent_id is never trusted");
    assert_eq!(events[0].gate_seq, 1);
    assert_eq!(events[0].agent_seq, 1);
    assert_eq!(
        events[0].payload["reason"],
        json!("Deny"),
        "the policy verdict is recorded on the row"
    );
    assert_eq!(events[1].kind, WhiteboardKind::SubtaskCompleted);
    assert_eq!(events[1].agent_id, "agent-a");
    assert_eq!(events[1].gate_seq, 2);
    assert_eq!(events[1].agent_seq, 2);
    pool.close().await;
}

// ---------------------------------------------------------------------------
// ADR-60 S5 approval bridge (DEFERRED #49): the child's approval sink rides
// the supervisor's existing approval surface over IPC.
// ---------------------------------------------------------------------------

/// A supervisor-side approval sink the bridge tests script.
struct ScriptedApprovalSink {
    decision: ApprovalDecision,
    calls: AtomicUsize,
}

impl ScriptedApprovalSink {
    fn new(decision: ApprovalDecision) -> Self {
        Self { decision, calls: AtomicUsize::new(0) }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl ApprovalSink for ScriptedApprovalSink {
    async fn request_approval(
        &self,
        _action: &concerto_core::types::PolicyAction<'_>,
        _cancel: CancellationToken,
    ) -> ApprovalDecision {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.decision
    }

    async fn approve_all_for_session(
        &self,
        _session_id: concerto_core::ids::Ulid,
        _cancel: CancellationToken,
    ) {
    }

    async fn request_ack(
        &self,
        _session_id: concerto_core::ids::Ulid,
        _message: &str,
        _cancel: CancellationToken,
    ) -> bool {
        true
    }
}

/// Six identical `filesystem` reads (past the loop's repeat budget) followed by
/// a completion turn. The repeat is what forces the loop to consult its
/// approval sink; the call is identical so the cycle tracker fires on the
/// sixth read.
fn repeated_read_script() -> serde_json::Value {
    let read_turn = json!([
        {
            "delta": "",
            "reasoning": null,
            "tool_call": {
                "id": "call-1",
                "name": "filesystem",
                "arguments": { "operation": "read", "path": ".gitkeep" }
            },
            "is_final": false,
            "usage": null
        },
        { "delta": "", "reasoning": null, "tool_call": null, "is_final": true, "usage": null }
    ]);
    let mut turns = Vec::new();
    for _ in 0..6 {
        turns.push(read_turn.clone());
    }
    turns.push(json!([
        { "delta": "done", "reasoning": null, "tool_call": null, "is_final": true, "usage": null }
    ]));
    json!(turns)
}

/// An approving supervisor sink lets the repeated call proceed: the child
/// bridges the request over IPC, the supervisor routes it to the sink, and the
/// decision comes back as an approval.
#[tokio::test]
async fn approval_round_trip_over_ipc_approves_the_repeated_call() {
    let root_dir = tempfile::tempdir().expect("tempdir");
    git_commit_all(root_dir.path());
    let (_pool_dir, pool) = whiteboard_pool(2).await;

    let sink = Arc::new(ScriptedApprovalSink::new(ApprovalDecision::Approve));
    let services = SupervisorServices {
        gate: fs_gate(
            engine(vec![PolicyRule::AutoApprove(Condition::Always)]),
            pool.clone(),
            root_dir.path().to_path_buf(),
        ),
        whiteboard_pool: pool.clone(),
        subscriptions: SubscriptionManager::new(pool.clone()),
        consolidation: None,
        memory: Arc::new(CountingMemoryStore::new()),
        project_id: ProjectId("proj-s5".to_owned()),
        approval_sink: Some(sink.clone()),
        bus: None,
    };

    let mut supervisor = Supervisor::new(SupervisorConfig::default());
    supervisor
        .spawn_agent(&mut agent_process(root_dir.path(), repeated_read_script()), "agent-a")
        .expect("spawn agent process");

    let summary = run_supervisor(supervisor, services, Duration::from_secs(8)).await;
    assert!(summary.failed.is_empty(), "no agent may fail: {:?}", summary.failed);
    let agent =
        summary.agents.iter().find(|meta| meta.agent_id == "agent-a").expect("agent-a registered");
    assert_eq!(agent.state, AgentState::Completed, "approval must let the run complete");
    assert_eq!(
        sink.call_count(),
        1,
        "the child's approval request must reach the supervisor's sink exactly once"
    );
    pool.close().await;
}

/// With no supervisor sink configured, the bridge denies: the child's repeated
/// call is not approved, the task fails closed, and the write/read never runs.
#[tokio::test]
async fn approval_without_a_supervisor_sink_denies_fail_closed() {
    let root_dir = tempfile::tempdir().expect("tempdir");
    git_commit_all(root_dir.path());
    let (_pool_dir, pool) = whiteboard_pool(2).await;

    let services = SupervisorServices {
        gate: fs_gate(
            engine(vec![PolicyRule::AutoApprove(Condition::Always)]),
            pool.clone(),
            root_dir.path().to_path_buf(),
        ),
        whiteboard_pool: pool.clone(),
        subscriptions: SubscriptionManager::new(pool.clone()),
        consolidation: None,
        memory: Arc::new(CountingMemoryStore::new()),
        project_id: ProjectId("proj-s5".to_owned()),
        approval_sink: None,
        bus: None,
    };

    let mut supervisor = Supervisor::new(SupervisorConfig::default());
    supervisor
        .spawn_agent(&mut agent_process(root_dir.path(), repeated_read_script()), "agent-a")
        .expect("spawn agent process");

    let summary = run_supervisor(supervisor, services, Duration::from_secs(8)).await;
    // The child's approval is denied, so its loop fails the task (exit 1). The
    // supervisor treats a non-zero exit as a crash and retries within budget;
    // the run must end without the child succeeding.
    let agent = summary.agents.iter().find(|meta| meta.agent_id == "agent-a");
    assert!(
        agent.is_none_or(|meta| meta.state != AgentState::Completed),
        "a denied approval must never complete the task"
    );
    pool.close().await;
}

/// The real agent-process binary plus the H39b step-3 parent-owned files.
fn agent_process_with_history(
    root: &std::path::Path,
    script: serde_json::Value,
    history: &std::path::Path,
    metrics: &std::path::Path,
    seed_len: usize,
) -> Command {
    let mut command = agent_process(root, script);
    command
        .env("CONCERTO_AGENT_HISTORY_PATH", history.display().to_string())
        .env("CONCERTO_AGENT_METRICS_PATH", metrics.display().to_string())
        .env(concerto_orchestrator::supervised_history::SEED_LEN_ENV, seed_len.to_string());
    command
}

#[tokio::test]
async fn supervised_child_restores_and_appends_history_and_reports_metrics() {
    let root_dir = tempfile::tempdir().expect("tempdir");
    git_commit_all(root_dir.path());
    let (_pool_dir, pool) = whiteboard_pool(2).await;
    let history_dir = tempfile::tempdir().expect("history tempdir");
    let history_path = history_dir.path().join("agent-a.history.json");
    let metrics_path = history_dir.path().join("agent-a.metrics.jsonl");

    let seed = vec![
        Message {
            gemini_replay: None,
            role: Role::User,
            content: "prior question".to_owned(),
            tool_calls: None,
            tool_results: None,
            reasoning_content: None,
            tokens_in: None,
            tokens_out: None,
        },
        Message {
            gemini_replay: None,
            role: Role::Assistant,
            content: "prior answer".to_owned(),
            tool_calls: None,
            tool_results: None,
            reasoning_content: None,
            tokens_in: None,
            tokens_out: None,
        },
        // Simulates a prior process that crashed after persisting its tool
        // call but before the result. The child repairs this batch in memory
        // for its provider request but must leave the durable evidence raw.
        Message {
            gemini_replay: None,
            role: Role::Assistant,
            content: String::new(),
            tool_calls: Some(vec![ToolCall {
                id: "stale-call".to_owned(),
                name: "filesystem".to_owned(),
                arguments: json!({ "operation": "write", "path": "stale.txt" }),
                thought_signature: None,
            }]),
            tool_results: None,
            reasoning_content: None,
            tokens_in: None,
            tokens_out: None,
        },
    ];
    std::fs::write(&history_path, serde_json::to_vec(&seed).expect("serialize seed"))
        .expect("write seed");

    let services = SupervisorServices {
        gate: fs_gate(
            engine(vec![PolicyRule::AutoApprove(Condition::Always)]),
            pool.clone(),
            root_dir.path().to_path_buf(),
        ),
        whiteboard_pool: pool.clone(),
        subscriptions: SubscriptionManager::new(pool.clone()),
        consolidation: None,
        memory: Arc::new(CountingMemoryStore::new()),
        project_id: ProjectId("proj-s5".to_owned()),
        approval_sink: None,
        bus: None,
    };

    let mut supervisor = Supervisor::new(SupervisorConfig::default());
    supervisor
        .spawn_agent(
            &mut agent_process_with_history(
                root_dir.path(),
                one_write_script(),
                &history_path,
                &metrics_path,
                2,
            ),
            "agent-a",
        )
        .expect("spawn agent process");

    let summary = run_supervisor(supervisor, services, Duration::from_secs(6)).await;
    assert!(summary.failed.is_empty(), "no agent may fail: {:?}", summary.failed);
    let agent =
        summary.agents.iter().find(|meta| meta.agent_id == "agent-a").expect("agent-a registered");
    assert_eq!(agent.state, AgentState::Completed);

    // The child restored the seed and appended only its own completed turns.
    let bytes = std::fs::read(&history_path).expect("history file exists");
    let messages: Vec<Message> = serde_json::from_slice(&bytes).expect("history is typed JSON");
    assert!(messages.len() >= 5, "seed (2) + user prompt + tool turn + done: {messages:?}");
    assert_eq!(messages[0].content, "prior question");
    assert_eq!(messages[1].content, "prior answer");
    assert_eq!(
        messages.iter().filter(|message| message.content == "prior answer").count(),
        1,
        "the seed is not duplicated into the accumulated file"
    );
    assert!(
        messages.iter().any(|message| message
            .tool_calls
            .as_ref()
            .is_some_and(|calls| calls.iter().any(|call| call.id == "stale-call"))),
        "the interrupted crash tail stays durable evidence; startup must not rewrite it"
    );
    assert!(
        !messages.iter().any(|message| message
            .tool_results
            .as_ref()
            .is_some_and(|results| results.iter().any(|result| result.id == "stale-call"))),
        "the request-only synthetic result is never persisted"
    );
    assert!(
        messages.iter().any(|message| message.role == Role::Tool
            && message
                .tool_results
                .as_ref()
                .is_some_and(|results| results.iter().any(|result| result.id == "call-1"))),
        "the child's completed tool result is flushed"
    );
    assert!(
        messages.iter().any(|message| message.role == Role::Assistant && message.content == "done"),
        "the child's final assistant turn is flushed"
    );

    let metrics = concerto_orchestrator::supervised_history::read_metrics(&metrics_path)
        .await
        .expect("read child metrics");
    assert_eq!(metrics.len(), 1, "one metric entry for the successful run");
    assert_eq!(metrics[0].provider, "mock");

    let events = wait_for_events(&pool, Duration::from_secs(8), |events| {
        events.iter().any(|event| event.kind == WhiteboardKind::SubtaskCompleted)
    })
    .await;
    let terminal = events
        .iter()
        .find(|event| event.kind == WhiteboardKind::SubtaskCompleted)
        .expect("terminal event");
    let payload_metrics = terminal.payload["provider_metrics"]
        .as_array()
        .expect("terminal event carries additive provider metrics");
    assert_eq!(payload_metrics.len(), 1);
    assert_eq!(payload_metrics[0]["agent_id"], json!("agent-a"));
    assert_eq!(payload_metrics[0]["provider"], json!("mock"));
    pool.close().await;
}
