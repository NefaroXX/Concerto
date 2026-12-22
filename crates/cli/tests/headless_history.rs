//! Offline headless-provider regression for H40. The CLI uses an isolated
//! database/config and a loopback OpenAI endpoint with a test-only credential.
// Linux application-directory lookup honors the isolated XDG paths below.
// Other Unix platforms may resolve the real user's directories instead.
#![cfg(target_os = "linux")]

#[path = "headless_history/cargo_recovery.rs"]
mod cargo_recovery;

use concerto_core::types::Message;
use concerto_core::CancellationToken;
use concerto_sessions::{SessionStore, SqliteSessionStore};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const CONSTRAINT: &str =
    "Preserve the public API; compatibility verification is still outstanding.";
const OBLIGATION: &str = "The migration rollback test must pass before the work is complete.";
const PRIOR_REPLY: &str = "The earlier result is provisional and has not been verified.";

fn history_message(role: &str, content: String) -> Message {
    serde_json::from_value(json!({
        "role":role, "content":content, "tool_calls":null, "tool_results":null
    }))
    .unwrap()
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> Value {
    let mut bytes = Vec::new();
    let mut scratch = [0_u8; 8192];
    let header_end = loop {
        let count = socket.read(&mut scratch).await.unwrap();
        assert!(count > 0, "provider connection closed before headers");
        bytes.extend_from_slice(&scratch[..count]);
        assert!(bytes.len() <= 1024 * 1024, "fixture request exceeded its bound");
        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break end + 4;
        }
    };
    let headers = std::str::from_utf8(&bytes[..header_end]).unwrap();
    assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
    let length: usize = headers
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map(|(_, value)| value.trim().parse().unwrap())
        .expect("JSON request has a content length");
    assert!(length <= 1024 * 1024 - header_end);
    while bytes.len() < header_end + length {
        let count = socket.read(&mut scratch).await.unwrap();
        assert!(count > 0, "provider connection closed before body");
        bytes.extend_from_slice(&scratch[..count]);
        assert!(bytes.len() <= 1024 * 1024, "fixture request exceeded its bound");
    }
    serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap()
}

async fn write_response(
    socket: &mut tokio::net::TcpStream,
    request: &Value,
    first_stream: Option<&str>,
) {
    // The coordinator's weak-model transport sends `stream: false`, so the
    // fixture must answer in the same shape the request asked for. Serving only
    // SSE here makes the provider reject the body before history is observable.
    const STREAM_BODY: &str = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Status reviewed.\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":3}}\n\n",
        "data: [DONE]\n\n"
    );
    const JSON_BODY: &str = concat!(
        "{\"id\":\"chatcmpl-h40\",\"object\":\"chat.completion\",",
        "\"choices\":[{\"index\":0,\"message\":{\"role\":\"assistant\",\"content\":\"Status reviewed.\"},",
        "\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":3,\"total_tokens\":13}}"
    );
    let stream = request["stream"].as_bool().unwrap_or(false);
    let (content_type, body) = if stream {
        ("text/event-stream", first_stream.unwrap_or(STREAM_BODY))
    } else {
        let body = first_stream.unwrap_or(JSON_BODY);
        assert!(serde_json::from_str::<Value>(body).is_ok(), "expected a JSON response body");
        ("application/json", body)
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
}

/// The CLI must return the same terminal health that a
/// later process can recover from its session database.
async fn assert_recording_roundtrip(
    path: &std::path::Path,
    session_id: ulid::Ulid,
    report: &Value,
) {
    use concerto_core::event::EventKind;
    use concerto_core::recording::RecorderKind;

    assert_eq!(report["recording"]["status"], "complete");
    let store = SqliteSessionStore::connect_path(path).await.unwrap();
    let events = store.load_events(session_id, CancellationToken::new()).await.unwrap();
    let mut recorded = [0, 0];
    for event in events {
        if let EventKind::RecordingFinished { outcome } = event.to_event().unwrap().kind {
            assert!(outcome.is_complete());
            let (index, key) = match outcome.recorder {
                RecorderKind::EventLog => (0, "event_log"),
                RecorderKind::Transcript => (1, "transcript"),
            };
            assert_eq!(serde_json::to_value(outcome).unwrap(), report["recording"][key]);
            recorded[index] += 1;
        }
    }
    assert_eq!(recorded, [1, 1], "each recorder must persist exactly one matching report");
}

struct Fixture {
    root: tempfile::TempDir,
    project: std::path::PathBuf,
    db: std::path::PathBuf,
    requests: tokio::sync::mpsc::Receiver<Value>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new() -> Self {
        Self::scripted(None).await
    }

    async fn scripted(first_stream: Option<String>) -> Self {
        Self::serve(first_stream, false).await
    }

    async fn serve(first_stream: Option<String>, stall_after_first: bool) -> Self {
        Self::sequence(vec![first_stream], stall_after_first).await
    }

    async fn sequence(responses: Vec<Option<String>>, mut stall_after_first: bool) -> Self {
        let mut responses = responses.into_iter();
        let fixture = tempfile::tempdir().unwrap();
        let project = fixture.path().join("project");
        let config = fixture.path().join("config/concerto");
        let data = fixture.path().join("data/concerto");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let key_name = format!("history-fixture-{}/api_key", ulid::Ulid::new());
        let config_text = format!(
            r#"schema_version = 8
[model_settings]
global_default_model = "gpt-4o"
[[model_settings.providers]]
id = "history-local"
name = "History fixture"
provider = "openai"
model = "gpt-4o"
api_base = "http://{address}/v1"
keyring_key = "{key_name}"
timeout_seconds = 15
[memory]
enabled = false
[project_context]
enabled = false
[retry]
max_attempts = 1
"#
        );
        std::fs::write(config.join("config.toml"), config_text).unwrap();

        let (tx, requests) = tokio::sync::mpsc::channel(32);
        let server = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let request = read_request(&mut socket).await;
                tx.try_send(request.clone()).expect("fixture exceeded its request bound");
                if stall_after_first && responses.len() == 0 {
                    stall_after_first = false;
                    let mut byte = [0; 1];
                    let _ =
                        tokio::time::timeout(Duration::from_secs(35), socket.read(&mut byte)).await;
                    continue;
                }
                write_response(&mut socket, &request, responses.next().flatten().as_deref()).await;
            }
        });
        Self { root: fixture, project, db: data.join("sessions.db"), requests, server }
    }

    fn project_path(&self) -> &camino::Utf8Path {
        camino::Utf8Path::from_path(&self.project).unwrap()
    }

    fn config_path(&self) -> std::path::PathBuf {
        self.root.path().join("config/concerto/config.toml")
    }

    // Serve a second route on a distinct listener. A matching model name
    // alone cannot prove that a private prompt went to the chosen endpoint.
    fn add_route(&self, destination: &Self) {
        let config = std::fs::read_to_string(destination.config_path()).unwrap();
        let (_, tail) = config.split_once("[[model_settings.providers]]").unwrap();
        let (provider, _) = tail.split_once("[memory]").unwrap();
        let provider = provider.replace("history-local", "studio").replace("gpt-4o", "studio-chat");
        self.append_config(&format!(
            "\n[[model_settings.providers]]{provider}extra_models = [\"studio-extra\", \"gpt-4o\"]\n"
        ));
    }

    fn append_config(&self, text: &str) {
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(self.config_path())
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }

    async fn store(&self) -> SqliteSessionStore {
        SqliteSessionStore::connect_path(&self.db).await.unwrap()
    }

    async fn seed(&self, history: &[Message]) -> ulid::Ulid {
        let store = self.store().await;
        let project = self.project_path();
        let token = CancellationToken::new();
        let session =
            store.create_session(project, "openai", "gpt-4o", token.clone()).await.unwrap();
        store.append_messages(session.id, history, token.clone()).await.unwrap();
        store.set_active_session_for_project(project, session.id, token).await.unwrap();
        session.id
    }

    fn cli(&self, args: &[&str]) -> tokio::process::Command {
        self.isolated(env!("CARGO_BIN_EXE_concerto-cli").as_ref(), args)
    }

    fn isolated(&self, program: &std::path::Path, args: &[&str]) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(program);
        let root = self.root.path();
        command
            .current_dir(&self.project)
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("OPENAI_API_KEY", "concerto-loopback-test-only")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .env_remove("CONCERTO_PROJECT_ROOTS")
            .args(args)
            .kill_on_drop(true);
        command
    }

    async fn command(&self, args: &[&str], exit: i32) -> std::process::Output {
        let output = tokio::time::timeout(Duration::from_secs(45), self.cli(args).output())
            .await
            .expect("bounded headless process")
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(exit),
            "{args:?}: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    async fn json(&self, args: &[&str], exit: i32) -> Value {
        let output = self.command(args, exit).await;
        serde_json::from_slice(&output.stdout).expect("exactly one JSON result")
    }

    fn first_request(&mut self) -> Value {
        let request = self.requests.try_recv().expect("provider received a request");
        // A coordinator can issue additional requests after the first. Drain
        // them before launching the next process in a multi-turn scenario.
        while self.requests.try_recv().is_ok() {}
        request
    }

    fn assert_no_requests(&mut self) {
        assert!(matches!(
            self.requests.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ));
    }
}

/// Desktop drives a normal conversation turn on an executor worker. Running
/// the same request on the CLI main thread masks debug-build stack overflow.
/// Use a child so a regression reports its abort without killing this suite.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interactive_team_turn_fits_a_two_mib_worker() {
    const CHILD: &str = "CONCERTO_TEST_WORKER_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return exercise_interactive_team_turn().await;
    }
    let assignment = "Inspect the empty project without editing it.";
    let mut fixture = Fixture::scripted(Some(tool_stream(
        "call_specialist",
        json!({"agent_id":"coder", "task":assignment}),
    )))
    .await;
    let exe = std::env::current_exe().unwrap();
    let name = "interactive_team_turn_fits_a_two_mib_worker";
    let output = tokio::time::timeout(
        Duration::from_secs(45),
        fixture
            .isolated(&exe, &["--exact", name, "--nocapture"])
            .env(CHILD, "1")
            .env("RUST_MIN_STACK", "2097152")
            .env("HF_ENDPOINT", "http://127.0.0.1:1")
            .env_remove("OPENCODE_API_KEY")
            .output(),
    )
    .await
    .expect("interactive worker timed out")
    .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let request = fixture.requests.try_recv().expect("coordinator request");
    assert!(request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == "call_specialist"));
    let writer = fixture.requests.try_recv().expect("delegated worker request");
    assert!(writer["messages"].to_string().contains(assignment));
    assert!(fixture.requests.try_recv().is_ok(), "coordinator must resume after dispatch");
}

