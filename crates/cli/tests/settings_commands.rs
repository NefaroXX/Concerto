// These child-process fixtures isolate application data through XDG paths.
// macOS resolves Library/Application Support instead, so a Unix-wide gate
// would let the commands edit the real user's settings and stored data.
#![cfg(target_os = "linux")]

use std::path::Path;
use std::process::{Command, Output};

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("project")).unwrap();
        Self { dir }
    }

    fn command(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_concerto-cli"))
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"))
            .env("XDG_DATA_HOME", self.dir.path().join("data"))
            .env_remove("CONCERTO_PROJECT_ROOTS")
            .args(["--project", self.dir.path().join("project").to_str().unwrap()])
            .args(args)
            .output()
            .unwrap()
    }

    fn success(&self, args: &[&str]) -> String {
        let output = self.command(args);
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    fn config_path(&self) -> std::path::PathBuf {
        self.dir.path().join("config/concerto/config.toml")
    }
}

/// Python stdio fixture for H23. It records its PID, then either delays its
/// `initialize` reply by `mode` seconds or, for mode `hang`, never replies.
fn write_probe_script(fixture: &Fixture) -> std::path::PathBuf {
    let script = fixture.dir.path().join("mcp_probe_fixture.py");
    std::fs::write(
        &script,
        r#"import json, os, sys, time
with open(sys.argv[1], "w") as handle:
    handle.write(str(os.getpid()))
mode = sys.argv[2]
for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    if request["method"] == "initialize":
        if mode == "hang":
            while True:
                time.sleep(60)
        time.sleep(float(mode))
        result = {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}}, "serverInfo": {"name": "fixture", "version": "1.0.0"}}
    elif request["method"] == "tools/list":
        result = {"tools": [{"name": "fixture_tool", "description": "Fixture", "inputSchema": {"type": "object", "properties": {}}}]}
    else:
        result = {}
    print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)
"#,
    )
    .unwrap();
    script
}

fn write_probe_server(
    fixture: &Fixture,
    id: &str,
    script: &Path,
    pid: &Path,
    mode: &str,
) -> std::path::PathBuf {
    let server = fixture.dir.path().join(format!("{id}.toml"));
    std::fs::write(
        &server,
        format!(
            "id = '{id}'\ncommand = 'python3'\nargs = [{}, {}, '{mode}']\nenabled = false\ntimeout_secs = 3\n",
            toml::Value::String(script.to_string_lossy().into_owned()),
            toml::Value::String(pid.to_string_lossy().into_owned()),
        ),
    )
    .unwrap();
    server
}