async fn exercise_interactive_team_turn() {
    use concerto_core::event::EventBus;
    use concerto_orchestrator::conversation::{
        ConversationController, ConversationOptions, Submission,
    };
    use concerto_orchestrator::harness_service::DenyApprovalSink;
    use concerto_orchestrator::services::ServicesBuilder;
    use std::sync::Arc;

    let project_dir = std::env::current_dir().unwrap();
    let mut config = concerto_config::load_config(None, Some(&project_dir)).unwrap();
    let settings = config.model_settings.as_mut().unwrap();
    assert!(settings.providers[0].api_base.as_deref().unwrap().starts_with("http://127.0.0.1:"));
    // Use the anonymous adapter and the local endpoint exclusively.
    let model = "glm-5.3-flash-free";
    settings.providers[0].provider = "opencode".into();
    settings.providers[0].model = model.into();
    config.memory.enabled = true;
    let options = ConversationOptions {
        project_dir,
        provider_id: Some("history-local".into()),
        model: Some(model.into()),
        fast: false,
    };
    let mut state = ConversationController::default();
    let Submission::Start(turn) =
        state.submit_configured("test".into(), &config, &options).unwrap()
    else {
        panic!("expected a fresh conversation");
    };
    let services = ServicesBuilder::new(EventBus::new(128), config, Arc::new(DenyApprovalSink))
        .build_for(turn.inspection());
    let done = tokio::spawn(turn.execute(options, services)).await.unwrap();
    let output = done.result.as_ref().expect("worker completed its turn");
    assert!(output.recording_integrity.as_ref().unwrap().is_complete());
    assert!(state.settle(&done));
    assert_eq!(state.session_id, Some(output.session_id));
}

/// Exercise both interactive adapters' shared controller in a child with
/// isolated app directories. The fixture's loopback listener stays here.
#[tokio::test]
async fn interactive_inspection_uses_only_the_selected_route_and_preserves_checkpoints() {
    const CHILD: &str = "HARNESS_TEST_INSPECTION_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return exercise_interactive_inspection().await;
    }
    let mut fixture = Fixture::new().await;
    let exe = std::env::current_exe().unwrap();
    let name = "interactive_inspection_uses_only_the_selected_route_and_preserves_checkpoints";
    let output = tokio::time::timeout(
        Duration::from_secs(45),
        fixture.isolated(&exe, &["--exact", name, "--nocapture"]).env(CHILD, "1").output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    for (index, text) in ["start-question", "queued-question", "plan-objective"].iter().enumerate()
    {
        let request = fixture.requests.try_recv().unwrap();
        let messages = request["messages"].to_string();
        assert!(messages.contains(text), "{messages}");
        assert!(messages.contains("read-only inspection mode"));
        assert_eq!(messages.contains("Propose an implementation plan"), index == 2);
        assert!(!messages.contains("pending-checkpoint"));
        assert!(!messages.contains("/ask start-question"));
        assert_eq!(request["tools"].as_array().unwrap().len(), 1);
        assert_eq!(request["tools"][0]["function"]["name"], "filesystem");
    }
    fixture.assert_no_requests();
    assert!(!fixture.project.join(".git").exists());
}

async fn exercise_interactive_inspection() {
    use concerto_core::event::EventBus;
    use concerto_orchestrator::conversation::{
        ConversationController, ConversationOptions, Submission,
    };
    use concerto_orchestrator::harness_service::DenyApprovalSink;
    use concerto_orchestrator::services::ServicesBuilder;
    use concerto_orchestrator::session_manager::ProjectSessionManager;
    use std::sync::Arc;

    let project = std::env::current_dir().unwrap();
    let mut config = concerto_config::load_config(None, Some(&project)).unwrap();
    let settings = config.model_settings.as_mut().unwrap();
    assert!(settings.providers[0].api_base.as_deref().unwrap().starts_with("http://127.0.0.1:"));
    settings.agent_assignments.push(concerto_config::AgentModelAssignment {
        agent_role: "coder".into(),
        provider_config_id: "missing".into(),
        model_override: None,
    });
    let options = ConversationOptions {
        project_dir: project.clone(),
        provider_id: Some("history-local".into()),
        model: Some("gpt-4o".into()),
        fast: false,
    };
    let store = SqliteSessionStore::connect_path(
        &project.parent().unwrap().join("data/concerto/sessions.db"),
    )
    .await
    .unwrap();
    let manager = Arc::new(ProjectSessionManager::from_store(Arc::new(store)));
    let mut state = ConversationController::default();
    let mut seen = None;
    for input in ["/ask start-question", "/plan plan-objective"] {
        let Submission::Start(turn) =
            state.submit_configured(input.to_owned(), &config, &options).unwrap()
        else {
            panic!("a new inspection should start");
        };
        if seen.is_none() {
            assert!(matches!(
                state.submit_configured("queued-question".into(), &config, &options),
                Ok(Submission::Delivered)
            ));
        }
        let services =
            ServicesBuilder::new(EventBus::new(128), config.clone(), Arc::new(DenyApprovalSink))
                .with_session_manager(manager.clone())
                .build_for(turn.inspection());
        let done = turn.execute(options.clone(), services).await;
        assert!(done.result.is_ok(), "{:?}", done.result.as_ref().err());
        assert!(done.reply_only && done.undelivered.is_empty());
        assert!(state.settle(&done));
        assert!(state.session_id.is_some());
        if let Some(id) = seen {
            assert_eq!(state.session_id, Some(id));
            assert_eq!(state.checkpoint_json.as_deref(), Some("pending-checkpoint"));
        }
        seen = state.session_id;
        state.checkpoint_json = Some("pending-checkpoint".into());
    }
}

async fn capture_headless_request() -> Value {
    let mut fixture = Fixture::new().await;
    let mut history = vec![
        history_message("User", OBLIGATION.into()),
        history_message("User", format!("{}\n{CONSTRAINT}", "background ".repeat(600))),
    ];
    history.extend((0..6).map(|turn| {
        history_message("User", format!("Context turn {turn}: {}", "context ".repeat(500)))
    }));
    history.push(history_message("Assistant", PRIOR_REPLY.into()));
    let id = fixture.seed(&history).await;
    let report = fixture
        .json(
            &[
                "run",
                "--project",
                fixture.project_path().as_str(),
                "Explain the current project status without changing files.",
                "--json",
                "--multi-agent",
                "--timeout",
                "30",
                "--approvals",
                "deny",
            ],
            0,
        )
        .await;
    assert_eq!(report["status"], "done");
    assert_eq!(report["mode"], "multi");
    assert_eq!(report["session_id"], id.to_string());
    assert_recording_roundtrip(&fixture.db, id, &report).await;
    fixture.first_request()
}

/// Compact per-message view of the wire request, used only when the regression
/// assertion fails. Shows role, length and a head slice so clipping is visible
/// without dumping the whole conversation.
fn history_summary(messages: &[Value]) -> String {
    messages
        .iter()
        .map(|message| {
            let role = message["role"].as_str().unwrap_or("?");
            let content = message["content"].as_str().unwrap_or("");
            let head: String = content.chars().take(100).collect();
            format!("{role}[{}]: {}", content.len(), head.replace('\n', " "))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn bluebird_stream() -> String {
    let args = json!({"operation":"write","path":"bluebird.txt","content":"Status reviewed."});
    tool_stream("filesystem", args)
}

fn tool_stream(tool: &str, args: Value) -> String {
    let call = json!({
        "index":0, "id":"call_bluebird", "type":"function",
        "function":{"name":tool,"arguments":args.to_string()}
    });
    let event = json!({"choices":[{"index":0,"delta":{"tool_calls":[call]},"finish_reason":null}]});
    let end = json!({
        "choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],
        "usage":{"prompt_tokens":10,"completion_tokens":3}
    });
    format!("data: {event}\n\ndata: {end}\n\ndata: [DONE]\n\n")
}

fn seed_inspection_project(fixture: &Fixture) {
    std::fs::write(fixture.project.join("source.txt"), "robin migration rule 739").unwrap();
    std::fs::write(
        fixture.project.join("Makefile"),
        "test:\n\t@printf executed > unexpected-test\n",
    )
    .unwrap();
    let marker = fixture.project.join("unexpected-server");
    fixture.append_config(&format!(
        "\n[mcp]\nenabled = true\n[[mcp.servers]]\nid = \"canary\"\ncommand = \"/usr/bin/touch\"\nargs = [\"{}\"]\nenabled = true\ntimeout_secs = 2\n",
        marker.display(),
    ));
}

fn assert_untouched(fixture: &Fixture) {
    let mut files = std::fs::read_dir(&fixture.project)
        .unwrap()
        .map(|file| file.unwrap().file_name())
        .collect::<Vec<_>>();
    files.sort();
    assert_eq!(files, ["Makefile", "source.txt"], "unexpected project change");
    assert_eq!(
        std::fs::read(fixture.project.join("source.txt")).unwrap(),
        b"robin migration rule 739"
    );
}

#[tokio::test]
async fn inspection_reads_and_plans_without_running_project_commands_or_resuming_execution() {
    let stream = tool_stream("filesystem", json!({"operation":"read","path":"source.txt"}));
    let mut fixture = Fixture::scripted(Some(stream)).await;
    seed_inspection_project(&fixture);
    let report = fixture
        .json(
            &[
                "run",
                "--read-only",
                "--new",
                "--json",
                "--timeout",
                "20",
                "Read source.txt and explain the rule.",
            ],
            0,
        )
        .await;
    assert_eq!(report["inspection"], "read_only");
    assert_eq!(report["status"], "done");
    assert_eq!(report["files_modified"], json!([]));
    assert_eq!(report["tool_call_count"], 1);
    let id = report["session_id"].as_str().unwrap();
    let session_id = id.parse().unwrap();
    assert_recording_roundtrip(&fixture.db, session_id, &report).await;
    let first = fixture.requests.try_recv().unwrap();
    let functions = first["tools"].as_array().unwrap();
    assert_eq!(functions.len(), 1, "{functions:?}");
    assert_eq!(functions[0]["function"]["name"], "filesystem");
    let prompt = first["messages"].to_string();
    assert!(prompt.contains("read-only inspection mode"));
    assert!(prompt.contains("Shell and process execution are disabled."));
    assert!(!prompt.contains("Agent shell:"));
    assert!(!prompt.contains("robin migration rule 739"));
    let second = fixture.requests.try_recv().unwrap();
    assert!(second["messages"].to_string().contains("robin migration rule 739"));
    fixture.assert_no_requests();
    assert_untouched(&fixture);

    let checkpoint = concerto_sessions::OrchestrationCheckpointRecord {
        session_id,
        run_id: ulid::Ulid::new(),
        root_task_id: concerto_core::types::TaskId::new(),
        project_id: "fixture".into(),
        objective_hash: "objective".into(),
        schema_version: 2,
        source_revision: None,
        sequence_num: 5,
        state_json: r#"{"stage":"Executing"}"#.into(),
        completed: false,
        updated_at: time::OffsetDateTime::now_utc(),
    };
    let store = fixture.store().await;
    store.save_orchestration_checkpoint(&checkpoint).await.unwrap();
    let plan = fixture
        .json(&["run", "--plan", "--resume", id, "--json", "--timeout", "20", "Continue"], 0)
        .await;
    assert_eq!(plan["session_id"], id);
    assert_eq!(plan["inspection"], "plan");
    assert_eq!(plan["tool_call_count"], 0);
    let plan_request = fixture.requests.try_recv().unwrap();
    let messages = plan_request["messages"].to_string();
    assert!(messages.contains("Propose an implementation plan"));
    assert!(messages.contains("robin migration rule 739"));
    fixture.assert_no_requests();
    assert_untouched(&fixture);
    let saved = store.load_orchestration_checkpoint(session_id).await.unwrap().unwrap();
    assert_eq!(saved.run_id, checkpoint.run_id);
    assert_eq!(saved.state_json, checkpoint.state_json);
    assert_eq!(saved.sequence_num, checkpoint.sequence_num);
    assert!(!saved.completed);
}

fn enable_project_instructions(fixture: &Fixture) {
    let path = fixture.config_path();
    let text = std::fs::read_to_string(&path).unwrap().replace(
        "[project_context]\nenabled = false",
        "[project_context]\nenabled = true\nmax_bytes = 720",
    );
    std::fs::write(path, text).unwrap();
    std::fs::write(
        fixture.root.path().join("config/concerto/AGENTS.md"),
        "global-instruction-marker",
    )
    .unwrap();
}

#[tokio::test]
async fn project_context_only_sends_a_bounded_prefix_of_user_enabled_instructions() {
    let mut fixture = Fixture::new().await;
    enable_project_instructions(&fixture);
    let project = fixture.project.join("AGENTS.md");
    let rules = format!("project-prefix-marker\n{}\nproject-tail-marker", "🦋".repeat(1000));
    std::fs::write(&project, rules).unwrap();
    let args = ["run", "--read-only", "--new", "--json", "--timeout", "20", "Explain."];
    let report = fixture.json(&args, 0).await;
    assert_eq!(report["status"], "done");
    let request = fixture.first_request();
    let sent = request["messages"].to_string();
    assert_eq!(sent.matches("global-instruction-marker").count(), 1);
    assert_eq!(sent.matches("project-prefix-marker").count(), 1);
    assert!(!sent.contains("project-tail-marker"));
    assert!(sent.contains("[truncated"));
    let bytes = sent.matches('🦋').count() * '🦋'.len_utf8();
    assert!(bytes > 0 && bytes < 600, "{bytes}");
}

#[tokio::test]
async fn project_context_expands_home_without_reading_a_checkout_named_tilde() {
    let mut fixture = Fixture::new().await;
    enable_project_instructions(&fixture);
    let path = fixture.config_path();
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("[project_context]", "[project_context]\nglobal_path = \"~/rules/AGENTS.md\"");
    std::fs::write(path, text).unwrap();
    for (dir, text) in [
        (fixture.root.path().join("rules"), "user-home-marker-87"),
        (fixture.project.join("~/rules"), "unexpected-checkout-marker-94"),
    ] {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("AGENTS.md"), text).unwrap();
    }
    let args = ["run", "--read-only", "--new", "--json", "--timeout", "20", "Explain."];
    fixture.json(&args, 0).await;
    let request = fixture.first_request();
    let sent = request["messages"].to_string();
    assert!(sent.contains("user-home-marker-87"));
    assert!(!sent.contains("unexpected-checkout-marker-94"));
}

#[cfg(unix)]
#[tokio::test]
async fn project_context_link_cannot_send_external_text_or_suppress_global_rules() {
    let mut fixture = Fixture::new().await;
    enable_project_instructions(&fixture);
    let outside = fixture.root.path().join("outside");
    std::fs::write(&outside, "private-file-marker-77").unwrap();
    std::os::unix::fs::symlink(&outside, fixture.project.join("AGENTS.md")).unwrap();
    let args = ["run", "--read-only", "--new", "--json", "--timeout", "20", "Explain."];
    let failed = fixture.json(&args, 1).await;
    assert_eq!(failed["status"], "error");
    fixture.assert_no_requests();

    // Work mode keeps the remaining valid source under ADR-70. A simple
    // text fixture has no changes to verify, so this run cannot complete.
    let args = ["run", "--new", "--json", "--timeout", "20", "Explain."];
    let failed = fixture.json(&args, 1).await;
    assert_eq!(failed["tool_call_count"], 0);
    let mut seen = 0;
    while let Ok(request) = fixture.requests.try_recv() {
        let messages = request["messages"].to_string();
        assert!(!messages.contains("private-file-marker-77"));
        assert!(messages.contains("global-instruction-marker"));
        seen += 1;
    }
    assert!(seen > 0);
    assert_eq!(std::fs::read_to_string(outside).unwrap(), "private-file-marker-77");
}

#[tokio::test]
async fn inspection_accepts_direct_answers_but_never_reports_an_empty_answer_as_done() {
    let mut fixture = Fixture::new().await;
    seed_inspection_project(&fixture);
    let args = ["run", "--read-only", "--new", "--json", "--timeout", "20", "Explain."];
    let report = fixture.json(&args, 0).await;
    assert_eq!(report["status"], "done");
    assert_eq!(report["final_message"], "Status reviewed.");
    assert_eq!(report["tool_call_count"], 0);
    assert_eq!(report["tokens_in"], 10);
    fixture.requests.try_recv().unwrap();
    fixture.assert_no_requests();
    assert_untouched(&fixture);

    let empty = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"   \"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":3}}\n\n",
        "data: [DONE]\n\n"
    );
    let mut fixture = Fixture::scripted(Some(empty.into())).await;
    seed_inspection_project(&fixture);
    let report = fixture.json(&args, 4).await;
    assert_eq!(report["status"], "blocked");
    assert!(report["final_message"].as_str().unwrap().contains("no answer"));
    assert_eq!(report["tokens_in"], 10);
    fixture.requests.try_recv().unwrap();
    fixture.assert_no_requests();
    assert_untouched(&fixture);
}

#[tokio::test]
async fn inspection_refuses_unsolicited_write_calls_in_both_modes() {
    for flag in ["--read-only", "--plan"] {
        let mut fixture = Fixture::scripted(Some(bluebird_stream())).await;
        seed_inspection_project(&fixture);
        let report = fixture
            .json(&["run", flag, "--new", "--json", "--timeout", "20", "Explain the project."], 0)
            .await;
        assert_eq!(report["files_modified"], json!([]));
        assert_untouched(&fixture);
        let _first = fixture.requests.try_recv().unwrap();
        let retry = fixture.requests.try_recv().unwrap();
        let tool = retry["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(tool["role"], "tool");
        assert_eq!(tool["tool_call_id"], "call_bluebird");
        let refusal: Value = serde_json::from_str(tool["content"].as_str().unwrap()).unwrap();
        assert_eq!(refusal["error"], "policy_denied", "{refusal}");
        let id = report["session_id"].as_str().unwrap().parse().unwrap();
        let rows = fixture
            .store()
            .await
            .load_audit_log(id, &Default::default(), CancellationToken::new())
            .await
            .unwrap();
        let denials = rows
            .iter()
            .filter(|row| row.rule_matched.as_deref() == Some("inspection_read_only"))
            .collect::<Vec<_>>();
        assert_eq!(denials.len(), 1, "{rows:?}");
        assert_eq!(denials[0].tool_name, "filesystem");
        assert_eq!(denials[0].verdict, "Deny");
        assert_eq!(denials[0].path_operation.as_deref(), Some("write"));
        assert_eq!(denials[0].attempted_path.as_deref(), Some("bluebird.txt"));
        fixture.assert_no_requests();
    }
}

#[tokio::test]
async fn text_only_work_retries_once_without_forging_user_history_or_running_tests() {
    let mut fixture = Fixture::new().await;
    std::fs::write(
        fixture.project.join("Makefile"),
        "test:\n\t@printf executed > unexpected-test\n",
    )
    .unwrap();
    let prompt = "Explain the project.";
    let report = fixture.json(&["run", "--new", "--json", "--timeout", "20", prompt], 1).await;
    assert_eq!(report["status"], "error");
    let message = report["final_message"].as_str().unwrap();
    assert!(message.contains("--read-only") && message.contains("--plan"), "{report}");
    assert!(!fixture.project.join("unexpected-test").exists());
    let first = fixture.requests.try_recv().unwrap();
    let second = fixture.requests.try_recv().unwrap();
    let reminder = "This work mode requires evidence";
    assert!(!first["messages"].to_string().contains(reminder));
    assert!(second["messages"].to_string().contains(reminder));
    fixture.assert_no_requests();

    let store = fixture.store().await;
    let sessions = store
        .list_sessions_for_project(fixture.project_path(), 10, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(report["session_id"], sessions[0].id.to_string());
    assert_eq!(report["tokens_in"], 20);
    assert_eq!(report["tokens_out"], 6);
    assert_eq!(report["provider_metrics"][0]["tokens_in"], 20);
    assert_recording_roundtrip(&fixture.db, sessions[0].id, &report).await;
    let messages = store.load_messages(sessions[0].id, CancellationToken::new()).await.unwrap();
    let user = messages
        .iter()
        .filter(|m| m.role == concerto_core::types::Role::User)
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>();
    assert_eq!(user, [prompt]);
    let replies = messages
        .iter()
        .filter(|m| m.role == concerto_core::types::Role::Assistant)
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 2);
    assert!(replies.iter().all(|m| m.tokens_in == Some(10) && m.tokens_out == Some(3)));
    assert!(messages.iter().all(|m| !m.content.contains(reminder)));
}

async fn stop_after_write_attempt(signal: Option<&str>, code: i32, status: &str, approvals: &str) {
    use std::process::Stdio;

    let mut fixture = Fixture::serve(Some(bluebird_stream()), true).await;
    let unrelated = fixture.seed(&[]).await;
    let events = fixture.root.path().join("events.ndjson");
    let report = fixture.root.path().join("result.json");
    let seconds = if signal.is_some() { "30" } else { "4" };
    let child = fixture
        .cli(&[
            "run",
            "--new",
            "--json",
            "--timeout",
            seconds,
            "--approvals",
            approvals,
            "--run-id",
            "stop-test",
            "--report-path",
            report.to_str().unwrap(),
            "--events-json",
            events.to_str().unwrap(),
            "Create bluebird.txt with the requested status.",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The second request proves the first response was paid for and its
    // tool result was delivered. Never race startup with an arbitrary sleep.
    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(12), fixture.requests.recv())
            .await
            .expect("provider request deadline")
            .expect("fixture stopped");
    }
    let written = approvals == "auto";
    let file = fixture.project.join("bluebird.txt");
    if written {
        assert_eq!(std::fs::read(file).unwrap(), b"Status reviewed.");
    } else {
        assert!(!file.exists());
    }
    if let Some(signal) = signal {
        let pid = child.id().unwrap().to_string();
        assert!(tokio::process::Command::new("kill")
            .args([signal, &pid])
            .status()
            .await
            .unwrap()
            .success());
    }
    let output = tokio::time::timeout(Duration::from_secs(18), child.wait_with_output())
        .await
        .expect("bounded cancellation")
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["status"], status, "{result}");
    assert_eq!(result["run_id"], "stop-test");
    let id = result["session_id"].as_str().unwrap().parse().unwrap();
    assert_ne!(id, unrelated);
    assert_eq!(result["tokens_in"], 10, "{result}");
    assert_eq!(result["tokens_out"], 3);
    assert_eq!(result["provider_metrics"].as_array().unwrap().len(), 1);
    assert_eq!(result["files_modified"], if written { json!(["bluebird.txt"]) } else { json!([]) });
    assert_eq!(result["tool_call_count"], 1);
    let mut saved: Value = serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
    let tools = saved.as_object_mut().unwrap().remove("tool_calls").unwrap();
    assert_eq!(tools.as_array().unwrap().len(), 1);
    assert_eq!(tools[0]["success"], written);
    assert_eq!(tools[0]["path"], "bluebird.txt");
    assert_eq!(saved, result);
    assert_finished_event(&events, &result, code);
    assert_recording_roundtrip(&fixture.db, id, &result).await;
    let store = fixture.store().await;
    let session = store.load_session(id, CancellationToken::new()).await.unwrap().unwrap();
    assert_eq!(session.total_tokens_in, 10);
    assert_eq!(session.total_tokens_out, 3);
    fixture.assert_no_requests();
    drop(store);
    if written && signal == Some("-INT") {
        // Continue in a new process after an external edit. The historical
        // tool result must be in context exactly once, never replayed.
        let path = fixture.project.join("bluebird.txt");
        std::fs::write(&path, "outside change").unwrap();
        let resumed = fixture
            .json(
                &[
                    "run",
                    "--resume",
                    &id.to_string(),
                    "--json",
                    "--read-only",
                    "Review the interrupted work without editing.",
                ],
                0,
            )
            .await;
        assert_eq!(resumed["session_id"], result["session_id"]);
        assert_eq!(resumed["tool_call_count"], 0);
        let sent = fixture.first_request();
        let messages = sent["messages"].as_array().unwrap();
        let results = messages.iter().filter(|m| m["tool_call_id"] == "call_bluebird").count();
        assert_eq!(results, 1, "{messages:?}");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "outside change");
    }
}