/// Poll `/proc` briefly: the manager reaps the child before it returns.
fn assert_fixture_reaped(pid_path: &Path) {
    let pid: u32 = std::fs::read_to_string(pid_path)
        .expect("fixture must write its pid")
        .trim()
        .parse()
        .expect("fixture pid must parse");
    let proc_path = format!("/proc/{pid}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while Path::new(&proc_path).exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(!Path::new(&proc_path).exists(), "fixture process {pid} was not reaped");
}

#[test]
fn scoped_edits_and_dry_runs_validate_without_setup_or_provider() {
    let fixture = Fixture::new();
    fixture.success(&["config", "set", "retry.max_attempts", "4", "--dry-run"]);
    assert!(!fixture.config_path().exists());
    fixture.success(&["config", "set", "memory.enabled", "true"]);
    let global = std::fs::read_to_string(fixture.config_path()).unwrap();
    fixture.success(&["config", "set", "memory.enabled", "false", "--project-scope"]);
    assert_eq!(fixture.success(&["config", "get", "memory.enabled"]).trim(), "false");
    assert_eq!(fixture.success(&["config", "get", "memory.enabled", "--global"]).trim(), "true");
    for args in [
        vec!["config", "set", "retry.max_attempts", "0"],
        vec!["config", "set", "retry.typo", "1"],
        vec!["config", "set", "memory.enabled", "true", "--typo"],
        vec!["config", "set", "orchestration.blueprint.name", "'tdd'", "--project-scope"],
    ] {
        assert!(!fixture.command(&args).status.success(), "{args:?}");
    }
    assert_eq!(std::fs::read_to_string(fixture.config_path()).unwrap(), global);
    fixture.success(&["config", "unset", "memory.enabled", "--project-scope"]);
    assert_eq!(fixture.success(&["config", "get", "memory.enabled"]).trim(), "true");
    assert!(fixture.success(&["config", "show", "--example", "--json"]).contains("retry"));
}

#[test]
fn memory_commands_validate_and_run_without_a_provider() {
    let fixture = Fixture::new();
    let output = fixture.command(&["memory", "delete", "chunk"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--yes"));
    assert!(!fixture.dir.path().join("data/concerto/memory/memory.db").exists());
    fixture.success(&["config", "set", "memory.enabled", "false"]);
    let output = fixture.command(&["memory", "list", "--json"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("disabled"));
    fixture.success(&["config", "set", "memory.enabled", "true"]);
    let result: serde_json::Value =
        serde_json::from_str(&fixture.success(&["memory", "reindex", "--json"])).unwrap();
    assert_eq!(result["indexed_chunks"], 0);
    let result: serde_json::Value =
        serde_json::from_str(&fixture.success(&["memory", "list", "--json"])).unwrap();
    assert_eq!(result["entries"], serde_json::json!([]));
    let result: serde_json::Value =
        serde_json::from_str(&fixture.success(&["memory", "show", "absent", "--json"])).unwrap();
    assert_eq!(result["found"], false);
    assert!(result["entry"].is_null());
}

#[test]
fn agent_edits_clone_and_removal_use_the_authoritative_roster() {
    let fixture = Fixture::new();
    fixture.success(&["agents", "set", "coder", "capabilities.shell", "false"]);
    let coder = fixture.config_path().parent().unwrap().join("agents/coder.toml");
    assert!(std::fs::read_to_string(&coder).unwrap().contains("shell = false"));
    let before = std::fs::read_to_string(&coder).unwrap();
    assert!(!fixture
        .command(&["agents", "set", "coder", "capabilities.typo", "true"])
        .status
        .success());
    assert_eq!(std::fs::read_to_string(&coder).unwrap(), before);
    fixture.success(&["agents", "clone", "coder", "code-copy"]);
    assert!(fixture.success(&["agents", "show", "code-copy"]).contains("code-copy"));
    assert!(!fixture.command(&["agents", "remove", "code-copy"]).status.success());
    fixture.success(&["agents", "remove", "code-copy", "--yes"]);
    assert!(!fixture.command(&["agents", "show", "code-copy"]).status.success());
    assert!(fixture.success(&["agents", "list"]).contains("coder"));
}

#[test]
fn extension_records_preserve_argument_boundaries_and_redact_environment() {
    let fixture = Fixture::new();
    let server = fixture.dir.path().join("server.toml");
    // Credential-like env keys must be keyring references (ADR-78); settings
    // inspection redacts whatever value the record stores.
    std::fs::write(
        &server,
        "id = 'demo'\ncommand = 'demo'\nargs = ['two words']\n[env]\nTOKEN = 'keyring:mcp/demo/TOKEN'\n",
    )
    .unwrap();
    fixture.success(&["extensions", "mcp", "add", server.to_str().unwrap()]);
    fixture.success(&["extensions", "mcp", "disable", "demo"]);
    fixture.success(&["extensions", "mcp", "set", "demo", "timeout_secs", "1234"]);
    let output = fixture.success(&["extensions", "mcp", "show", "demo"]);
    assert!(
        output.contains("two words") && output.contains("1234") && output.contains("[REDACTED]")
    );
    assert!(!output.contains("keyring:mcp/demo/TOKEN"));
    let output = fixture.success(&["config", "get", "mcp.servers.0.env.TOKEN"]);
    assert!(!output.contains("keyring:mcp/demo/TOKEN"));
    fixture.success(&["extensions", "mcp", "remove", "demo", "--yes"]);
    assert!(!fixture.success(&["extensions", "mcp", "list"]).contains("demo"));
    std::fs::write(&server, "id = 'plain'\ncommand = 'demo'\n[env]\nTOKEN = 'synthetic-secret'\n")
        .unwrap();
    assert!(!fixture
        .command(&["extensions", "mcp", "add", server.to_str().unwrap()])
        .status
        .success());
    std::fs::write(&server, "id = 'bad'\ncommand = 'demo'\ntimeout_ms = 1\n").unwrap();
    assert!(!fixture
        .command(&["extensions", "mcp", "add", server.to_str().unwrap()])
        .status
        .success());
}

#[test]
fn skills_lifecycle_uses_the_same_pack_files_and_recoverable_removal() {
    let fixture = Fixture::new();
    let manifest = fixture.dir.path().join("skill.toml");
    let packs = fixture.dir.path().join("packs");
    std::fs::write(&manifest, "id = 'demo-pack'\nname = 'Demo'\nversion = '1.0.0'\ndescription = 'Fixture'\ninstructions = 'Original instruction'\n").unwrap();
    fixture.success(&[
        "extensions",
        "skills",
        "create",
        manifest.to_str().unwrap(),
        packs.to_str().unwrap(),
    ]);
    fixture.success(&["extensions", "skills", "disable", "demo-pack"]);
    assert!(!fixture.success(&["config", "get", "skills.enabled_ids"]).contains("demo-pack"));
    fixture.success(&["extensions", "skills", "enable", "demo-pack"]);
    assert!(fixture.success(&["config", "get", "skills.enabled_ids"]).contains("demo-pack"));
    std::fs::write(&manifest, "id = 'demo-pack'\nname = 'Demo'\nversion = '1.0.0'\ndescription = 'Fixture'\ninstructions = 'Updated instruction'\n").unwrap();
    fixture.success(&["extensions", "skills", "edit", "demo-pack", manifest.to_str().unwrap()]);
    assert!(fixture
        .success(&["extensions", "skills", "show", "demo-pack"])
        .contains("Updated instruction"));
    fixture.success(&["extensions", "skills", "remove", "demo-pack", "--yes"]);
    assert!(!fixture.success(&["extensions", "skills", "list"]).contains("demo-pack"));
    assert!(std::fs::read_dir(packs.join("demo-pack")).unwrap().any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".deleted-")));
}

#[test]
fn explicit_mcp_probe_connects_and_stops_without_persisting_enable_switches() {
    let fixture = Fixture::new();
    let script = fixture.dir.path().join("mcp_fixture.py");
    std::fs::write(&script, r#"import json, sys
for line in sys.stdin:
    request = json.loads(line)
    if 'id' not in request:
        continue
    if request['method'] == 'initialize':
        result = {'protocolVersion':'2025-11-25','capabilities':{'tools':{}},'serverInfo':{'name':'fixture','version':'1.0.0'}}
    elif request['method'] == 'tools/list':
        result = {'tools':[{'name':'fixture_tool','description':'Fixture','inputSchema':{'type':'object','properties':{}}}]}
    else:
        result = {}
    print(json.dumps({'jsonrpc':'2.0','id':request['id'],'result':result}), flush=True)
"#).unwrap();
    let server = fixture.dir.path().join("probe.toml");
    std::fs::write(
        &server,
        format!(
            "id = 'probe'\ncommand = 'python3'\nargs = [{}]\nenabled = false\ntimeout_secs = 3\n",
            toml::Value::String(script.to_string_lossy().into())
        ),
    )
    .unwrap();
    fixture.success(&["extensions", "mcp", "add", server.to_str().unwrap()]);
    let before = std::fs::read_to_string(fixture.config_path()).unwrap();
    assert!(fixture.success(&["extensions", "mcp", "probe", "probe"]).contains("fixture_tool"));
    assert_eq!(std::fs::read_to_string(fixture.config_path()).unwrap(), before);
}

/// H23 regression: `Command::spawn` returns after fork/exec, so a child's
/// interpreter bootstrap and first reply can take longer than the configured
/// stage budget. A 4 s delay (> the configured 3 s, < 3 s + startup grace)
/// must still probe successfully because `initialize` gets the startup
/// allowance. This is the case that failed before the change.
#[test]
fn startup_delay_within_grace_still_probes_successfully() {
    let fixture = Fixture::new();
    let script = write_probe_script(&fixture);
    let pid = fixture.dir.path().join("startup.pid");
    let server = write_probe_server(&fixture, "startup", &script, &pid, "4");
    fixture.success(&["extensions", "mcp", "add", server.to_str().unwrap()]);
    let before = std::fs::read_to_string(fixture.config_path()).unwrap();

    let started = std::time::Instant::now();
    let output = fixture.command(&["extensions", "mcp", "probe", "startup"]);
    let elapsed = started.elapsed();
    println!("startup-delay MCP probe elapsed: {elapsed:?}");
    assert!(
        output.status.success(),
        "a reply inside the startup allowance must succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("fixture_tool"),
        "probe must list the fixture tool: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        elapsed >= std::time::Duration::from_secs(4),
        "fixture did not apply its delay: {elapsed:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(20),
        "startup-delayed probe exceeded the bounded window: {elapsed:?}"
    );

    assert_fixture_reaped(&pid);
    assert_eq!(std::fs::read_to_string(fixture.config_path()).unwrap(), before);
}

/// H23 regression: a server that reads `initialize` and never replies must
/// still fail by stage, inside the stated total budget, and be reaped.
#[test]
fn hung_mcp_initialize_times_out_by_stage_and_reaps_the_child() {
    let fixture = Fixture::new();
    let script = write_probe_script(&fixture);
    let pid = fixture.dir.path().join("hung.pid");
    let server = write_probe_server(&fixture, "hung", &script, &pid, "hang");
    fixture.success(&["extensions", "mcp", "add", server.to_str().unwrap()]);
    let before = std::fs::read_to_string(fixture.config_path()).unwrap();

    let started = std::time::Instant::now();
    let output = fixture.command(&["extensions", "mcp", "probe", "hung"]);
    let elapsed = started.elapsed();
    println!("hung MCP probe elapsed: {elapsed:?}");
    assert!(!output.status.success(), "a hung initialize must fail the probe");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("MCP probe timed out during initialize (server `hung`)"),
        "probe error must name the stage and server: {stderr}"
    );
    let generous_bound = concerto_mcp::handshake_budget(3) + std::time::Duration::from_secs(5);
    assert!(
        elapsed < generous_bound,
        "hung probe exceeded the generous bound {generous_bound:?}: {elapsed:?}"
    );

    assert_fixture_reaped(&pid);
    assert_eq!(std::fs::read_to_string(fixture.config_path()).unwrap(), before);
}

#[test]
fn providers_blueprints_and_desktop_preferences_are_cli_configurable() {
    let fixture = Fixture::new();
    fixture.success(&["providers", "add", "local", "ollama", "http://localhost:11434"]);
    fixture.success(&["config", "set", "model_settings.providers.0.model", "'example-model'"]);
    assert!(fixture.success(&["providers", "list"]).contains("example-model"));
    fixture.success(&["blueprint", "select", "tdd"]);
    let blueprint = fixture.success(&["blueprint", "show"]);
    assert!(blueprint.contains("tdd"));
    let imported = fixture.dir.path().join("blueprint.toml");
    std::fs::write(&imported, blueprint).unwrap();
    fixture.success(&["blueprint", "import", imported.to_str().unwrap()]);
    fixture.success(&["preferences", "set", "ui_font_size", "16"]);
    fixture.success(&["preferences", "set", "ui_theme", "Slate"]);
    assert!(fixture.success(&["preferences", "show"]).contains("Slate"));
    assert!(!fixture.command(&["preferences", "set", "ui_font_size", "NaN"]).status.success());
    let prefs = fixture.dir.path().join("data/concerto/prefs/user_prefs.json");
    assert!(Path::new(&prefs).exists());
}

// verifies: the protected-paths scope limit is stated in every shell help surface.
#[test]
fn shell_help_states_the_protected_paths_scope_limit() {
    let fixture = Fixture::new();
    let note = "protected_paths constrains only the built-in filesystem tool";

    let help = fixture.command(&["--help"]);
    assert!(help.status.success(), "--help must exit successfully");
    let stderr = String::from_utf8_lossy(&help.stderr);
    assert!(stderr.contains(note), "top-level help is missing the scope note: {stderr}");

    let usage = fixture.command(&["shell", "help"]);
    assert!(!usage.status.success(), "an unknown shell verb reports usage on stderr");
    let stderr = String::from_utf8_lossy(&usage.stderr);
    assert!(stderr.contains(note), "shell usage is missing the scope note: {stderr}");

    let shown = fixture.success(&["shell", "security", "show"]);
    assert!(shown.contains(note), "security show is missing the scope note: {shown}");
}

#[test]
fn runtime_inspection_reads_saved_state_while_another_frontend_holds_the_lock() {
    let fixture = Fixture::new();
    assert!(fixture.success(&["sessions", "runtime", "--help"]).contains("--view"));
    assert!(!fixture.dir.path().join("data/concerto/sessions.db").exists());
    fixture.success(&["sessions", "list"]);
    let id = ulid::Ulid::new().to_string();
    let state = serde_json::json!({
        "schema_version": 4,
        "session_id": id,
        "subtasks": [{"id": id, "parent_id": null, "session_id": id,
            "role": "coder", "description": "saved task", "status": "Running",
            "dependencies": [], "deliverable": null}],
        "edges": [], "completed_results": {},
        "total_cost": 0.0, "total_tool_calls": 0, "provider_metrics": [],
        "all_files": [], "subtask_attempts": {}, "retry_feedback": {},
        "world_model": {"objective": "portable runtime inspection"}
    })
    .to_string();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let pool = sqlx::SqlitePool::connect_with(
            sqlx::sqlite::SqliteConnectOptions::new()
                .filename(fixture.dir.path().join("data/concerto/sessions.db")),
        ).await.unwrap();
        sqlx::query("INSERT INTO sessions (id, created_at, project_dir, provider, model) VALUES (?, 1, '/project', 'test', 'test')")
            .bind(&id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO orchestration_checkpoints (session_id, run_id, root_task_id, project_id, objective_hash, schema_version, sequence_num, state_json, completed, updated_at) VALUES (?, ?, ?, 'test', 'test', 4, 1, ?, 0, 1)")
            .bind(&id).bind(&id).bind(&id).bind(&state).execute(&pool).await.unwrap();
        for (event_id, session_id) in [("my-evidence", id.clone()), ("foreign-evidence", ulid::Ulid::new().to_string())] {
            concerto_sessions::whiteboard::append_whiteboard_event(&pool, &concerto_sessions::NewWhiteboardEvent {
                event_id: event_id.into(), agent_id: "coder".into(),
                kind: concerto_sessions::WhiteboardKind::Finding, scope: "src/lib.rs".into(),
                session_id: Some(session_id), plan_id: None, causation: Some("prior-event".into()),
                payload: serde_json::json!({"detail": "full stored evidence", "nested": {"exit_code": 0}}),
                pre_image_hash: None, created_at: 123,
            }).await.unwrap();
        }
        pool.close().await;
    });
    let _lock = concerto_core::lock::acquire_data_dir_lock(
        &fixture.dir.path().join("data/concerto"),
        Some(std::time::Duration::from_secs(1)),
        None,
    )
    .unwrap();
    let output = fixture.success(&["sessions", "runtime", &id, "--json"]);
    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(value["session_id"], id);
    assert_eq!(value["data"]["world_model"]["objective"], "portable runtime inspection");
    assert_eq!(value["data"].as_object().unwrap().len(), 6);
    assert_eq!(value["data"]["topology"]["tasks"][0]["status"], "Running");
    let output = fixture.success(&["sessions", "runtime", &id, "--view", "topology", "--json"]);
    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(value["data"].as_object().unwrap().len(), 1);
    assert_eq!(value["data"]["topology"]["tasks"][0]["id"], id);
    let output = fixture.success(&["sessions", "runtime", &id, "--view", "evidence", "--json"]);
    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(value["data"].as_object().unwrap().len(), 1);
    assert!(value["data"]["evidence"]["decision_links"].as_array().unwrap().is_empty());
    let output = fixture.success(&["sessions", "runtime", &id, "--view", "world", "--json"]);
    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(value["data"].as_object().unwrap().len(), 1);
    assert!(fixture.success(&["sessions", "runtime", &id]).contains("World model"));
    let output = fixture.success(&["sessions", "runtime", &id, "--event", "my-evidence", "--json"]);
    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(value["found"], true);
    assert_eq!(value["source"], "whiteboard_event");
    assert_eq!(value["event"]["session_id"], id);
    assert_eq!(value["event"]["payload"]["nested"]["exit_code"], 0);
    assert_eq!(value["event"]["causation"], "prior-event");
    assert!(fixture
        .success(&["sessions", "runtime", &id, "--event", "my-evidence"])
        .contains("full stored evidence"));
    for event_id in ["missing", "foreign-evidence"] {
        let output = fixture.success(&["sessions", "runtime", &id, "--event", event_id, "--json"]);
        let value: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(value["found"], false);
        assert!(value["event"].is_null());
        assert!(!output.contains("full stored evidence"));
    }
    assert!(!fixture.command(&["sessions", "runtime", &id, "--limit", "0"]).status.success());
    let unknown = ulid::Ulid::new().to_string();
    assert!(!fixture.command(&["sessions", "runtime", &unknown, "--json"]).status.success());
    assert!(!fixture.config_path().exists(), "inspection must not launch setup");
}

#[test]
fn project_trust_controls_provider_selection_and_revokes_changed_files() {
    let f = Fixture::new();
    let project = f.dir.path().join("project");
    let file = project.join(".concerto.toml");
    let document = r#"[model_settings]
global_default_model="fixture"
[[model_settings.providers]]
id="local-choice"
name="test"
provider="openai"
model="fixture"
api_base="https://project.invalid/v1"
keyring_key="example-only"
timeout_seconds=30
"#;
    std::fs::write(&file, document).unwrap();
    let providers = ["providers", "list", "--json"];
    let response = f.command(&providers);
    assert!(!response.status.success());
    assert!(String::from_utf8_lossy(&response.stderr).contains("workspace trust status"));
    let status = f.success(&["workspace", "trust", "status", "--json"]);
    assert!(!status.contains("project.invalid") && !status.contains("example-only"));
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!(status["guarded_keys"], serde_json::json!(["model_settings"]));
    let revision = status["revision"].as_str().unwrap();
    let approval = ["workspace", "trust", "approve", revision, "--json"];
    f.success(&approval);
    let selected: serde_json::Value = serde_json::from_str(&f.success(&providers)).unwrap();
    assert_eq!(selected["default"]["provider_id"], "local-choice");
    std::fs::write(&file, format!("{document}\n# new version\n")).unwrap();
    assert!(!f.command(&providers).status.success());
    assert!(!f.command(&approval).status.success());
    f.success(&["workspace", "trust", "revoke"]);
    std::fs::write(&file, document).unwrap();
    assert!(!f.command(&providers).status.success());
}

#[test]
fn workspace_recursive_search_and_line_ranges_need_no_provider() {
    let fixture = Fixture::new();
    let root = fixture.dir.path().join("project");
    let nested = root.join("docs");
    std::fs::create_dir(&nested).unwrap();
    std::fs::write(root.join(".gitignore"), "docs/discard.txt\n").unwrap();
    std::fs::write(nested.join("discard.txt"), "needle hidden").unwrap();
    std::fs::write(nested.join("keep.txt"), "prefix\r\nπ needle\r\nsuffix").unwrap();
    let run =
        |args: &[&str]| serde_json::from_str::<serde_json::Value>(&fixture.success(args)).unwrap();
    let found = run(&["workspace", "search", "needle", "docs", "--recursive", "--json"]);
    assert_eq!(found["complete"], true, "{found}");
    assert_eq!(found["matches"].as_array().unwrap().len(), 1);
    assert_eq!(found["matches"][0]["path"], "docs/keep.txt");
    assert_eq!(found["matches"][0]["line"], 2);
    assert_eq!(found["matches"][0]["column"], 3);
    let paths = run(&["workspace", "search", "keep", ".", "--recursive", "--paths", "--json"]);
    assert_eq!(paths["matches"], serde_json::json!([{"path":"docs/keep.txt"}]));
    let page = run(&["workspace", "read", "docs/keep.txt", "--lines", "2-2", "--json"]);
    assert_eq!(page["content"], "π needle\r\n");
    assert_eq!(page["total_lines"], 3);
    assert_eq!(page["next_start_line"], 3);
    assert!(page.get("revision").is_none());
    assert!(!fixture.config_path().exists());
}

#[test]
fn workspace_reads_search_context_and_guarded_delete_need_no_provider() {
    let fixture = Fixture::new();
    let file = fixture.dir.path().join("project/example.rs");
    std::fs::write(&file, "fn main() {\n    // 世界 needle\n}\n").unwrap();
    let document: serde_json::Value =
        serde_json::from_str(&fixture.success(&["workspace", "read", "example.rs", "--json"]))
            .unwrap();
    assert_eq!(document["content"], std::fs::read_to_string(&file).unwrap());
    let revision = document["revision"].as_str().unwrap();
    let found: serde_json::Value = serde_json::from_str(&fixture.success(&[
        "workspace",
        "search",
        "needle",
        "example.rs",
        "--json",
    ]))
    .unwrap();
    assert_eq!(found["matches"][0]["line"], 2);
    let context: serde_json::Value =
        serde_json::from_str(&fixture.success(&["workspace", "context", "example.rs", "--json"]))
            .unwrap();
    assert_eq!(context["documents"][0], document);
    assert_eq!(
        fixture.success(&["workspace", "read", "example.rs", "--raw"]),
        document["content"].as_str().unwrap()
    );
    assert!(!fixture
        .command(&["workspace", "delete", "example.rs", "--expect", revision])
        .status
        .success());
    std::fs::write(&file, "changed").unwrap();
    assert!(!fixture
        .command(&["workspace", "delete", "example.rs", "--expect", revision, "--yes"])
        .status
        .success());
    assert!(file.exists());
    let document: serde_json::Value =
        serde_json::from_str(&fixture.success(&["workspace", "read", "example.rs", "--json"]))
            .unwrap();
    fixture.success(&[
        "workspace",
        "delete",
        "example.rs",
        "--expect",
        document["revision"].as_str().unwrap(),
        "--yes",
    ]);
    assert!(!file.exists());
    assert!(fixture.success(&["workspace", "--help"]).contains("--expect"));
}

#[test]
fn workspace_stdin_edits_are_exact_and_bad_language_targets_are_explicit() {
    use std::io::Write;
    use std::process::Stdio;
    let fixture = Fixture::new();
    let mut child = Command::new(env!("CARGO_BIN_EXE_concerto-cli"))
        .env("XDG_CONFIG_HOME", fixture.dir.path().join("config"))
        .env("XDG_DATA_HOME", fixture.dir.path().join("data"))
        .env_remove("CONCERTO_PROJECT_ROOTS")
        .args(["--project", fixture.dir.path().join("project").to_str().unwrap()])
        .args(["workspace", "write", "notes.txt", "--stdin", "--create", "--yes", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let text = "“Human edit”\r\n\t世界\r\n";
    child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        std::fs::read(fixture.dir.path().join("project/notes.txt")).unwrap(),
        text.as_bytes()
    );
    let output = fixture.command(&["workspace", "diagnostics", "notes.txt", "--json"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Rust (.rs)"));
    let output = fixture.command(&["workspace", "hover", "notes.txt", "-1", "0"]);
    assert!(!output.status.success());
}

#[test]
fn workspace_patterns_match_explicit_files_directories_and_paths_without_a_provider() {
    let fixture = Fixture::new();
    let root = fixture.dir.path().join("project");
    std::fs::create_dir(root.join("src")).unwrap();
    std::fs::write(root.join("src/lib.rs"), "π Fn build() {}\nfn Build2() {}\n").unwrap();
    std::fs::write(root.join("notes.txt"), "fn build() {}").unwrap();
    let run =
        |args: &[&str]| serde_json::from_str::<serde_json::Value>(&fixture.success(args)).unwrap();
    for scope in [vec!["src/lib.rs"], vec![".", "--recursive", "--glob", "*.rs"]] {
        let mut args = vec![
            "workspace",
            "search",
            r"fn\s+build\d*\(",
            "--regex",
            "--ignore-case",
            "--max-results",
            "1",
            "--json",
        ];
        args.extend(scope);
        let result = run(&args);
        assert_eq!(result["truncated"], true, "{result}");
        let hits = result["matches"].as_array().unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["path"], "src/lib.rs");
        assert_eq!(hits[0]["column"], 3);
        assert_eq!(hits[0]["line"], 1);
    }
    let paths = run(&[
        "workspace",
        "search",
        r"LIB\.RS$",
        "src",
        "--recursive",
        "--paths",
        "--regex",
        "--ignore-case",
        "--json",
    ]);
    assert_eq!(paths["matches"], serde_json::json!([{"path":"src/lib.rs"}]));
    assert_eq!(paths["bytes_read"], 0);
    let bad = fixture.command(&["workspace", "search", "(", "src/lib.rs", "--regex"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("search pattern"));
    assert!(!fixture.config_path().exists());
}