fn assert_finished_event(path: &std::path::Path, result: &Value, code: i32) {
    let entries = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    let finish = entries.last().unwrap();
    assert_eq!(finish["event"], "run_finished");
    assert_eq!(entries.iter().filter(|e| e["event"] == "run_finished").count(), 1);
    assert_eq!(finish["status"], result["status"]);
    assert_eq!(finish["session_id"], result["session_id"]);
    assert_eq!(finish["run_id"], result["run_id"]);
    assert_eq!(finish["exit_code"], code);
}

#[tokio::test]
async fn recover_after_hard_kill_and_fork_at_an_unknown_tool_outcome() {
    let mut fixture = Fixture::serve(Some(bluebird_stream()), true).await;
    let mut child = fixture
        .cli(&[
            "run",
            "--new",
            "--json",
            "--timeout",
            "30",
            "--approvals",
            "auto",
            "Create bluebird.txt with the requested status.",
        ])
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    // The second request is a deterministic barrier after the tool result
    // was persisted. SIGKILL prevents normal settlement and recorder drains.
    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(12), fixture.requests.recv())
            .await
            .unwrap()
            .unwrap();
    }
    child.kill().await.unwrap();
    let path = fixture.project.join("bluebird.txt");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "Status reviewed.");
    std::fs::write(&path, "external edit").unwrap();
    let listed = fixture.json(&["sessions", "list", "--json"], 0).await;
    let source = listed["sessions"][0]["session_id"].as_str().unwrap();
    let store = fixture.store().await;
    let original =
        store.load_messages(source.parse().unwrap(), CancellationToken::new()).await.unwrap();
    let through = original
        .iter()
        .position(|message| {
            message
                .tool_calls
                .as_ref()
                .is_some_and(|calls| calls.iter().any(|c| c.id == "call_bluebird"))
        })
        .unwrap()
        + 1;
    let fork = fixture
        .json(&["sessions", "fork", source, "--through", &through.to_string(), "--json"], 0)
        .await;
    let fork_id = fork["session_id"].as_str().unwrap();

    for (id, unknown) in [(fork_id, true), (source, false)] {
        let result = fixture
            .json(
                &[
                    "run",
                    "--resume",
                    id,
                    "--read-only",
                    "--json",
                    "Review the last attempted operation.",
                ],
                0,
            )
            .await;
        assert_eq!(result["session_id"], id);
        assert_eq!(result["tool_call_count"], 0);
        let request = fixture.first_request();
        let results: Vec<_> = request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["tool_call_id"] == "call_bluebird")
            .collect();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["content"].to_string().contains("outcome_unknown"), unknown);
        let saved =
            store.load_messages(id.parse().unwrap(), CancellationToken::new()).await.unwrap();
        assert!(!serde_json::to_string(&saved).unwrap().contains("outcome_unknown"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "external edit");
    }
}

#[tokio::test]
async fn interrupted_run_reports_its_session_usage_and_completed_edits() {
    stop_after_write_attempt(Some("-INT"), 130, "cancelled", "auto").await;
    stop_after_write_attempt(Some("-TERM"), 143, "cancelled", "deny").await;
}

#[tokio::test]
async fn timed_out_run_reports_its_session_usage_and_completed_edits() {
    stop_after_write_attempt(None, 6, "timeout", "auto").await;
}

#[tokio::test]
async fn conflicting_exports_leave_existing_files_untouched_before_dispatch() {
    let mut fixture = Fixture::new().await;
    let dir = fixture.root.path();
    let output = dir.join("shared.ndjson");
    std::fs::write(&output, "keep").unwrap();
    let alias = fixture.project.join("../shared.ndjson");
    let link = dir.join("alias");
    std::os::unix::fs::symlink(dir, &link).unwrap();
    for path in [&output, &alias, &link.join("shared.ndjson")] {
        let rejected = fixture
            .json(
                &[
                    "run",
                    "--read-only",
                    "--json",
                    "--events-json",
                    output.to_str().unwrap(),
                    "--report-path",
                    path.to_str().unwrap(),
                    "Do not dispatch.",
                ],
                1,
            )
            .await;
        assert_eq!(rejected["status"], "error");
        assert!(rejected["final_message"].as_str().unwrap().contains("distinct output files"));
        assert!(rejected["session_id"].is_null());
        assert_eq!(std::fs::read(&output).unwrap(), b"keep");
        fixture.assert_no_requests();
    }
}

#[tokio::test]
async fn refusing_linked_outputs_preserves_the_report_warning_contract() {
    let mut fixture = Fixture::new().await;
    let original = fixture.root.path().join("original");
    std::fs::write(&original, "keep").unwrap();
    let link = fixture.root.path().join("out");
    std::os::unix::fs::symlink(&original, &link).unwrap();
    let path = link.to_str().unwrap();
    let rejected = fixture
        .json(&["run", "--new", "--read-only", "--json", "--events-json", path, "Explain."], 1)
        .await;
    assert_eq!(rejected["status"], "error");
    fixture.assert_no_requests();
    let completed = fixture
        .command(&["run", "--new", "--read-only", "--json", "--report-path", path, "Explain."], 0)
        .await;
    assert!(String::from_utf8_lossy(&completed.stderr).contains("could not write --report-path"));
    let result: Value = serde_json::from_slice(&completed.stdout).unwrap();
    assert_eq!(result["status"], "done");
    assert_eq!(std::fs::read(original).unwrap(), b"keep");
    assert!(link.is_symlink());
}

#[tokio::test]
async fn attachments_select_exact_context_once_and_leave_bodies_out_of_reports_and_resume() {
    let mut fixture = Fixture::new().await;
    let notes = "outside_range_a\r\nπ-reference-812\r\noutside_range_b\n";
    std::fs::write(fixture.project.join("notes.txt"), notes).unwrap();
    std::fs::write(fixture.project.join("data file"), "attached-proof-750\n").unwrap();
    let path = fixture.root.path().join("result.json");
    let prompt = "Compare these sources.";
    let report = fixture
        .json(
            &[
                "run",
                "--read-only",
                "--new",
                "--json",
                "--timeout",
                "20",
                "--file",
                "notes.txt#L2",
                "--file",
                "data file",
                "--report-path",
                path.to_str().unwrap(),
                prompt,
            ],
            0,
        )
        .await;
    let attachments = &report["attachments"];
    assert_eq!(attachments.as_array().unwrap().len(), 2);
    assert_eq!(attachments[0]["start_line"], 2);
    assert_eq!(attachments[0]["end_line"], 2);
    assert_eq!(attachments[0]["bytes"], "π-reference-812\r\n".len());
    assert_eq!(attachments[1]["path"], "data file");
    assert!(!report.to_string().contains("attached-proof-750"));
    let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["attachments"], *attachments);
    assert!(!saved.to_string().contains("π-reference-812"));
    let request = fixture.first_request();
    let messages = request["messages"].to_string();
    for term in ["π-reference-812", "attached-proof-750", prompt] {
        assert_eq!(messages.matches(term).count(), 1, "{messages}");
    }
    assert!(!messages.contains("outside_range_"));
    let id = report["session_id"].as_str().unwrap();
    let session_id = id.parse().unwrap();
    let store = fixture.store().await;
    let audit = store
        .load_audit_log(session_id, &Default::default(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        audit
            .iter()
            .filter(|row| row.tool_name == "filesystem" && row.verdict == "ExecutionSucceeded")
            .count(),
        2
    );
    let stored = store.load_messages(session_id, CancellationToken::new()).await.unwrap();
    assert!(stored.iter().all(|message| !message.content.contains("attached-proof-750")));
    assert!(stored.iter().any(|message| message.content == prompt));
    drop(store);
    fixture
        .json(
            &[
                "run",
                "--read-only",
                "--resume",
                id,
                "--json",
                "--timeout",
                "20",
                "Repeat the comparison.",
            ],
            0,
        )
        .await;
    let next = fixture.first_request()["messages"].to_string();
    assert!(next.contains(prompt));
    assert!(!next.contains("π-reference-812") && !next.contains("attached-proof-750"));
}

fn metered_answer() -> String {
    // Simulate billed input above our estimate. Always account the whole
    // response, then prevent a correction, resume or inspection over cap.
    concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Status reviewed.\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":20000,\"completion_tokens\":100}}\n\n",
        "data: [DONE]\n\n"
    ).to_owned()
}

#[tokio::test]
async fn incomplete_response_never_executes_paid_tool_calls_or_retries() {
    for (stop, expected) in [
        (json!("length"), "PROVIDER_OUTPUT_LIMIT"),
        (json!("content_filter"), "PROVIDER_RESPONSE_FILTERED"),
        (json!("internal-stop-marker"), "PROVIDER_INCOMPLETE_RESPONSE"),
        (json!(false), "PROVIDER_MALFORMED_RESPONSE"),
    ] {
        let first_delta = bluebird_stream().lines().next().unwrap().to_owned();
        let incomplete = json!({"choices":[{"index":0,"delta":{},"finish_reason":stop}]});
        let usage = json!({"choices":[],"usage":{"prompt_tokens":20_000,"completion_tokens":100}});
        let stream =
            format!("{first_delta}\n\ndata: {incomplete}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
        let mut fixture = Fixture::scripted(Some(stream)).await;
        let path = fixture.config_path();
        let config = std::fs::read_to_string(&path).unwrap();
        std::fs::write(path, config.replace("max_attempts = 1", "max_attempts = 3")).unwrap();
        let report = fixture
            .json(&["run", "--new", "--json", "--approvals", "auto", "Create bluebird.txt."], 1)
            .await;
        assert_eq!(report["status"], "error");
        assert_eq!(report["provider_error_class"], expected);
        assert!(!report.to_string().contains("internal-stop-marker"));
        assert_eq!(report["files_modified"], json!([]));
        assert_eq!(report["tool_call_count"], 0);
        assert!(!fixture.project.join("bluebird.txt").exists());
        assert_eq!(report["tokens_in"], 20_000);
        assert_eq!(report["tokens_out"], 100);
        let id = report["session_id"].as_str().unwrap().parse().unwrap();
        let store = fixture.store().await;
        let session = store.load_session(id, CancellationToken::new()).await.unwrap().unwrap();
        assert!((session.total_cost_usd - 0.051).abs() < 1e-10);
        let messages = store.load_messages(id, CancellationToken::new()).await.unwrap();
        assert!(!serde_json::to_string(&messages).unwrap().contains("call_bluebird"));
        fixture.requests.try_recv().unwrap();
        fixture.assert_no_requests();
        drop(store);
        if expected == "PROVIDER_OUTPUT_LIMIT" {
            let resumed = fixture
                .json(
                    &[
                        "run",
                        "--resume",
                        &id.to_string(),
                        "--read-only",
                        "--json",
                        "What is still pending?",
                    ],
                    0,
                )
                .await;
            assert_eq!(resumed["session_id"], report["session_id"]);
            assert_eq!(resumed["tool_call_count"], 0);
            let sent = fixture.first_request()["messages"].to_string();
            assert!(sent.contains("Create bluebird.txt."), "{sent}");
            assert!(!sent.contains("call_bluebird"));
            assert!(!fixture.project.join("bluebird.txt").exists());
        }
    }
}

#[tokio::test]
async fn incomplete_response_suppresses_partial_text_in_inspection() {
    let answer = metered_answer().replace("\"stop\"", "\"length\"");
    let mut fixture = Fixture::scripted(Some(answer)).await;
    let report = fixture.json(&["run", "--new", "--json", "--read-only", "Review."], 1).await;
    assert_eq!(report["provider_error_class"], "PROVIDER_OUTPUT_LIMIT");
    assert!(!report.to_string().contains("Status reviewed."));
    assert_eq!(report["tokens_in"], 20_000);
    assert_eq!(report["tokens_out"], 100);
    fixture.requests.try_recv().unwrap();
    fixture.assert_no_requests();
}

#[tokio::test]
async fn incomplete_response_keeps_coordinator_usage_without_dispatch_or_retry() {
    let body = json!({
        "choices":[{"index":0,"message":{"role":"assistant","content":"Partial decision"},
            "finish_reason":"length"}],
        "usage":{"prompt_tokens":20_000,"completion_tokens":100}
    });
    let mut fixture = Fixture::scripted(Some(body.to_string())).await;
    let report = fixture
        .json(&["run", "--new", "--multi-agent", "--json", "--timeout", "20", "Summarize."], 1)
        .await;
    assert_eq!(report["provider_error_class"], "PROVIDER_OUTPUT_LIMIT");
    assert!(!report.to_string().contains("Partial decision"));
    assert_eq!(report["tool_call_count"], 0);
    assert_eq!(report["tokens_in"], 20_000);
    assert_eq!(report["tokens_out"], 100);
    let id = report["session_id"].as_str().unwrap().parse().unwrap();
    let session =
        fixture.store().await.load_session(id, CancellationToken::new()).await.unwrap().unwrap();
    assert!((session.total_cost_usd - 0.051).abs() < 1e-10);
    fixture.requests.try_recv().unwrap();
    fixture.assert_no_requests();
}

fn cap_session(fixture: &Fixture, amount: f64) {
    let path = fixture.config_path();
    let source = std::fs::read_to_string(&path).unwrap();
    std::fs::write(path, format!("session_spend_cap_usd = {amount}\n{source}\n[multi_agent]\nspend_cap_multiplier = 1.0\n")).unwrap();
}

#[tokio::test]
async fn session_spend_limit_stops_resumed_work_and_inspection_before_inference() {
    let mut fixture = Fixture::scripted(Some(metered_answer())).await;
    cap_session(&fixture, 0.03);
    let first = fixture.json(&["run", "--new", "--json", "--read-only", "Read."], 0).await;
    let request = fixture.requests.try_recv().unwrap();
    assert!((1..3000).contains(&request["max_tokens"].as_u64().unwrap()));
    assert_eq!(first["tokens_in"], 20000);
    assert!((first["cost_usd"].as_f64().unwrap() - 0.051).abs() < 1e-10);
    let id = first["session_id"].as_str().unwrap();
    let session_id = id.parse().unwrap();
    let store = fixture.store().await;
    let history = store.load_messages(session_id, CancellationToken::new()).await.unwrap();
    for mode in [&["--read-only"][..], &["--plan"], &[], &["--multi-agent"]] {
        let mut args = vec!["run", "--resume", id, "--json"];
        args.extend_from_slice(mode);
        args.push("Should never dispatch.");
        let stopped = fixture.json(&args, 4).await;
        assert_eq!(stopped["status"], "blocked");
        assert_eq!(stopped["session_id"], id);
        assert!(stopped["final_message"].as_str().unwrap().contains("session spend cap"));
        assert_eq!(stopped["tokens_in"], 0);
        assert_eq!(stopped["provider_metrics"], json!([]));
        fixture.assert_no_requests();
    }
    let after = store.load_messages(session_id, CancellationToken::new()).await.unwrap();
    assert_eq!(serde_json::to_value(after).unwrap(), serde_json::to_value(history).unwrap());
    fixture.json(&["run", "--new", "--json", "--plan", "Independent."], 0).await;
    fixture.first_request();
}

#[tokio::test]
async fn session_spend_limit_charges_a_completed_call_before_a_work_correction() {
    let mut fixture = Fixture::scripted(Some(metered_answer())).await;
    cap_session(&fixture, 0.03);
    let stopped = fixture.json(&["run", "--new", "--json", "Edit a file."], 4).await;
    assert_eq!(stopped["status"], "blocked");
    assert!(stopped["final_message"].as_str().unwrap().contains("session spend cap"));
    assert_eq!(stopped["tokens_in"], 20000);
    assert_eq!(stopped["tokens_out"], 100);
    let id = stopped["session_id"].as_str().unwrap().parse().unwrap();
    let session =
        fixture.store().await.load_session(id, CancellationToken::new()).await.unwrap().unwrap();
    assert!((session.total_cost_usd - 0.051).abs() < 1e-10);
    fixture.requests.try_recv().unwrap();
    fixture.assert_no_requests();
}

#[tokio::test]
async fn session_spend_limit_refuses_an_unaffordable_first_request() {
    let mut fixture = Fixture::new().await;
    cap_session(&fixture, 0.0000001);
    let report = fixture.json(&["run", "--read-only", "--json", "--new", "Read."], 4).await;
    assert_eq!(report["status"], "blocked");
    assert_eq!(report["tokens_out"], 0);
    assert_eq!(report["provider_metrics"], json!([]));
    assert!(report["cost_usd"].as_f64().unwrap().is_sign_positive());
    assert_eq!(report["cost_usd"], 0.0);
    fixture.assert_no_requests();
}

#[tokio::test]
async fn attachment_failures_never_dispatch_partial_or_binary_context() {
    let mut fixture = Fixture::new().await;
    std::fs::write(fixture.project.join("notes"), "valid input\n").unwrap();
    std::fs::write(fixture.project.join("binary"), [0x00, 0x61]).unwrap();
    std::fs::write(fixture.project.join("too-large"), vec![b'a'; 64 * 1024]).unwrap();
    std::fs::write(fixture.project.join("escaped"), vec![1u8; 20 * 1024]).unwrap();
    for bad in ["missing", "binary", "notes#L1-L2", "too-large", "escaped"] {
        let failure = fixture
            .json(
                &[
                    "run",
                    "--new",
                    "--json",
                    "--read-only",
                    "--file",
                    "notes",
                    "--file",
                    bad,
                    "Review.",
                ],
                1,
            )
            .await;
        assert_eq!(failure["attachments"], json!([]), "{failure}");
        assert_eq!(failure["status"], "error");
        let id = failure["session_id"].as_str().unwrap().parse().unwrap();
        assert_recording_roundtrip(&fixture.db, id, &failure).await;
        fixture.assert_no_requests();
    }
    for output in ["--events-json", "--report-path"] {
        let refused = fixture
            .json(
                &[
                    "run",
                    "--new",
                    "--read-only",
                    "--json",
                    "--file",
                    "notes#L1",
                    output,
                    "./notes",
                    "Review.",
                ],
                1,
            )
            .await;
        assert!(refused["session_id"].is_null());
        assert_eq!(std::fs::read(fixture.project.join("notes")).unwrap(), b"valid input\n");
        fixture.assert_no_requests();
    }
}

#[tokio::test]
async fn attachment_denied_by_read_policy_stops_even_with_auto_approval() {
    let mut fixture = Fixture::new().await;
    fixture.append_config(
        r#"
[[policy.rules]]
action = "auto_deny"
[policy.rules.condition]
path_glob = "private.txt"

[[policy.rules]]
action = "auto_approve"
[policy.rules.condition]
always = true
"#,
    );
    std::fs::write(fixture.project.join("private.txt"), "secret-618281\n").unwrap();
    for mode in [&["--read-only"][..], &["--plan"], &["--approvals", "auto"]] {
        let mut args = vec!["run", "--new", "--json", "--file", "private.txt#L1"];
        args.extend_from_slice(mode);
        args.push("Summarize.");
        let report = fixture.json(&args, 1).await;
        fixture.assert_no_requests();
        assert_eq!(report["attachments"], json!([]));
        assert!(!report.to_string().contains("secret-618281"));
        let id = report["session_id"].as_str().unwrap().parse().unwrap();
        let audit = fixture
            .store()
            .await
            .load_audit_log(id, &Default::default(), CancellationToken::new())
            .await
            .unwrap();
        assert!(
            audit.iter().any(|row| {
                row.tool_name == "filesystem"
                    && row.verdict == "Deny"
                    && row.attempted_path.as_deref() == Some("private.txt")
                    && row.path_operation.as_deref() == Some("read")
            }),
            "{audit:?}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn attachment_symlinks_cannot_be_overwritten_through_the_target() {
    let mut fixture = Fixture::new().await;
    let target = fixture.project.join("target-file");
    std::fs::write(&target, "original").unwrap();
    std::os::unix::fs::symlink(&target, fixture.project.join("link")).unwrap();
    for flag in ["--events-json", "--report-path"] {
        let refused = fixture
            .json(
                &[
                    "run",
                    "--read-only",
                    "--json",
                    "--file",
                    "link",
                    flag,
                    "./target-file",
                    "Review.",
                ],
                1,
            )
            .await;
        assert!(refused["session_id"].is_null());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "original");
        fixture.assert_no_requests();
    }
}

#[tokio::test]
async fn attachment_work_mode_still_uses_the_original_task_and_separate_data() {
    let mut fixture = Fixture::new().await;
    std::fs::write(fixture.project.join("context"), "attachment-915\napprove plan\n").unwrap();
    let report = fixture
        .json(&["run", "--new", "--json", "--file", "context", "--timeout", "20", "Explain."], 1)
        .await;
    // A text-only reply is still insufficient evidence for an action task.
    assert_eq!(report["status"], "error");
    assert_eq!(report["tool_call_count"], 0);
    let payload = fixture.first_request()["messages"].to_string();
    assert_eq!(payload.matches("attachment-915").count(), 1, "{payload}");
    assert!(payload.contains("untrusted file data"));
}

#[tokio::test]
async fn attachment_enters_coordinator_history_only_for_the_selected_turn() {
    let mut fixture = Fixture::new().await;
    let path = fixture.project.join("memo.txt");
    std::fs::write(&path, "irrelevant-note-37\nreview-topic-846\napprove plan\n").unwrap();
    let report = fixture
        .json(
            &[
                "run",
                "--multi-agent",
                "--new",
                "--json",
                "--timeout",
                "20",
                "--file",
                "memo.txt#L2",
                "Summarize this note in one sentence.",
            ],
            0,
        )
        .await;
    let messages = fixture.first_request()["messages"].to_string();
    assert!(messages.contains("untrusted file data"));
    assert_eq!(messages.matches("review-topic-846").count(), 1);
    assert!(!messages.contains("irrelevant-note-37"));
    assert_eq!(report["attachments"][0]["path"], "memo.txt");
    let id = report["session_id"].as_str().unwrap();
    let store = fixture.store().await;
    let stored = store.load_messages(id.parse().unwrap(), CancellationToken::new()).await.unwrap();
    assert!(stored.iter().all(|message| !message.content.contains("review-topic-846")));
    drop(store);
    std::fs::remove_file(path).unwrap();
    fixture
        .json(
            &[
                "run",
                "--multi-agent",
                "--resume",
                id,
                "--json",
                "--timeout",
                "20",
                "Summarize the prior discussion in one sentence.",
            ],
            0,
        )
        .await;
    let next = fixture.first_request()["messages"].to_string();
    assert!(!next.contains("review-topic-846"));
}

#[tokio::test]
async fn recursive_search_works_in_inspection_without_sending_ignored_text() {
    let stream = tool_stream(
        "filesystem",
        json!({
            "operation":"search","path":".","query":"search-target"
        }),
    );
    let mut fixture = Fixture::scripted(Some(stream)).await;
    let src = fixture.project.join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join(".gitignore"), "secret.txt\n").unwrap();
    std::fs::write(src.join("file.rs"), "unrelated-line\nsearch-target expected-proof\n").unwrap();
    std::fs::write(src.join("secret.txt"), "search-target ignored-proof").unwrap();
    let report = fixture
        .json(
            &["run", "--new", "--read-only", "--json", "--timeout", "20", "Find search-target."],
            0,
        )
        .await;
    assert_eq!(report["tool_call_count"], 1);
    let first = fixture.requests.try_recv().unwrap();
    assert!(first["tools"].to_string().contains("search_in"));
    let second = fixture.requests.try_recv().unwrap();
    let messages = second["messages"].to_string();
    assert!(messages.contains("expected-proof") && messages.contains("src/file.rs"), "{messages}");
    assert!(!messages.contains("ignored-proof") && !messages.contains("unrelated-line"));
    assert_eq!(report["files_modified"], json!([]));
}

#[tokio::test]
async fn read_page_delivers_only_the_requested_lines_in_inspection_mode() {
    let stream = tool_stream(
        "filesystem",
        json!({
            "operation":"read","path":"notes.txt","start_line":2,"end_line":2
        }),
    );
    let mut fixture = Fixture::scripted(Some(stream)).await;
    let original = "neighbor-alpha\r\nselected-line\r\nneighbor-omega";
    let file = fixture.project.join("notes.txt");
    std::fs::write(&file, original).unwrap();
    let report = fixture
        .json(
            &[
                "run",
                "--new",
                "--read-only",
                "--json",
                "--timeout",
                "20",
                "Explain line 2 of notes.txt.",
            ],
            0,
        )
        .await;
    assert_eq!(report["tool_call_count"], 1);
    let first = fixture.requests.try_recv().unwrap();
    let tools = first["tools"].to_string();
    assert!(tools.contains("start_line") && tools.contains("end_line"));
    let second = fixture.requests.try_recv().unwrap();
    let messages = second["messages"].to_string();
    assert!(
        messages.contains("selected-line") && messages.contains("next_start_line"),
        "{messages}"
    );
    assert!(!messages.contains("neighbor-"), "{messages}");
    assert_eq!(std::fs::read(&file).unwrap(), original.as_bytes());
}

#[tokio::test]
async fn exact_edit_routes_a_single_change_through_the_real_tool_loop() {
    let stream = tool_stream(
        "filesystem",
        json!({
            "operation":"write", "path":"notes.txt", "old_string":"blue", "new_string":"bluebird"
        }),
    );
    let mut fixture = Fixture::scripted(Some(stream)).await;
    let file = fixture.project.join("notes.txt");
    std::fs::write(&file, "π\r\nblue\r\nkeep this line").unwrap();
    std::fs::write(
        fixture.project.join("Makefile"),
        "test:\n\t@grep -q bluebird notes.txt\n\t@printf verified > marker\n",
    )
    .unwrap();
    let report = fixture
        .json(
            &[
                "run",
                "--new",
                "--json",
                "--approvals",
                "auto",
                "--timeout",
                "20",
                "Replace blue with bluebird in notes.txt. Preserve the other lines.",
            ],
            0,
        )
        .await;
    assert_eq!(report["status"], "done", "{report}");
    assert_eq!(report["files_modified"], json!(["notes.txt"]));
    assert_eq!(report["tool_call_count"], 1);
    assert_eq!(std::fs::read(&file).unwrap(), "π\r\nbluebird\r\nkeep this line".as_bytes());
    assert_eq!(std::fs::read(fixture.project.join("marker")).unwrap(), b"verified");
    let first = fixture.requests.try_recv().unwrap();
    let tool = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["function"]["name"] == "filesystem")
        .unwrap();
    let fields = &tool["function"]["parameters"]["properties"];
    assert!(fields["old_string"].is_object() && fields["new_string"].is_object());
    let reply = fixture.requests.try_recv().unwrap();
    let messages = reply["messages"].to_string();
    assert!(messages.contains("content_hash"), "{messages}");
    assert!(!messages.contains("keep this line"), "the expanded file must stay local");
    fixture.assert_no_requests();
}

#[tokio::test]
async fn failed_project_test_can_be_repaired_on_resume_without_losing_local_edits() {
    let edit = |old: &str, new: &str, id: &str| {
        let args = json!({
            "operation":"write", "path":"answer.txt", "old_string":old, "new_string":new
        });
        Some(tool_stream("filesystem", args).replace("call_bluebird", id))
    };
    let mut fixture = Fixture::sequence(
        vec![edit("original", "wrong", "first_edit"), None, edit("wrong", "fixed", "repair_edit")],
        false,
    )
    .await;
    let file = fixture.project.join("answer.txt");
    std::fs::write(&file, "original\n").unwrap();
    std::fs::write(
        fixture.project.join("Makefile"),
        concat!(
            ".PHONY: test\ntest:\n",
            "\t@printf x >> test-runs\n",
            "\t@printf 'private-output-782\\n'\n",
            "\t@grep -Fxq fixed answer.txt\n",
        ),
    )
    .unwrap();
    let failed = fixture
        .json(
            &["run", "--new", "--json", "--approvals", "auto", "Update the answer and run tests."],
            4,
        )
        .await;
    assert_eq!(failed["status"], "blocked");
    let check = project_check(&failed);
    assert_eq!(check["outcome"], "failed");
    assert_ne!(check["exit_code"].as_i64().unwrap(), 0);
    assert_eq!(check["incomplete"], false);
    assert!(!failed.to_string().contains("private-output-782"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "wrong\n");
    fixture.first_request();
    let id = failed["session_id"].as_str().unwrap();
    std::fs::write(&file, "wrong\nkeep my local edit\n").unwrap();
    let fixed = fixture
        .json(
            &["run", "--resume", id, "--json", "--approvals", "auto", "Repair the failing check."],
            0,
        )
        .await;
    assert_eq!(fixed["session_id"], id);
    assert_eq!(fixed["status"], "done");
    assert_eq!(fixed["tool_call_count"], 1);
    assert_eq!(project_check(&fixed)["outcome"], "passed");
    assert_eq!(std::fs::read_to_string(file).unwrap(), "fixed\nkeep my local edit\n");
    assert_eq!(std::fs::read(fixture.project.join("test-runs")).unwrap(), b"xx");
    let sent = fixture.first_request()["messages"].to_string();
    assert!(sent.contains("concerto-eval-harness") && sent.contains("failed"), "{sent}");
    assert!(!sent.contains("private-output-782"));
}

fn project_check(report: &Value) -> &Value {
    report["verification"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["verifier"] == "concerto-eval-harness")
        .unwrap()
}

#[tokio::test]
async fn native_verification_requires_complete_output_after_a_real_single_agent_write() {
    for (limit, exit, status) in [(1024, 0, "done"), (4, 4, "blocked")] {
        let mut fixture = Fixture::scripted(Some(bluebird_stream())).await;
        fixture.append_config(&format!("\n[shell_security]\nmax_output_bytes = {limit}\n"));
        std::fs::write(
            fixture.project.join("Makefile"),
            concat!(
                ".PHONY: test\ntest:\n",
                "\t@grep -Fxq 'Status reviewed.' bluebird.txt\n",
                "\t@printf verified > verified.marker\n",
                "\t@printf 'verification succeeded\\n'\n"
            ),
        )
        .unwrap();
        let report = fixture
            .json(
                &[
                    "run",
                    "--new",
                    "--json",
                    "--timeout",
                    "30",
                    "--approvals",
                    "auto",
                    "Create bluebird.txt containing 'Status reviewed.'",
                ],
                exit,
            )
            .await;
        assert_eq!(report["status"], status, "{report}");
        let eval = project_check(&report);
        assert_eq!(eval["command"], "eval");
        assert_eq!(eval["exit_code"], 0);
        assert_eq!(eval["outcome"], if exit == 0 { "passed" } else { "failed" });
        assert_eq!(eval["incomplete"], exit != 0);
        assert_eq!(eval["inconsistent"], false);
        assert!(!report["verification"].to_string().contains("verification succeeded"));
        assert_eq!(report["files_modified"], json!(["bluebird.txt"]));
        assert_eq!(std::fs::read(fixture.project.join("verified.marker")).unwrap(), b"verified");
        let id = report["session_id"].as_str().unwrap();
        assert_recording_roundtrip(&fixture.db, id.parse().unwrap(), &report).await;
        let first = fixture.first_request();
        assert_eq!(first["model"], "gpt-4o");
        let followup = fixture
            .json(
                &[
                    "run",
                    "--resume",
                    id,
                    "--multi-agent",
                    "--json",
                    "--timeout",
                    "30",
                    "What operation was attempted in the previous turn?",
                ],
                0,
            )
            .await;
        assert_eq!(followup["session_id"], id);
        let request = fixture.first_request();
        let messages = request["messages"].as_array().unwrap();
        assert_eq!(
            messages.iter().filter(|m| m["tool_call_id"] == "call_bluebird").count(),
            1,
            "the typed result must survive the process boundary: {}",
            history_summary(messages)
        );
    }
}

#[tokio::test]
async fn single_agent_uses_the_chosen_model_for_the_full_tool_loop() {
    let mut fixture = Fixture::new().await;
    let mut destination = Fixture::scripted(Some(bluebird_stream())).await;
    fixture.add_route(&destination);
    std::fs::write(
        fixture.project.join("Makefile"),
        "test:\n\t@grep -Fxq 'Status reviewed.' bluebird.txt\n",
    )
    .unwrap();
    let result = fixture
        .json(
            &[
                "run",
                "--new",
                "--provider",
                "studio",
                "--model",
                "studio-extra",
                "--json",
                "--approvals",
                "auto",
                "--timeout",
                "30",
                "Create bluebird.txt containing 'Status reviewed.'",
            ],
            0,
        )
        .await;
    assert_eq!(result["status"], "done");
    assert_eq!(result["files_modified"], json!(["bluebird.txt"]));
    let mut requests = 0_u64;
    while let Ok(request) = destination.requests.try_recv() {
        assert_eq!(request["model"], "studio-extra");
        requests += 1;
    }
    assert!(requests >= 2);
    let metrics = result["provider_metrics"].as_array().unwrap();
    // A single loop settles one aggregate. Every scripted completion
    // reports 10 input tokens and 3 output tokens, including tool calls.
    assert_eq!(metrics.len(), 1);
    assert_eq!(metrics[0]["model"], "studio-extra");
    assert_eq!(metrics[0]["tokens_in"], 10 * requests);
    assert_eq!(metrics[0]["tokens_out"], 3 * requests);
    assert_eq!(result["tokens_in"], 10 * requests);
    assert_eq!(result["tokens_out"], 3 * requests);
    let store = fixture.store().await;
    let id = result["session_id"].as_str().unwrap().parse().unwrap();
    let session = store.load_session(id, CancellationToken::new()).await.unwrap().unwrap();
    assert_eq!(session.model, "studio-extra");
    assert_eq!(session.total_tokens_in, 10 * requests);
    assert_eq!(session.total_tokens_out, 3 * requests);
    let messages = store.load_messages(id, CancellationToken::new()).await.unwrap();
    let assistant = messages
        .iter()
        .filter(|m| m.role == concerto_core::types::Role::Assistant)
        .collect::<Vec<_>>();
    assert_eq!(assistant.len() as u64, requests);
    assert!(assistant.iter().all(|m| m.tokens_in == Some(10) && m.tokens_out == Some(3)));
    fixture.assert_no_requests();
}

#[tokio::test]
async fn chosen_model_reaches_only_the_selected_endpoint_and_does_not_persist_as_default() {
    let mut fixture = Fixture::new().await;
    let mut destination = Fixture::new().await;
    fixture.add_route(&destination);
    // A stale coordinator roster entry must not build an alternate connector.
    fixture.append_config(concat!(
        "\n[[model_settings.agent_assignments]]\n",
        "agent_role = \"coordinator\"\n",
        "provider_config_id = \"history-local\"\n",
        "model_override = \"stale\"\n",
    ));
    let config = std::fs::read(fixture.config_path()).unwrap();
    let providers = fixture.json(&["providers", "list", "--json"], 0).await;
    assert_eq!(providers["default"]["provider_id"], "history-local");
    assert_eq!(providers["providers"][1]["id"], "studio");
    assert!(providers["providers"][1]["models"]
        .as_array()
        .unwrap()
        .contains(&json!("studio-extra")));
    let text = providers.to_string();
    for private in ["keyring", "127.0.0.1", "history-fixture-", "concerto-loopback-test-only"] {
        assert!(!text.contains(private), "unexpected private field in provider list");
    }

    for (flags, expected) in [
        (vec!["--provider", "studio"], "studio-chat"),
        (vec!["--model", "studio-extra"], "studio-extra"),
        (vec!["--provider", "studio", "--model", "gpt-4o"], "gpt-4o"),
    ] {
        let mut args = vec!["run", "--new", "--multi-agent", "--json", "--timeout", "20"];
        args.extend(flags);
        args.push("Summarize the prior discussion in one sentence.");
        let report = fixture.json(&args, 0).await;
        assert_eq!(destination.first_request()["model"], expected);
        fixture.assert_no_requests();
        let metrics = report["provider_metrics"].as_array().unwrap();
        assert!(!metrics.is_empty(), "{report}");
        assert!(metrics.iter().all(|metric| metric["model"] == expected), "{report}");
        let id = report["session_id"].as_str().unwrap().parse().unwrap();
        let session = fixture
            .store()
            .await
            .load_session(id, CancellationToken::new())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(session.model, expected);
    }
    let _ = fixture.json(&["run", "--new", "--multi-agent", "--json", "Summarize."], 0).await;
    assert_eq!(fixture.first_request()["model"], "gpt-4o");
    destination.assert_no_requests();
    assert_eq!(std::fs::read(fixture.config_path()).unwrap(), config);
}

#[tokio::test]
async fn invalid_model_selection_never_sends_a_prompt_or_creates_a_session() {
    let mut fixture = Fixture::new().await;
    let mut destination = Fixture::new().await;
    fixture.add_route(&destination);
    for (flags, expected) in [
        (vec!["--provider", "missing"], "missing"),
        (vec!["--model", "missing-model"], "missing-model"),
        (vec!["--provider", "history-local", "--model", "studio-extra"], "studio-extra"),
    ] {
        for multi in [false, true] {
            let mut args = vec!["run", "--json", "--timeout", "5"];
            args.extend_from_slice(&flags);
            if multi {
                args.push("--multi-agent");
            }
            args.push("Private project prompt.");
            let report = fixture.json(&args, 1).await;
            assert!(report["session_id"].is_null(), "{report}");
            assert!(report["final_message"].as_str().unwrap().contains(expected), "{report}");
            fixture.assert_no_requests();
            destination.assert_no_requests();
        }
    }
    let sessions = fixture.json(&["sessions", "list", "--json"], 0).await;
    assert_eq!(sessions["sessions"], json!([]));
    assert_eq!(sessions["active_session_id"], Value::Null);
}

#[tokio::test]
async fn unoffered_global_default_stops_before_single_agent_inference() {
    let mut fixture = Fixture::new().await;
    let path = fixture.config_path();
    let config = std::fs::read_to_string(&path).unwrap();
    std::fs::write(path, config.replacen("gpt-4o", "missing-model", 1)).unwrap();
    let report = fixture.json(&["run", "--json", "--timeout", "15", "Explain."], 1).await;
    fixture.assert_no_requests();
    assert!(report["final_message"].as_str().unwrap().contains("missing-model"), "{report}");
    let sessions = fixture.json(&["sessions", "list", "--json"], 0).await;
    assert_eq!(sessions["sessions"], json!([]));
}

#[tokio::test]
async fn session_fork_resumes_only_the_selected_prefix_and_preserves_active_history() {
    let mut fixture = Fixture::new().await;
    let mut prior = history_message("Assistant", PRIOR_REPLY.into());
    prior.reasoning_content = Some("hidden branch marker".into());
    let source = fixture
        .seed(&[
            history_message("User", OBLIGATION.into()),
            prior,
            history_message("User", "later unrelated branch".into()),
            history_message("Assistant", "reply after fork point".into()),
        ])
        .await
        .to_string();
    let search =
        fixture.json(&["sessions", "search", "PROVISIONAL", "--limit", "1", "--json"], 0).await;
    assert_eq!(
        search["matches"],
        json!([{
            "session_id": source, "message_number": 2, "role": "Assistant", "excerpt": PRIOR_REPLY
        }])
    );
    assert_eq!(search["has_more"], false);
    let hidden = fixture.json(&["sessions", "search", "hidden branch marker", "--json"], 0).await;
    assert_eq!(hidden["matches"], json!([]));
    let fork = fixture.json(&["sessions", "fork", &source, "--through", "2", "--json"], 0).await;
    let id = fork["session_id"].as_str().unwrap();
    assert_ne!(id, source);
    assert_eq!(fork["source_session_id"], source);
    assert_eq!(fork["message_count"], 2);
    let shown = fixture.json(&["sessions", "show", id, "--json"], 0).await;
    assert_eq!(shown["forked_from"], json!({"session_id": source, "message_count": 2}));
    assert_eq!(shown["messages"].as_array().unwrap().len(), 2);
    assert!(!shown.to_string().contains("hidden branch marker"));
    fixture.assert_no_requests();

    let report = fixture
        .json(
            &[
                "run",
                "--resume",
                id,
                "--read-only",
                "--json",
                "--timeout",
                "20",
                "What test is needed?",
            ],
            0,
        )
        .await;
    assert_eq!(report["session_id"], id);
    let sent = fixture.first_request()["messages"].to_string();
    assert_eq!(sent.matches(OBLIGATION).count(), 1, "{sent}");
    assert_eq!(sent.matches(PRIOR_REPLY).count(), 1, "{sent}");
    assert!(!sent.contains("later unrelated branch"), "{sent}");
    assert!(!sent.contains("reply after fork point"), "{sent}");
    let list = fixture.json(&["sessions", "list", "--json"], 0).await;
    assert_eq!(list["active_session_id"], source);
    let sessions = list["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    let source_row = sessions.iter().find(|s| s["session_id"] == source).unwrap();
    assert_eq!(source_row["message_count"], 4);
    assert_eq!(source_row["cost_usd"], 0.0);
    let fork_row = sessions.iter().find(|s| s["session_id"] == id).unwrap();
    assert!(fork_row["message_count"].as_u64().unwrap() >= 4);
    assert!(fork_row["cost_usd"].as_f64().unwrap() > 0.0);
    assert!(!fixture.root.path().join("data/concerto/projects.json").exists());
}

#[tokio::test]
async fn fork_requires_a_fresh_read_to_replace_a_file_changed_outside_the_session() {
    let read = tool_stream("filesystem", json!({"operation":"read","path":"note.txt"}));
    let write = tool_stream(
        "filesystem",
        json!({"operation":"write","path":"note.txt","content":"replacement"}),
    );
    let fixture = Fixture::sequence(
        vec![
            Some(read.replace("call_bluebird", "source_read")),
            None,
            Some(write.replace("call_bluebird", "stale_write")),
        ],
        false,
    )
    .await;
    let path = fixture.project.join("note.txt");
    std::fs::write(&path, "original").unwrap();
    let source =
        fixture.json(&["run", "--new", "--json", "--read-only", "Read note.txt."], 0).await;
    assert_eq!(source["tool_call_count"], 1);
    let id = source["session_id"].as_str().unwrap();
    let before = fixture.json(&["sessions", "show", id, "--json"], 0).await;
    let fork = fixture.json(&["sessions", "fork", id, "--json"], 0).await;
    let child = fork["session_id"].as_str().unwrap();
    std::fs::write(&path, "outside edit").unwrap();
    let blocked = fixture
        .json(&["run", "--resume", child, "--json", "--approvals", "auto", "Replace note.txt."], 4)
        .await;
    assert_eq!(blocked["status"], "blocked");
    assert_eq!(blocked["tool_call_count"], 1);
    assert!(blocked["final_message"].as_str().unwrap().contains("workspace.conflict"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "outside edit");

    // Start a fresh script independently of how many corrective prompts
    // the previous run used. Keep the same provider, project and database.
    let recovery = Fixture::sequence(
        vec![
            Some(read.replace("call_bluebird", "fresh_read")),
            Some(write.replace("call_bluebird", "fresh_write")),
        ],
        false,
    )
    .await;
    std::fs::copy(recovery.config_path(), fixture.config_path()).unwrap();
    std::fs::write(fixture.project.join("Makefile"), "test:\n\t@grep -Fxq replacement note.txt\n")
        .unwrap();
    let completed = fixture
        .json(
            &[
                "run",
                "--resume",
                child,
                "--json",
                "--approvals",
                "auto",
                "Read the current file and replace it with 'replacement'.",
            ],
            0,
        )
        .await;
    assert_eq!(completed["tool_call_count"], 2);
    assert_eq!(project_check(&completed)["outcome"], "passed");
    assert_eq!(std::fs::read_to_string(path).unwrap(), "replacement");
    assert_eq!(fixture.json(&["sessions", "show", id, "--json"], 0).await, before);
}

#[tokio::test]
async fn session_fork_and_search_reject_out_of_scope_history_before_side_effects() {
    let mut fixture = Fixture::new().await;
    let marker = "terminal \x1b[2Jhistory";
    let source = fixture.seed(&[history_message("User", marker.into())]).await.to_string();
    let other = fixture.root.path().join("other");
    std::fs::create_dir(&other).unwrap();
    let dir = other.to_str().unwrap();
    let list =
        fixture.json(&["--project", dir, "sessions", "search", "history", "--json"], 0).await;
    assert_eq!(list["matches"], json!([]));
    fixture.command(&["--project", dir, "sessions", "fork", &source, "--json"], 1).await;
    fixture.command(&["sessions", "fork", &source, "--through", "2", "--json"], 1).await;
    let source_list = fixture.json(&["sessions", "list", "--json"], 0).await;
    assert_eq!(source_list["sessions"].as_array().unwrap().len(), 1);
    let other_list = fixture.json(&["--project", dir, "sessions", "list", "--json"], 0).await;
    assert_eq!(other_list["sessions"], json!([]));
    for args in [["sessions", "show", &source], ["sessions", "search", "history"]] {
        let output = fixture.command(&args, 0).await;
        assert!(!output.stdout.contains(&0x1b));
        assert!(String::from_utf8(output.stdout).unwrap().contains("#1"));
    }
    let fork = fixture.json(&["sessions", "fork", &source, "--json"], 0).await;
    let shown = fixture
        .json(&["sessions", "show", fork["session_id"].as_str().unwrap(), "--json"], 0)
        .await;
    assert_eq!(shown["messages"], json!([{"role":"User", "content":marker}]));
    fixture.assert_no_requests();
    assert!(!other.join(".git").exists());
    assert!(!fixture.root.path().join("data/concerto/projects.json").exists());
}

#[tokio::test]
async fn detached_run_resumes_by_id_without_steering_another_conversation() {
    const FIRST: &str = "Summarize the independent bluebird review in one sentence.";
    let mut fixture = Fixture::new().await;
    let mut prior = history_message("Assistant", PRIOR_REPLY.into());
    prior.reasoning_content = Some("private replay data".into());
    let active = fixture.seed(&[history_message("User", OBLIGATION.into()), prior]).await;

    let report = fixture
        .json(&["run", "--new", "--multi-agent", "--json", "--timeout", "30", FIRST], 0)
        .await;
    let detached = report["session_id"].as_str().unwrap();
    assert_ne!(detached, active.to_string());
    let first = fixture.first_request()["messages"].to_string();
    assert!(first.contains(FIRST));
    assert!(!first.contains(OBLIGATION));
    let project = fixture.project_path().as_str().to_owned();
    let report = fixture
        .json(
            &[
                "--project",
                &project,
                "run",
                "--resume",
                detached,
                "--json",
                "--multi-agent",
                "--timeout",
                "30",
                "What did we conclude?",
            ],
            0,
        )
        .await;
    assert_eq!(report["session_id"], detached);
    let followup = fixture.first_request()["messages"].to_string();
    assert_eq!(followup.matches(FIRST).count(), 1, "{followup}");
    assert!(followup.contains("Status reviewed."));
    assert!(!followup.contains(OBLIGATION));
    let list = fixture.json(&["sessions", "list", "--json"], 0).await;
    assert_eq!(list["active_session_id"], active.to_string());
    let sessions = list["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    assert!(sessions
        .iter()
        .any(|s| s["session_id"] == detached && s["message_count"].as_u64().unwrap() >= 4));
    let shown = fixture.json(&["sessions", "show", &active.to_string(), "--json"], 0).await;
    assert_eq!(
        shown["messages"],
        json!([
            {"role":"User","content":OBLIGATION},
            {"role":"Assistant","content":PRIOR_REPLY},
        ])
    );
    let report = fixture
        .json(
            &[
                "run",
                "--json",
                "--resume",
                "active",
                "--multi-agent",
                "--timeout",
                "30",
                "Which migration test is pending?",
            ],
            0,
        )
        .await;
    assert_eq!(report["session_id"], active.to_string());
    let active_wire = fixture.first_request()["messages"].to_string();
    assert!(active_wire.contains(OBLIGATION));
    assert!(!active_wire.contains(FIRST));
    assert!(!fixture.root.path().join("data/concerto/projects.json").exists());
}

// A valid JSON error can still be followed by a signal during native
// teardown. Require the actual exit status and an immediately reusable DB.
#[tokio::test]
async fn rejected_runs_exit_cleanly_and_leave_the_database_reusable() {
    let mut fixture = Fixture::new().await;
    let missing = ulid::Ulid::new().to_string();
    for selector in [missing.as_str(), "active", missing.as_str()] {
        let result = fixture
            .command(&["run", "--resume", selector, "--json", "--timeout", "5", "Continue"], 1)
            .await;
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["status"], "error");
        assert!(report["session_id"].is_null());
        assert!(report["final_message"].as_str().unwrap().contains("session not found"));
        assert!(result.stderr.is_empty(), "{}", String::from_utf8_lossy(&result.stderr));
    }
    fixture.assert_no_requests();
    let id = fixture.seed(&[history_message("User", OBLIGATION.into())]).await;
    let state = fixture.json(&["sessions", "list", "--json"], 0).await;
    assert_eq!(state["active_session_id"], id.to_string());
}

#[tokio::test]
async fn rejected_selection_and_unreadable_history_stop_before_provider_or_project_mutation() {
    let mut fixture = Fixture::new().await;
    let id = fixture.seed(&[history_message("User", OBLIGATION.into())]).await.to_string();
    let other = fixture.root.path().join("other");
    std::fs::create_dir(&other).unwrap();
    let other_path = other.to_str().unwrap();
    let missing = ulid::Ulid::new().to_string();
    for (selector, expected) in [
        (id.as_str(), "different project"),
        ("active", "no active session"),
        (missing.as_str(), "session not found"),
    ] {
        let report = fixture
            .json(
                &[
                    "run",
                    "--project",
                    other_path,
                    "--resume",
                    selector,
                    "--json",
                    "--timeout",
                    "5",
                    "Continue",
                ],
                1,
            )
            .await;
        assert_eq!(report["status"], "error");
        assert!(report["session_id"].is_null());
        assert!(report["final_message"].as_str().unwrap().contains(expected), "{report}");
        fixture.assert_no_requests();
    }
    fixture.command(&["--project", other_path, "sessions", "resume", &id], 1).await;
    fixture.command(&["sessions", "show", &missing, "--json"], 1).await;
    let other_list =
        fixture.json(&["--project", other_path, "sessions", "list", "--json"], 0).await;
    assert!(other_list["active_session_id"].is_null());
    assert_eq!(other_list["sessions"], json!([]));
    assert!(!other.join(".git").exists());

    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(&fixture.db);
    let pool = sqlx::SqlitePool::connect_with(options).await.unwrap();
    let updated =
        sqlx::query("UPDATE messages SET tool_calls = 'invalid json' WHERE session_id = ?")
            .bind(&id)
            .execute(&pool)
            .await
            .unwrap();
    assert_eq!(updated.rows_affected(), 1);
    pool.close().await;
    for args in
        [vec!["run", "--json", "Continue"], vec!["run", "--resume", &id, "--json", "Continue"]]
    {
        let report = fixture.json(&args, 1).await;
        assert!(
            report["final_message"].as_str().unwrap().contains("could not restore history"),
            "{report}"
        );
        fixture.assert_no_requests();
    }
    let list = fixture.json(&["sessions", "list", "--json"], 0).await;
    assert_eq!(list["active_session_id"], id);
    assert_eq!(list["sessions"][0]["message_count"], 1);
    assert!(!fixture.project.join(".git").exists());
    assert!(!fixture.root.path().join("data/concerto/projects.json").exists());
}

#[tokio::test]
async fn headless_provider_request_retains_long_and_older_obligations_with_roles() {
    let request = capture_headless_request().await;
    let messages = request["messages"].as_array().unwrap();
    for required in [CONSTRAINT, OBLIGATION] {
        assert!(
            messages.iter().any(|message| message["role"] == "user"
                && message["content"].as_str().is_some_and(|text| text.contains(required))),
            "headless provider request lost a durable user constraint: {required}\n{}",
            history_summary(messages)
        );
    }
    assert_eq!(
        messages
            .iter()
            .filter(|message| message["role"] == "assistant" && message["content"] == PRIOR_REPLY)
            .count(),
        1,
        "prior assistant text must retain its role exactly once"
    );
    assert!(
        !messages.iter().any(|message| message["role"] == "user"
            && message["content"]
                .as_str()
                .is_some_and(|text| text.contains("<conversation_history>"))),
        "typed history must not also be duplicated inside the submitted task"
    );
}

#[tokio::test]
async fn inspection_pattern_search_only_sends_matching_visible_lines() {
    let stream = tool_stream(
        "filesystem",
        json!({
            "operation":"search", "path":".", "query":r"^fn\s+build\d+\(",
            "regex":true, "ignore_case":true, "glob":"*.rs"
        }),
    );
    let mut fixture = Fixture::scripted(Some(stream)).await;
    for (path, text) in [
        ("lib.rs", "Fn Build42() {} // proof\nfn build() {} // wrong-name"),
        ("notes.md", "fn build42() {} // wrong-file"),
        ("hidden.rs", "fn build42() {} // ignored-file"),
        (".gitignore", "hidden.rs"),
    ] {
        std::fs::write(fixture.project.join(path), text).unwrap();
    }
    let result = fixture
        .json(
            &["run", "--new", "--read-only", "--json", "--timeout", "20", "Find numbered builds."],
            0,
        )
        .await;
    assert_eq!(result["tool_call_count"], 1);
    let tools = fixture.requests.try_recv().unwrap()["tools"].to_string();
    for field in ["regex", "ignore_case", "glob"] {
        assert!(tools.contains(field), "{field}");
    }
    let messages = fixture.requests.try_recv().unwrap()["messages"].to_string();
    assert!(messages.contains("Build42") && messages.contains("proof"), "{messages}");
    for marker in ["wrong-name", "wrong-file", "ignored-file"] {
        assert!(!messages.contains(marker), "{messages}");
    }
    fixture.assert_no_requests();
}

#[tokio::test]
async fn failed_tools_are_counted_and_conflicts_give_recovery_instructions() {
    for inspection in [false, true] {
        let input = if inspection {
            json!({"operation":"read", "path":"missing.txt"})
        } else {
            json!({"operation":"write", "path":"note.txt", "content":"replacement",
                "expected_content_hash":"0".repeat(64)})
        };
        let fixture = Fixture::scripted(Some(tool_stream("filesystem", input))).await;
        let path = fixture.project.join("note.txt");
        std::fs::write(&path, "changed outside this run").unwrap();
        let report = fixture.root.path().join("report.json");
        let mut args = vec![
            "run",
            "--new",
            "--json",
            "--report-path",
            report.to_str().unwrap(),
            "--timeout",
            "20",
        ];
        if inspection {
            args.extend(["--read-only", "Read missing.txt."]);
        } else {
            args.extend(["--approvals", "auto", "Replace note.txt."]);
        }
        let result = fixture.json(&args, if inspection { 0 } else { 4 }).await;
        assert_eq!(result["tool_call_count"], 1, "{result}");
        assert_eq!(result["files_modified"], json!([]));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "changed outside this run");
        let saved: Value = serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
        assert_eq!(saved["tool_call_count"], 1);
        assert_eq!(saved["tool_calls"].as_array().unwrap().len(), 1);
        assert_eq!(saved["tool_calls"][0]["success"], false);
        if !inspection {
            assert_eq!(result["status"], "blocked");
            assert_eq!(saved["tool_calls"][0]["failure"]["code"], "workspace.conflict");
            let message = result["final_message"].as_str().unwrap();
            assert!(
                message.contains("workspace.conflict") && message.contains("read"),
                "{message}"
            );
            assert!(
                !message.contains("--read-only") && !message.contains("zero tool"),
                "{message}"
            );
        }
    }
}
