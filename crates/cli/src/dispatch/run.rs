//! `concerto run` — one-shot headless agent execution.
//!
//! Runs the real agent runtime (the same `run_shared_agent` entry the TUI and
//! desktop use) for a single prompt and exits with a status code an external
//! orchestrator can branch on. Output is a single human-readable message, or
//! one compact JSON object on stdout with `--json`; every diagnostic goes to
//! stderr so `--json` stdout stays machine-parseable.
//!
//! Two non-interactive approval postures are available. The default `deny`
//! never silently auto-approves: any action whose policy verdict requires
//! approval is refused and the run surfaces as `awaiting_approval` (exit 3).
//! `auto` is the explicit opt-in for trusted, non-interactive environments and
//! still flows through `SimplePolicyEngine` and the audit log.

mod control;
mod outputs;

use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use concerto_config::AppConfig;
use concerto_core::event::{DurableEventReceiver, Event, EventBus};
use concerto_core::ids::Ulid;
use concerto_core::traits::approval::{ApprovalDecision, ApprovalSink};
use concerto_core::types::{
    AgentCompletionStatus, AgentOutput, PolicyAction, MAX_CONTINUATION_ROUNDS_PREFIX,
    USER_INPUT_REQUIRED_PREFIX,
};
use concerto_core::{CancellationToken, OrchestratorError};
use concerto_orchestrator::harness_service::ApproveInvocationSink;
use concerto_orchestrator::runtime_runner::{
    memory_enabled, run_with_progress, AgentRunRequest, FileSelection, InspectionMode, RunEvidence,
    RunProgress, SharedServices, MAX_FILES,
};
use concerto_orchestrator::services::{RequestBuilder, ServicesBuilder};
use concerto_orchestrator::session_manager::{
    ProjectSessionManager, SessionManagerConfig, SessionSelection,
};
use futures::future::BoxFuture;
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;

// Keep teardown bounded even if a database operation or model download stalls.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(1);

/// Heartbeat cadence for the `--events-json` progress file (fixed contract
/// constant: one heartbeat line every 10s while the run is active).
const EVENTS_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);

/// Maximum accepted length of a `--run-id` label, in `char`s.
const RUN_ID_MAX_CHARS: usize = 128;

/// Exit codes the `run` interface contract promises to an external caller.
pub(crate) const EXIT_DONE: i32 = 0;
pub(crate) const EXIT_ERROR: i32 = 1;
pub(crate) const EXIT_NEEDS_USER: i32 = 2;
pub(crate) const EXIT_AWAITING_APPROVAL: i32 = 3;
pub(crate) const EXIT_BLOCKED: i32 = 4;
pub(crate) const EXIT_ITERATION_CAP: i32 = 5;
pub(crate) const EXIT_TIMEOUT: i32 = 6;

/// Non-interactive approval posture selected by `--approvals`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApprovalMode {
    /// Fail closed: deny every policy-gated action (the default).
    Deny,
    /// Explicit opt-in: approve every policy-gated action.
    Auto,
}

/// How the prompt text is supplied.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PromptSpec {
    /// Read all of stdin to EOF.
    Stdin,
    /// Use the given literal text.
    Literal(String),
}

/// Fully parsed `concerto run` invocation, prompt resolved.
#[derive(Debug, Clone)]
pub(crate) struct RunOptions {
    pub(crate) prompt: String,
    pub(crate) files: Vec<FileSelection>,
    pub(crate) project: PathBuf,
    pub(crate) session: SessionSelection,
    pub(crate) provider_id: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) multi_agent: bool,
    pub(crate) inspection: Option<InspectionMode>,
    pub(crate) fast: bool,
    pub(crate) json: bool,
    pub(crate) approvals: ApprovalMode,
    pub(crate) timeout: Option<Duration>,
    /// `--run-id` correlation label (already validated/trimmed), echoed into
    /// stdout JSON, the report file, and every events line (`null` when unset).
    pub(crate) run_id: Option<String>,
    /// `--events-json` live NDJSON progress file, replaced at run start.
    pub(crate) events_json: Option<PathBuf>,
}

/// Parsed but prompt-unresolved request.
#[derive(Debug)]
struct RunRequest {
    prompt: PromptSpec,
    files: Vec<FileSelection>,
    project: PathBuf,
    session: SessionSelection,
    provider_id: Option<String>,
    model: Option<String>,
    multi_agent: bool,
    inspection: Option<InspectionMode>,
    fast: bool,
    json: bool,
    approvals: ApprovalMode,
    timeout: Option<Duration>,
    run_id: Option<String>,
    events_json: Option<PathBuf>,
    report_path: Option<PathBuf>,
}

/// Parse outcome: either a help request or a runnable request.
#[derive(Debug)]
enum ParsedRun {
    Help,
    Options(Box<RunRequest>),
}

/// The one prompt builders and external callers share.
fn usage() -> String {
    format!(
        "concerto run — run a single agent task headlessly\n\
         \n\
         USAGE:\n\
         \x20   concerto run [PROMPT] [OPTIONS]\n\
         \n\
         PROMPT is one shell-quoted argument, or `-` / omitted to read stdin\n\
         (stdin must be piped, never a TTY).\n\
         \n\
         OPTIONS:\n\
         \x20   -p, --project <DIR>      Project root (default: current project)\n\
         \x20       --new                Start a separate, persistent conversation\n\
         \x20       --resume <ID|active> Require a session in this project\n\
         \x20       --provider <ID>      Use this configured provider for the turn\n\
         \x20       --model <MODEL>      Choose an offered model for the turn\n\
         \x20       --file <PATH>        Attach project text or PATH#L12-L20 (repeat up to 8)\n\
         \x20   -m, --multi-agent        Use coordinator multi-agent orchestration\n\
         \x20       --read-only          Answer using project file reads only\n\
         \x20       --plan               Propose a plan under the same read-only rules\n\
         \x20   -f, --fast               Skip memory retrieval for trivial tasks\n\
         \x20       --approvals <MODE>   deny (default, fail-closed) | auto\n\
         \x20       --timeout <SECS>     Bounds the agent loop after startup; exit {EXIT_TIMEOUT}\n\
         \x20       --run-id <LABEL>     Correlation id echoed into all run outputs\n\
         \x20       --events-json <PATH> Live NDJSON progress file (one JSON object/line)\n\
         \x20       --report-path <PATH> End-of-run extended JSON report file\n\
         \x20       --json               Emit one JSON object on stdout\n\
         \x20   -h, --help               Print this help\n\
         \n\
         EXIT CODES: {EXIT_DONE} done, {EXIT_ERROR} error, {EXIT_NEEDS_USER} needs_user, \
         {EXIT_AWAITING_APPROVAL} awaiting_approval, {EXIT_BLOCKED} blocked, \
         {EXIT_ITERATION_CAP} iteration_cap, {EXIT_TIMEOUT} timeout, \
         130 interrupted, 143 terminated (Unix)\n\
         \n\
         NOTES:\n\
         \x20   By default the active project session is reused or created. Neither\n\
         \x20   --new nor --resume changes the active selection. Find IDs with\n\
         \x20   concerto sessions list --json. Use -- before a flag-like prompt.\n\
         \x20   `run`'s options must follow `run` (e.g. `concerto run --json`).\n\
         \x20   With `--json`, stdout is a single JSON object; a well-formed error\n\
         \x20   object is NOT guaranteed when argument parsing itself fails.\n\
         \x20   `--events-json` writes one flushed JSON object per line to PATH (not\n\
         \x20   stdout: `-` is rejected). Each line carries seq (strictly monotonic),\n\
         \x20   ts (RFC3339 UTC), run_id (null when unset), and event; a heartbeat\n\
         \x20   line is written every 10s, and a final run_finished line closes the\n\
         \x20   file on every outcome (success, timeout, error).\n\
    \x20   Run events: {{\"seq\",\"ts\",\"run_id\",\"event\":{{<Variant>:...}}}}; synthetic\x20\n\
    \x20   heartbeat\x20{{\"seq\",\"ts\",\"run_id\",\"event\":\"heartbeat\",\"elapsed_ms\":N}}\n\
    \x20   \x20(plain-string event); {{\"seq\",\"ts\",\"run_id\",\"event\":\"run_finished\",\n\
    \x20   \"status\":...,\"exit_code\":...,\"session_id\":...}}\x20\n\
    \x20   ends the file — nothing follows; a hard kill may truncate it.\n\
         \x20   JSON includes verification outcomes and exit codes when observed.\n\
         \x20   A null verification value means no check snapshot was available.\n\
         \x20   `--report-path` writes the stdout JSON object plus a `tool_calls`\n\
         \x20   array of observed single-agent attempts, even on errors or cancellation.\n\
         \x20   Use `--events-json` for multi-agent tool traces.\n\
\x20   `--run-id` is trimmed to a non-empty label of at most 128 characters\n\
\x20   with no control characters; it is echoed as `run_id` (null if unset).\n\
\x20   JSON/report `provider_error_class` is populated for provider-family\n\
\x20   failures and is null for other terminal errors (e.g. missing provider\n\
\x20   configuration), whose detail remains in `final_message`."
    )
}

/// Entry point from the CLI dispatcher. `default_project` is the project the
/// surrounding dispatcher already resolved (when `run` was reached through the
/// normal subcommand path); `run`'s own `-p/--project` still wins.
pub(crate) fn run_run_subcommand(
    args: &[String],
    default_project: Option<&Path>,
) -> anyhow::Result<()> {
    let request = match parse_run_args(args, default_project)? {
        ParsedRun::Help => {
            std::io::stdout().lock().write_all(usage().as_bytes())?;
            return Ok(());
        }
        ParsedRun::Options(request) => *request,
    };
    // Captured before the request is consumed so a post-parse failure can still
    // honour `--json` and report through the same single-object contract, and
    // so the report path is available at this choke point on every outcome.
    let mode = if request.multi_agent { "multi" } else { "single" };
    let inspection = request.inspection;
    let json_mode = request.json;
    let run_id = request.run_id.clone();
    let collision =
        outputs::collide(request.events_json.as_deref(), request.report_path.as_deref());
    let overwrites_input = request.files.iter().any(|file| {
        let path = request.project.join(file.path());
        [request.report_path.as_deref(), request.events_json.as_deref()]
            .into_iter()
            .any(|output| outputs::conflicts_with_input(output, &path))
    });
    let report = request
        .report_path
        .as_deref()
        .filter(|_| !collision && !overwrites_input)
        .map(outputs::Report::prepare);

    // Everything after a successful parse flows through `emit`, so failures
    // here (empty prompt, runtime creation, config/session/provider resolution)
    // still produce a JSON error object instead of exiting with empty stdout.
    // Pre-parse usage errors are intentionally left to propagate: stdout JSON
    // cannot be promised when the flags themselves were unparseable.
    // Never overwrite the events file with a report, including an error report.
    let result = if overwrites_input {
        Err(anyhow::anyhow!("run outputs must be separate from --file attachments"))
    } else if collision {
        Err(anyhow::anyhow!("--events-json and --report-path require distinct output files"))
    } else {
        run_request(request)
    };
    let mut outcome = match result {
        Ok(outcome) => outcome,
        Err(error) => error_outcome(json_mode, mode, run_id.as_deref(), &error),
    };
    if let Some(inspection) = inspection {
        let kind = match inspection {
            InspectionMode::ReadOnly => "read_only",
            InspectionMode::Plan => "plan",
        };
        outcome.json["inspection"] = json!(kind);
        outcome.report_json["inspection"] = json!(kind);
    }
    write_report_if_requested(report.as_ref(), &outcome);
    emit(&outcome);
    std::process::exit(outcome.exit_code);
}

/// Post-parse pipeline: resolve the prompt, build a runtime, and execute. Any
/// failure is converted to an error outcome by the caller.
fn run_request(request: RunRequest) -> anyhow::Result<RunOutcome> {
    let options = RunOptions {
        prompt: resolve_prompt(&request.prompt)?,
        files: request.files,
        project: request.project,
        session: request.session,
        provider_id: request.provider_id,
        model: request.model,
        multi_agent: request.multi_agent,
        inspection: request.inspection,
        fast: request.fast,
        json: request.json,
        approvals: request.approvals,
        timeout: request.timeout,
        run_id: request.run_id,
        events_json: request.events_json,
    };
    let rt = tokio::runtime::Runtime::new()?;
    let outcome = rt.block_on(execute(options));
    // Allow workers to finish, but never join a stalled fastembed download
    // indefinitely after an interruption.
    rt.shutdown_timeout(SHUTDOWN_GRACE);
    outcome
}

/// Parse `run`'s own options. Returns [`ParsedRun::Help`] for `-h/--help`.
fn parse_run_args(args: &[String], default_project: Option<&Path>) -> anyhow::Result<ParsedRun> {
    let mut project = default_project.map(Path::to_path_buf);
    let mut session = SessionSelection::ProjectDefault;
    let mut provider_id = None;
    let mut model = None;
    let mut multi_agent = false;
    let mut inspection = None;
    let mut fast = false;
    let mut json = false;
    let mut approvals = ApprovalMode::Deny;
    let mut timeout: Option<Duration> = None;
    let mut run_id: Option<String> = None;
    let mut events_json: Option<PathBuf> = None;
    let mut report_path: Option<PathBuf> = None;
    let mut positionals: Vec<String> = Vec::new();
    let mut files: Vec<FileSelection> = Vec::new();

    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "-h" | "--help" => return Ok(ParsedRun::Help),
            "-m" | "--multi-agent" => multi_agent = true,
            "--read-only" | "--plan" => {
                if inspection.is_some() {
                    anyhow::bail!("choose only one of --read-only or --plan");
                }
                inspection = Some(if arg == "--plan" {
                    InspectionMode::Plan
                } else {
                    InspectionMode::ReadOnly
                });
            }
            "-f" | "--fast" => fast = true,
            "--json" => json = true,
            "--" => {
                positionals.extend_from_slice(&args[index + 1..]);
                break;
            }
            "--file" => {
                index += 1;
                let value = args
                    .get(index)
                    .filter(|name| !name.starts_with('-'))
                    .ok_or_else(|| anyhow::anyhow!("--file requires a project-relative path"))?;
                let selection =
                    value.parse::<FileSelection>().map_err(|e| anyhow::anyhow!("--file: {e}"))?;
                anyhow::ensure!(files.len() < MAX_FILES, "attach at most {MAX_FILES} files");
                anyhow::ensure!(!files.contains(&selection), "duplicate --file selection");
                files.push(selection);
            }
            "--provider" | "--model" => {
                let target = if arg == "--provider" { &mut provider_id } else { &mut model };
                if target.is_some() {
                    anyhow::bail!("supply {arg} only once");
                }
                index += 1;
                let value = args.get(index).map(String::as_str).unwrap_or_default();
                if value.trim().is_empty()
                    || value.trim().starts_with('-')
                    || value.chars().any(char::is_control)
                {
                    anyhow::bail!("{arg} requires a non-empty name");
                }
                *target = Some(value.trim().to_string());
            }
            "--new" | "--resume" => {
                if session != SessionSelection::ProjectDefault {
                    anyhow::bail!("choose only one of --new or --resume");
                }
                session = if arg == "--new" {
                    SessionSelection::New
                } else {
                    index += 1;
                    match args.get(index).map(String::as_str) {
                        Some("active") => SessionSelection::Active,
                        Some(id) if !id.starts_with('-') => {
                            SessionSelection::Resume(crate::parse_session_id(id)?)
                        }
                        _ => anyhow::bail!("--resume requires a session ID or active"),
                    }
                };
            }
            "-p" | "--project" => {
                index += 1;
                let value = args
                    .get(index)
                    .filter(|value| !value.is_empty() && !value.starts_with('-'))
                    .ok_or_else(|| anyhow::anyhow!("--project requires a directory"))?;
                project = Some(PathBuf::from(value));
            }
            "--approvals" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| anyhow::anyhow!("--approvals requires a mode (deny|auto)"))?;
                approvals = match value.as_str() {
                    "deny" => ApprovalMode::Deny,
                    "auto" => ApprovalMode::Auto,
                    other => {
                        anyhow::bail!("unknown --approvals mode '{other}' (expected deny|auto)")
                    }
                };
            }
            "--timeout" => {
                index += 1;
                let value =
                    args.get(index).ok_or_else(|| anyhow::anyhow!("--timeout requires seconds"))?;
                let secs: u64 = value.parse().map_err(|_| {
                    anyhow::anyhow!("invalid --timeout '{value}' (expected seconds)")
                })?;
                if secs == 0 {
                    anyhow::bail!("--timeout must be greater than 0 seconds");
                }
                timeout = Some(Duration::from_secs(secs));
            }
            "--run-id" => {
                index += 1;
                // A value that is missing OR looks like the next flag (leading
                // `-`, including a bare `-`) must fail like the flag-last form;
                // otherwise a mid-form gap would silently swallow the following
                // flag as the label.
                let Some(value) = args.get(index).filter(|value| !value.starts_with('-')) else {
                    anyhow::bail!("--run-id requires a label");
                };
                run_id = Some(parse_run_id(value)?);
            }
            "--events-json" => {
                if events_json.is_some() {
                    anyhow::bail!("--events-json may be given only once");
                }
                index += 1;
                let value = args.get(index);
                if value.is_some_and(|value| value == "-") {
                    anyhow::bail!(
                        "--events-json requires a file path; '-' is not allowed \
                         (stdout is reserved for the single JSON object)"
                    );
                }
                let Some(value) = value.filter(|value| !value.starts_with('-')) else {
                    anyhow::bail!("--events-json requires a file path");
                };
                events_json = Some(PathBuf::from(value));
            }
            "--report-path" => {
                if report_path.is_some() {
                    anyhow::bail!("--report-path may be given only once");
                }
                index += 1;
                // As above: a leading-dash value (bare `-` included) is
                // pathological for a path and is rejected consistently.
                let Some(value) = args.get(index).filter(|value| !value.starts_with('-')) else {
                    anyhow::bail!("--report-path requires a file path");
                };
                report_path = Some(PathBuf::from(value));
            }
            "-" => {}
            value if value.starts_with('-') => {
                anyhow::bail!("unknown option '{value}'\n{}", usage())
            }
            value => positionals.push(value.to_string()),
        }
        index += 1;
    }

    // One or more positionals form the prompt; an absent prompt (or `-`) reads stdin.
    if inspection.is_some() && (multi_agent || approvals == ApprovalMode::Auto) {
        anyhow::bail!(
            "--read-only and --plan cannot be combined with --multi-agent or --approvals auto"
        );
    }
    let prompt = if positionals.is_empty() {
        PromptSpec::Stdin
    } else {
        PromptSpec::Literal(positionals.join(" "))
    };

    // Validate and resolve the project exactly like the interactive path: a
    // nonexistent `-p` directory must fail fast with a clear message
    // (`ProjectRegistry::select` performs the `is_dir` check) rather than
    // surfacing later as an opaque session-database error.
    let project = crate::command_project_dir(project.as_deref())?;

    Ok(ParsedRun::Options(Box::new(RunRequest {
        prompt,
        files,
        project,
        session,
        provider_id,
        model,
        multi_agent,
        inspection,
        fast,
        json,
        approvals,
        timeout,
        run_id,
        events_json,
        report_path,
    })))
}

/// Validate a `--run-id` label. The value is trimmed; empty, over-long
/// (> [`RUN_ID_MAX_CHARS`] chars), or control-character-bearing values are
/// rejected so the id is always safe to echo into JSON (and, once serialized,
/// a JSON string never needs to escape a raw newline/control byte).
fn parse_run_id(value: &str) -> anyhow::Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        anyhow::bail!("--run-id must not be empty");
    }
    if trimmed.chars().count() > RUN_ID_MAX_CHARS {
        anyhow::bail!("--run-id must be at most {RUN_ID_MAX_CHARS} characters");
    }
    if trimmed.chars().any(char::is_control) {
        anyhow::bail!("--run-id must not contain control characters");
    }
    Ok(trimmed.to_string())
}

/// Read the prompt from stdin when the caller did not supply one literally.
fn resolve_prompt(spec: &PromptSpec) -> anyhow::Result<String> {
    let stdin = std::io::stdin();
    let is_tty = stdin.is_terminal();
    resolve_prompt_from(spec, stdin.lock(), is_tty)
}

/// Reader-injectable prompt resolution (unit-testable without a real stdin).
///
/// Both paths reject an empty or whitespace-only prompt: an agent run with no
/// instruction is always a caller mistake, and failing here gives a clear
/// message and exit 1 instead of a confusing provider/agent error downstream.
fn resolve_prompt_from<R: Read>(
    spec: &PromptSpec,
    mut reader: R,
    is_tty: bool,
) -> anyhow::Result<String> {
    let text = match spec {
        PromptSpec::Literal(text) => text.clone(),
        PromptSpec::Stdin => {
            if is_tty {
                anyhow::bail!(
                    "no prompt provided and stdin is a terminal; pass PROMPT or pipe text on stdin"
                );
            }
            let mut buffer = String::new();
            reader.read_to_string(&mut buffer)?;
            buffer
        }
    };
    if text.trim().is_empty() {
        anyhow::bail!("prompt is empty; pass a non-empty PROMPT or pipe non-empty text on stdin");
    }
    Ok(text)
}

/// Executes one agent run. Production delegates to the shared runtime runner;
/// tests inject a deterministic implementation.
pub(crate) trait AgentRunner: Send + Sync {
    fn run<'a>(
        &'a self,
        request: AgentRunRequest,
        services: SharedServices,
        progress: &'a mut RunProgress,
    ) -> BoxFuture<'a, Result<AgentOutput, OrchestratorError>>;
}

/// Production runner: the same entry the TUI and desktop call.
struct SharedAgentRunner {
    selection: SessionSelection,
    inspection: Option<InspectionMode>,
}

impl AgentRunner for SharedAgentRunner {
    fn run<'a>(
        &'a self,
        request: AgentRunRequest,
        services: SharedServices,
        progress: &'a mut RunProgress,
    ) -> BoxFuture<'a, Result<AgentOutput, OrchestratorError>> {
        Box::pin(run_with_progress(request, services, self.selection, self.inspection, progress))
    }
}

/// Structured result of a run, decoupled from stdout so it is unit-testable.
pub(crate) struct RunOutcome {
    pub(crate) exit_code: i32,
    pub(crate) json_mode: bool,
    pub(crate) status: &'static str,
    pub(crate) message: String,
    /// Human-readable session/files lines printed to stderr in text mode
    /// (never in `--json` mode), after the status/exit line that `emit` renders
    /// from the fields. Composed here so tests can assert the content without
    /// capturing process streams.
    pub(crate) text_summary: Vec<String>,
    /// The exact object printed on stdout under `--json`.
    pub(crate) json: Value,
    /// The same object plus a `tool_calls` array — what `--report-path`
    /// serialises. Composed alongside `json` so both channels cannot drift.
    pub(crate) report_json: Value,
    /// Session id when a run reached an agent loop (used for the terminal
    /// `run_finished` events line). Absent before the session is established.
    pub(crate) session_id: Option<Ulid>,
    pub(crate) stderr: Vec<String>,
}

/// Approval sink that records the fact a gated action was refused, then denies.
///
/// Shell security can require approval even for an ordinary local write.
/// Remember refusals so a completed model turn cannot hide a blocked action.
struct DenyRecordingSink {
    denied: Arc<AtomicBool>,
    first_action: Arc<Mutex<Option<String>>>,
}

#[async_trait::async_trait]
impl ApprovalSink for DenyRecordingSink {
    async fn request_approval(
        &self,
        action: &PolicyAction<'_>,
        _cancel: CancellationToken,
    ) -> ApprovalDecision {
        self.denied.store(true, Ordering::SeqCst);
        let mut first = self.first_action.lock().unwrap_or_else(|error| error.into_inner());
        if first.is_none() {
            *first = Some(action.tool_name.to_string());
        }
        ApprovalDecision::Deny
    }

    async fn approve_all_for_session(&self, _session_id: Ulid, _cancel: CancellationToken) {}

    /// Advisory warnings (e.g. "project is not a git repo, changes cannot be
    /// auto-undone") are acknowledged so a headless run can proceed. This is
    /// not a fail-open: the security-relevant gate is [`Self::request_approval`],
    /// which still denies every policy-gated action.
    async fn request_ack(
        &self,
        _session_id: Ulid,
        _message: &str,
        _cancel: CancellationToken,
    ) -> bool {
        true
    }
}

/// Build config, a persistent session manager, and the production runner, then
/// run once.
async fn execute(options: RunOptions) -> anyhow::Result<RunOutcome> {
    let config_path = concerto_config::default_config_path();
    let config = concerto_config::load_config(config_path.as_ref(), Some(&options.project))?;
    let store = Arc::new(
        concerto_sessions::SqliteSessionStore::connect()
            .await
            .map_err(|error| anyhow::anyhow!("could not open session database: {error}"))?,
    );
    let session_manager = Arc::new(ProjectSessionManager::new(
        store.clone(),
        SessionManagerConfig {
            git_auto_init: config
                .tool_settings
                .as_ref()
                .is_none_or(|settings| settings.git_auto_init),
        },
    ));
    let runner =
        Arc::new(SharedAgentRunner { selection: options.session, inspection: options.inspection });
    let mut outcome =
        execute_with_signal(options, runner, config, Some(session_manager), control::signal())
            .await;
    // A pool drop only requests shutdown. Keep the data lock and the runtime
    // alive while SQLite closes, including on failed session selection.
    if tokio::time::timeout(SHUTDOWN_GRACE, store.close()).await.is_err() {
        outcome.stderr.push("warning: timed out closing the session database".into());
    }
    Ok(outcome)
}

/// Testable core: build the request/services around an injected runner and map
/// its outcome to a status and exit code. No stdout, no process exit.
#[cfg(test)]
async fn execute_with_runner(
    options: RunOptions,
    runner: Arc<dyn AgentRunner>,
    config: AppConfig,
    session_manager: Option<Arc<ProjectSessionManager>>,
) -> RunOutcome {
    execute_with_signal(options, runner, config, session_manager, std::future::pending()).await
}

async fn execute_with_signal(
    options: RunOptions,
    runner: Arc<dyn AgentRunner>,
    config: AppConfig,
    session_manager: Option<Arc<ProjectSessionManager>>,
    signal: impl std::future::Future<Output = control::Stop>,
) -> RunOutcome {
    let mode = if options.multi_agent { "multi" } else { "single" };
    let mut stderr = Vec::new();
    if options.approvals == ApprovalMode::Auto {
        stderr.push(
            "warning: --approvals auto auto-approves every policy-gated action; \
             use only in trusted, non-interactive environments"
                .to_string(),
        );
    }

    let denied = Arc::new(AtomicBool::new(false));
    let first_action: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let sink: Arc<dyn ApprovalSink> = match options.approvals {
        ApprovalMode::Auto => Arc::new(ApproveInvocationSink),
        ApprovalMode::Deny => Arc::new(DenyRecordingSink {
            denied: denied.clone(),
            first_action: first_action.clone(),
        }),
    };

    let bus = EventBus::new(1024);
    // `--events-json`: subscribe to the bus we are about to hand to the
    // runtime BEFORE the run starts, so the file captures the whole run. The
    // durable (bounded, FIFO) subscription preserves the order of retained
    // events and is lossless while this writer keeps up; beyond its queue
    // capacity the oldest events are discarded and counted in
    // `DurableHealth::dropped_events` — see
    // `durable_subscriber_sees_broadcast_publishes_in_order` in
    // `concerto-core`.
    let events_writer = match options.events_json.as_deref() {
        Some(path) => match EventsWriter::spawn(
            path.to_path_buf(),
            options.run_id.clone(),
            bus.subscribe_durable(),
        ) {
            Ok(writer) => Some(writer),
            Err(error) => {
                return error_outcome(
                    options.json,
                    mode,
                    options.run_id.as_deref(),
                    &anyhow::anyhow!(
                        "could not open --events-json file '{}': {error}",
                        path.display()
                    ),
                );
            }
        },
        None => None,
    };
    // Keep the bus (and therefore the durable sender) alive until the writer
    // has emitted its terminal line, so the receiver never observes a closed
    // channel before `run_finished`.
    let bus_keepalive = bus.clone();
    let enable_memory =
        options.inspection.is_none() && memory_enabled(options.fast, config.memory.enabled);
    let mut services_builder = ServicesBuilder::new(bus, config, sink);
    if let Some(manager) = session_manager {
        services_builder = services_builder.with_session_manager(manager);
    }
    let services = services_builder.build_for(options.inspection);

    let cancel = CancellationToken::new();
    let request =
        RequestBuilder::new(options.prompt.clone(), options.project.clone(), cancel.clone())
            .with_single_agent(!options.multi_agent)
            .with_files(options.files.clone())
            .with_provider_model(options.provider_id.clone(), options.model.clone())
            .with_memory_enabled(enable_memory)
            .build();

    let mut progress = RunProgress::default();
    let exit = control::supervise(
        runner.run(request, services, &mut progress),
        cancel,
        options.timeout,
        signal,
    )
    .await;
    let stderr = diagnostics(&mut stderr, &denied, &first_action);
    let files = progress.attachments();
    let mut outcome =
        describe_exit(exit, progress, &options, mode, denied.load(Ordering::SeqCst), stderr);
    if !options.files.is_empty() {
        outcome.json["attachments"] = json!(files);
        outcome.report_json["attachments"] = outcome.json["attachments"].clone();
    }

    // Terminal events line on EVERY outcome path, then join so the last line
    // is flushed before the caller returns.
    if let Some(writer) = events_writer {
        writer.finish(outcome.status, outcome.exit_code, outcome.session_id).await;
    }
    drop(bus_keepalive);

    outcome
}

fn describe_exit(
    exit: control::Exit<Result<AgentOutput, OrchestratorError>>,
    progress: RunProgress,
    options: &RunOptions,
    mode: &'static str,
    denied: bool,
    mut stderr: Vec<String>,
) -> RunOutcome {
    let (status, code, message, class, evidence) = match exit {
        control::Exit::Finished(Ok(output)) => {
            let (status, code) = classify(&output, denied);
            let message = output.summary();
            let class = output.provider_error_class.clone();
            (status, code, message, class, RunEvidence::from(output))
        }
        control::Exit::Finished(Err(error @ OrchestratorError::SpendLimit { .. })) => {
            ("blocked", EXIT_BLOCKED, error.to_string(), None, progress.into_evidence())
        }
        control::Exit::Finished(Err(error)) => {
            let message = match &error {
                OrchestratorError::ExecutionRequiredButNoTools => format!(
                    "{error}. For a question use --read-only. For an implementation proposal use --plan."
                ),
                _ => error.to_string(),
            };
            let class = matches!(&error, OrchestratorError::Provider(_))
                .then(|| concerto_core::failures::ClassifiedFailure::from(error).code);
            ("error", EXIT_ERROR, message, class, progress.into_evidence())
        }
        control::Exit::Stopped(stop, settled) => {
            let (status, code, message) = stop.description();
            let evidence = match settled {
                Some(Ok(output)) => RunEvidence::from(output),
                Some(Err(_)) => progress.into_evidence(),
                None => {
                    stderr.push(
                        "Cleanup is unconfirmed. Check the workspace and session before retrying."
                            .into(),
                    );
                    progress.into_evidence()
                }
            };
            (status, code, message, None, evidence)
        }
    };
    if let Some(warning) = evidence.recording_integrity.as_ref().and_then(|health| health.warning())
    {
        if !message.contains(&warning) {
            stderr.push(warning);
        }
    }
    outcome_from(code, status, options, mode, Some(&evidence), class, &message, stderr)
}

/// Append a diagnostic naming the first refused action; leave stderr unchanged
/// otherwise.
fn diagnostics(
    stderr: &mut Vec<String>,
    denied: &Arc<AtomicBool>,
    first_action: &Arc<Mutex<Option<String>>>,
) -> Vec<String> {
    if denied.load(Ordering::SeqCst) {
        let action = first_action
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
            .unwrap_or_else(|| "policy-gated action".to_string());
        stderr.push(format!(
            "denied policy approval for '{action}'. Review the action and project policy before retrying."
        ));
    }
    std::mem::take(stderr)
}

#[allow(clippy::too_many_arguments)]
fn outcome_from(
    exit_code: i32,
    status: &'static str,
    options: &RunOptions,
    mode: &str,
    output: Option<&RunEvidence>,
    provider_error_class: Option<String>,
    message: &str,
    stderr: Vec<String>,
) -> RunOutcome {
    let session_id = output.and_then(|output| output.session_id);
    let json = build_json(
        mode,
        status,
        session_id,
        message,
        output,
        options.run_id.as_deref(),
        provider_error_class.as_deref(),
    );
    let report_json = with_tool_calls(&json, output);
    RunOutcome {
        exit_code,
        json_mode: options.json,
        status,
        message: message.to_string(),
        text_summary: text_summary(session_id, output),
        json,
        report_json,
        session_id,
        stderr,
    }
}

/// Compose the text-mode stderr detail lines: the session id and the
/// changed-file summary. The `status: … (exit N)` line is rendered by [`emit`]
/// from the outcome fields. Printed on every text-mode invocation (success
/// included), so an orchestrator reading stderr always sees them.
fn text_summary(session_id: Option<Ulid>, output: Option<&RunEvidence>) -> Vec<String> {
    let mut lines = vec![format!(
        "session: {}",
        session_id.map(|id| id.to_string()).unwrap_or_else(|| "none".to_string())
    )];
    let files: Vec<String> = output
        .map(|output| output.files_modified.iter().map(|path| path.to_string()).collect())
        .unwrap_or_default();
    if files.is_empty() {
        lines.push("files: 0".to_string());
    } else {
        lines.push(format!("files: {}", files.len()));
        lines.extend(files.into_iter().map(|file| format!("  {file}")));
    }
    lines
}

/// Convert a post-parse failure into a reportable outcome. Under `--json` this
/// yields the same single-object contract as a completed run, with
/// `status:"error"` and exit 1.
fn error_outcome(
    json_mode: bool,
    mode: &str,
    run_id: Option<&str>,
    error: &anyhow::Error,
) -> RunOutcome {
    let message = error.to_string();
    let json = build_json(mode, "error", None, &message, None, run_id, None);
    let report_json = with_tool_calls(&json, None);
    RunOutcome {
        exit_code: EXIT_ERROR,
        json_mode,
        status: "error",
        message,
        text_summary: text_summary(None, None),
        json,
        report_json,
        session_id: None,
        stderr: Vec::new(),
    }
}

/// Map a completed run to its published status and exit code.
///
/// The refusal signal wins over a `Partial`/`Completed` classification: a run
/// whose gated action was denied is not a silent success.
fn classify(output: &AgentOutput, denied: bool) -> (&'static str, i32) {
    if denied {
        return ("awaiting_approval", EXIT_AWAITING_APPROVAL);
    }
    match output.completion_status {
        AgentCompletionStatus::Completed => ("done", EXIT_DONE),
        AgentCompletionStatus::AwaitingUser => ("awaiting_approval", EXIT_AWAITING_APPROVAL),
        AgentCompletionStatus::Partial => {
            let message = output.final_message.as_str();
            if message.starts_with(USER_INPUT_REQUIRED_PREFIX) {
                ("needs_user", EXIT_NEEDS_USER)
            } else if message.starts_with(MAX_CONTINUATION_ROUNDS_PREFIX) {
                ("iteration_cap", EXIT_ITERATION_CAP)
            } else {
                ("blocked", EXIT_BLOCKED)
            }
        }
        // `AgentCompletionStatus` is `#[non_exhaustive]`; treat any future
        // partial-ish state conservatively.
        _ => ("blocked", EXIT_BLOCKED),
    }
}

/// Compose the published JSON object from this invocation's observed evidence.
///
/// `run_id` and `provider_error_class` are always present (`null` when N/A) so
/// the schema is stable across every outcome.
#[allow(clippy::too_many_arguments)]
fn build_json(
    mode: &str,
    status: &str,
    session_id: Option<Ulid>,
    final_message: &str,
    output: Option<&RunEvidence>,
    run_id: Option<&str>,
    provider_error_class: Option<&str>,
) -> Value {
    let (files, tools, tokens_in, tokens_out, cost) = match output {
        Some(output) => (
            Value::Array(
                output.files_modified.iter().map(|path| Value::String(path.to_string())).collect(),
            ),
            output.tool_call_count,
            output.provider_metrics.iter().map(|metric| metric.tokens_in).sum::<u64>(),
            output.provider_metrics.iter().map(|metric| metric.tokens_out).sum::<u64>(),
            output.provider_metrics.iter().fold(0.0, |total, metric| total + metric.cost_usd),
        ),
        None => (Value::Array(Vec::new()), 0, 0, 0, 0.0),
    };
    let recording = output.and_then(|output| output.recording_integrity.as_ref());
    let recording_status = match recording {
        Some(health) if health.is_complete() => "complete",
        Some(_) => "incomplete",
        None => "unknown",
    };
    json!({
        "mode": mode,
        "status": status,
        "session_id": session_id.map(|id| id.to_string()),
        "run_id": run_id,
        "provider_error_class": provider_error_class,
        "verification": output.and_then(|result| result.verification.as_deref()),
        "provider_metrics": output.map(|result| result.provider_metrics.as_slice()).unwrap_or_default(),
        "recording": {
            "status": recording_status,
            "event_log": recording.map(|health| &health.event_log),
            "transcript": recording.map(|health| &health.transcript),
        },
        "final_message": final_message,
        "files_modified": files,
        "tool_call_count": tools,
        "tokens_in": tokens_in,
        "tokens_out": tokens_out,
        "cost_usd": cost,
    })
}

/// The report object: the stdout JSON plus an ordered `tool_calls` array.
///
/// `tool_calls` is populated only for the live single-agent path (the only
/// producer of `AgentOutput::tool_events`), including observed attempts on
/// errors. Multi-agent tool traces are available via
/// `--events-json` instead.
fn with_tool_calls(base: &Value, output: Option<&RunEvidence>) -> Value {
    let mut report = base.clone();
    if let Value::Object(map) = &mut report {
        map.insert("tool_calls".to_string(), tool_calls_json(output));
    }
    report
}

/// Map `AgentOutput::tool_events` to JSON. `failure` embeds the typed
/// `ToolFailure` envelope (`serde`-friendly); `at` is RFC3339 UTC or `null`.
fn tool_calls_json(output: Option<&RunEvidence>) -> Value {
    let events = output.map(|output| output.tool_events.as_slice()).unwrap_or(&[]);
    Value::Array(
        events
            .iter()
            .map(|event| {
                json!({
                    "name": event.tool_name,
                    "operation": event.operation,
                    "path": event.path.as_ref().map(|path| path.to_string()),
                    "success": event.success,
                    "summary": event.summary,
                    "canonical_tool": event.canonical_tool,
                    "canonical_operation": event.canonical_operation,
                    "failure": event
                        .failure
                        .as_ref()
                        .and_then(|failure| serde_json::to_value(failure).ok()),
                    "at": event.at.and_then(fmt_rfc3339),
                    "input_fingerprint": event.input_fingerprint,
                })
            })
            .collect(),
    )
}

/// Format a UTC timestamp as RFC3339; an out-of-range value degrades to `None`
/// rather than panicking.
fn fmt_rfc3339(timestamp: time::OffsetDateTime) -> Option<String> {
    timestamp.format(&Rfc3339).ok()
}

/// Write the outcome to stdout/stderr: JSON stays a single object; diagnostics
/// never contaminate it.
///
/// Text mode prints the final message to stdout and, on stderr, the
/// status/exit line followed by the session/files summary (and any
/// diagnostics). `--json` mode prints only the one JSON object to stdout; even
/// then, diagnostics stay on stderr.
fn emit(outcome: &RunOutcome) {
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    if let Err(error) = write_result(&mut stdout, outcome) {
        // A downstream consumer can close the pipe after reading its result.
        // Preserve the task's exit code and any independently saved report.
        if error.kind() != std::io::ErrorKind::BrokenPipe {
            let _ = writeln!(stderr, "warning: could not write run output: {error}");
        }
    }
    if !outcome.json_mode {
        let _ = writeln!(stderr, "status: {} (exit {})", outcome.status, outcome.exit_code);
        for line in &outcome.text_summary {
            let _ = writeln!(stderr, "{line}");
        }
    }
    for line in &outcome.stderr {
        let _ = writeln!(stderr, "{line}");
    }
}

fn write_result(writer: &mut impl Write, outcome: &RunOutcome) -> std::io::Result<()> {
    if outcome.json_mode {
        writeln!(writer, "{}", outcome.json)?;
    } else {
        writeln!(writer, "{}", outcome.message)?;
    }
    writer.flush()
}

// ── `--events-json` progress writer ─────────────────────────────────────────

/// Terminal payload handed to the events writer at the end of a run.
struct EventsFinish {
    status: &'static str,
    exit_code: i32,
    session_id: Option<Ulid>,
}

/// Live NDJSON progress writer for `--events-json`.
///
/// Owns a spawned task that selects over the durable event stream, a 10s
/// heartbeat interval, and the finish signal. [`EventsWriter::finish`] drains
/// any events still queued before writing the terminal `run_finished` line and
/// joining the task, so the last line is always flushed. Durable delivery is
/// bounded: if this writer falls more than the queue capacity behind, the
/// oldest events are dropped (counted in the bus health snapshot) rather than
/// growing memory without bound.
struct EventsWriter {
    finish_tx: tokio::sync::oneshot::Sender<EventsFinish>,
    handle: tokio::task::JoinHandle<()>,
}

impl EventsWriter {
    /// Replace the output with a private regular file and start streaming.
    fn spawn(
        path: PathBuf,
        run_id: Option<String>,
        receiver: DurableEventReceiver,
    ) -> std::io::Result<Self> {
        let file = outputs::open_events(&path)?;
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
        let handle = tokio::spawn(writer_loop(file, run_id, receiver, finish_rx));
        Ok(Self { finish_tx, handle })
    }

    /// Send the terminal fields and wait for the writer to flush. A dropped
    /// task (panic) is tolerated: the run's outcome must not change because
    /// progress capture failed.
    async fn finish(self, status: &'static str, exit_code: i32, session_id: Option<Ulid>) {
        let _ = self.finish_tx.send(EventsFinish { status, exit_code, session_id });
        if self.handle.await.is_err() {
            let _ = writeln!(
                std::io::stderr(),
                "warning: --events-json writer task ended unexpectedly"
            );
        }
    }
}

/// Writer task body: relay events, heartbeats, and the terminal line as NDJSON.
async fn writer_loop(
    file: std::fs::File,
    run_id: Option<String>,
    mut receiver: DurableEventReceiver,
    mut finish_rx: tokio::sync::oneshot::Receiver<EventsFinish>,
) {
    let mut writer = std::io::BufWriter::new(file);
    let mut seq: u64 = 0;
    let mut observed_dropped: u64 = 0;
    let started = std::time::Instant::now();
    let mut heartbeat = tokio::time::interval(EVENTS_HEARTBEAT_INTERVAL);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // `interval`'s first tick completes immediately; consume it so the first
    // heartbeat fires at 10s, not at t=0.
    heartbeat.tick().await;

    loop {
        tokio::select! {
            maybe_event = receiver.recv() => {
                match maybe_event {
                    Some(event) => {
                        if !write_drop_notice(
                            &mut writer,
                            &mut seq,
                            run_id.as_deref(),
                            &receiver,
                            &mut observed_dropped,
                        ) {
                            return;
                        }
                        seq += 1;
                        let line = event_line(seq, run_id.as_deref(), &event);
                        if !write_line(&mut writer, &line) {
                            return;
                        }
                    }
                    // Bus fully dropped: no more events can arrive, so record
                    // any loss observed so far, then wait for the finish signal
                    // rather than closing without a terminal line. (The caller
                    // keeps the bus alive until `finish`, so this is a
                    // defensive path.)
                    None => {
                        if !write_drop_notice(
                            &mut writer,
                            &mut seq,
                            run_id.as_deref(),
                            &receiver,
                            &mut observed_dropped,
                        ) {
                            return;
                        }
                        if let Ok(finish) = finish_rx.await {
                            seq += 1;
                            let line = finish_line(seq, run_id.as_deref(), &finish);
                            let _ = write_line(&mut writer, &line);
                        }
                        return;
                    }
                }
            }
            _ = heartbeat.tick() => {
                seq += 1;
                let line = json!({
                    "seq": seq,
                    "ts": time::OffsetDateTime::now_utc().format(&Rfc3339).unwrap_or_default(),
                    "run_id": run_id.as_deref(),
                    "event": "heartbeat",
                    "elapsed_ms": started.elapsed().as_millis() as u64,
                });
                if !write_line(&mut writer, &line) {
                    return;
                }
            }
            finish = &mut finish_rx => {
                // Everything still retained from before `runner.run` returned
                // is already queued; drain it so the terminal line is last.
                // (Overflow may already have discarded older events; each such
                // gap is written as an `events_dropped` record before the next
                // event or the terminal line.)
                while let Ok(event) = receiver.try_recv() {
                    if !write_drop_notice(
                        &mut writer,
                        &mut seq,
                        run_id.as_deref(),
                        &receiver,
                        &mut observed_dropped,
                    ) {
                        return;
                    }
                    seq += 1;
                    let line = event_line(seq, run_id.as_deref(), &event);
                    if !write_line(&mut writer, &line) {
                        return;
                    }
                }
                if !write_drop_notice(
                    &mut writer,
                    &mut seq,
                    run_id.as_deref(),
                    &receiver,
                    &mut observed_dropped,
                ) {
                    return;
                }
                let finish = match finish {
                    Ok(finish) => finish,
                    Err(_) => return,
                };
                seq += 1;
                let line = finish_line(seq, run_id.as_deref(), &finish);
                let _ = write_line(&mut writer, &line);
                return;
            }
        }
    }
}

/// Write one `events_dropped` record when the durable receiver's cumulative
/// drop count advances. Returns `false` if the writer stopped.
///
/// The record is written before the next event (or before the terminal line),
/// so consumers can see exactly where the progress trace became incomplete.
/// Sequence numbers stay strictly monotonic; the writer's failure policy is
/// unchanged (a failed write stops capture and never changes the run outcome).
fn write_drop_notice(
    writer: &mut impl Write,
    seq: &mut u64,
    run_id: Option<&str>,
    receiver: &DurableEventReceiver,
    observed_dropped: &mut u64,
) -> bool {
    let current = receiver.dropped_events();
    if current <= *observed_dropped {
        return true;
    }
    *observed_dropped = current;
    *seq += 1;
    let line = json!({
        "seq": *seq,
        "ts": time::OffsetDateTime::now_utc().format(&Rfc3339).unwrap_or_default(),
        "run_id": run_id,
        "event": "events_dropped",
        "dropped": current,
        "capacity": receiver.capacity(),
    });
    write_line(writer, &line)
}

/// One progress line: `{seq, ts, run_id, event: {<EventKind>: {...}}}`.
fn event_line(seq: u64, run_id: Option<&str>, event: &Event) -> Value {
    // `EventKind` is externally tagged, so this yields `{"<Variant>": {...}}`.
    let kind = serde_json::to_value(&event.kind)
        .unwrap_or_else(|_| Value::String("<unserializable event>".to_string()));
    json!({
        "seq": seq,
        "ts": event.timestamp.format(&Rfc3339).unwrap_or_default(),
        "run_id": run_id,
        "event": kind,
    })
}

/// The terminal line written on every outcome path.
fn finish_line(seq: u64, run_id: Option<&str>, finish: &EventsFinish) -> Value {
    json!({
        "seq": seq,
        "ts": time::OffsetDateTime::now_utc().format(&Rfc3339).unwrap_or_default(),
        "run_id": run_id,
        "event": "run_finished",
        "status": finish.status,
        "exit_code": finish.exit_code,
        "session_id": finish.session_id.map(|id| id.to_string()),
    })
}

/// Serialize one JSON object per line and flush immediately (kill-safe partial
/// capture). Returns `false` once writing fails, so the writer stops.
fn write_line(writer: &mut impl Write, value: &Value) -> bool {
    if writeln!(writer, "{value}").is_err() || writer.flush().is_err() {
        let _ = writeln!(
            std::io::stderr(),
            "warning: could not write --events-json progress. Stopping capture."
        );
        return false;
    }
    true
}

// ── `--report-path` ────────────────────────────────────────────────────────

/// Write the extended report at the run choke point. A write failure is a
/// stderr warning only: the exit code is unaffected, matching the guarantee
/// level of the stdout object.
fn write_report_if_requested(report: Option<&outputs::Report>, outcome: &RunOutcome) {
    let Some(report) = report else {
        return;
    };
    if let Err(error) = report.write(&outcome.report_json) {
        let _ = writeln!(
            std::io::stderr(),
            "warning: could not write --report-path '{}': {error}",
            report.path().display()
        );
    }
}

// ── Tests ──────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    use concerto_core::error::ProviderError;
    use concerto_core::policy::SimplePolicyEngine;
    use concerto_core::traits::memory::{MemoryStore, NullMemoryStore};
    use concerto_core::traits::policy::AuditLog;
    use concerto_core::traits::provider::{CompletionStream, LlmProvider};
    use concerto_core::types::{
        AgentTask, CompletionChunk, CompletionRequest, TaskId, TokenBudget, ToolCall, ToolRegistry,
    };
    use concerto_core::PolicyPresets;
    use concerto_eval::EvalEngine;
    use concerto_orchestrator::agent_loop::AgentLoop;
    use concerto_orchestrator::prompts::PromptBuilder;
    use concerto_sessions::SqliteSessionStore;
    use concerto_tools::filesystem::FilesystemTool;
    use concerto_tools::shell::ShellTool;
    use std::collections::VecDeque;
    use tempfile::TempDir;

    /// One pre-scripted provider response.
    #[derive(Clone)]
    enum TestResponse {
        Text(String),
        ToolCall(ToolCall),
        Done,
    }

    /// A minimal scripted `LlmProvider` local to this crate's tests. The shared
    /// `concerto_providers::testing::ScriptedProvider` is `#[cfg(test)]`-gated
    /// inside the providers crate (`providers/src/lib.rs`), so it is not
    /// exported to a dependent crate's test build; this fake stands in for it.
    /// Responses are consumed once, so successive completion calls model a real
    /// multi-turn conversation.
    struct TestProvider {
        responses: Mutex<VecDeque<TestResponse>>,
    }

    impl TestProvider {
        fn text(text: &str) -> Self {
            Self {
                responses: Mutex::new(VecDeque::from(vec![
                    TestResponse::Text(text.to_string()),
                    TestResponse::Done,
                ])),
            }
        }

        fn tool_call(name: &str, arguments: Value) -> Self {
            Self {
                responses: Mutex::new(VecDeque::from(vec![
                    TestResponse::ToolCall(ToolCall {
                        id: "call_test".to_string(),
                        name: name.to_string(),
                        arguments,
                        ..Default::default()
                    }),
                    TestResponse::Done,
                ])),
            }
        }
    }

    #[async_trait::async_trait]
    impl LlmProvider for TestProvider {
        fn provider_name(&self) -> &'static str {
            "test"
        }

        fn context_capacity(&self, _model: &str) -> TokenBudget {
            TokenBudget::new(128_000, 4_096)
        }

        fn approximate_cost(&self, _tokens_in: u64, _tokens_out: u64) -> f64 {
            0.0
        }

        async fn stream_completion(
            &self,
            _request: CompletionRequest,
            _cancel: CancellationToken,
        ) -> Result<CompletionStream, ProviderError> {
            // Drain this turn's scripted responses; later turns see an empty
            // queue and emit only a terminal chunk.
            let drained: Vec<TestResponse> = {
                let mut guard = self.responses.lock().unwrap_or_else(|error| error.into_inner());
                std::mem::take(&mut *guard).into_iter().collect()
            };
            let mut script: Vec<TestResponse> = drained;
            if !script.iter().any(|response| matches!(response, TestResponse::Done)) {
                script.push(TestResponse::Done);
            }
            let stream = futures::stream::iter(script.into_iter().map(|response| {
                Ok(match response {
                    TestResponse::Text(delta) => CompletionChunk {
                        gemini_replay: None,
                        delta,
                        reasoning: None,
                        tool_call: None,
                        is_final: false,
                        usage: None,
                    },
                    TestResponse::ToolCall(tool_call) => CompletionChunk {
                        gemini_replay: None,
                        delta: String::new(),
                        reasoning: None,
                        tool_call: Some(tool_call),
                        is_final: false,
                        usage: None,
                    },
                    TestResponse::Done => CompletionChunk {
                        gemini_replay: None,
                        delta: String::new(),
                        reasoning: None,
                        tool_call: None,
                        is_final: true,
                        usage: None,
                    },
                })
            }));
            Ok(Box::pin(stream))
        }
    }

    async fn in_memory_manager() -> (Arc<ProjectSessionManager>, Arc<dyn AuditLog>) {
        let store = Arc::new(
            SqliteSessionStore::connect_in_memory().await.expect("in-memory session store"),
        );
        let audit: Arc<dyn AuditLog> = store.audit_sink();
        let manager = Arc::new(ProjectSessionManager::from_store(store));
        (manager, audit)
    }

    /// Deterministic runner: the real tool/policy/agent-loop stack with a
    /// scripted provider. It uses the approval sink the CLI installed in
    /// `services`, so deny/auto behavior is exercised for real.
    struct ScriptedRunner {
        provider: Arc<dyn LlmProvider>,
        audit: Arc<dyn AuditLog>,
    }

    impl AgentRunner for ScriptedRunner {
        fn run<'a>(
            &'a self,
            request: AgentRunRequest,
            services: SharedServices,
            _progress: &'a mut RunProgress,
        ) -> BoxFuture<'a, Result<AgentOutput, OrchestratorError>> {
            Box::pin(async move {
                let project = request.project_dir.clone();
                let project_utf8 = camino::Utf8PathBuf::from_path_buf(project.clone())
                    .map_err(|_| OrchestratorError::AgentLoopError("non-UTF-8 project".into()))?;
                let manager = services.session_manager.clone().ok_or_else(|| {
                    OrchestratorError::AgentLoopError("test runner needs a session manager".into())
                })?;
                let session = manager
                    .get_or_create_active_session(
                        &project_utf8,
                        self.provider.provider_name(),
                        "scripted",
                        CancellationToken::new(),
                    )
                    .await
                    .map_err(|error| OrchestratorError::AgentLoopError(error.to_string()))?;

                let mut registry = ToolRegistry::default();
                registry.register(Box::new(FilesystemTool::new(project_utf8)));
                registry.register(Box::new(ShellTool::new()));
                let registry = Arc::new(registry);
                let policy = Arc::new(SimplePolicyEngine::new(
                    PolicyPresets::default_rules(),
                    self.audit.clone(),
                ));
                let executor = Arc::new(
                    concerto_core::executor::ToolExecutor::new(registry, policy)
                        .with_approval_sink(services.approval_sink.clone()),
                );
                let memory: Arc<dyn MemoryStore> = Arc::new(NullMemoryStore);
                let undo = Arc::new(std::sync::Mutex::new(concerto_tools::undo::UndoManager::new(
                    project.as_path(),
                )));
                let eval_engine = EvalEngine::new(&project);
                let prompt_builder = PromptBuilder::new(concerto_core::types::SYSTEM_PROMPT_BUILD);
                let mut agent_loop = AgentLoop::with_project_root(
                    services.bus.clone(),
                    services.approval_sink.clone(),
                    self.provider.clone(),
                    executor,
                    memory,
                    undo,
                    eval_engine,
                    prompt_builder,
                    10,
                    false,
                    project,
                    None,
                );
                let task = AgentTask::new(session.session_id, request.input.clone());
                agent_loop.run(task, request.cancel_token.clone()).await
            })
        }
    }

    /// Runner that parks until cancelled — drives the wall-clock timeout path.
    struct HangingRunner;

    impl AgentRunner for HangingRunner {
        fn run<'a>(
            &'a self,
            request: AgentRunRequest,
            _services: SharedServices,
            _progress: &'a mut RunProgress,
        ) -> BoxFuture<'a, Result<AgentOutput, OrchestratorError>> {
            Box::pin(async move {
                request.cancel_token.cancelled().await;
                Err(OrchestratorError::AgentLoopError("cancelled".into()))
            })
        }
    }

    /// Runner returning a canned [`AgentOutput`] — lets the pure outcome
    /// composition (text summary, JSON) be asserted without a real agent loop.
    struct StaticRunner {
        output: AgentOutput,
    }

    impl AgentRunner for StaticRunner {
        fn run<'a>(
            &'a self,
            _request: AgentRunRequest,
            _services: SharedServices,
            _progress: &'a mut RunProgress,
        ) -> BoxFuture<'a, Result<AgentOutput, OrchestratorError>> {
            let output = self.output.clone();
            Box::pin(async move { Ok(output) })
        }
    }

    /// Runner returning a provider error — drives the classified failure path
    /// that populates `provider_error_class` in the JSON/report.
    struct FailingRunner;

    impl AgentRunner for FailingRunner {
        fn run<'a>(
            &'a self,
            _request: AgentRunRequest,
            _services: SharedServices,
            _progress: &'a mut RunProgress,
        ) -> BoxFuture<'a, Result<AgentOutput, OrchestratorError>> {
            Box::pin(async move { Err(OrchestratorError::Provider(ProviderError::AuthFailure)) })
        }
    }

    fn options(project: &Path, prompt: &str, json: bool) -> RunOptions {
        RunOptions {
            prompt: prompt.to_string(),
            files: Vec::new(),
            project: project.to_path_buf(),
            session: SessionSelection::ProjectDefault,
            provider_id: None,
            model: None,
            multi_agent: false,
            inspection: None,
            fast: false,
            json,
            approvals: ApprovalMode::Deny,
            timeout: None,
            run_id: None,
            events_json: None,
        }
    }

    #[tokio::test]
    async fn completed_run_reports_done_with_session_id() {
        let dir = TempDir::new().expect("tempdir");
        let (manager, audit) = in_memory_manager().await;
        let runner: Arc<dyn AgentRunner> = Arc::new(ScriptedRunner {
            provider: Arc::new(TestProvider::text("hello from the agent")),
            audit,
        });
        let outcome = execute_with_runner(
            options(dir.path(), "say hello", true),
            runner,
            AppConfig::default(),
            Some(manager),
        )
        .await;
        assert_eq!(outcome.exit_code, EXIT_DONE, "message: {}", outcome.message);
        assert_eq!(outcome.status, "done", "message: {}", outcome.message);
        assert_eq!(outcome.json["status"], "done");
        assert!(
            outcome.json["session_id"].is_string(),
            "completed run must publish a session id: {}",
            outcome.json
        );
        assert_eq!(outcome.json["mode"], "single");
        assert!(
            outcome.json["final_message"].as_str().is_some_and(|m| m.contains("hello")),
            "final message missing: {}",
            outcome.json
        );
    }

    #[tokio::test]
    async fn denied_gated_action_reports_awaiting_approval() {
        let dir = TempDir::new().expect("tempdir");
        let (manager, audit) = in_memory_manager().await;
        // `filesystem` `delete` is a Consequential action, so even the
        // single-agent loop's orchestrator-authority path keeps it under the
        // approval gate — exactly the class the non-interactive sink must deny.
        let provider = TestProvider::tool_call(
            "filesystem",
            json!({"operation": "delete", "path": "out.txt"}),
        );
        let runner: Arc<dyn AgentRunner> =
            Arc::new(ScriptedRunner { provider: Arc::new(provider), audit });
        let outcome = execute_with_runner(
            options(dir.path(), "delete a file", true),
            runner,
            AppConfig::default(),
            Some(manager),
        )
        .await;
        assert_eq!(outcome.exit_code, EXIT_AWAITING_APPROVAL, "message: {}", outcome.message);
        assert_eq!(outcome.status, "awaiting_approval", "message: {}", outcome.message);
        assert_eq!(outcome.json["status"], "awaiting_approval");
        assert!(
            outcome.stderr.iter().any(|line| line.contains("denied policy approval")),
            "expected a refusal diagnostic: {:?}",
            outcome.stderr
        );
    }

    #[tokio::test]
    async fn auto_approvals_permits_the_gated_action() {
        let dir = TempDir::new().expect("tempdir");
        let (manager, audit) = in_memory_manager().await;
        let provider = TestProvider::tool_call(
            "filesystem",
            json!({"operation": "delete", "path": "out.txt"}),
        );
        let runner: Arc<dyn AgentRunner> =
            Arc::new(ScriptedRunner { provider: Arc::new(provider), audit });
        let mut opts = options(dir.path(), "delete a file", true);
        opts.approvals = ApprovalMode::Auto;
        let outcome = execute_with_runner(opts, runner, AppConfig::default(), Some(manager)).await;
        // The action was permitted, so the run must not surface as
        // awaiting_approval; it may still be blocked/partial for other reasons.
        assert_ne!(outcome.status, "awaiting_approval");
        assert!(
            outcome.stderr.iter().any(|line| line.contains("--approvals auto")),
            "expected the auto-approval warning: {:?}",
            outcome.stderr
        );
        assert!(
            outcome.stderr.iter().all(|line| !line.contains("denied policy approval")),
            "auto mode must not record a refusal: {:?}",
            outcome.stderr
        );
    }

    #[tokio::test]
    async fn wall_clock_timeout_reports_timeout_exit_6() {
        let dir = TempDir::new().expect("tempdir");
        let (manager, _audit) = in_memory_manager().await;
        let mut opts = options(dir.path(), "hang", true);
        opts.timeout = Some(Duration::from_millis(50));
        let outcome =
            execute_with_runner(opts, Arc::new(HangingRunner), AppConfig::default(), Some(manager))
                .await;
        assert_eq!(outcome.exit_code, EXIT_TIMEOUT);
        assert_eq!(outcome.status, "timeout");
        assert_eq!(outcome.json["status"], "timeout");
    }

    #[test]
    fn parse_rejects_unknown_option() {
        let error = parse_run_args(&["--nope".to_string()], None).expect_err("must reject");
        assert!(error.to_string().contains("unknown option"));
    }

    #[test]
    fn parse_rejects_nonexistent_project_directory() {
        // M3: the `-p` fast path must validate like the interactive path.
        let error = parse_run_args(
            &[
                "--project".to_string(),
                "/definitely/does/not/exist/xyz-12345".to_string(),
                "hi".to_string(),
            ],
            None,
        )
        .expect_err("nonexistent project must fail fast");
        assert!(error.to_string().contains("does not exist"), "{error}");
    }

    #[test]
    fn parse_rejects_zero_timeout() {
        let error = parse_run_args(&["--timeout".to_string(), "0".to_string()], None)
            .expect_err("zero timeout must be rejected");
        assert!(error.to_string().contains("greater than 0"), "{error}");
    }

    #[test]
    fn resolve_prompt_rejects_empty_input() {
        // m1: empty/whitespace-only prompts are rejected on both paths, and a
        // TTY stdin is still refused.
        assert!(resolve_prompt_from(&PromptSpec::Stdin, &b""[..], false).is_err());
        assert!(resolve_prompt_from(&PromptSpec::Stdin, &b"   \n\t"[..], false).is_err());
        assert!(resolve_prompt_from(&PromptSpec::Stdin, &b"x"[..], true).is_err());
        assert!(
            resolve_prompt_from(&PromptSpec::Literal("   ".to_string()), &b""[..], false).is_err()
        );
        let ok =
            resolve_prompt_from(&PromptSpec::Stdin, &b"hello\n"[..], false).expect("non-empty");
        assert_eq!(ok, "hello\n");
    }

    #[test]
    fn error_outcome_is_json_parseable_and_exits_one() {
        // M2: post-parse failures must still emit a full JSON object under
        // `--json`, so an external caller never sees empty stdout.
        let error = anyhow::anyhow!("no LLM provider configured");
        let outcome = error_outcome(true, "single", None, &error);
        assert_eq!(outcome.exit_code, EXIT_ERROR);
        assert_eq!(outcome.status, "error");
        assert_eq!(outcome.json["status"], "error");
        assert_eq!(outcome.json["mode"], "single");
        assert_eq!(outcome.json["session_id"], Value::Null);
        for key in [
            "mode",
            "status",
            "session_id",
            "run_id",
            "provider_error_class",
            "final_message",
            "files_modified",
            "tool_call_count",
            "tokens_in",
            "tokens_out",
            "cost_usd",
        ] {
            assert!(outcome.json.get(key).is_some(), "missing key {key}: {}", outcome.json);
        }
        // Schema stability: both new keys are present-but-null on the error path.
        assert_eq!(outcome.json["run_id"], Value::Null);
        assert_eq!(outcome.json["provider_error_class"], Value::Null);
        assert_eq!(outcome.report_json["tool_calls"], json!([]));
        assert_eq!(outcome.json["recording"]["status"], "unknown");
        assert_eq!(outcome.json.get("verification"), Some(&Value::Null));
        assert!(
            outcome.json["final_message"].as_str().is_some_and(|m| m.contains("no LLM provider")),
            "error message missing: {}",
            outcome.json
        );
    }

    #[tokio::test]
    async fn recording_integrity_is_independent_of_task_completion_in_json_and_report() {
        use concerto_core::recording::{RecorderKind, RecorderOutcome, RecordingIntegrity};
        for dropped in [0, 7] {
            let directory = TempDir::new().unwrap();
            let (manager, _audit) = in_memory_manager().await;
            let mut output = sample_partial();
            output.completion_status = AgentCompletionStatus::Completed;
            output.final_message = "all done".into();
            output.recording_integrity = Some(RecordingIntegrity {
                event_log: RecorderOutcome {
                    recording_id: Ulid::new(),
                    recorder: RecorderKind::EventLog,
                    dropped_events: dropped,
                    failed_writes: 0,
                    recorder_failed: false,
                    report_persisted: true,
                },
                transcript: RecorderOutcome {
                    recording_id: Ulid::new(),
                    recorder: RecorderKind::Transcript,
                    dropped_events: 0,
                    failed_writes: 0,
                    recorder_failed: false,
                    report_persisted: true,
                },
            });
            let outcome = execute_with_runner(
                options(directory.path(), "do it", true),
                Arc::new(StaticRunner { output }),
                AppConfig::default(),
                Some(manager),
            )
            .await;
            assert_eq!(outcome.status, "done");
            assert_eq!(outcome.exit_code, EXIT_DONE);
            assert_eq!(
                outcome.json["recording"]["status"],
                if dropped == 0 { "complete" } else { "incomplete" }
            );
            assert_eq!(outcome.json["recording"]["event_log"]["dropped_events"], dropped);
            assert_eq!(outcome.report_json["recording"], outcome.json["recording"]);
            assert_eq!(outcome.message.contains("Recording incomplete"), dropped > 0);
        }
    }

    #[tokio::test]
    async fn text_mode_summary_includes_status_session_and_files() {
        // M1: text mode always reports status/session/files on stderr.
        let dir = TempDir::new().expect("tempdir");
        let (manager, _audit) = in_memory_manager().await;
        let mut output = sample_partial();
        output.completion_status = AgentCompletionStatus::Completed;
        output.final_message = "all done".to_string();
        output.files_modified =
            vec![camino::Utf8PathBuf::from("src/a.rs"), camino::Utf8PathBuf::from("src/b.rs")];
        let session_id = output.session_id;
        let outcome = execute_with_runner(
            options(dir.path(), "do it", false),
            Arc::new(StaticRunner { output }),
            AppConfig::default(),
            Some(manager),
        )
        .await;
        assert!(!outcome.json_mode);
        assert_eq!(outcome.exit_code, EXIT_DONE);
        assert_eq!(outcome.status, "done");
        let joined = outcome.text_summary.join("\n");
        assert!(joined.contains(&format!("session: {session_id}")), "{joined}");
        assert!(joined.contains("files: 2"), "{joined}");
        assert!(joined.contains("src/a.rs"), "{joined}");
        assert!(joined.contains("src/b.rs"), "{joined}");
    }

    #[test]
    fn parse_reads_all_flags() {
        let dir = TempDir::new().expect("tempdir");
        let args = vec![
            "do".to_string(),
            "the".to_string(),
            "thing".to_string(),
            "--multi-agent".to_string(),
            "--fast".to_string(),
            "--json".to_string(),
            "--approvals".to_string(),
            "auto".to_string(),
            "--timeout".to_string(),
            "30".to_string(),
        ];
        let ParsedRun::Options(request) = parse_run_args(&args, Some(dir.path())).expect("parse")
        else {
            panic!("expected options");
        };
        assert_eq!(request.prompt, PromptSpec::Literal("do the thing".to_string()));
        assert!(request.multi_agent);
        assert!(request.fast);
        assert!(request.json);
        assert_eq!(request.approvals, ApprovalMode::Auto);
        assert_eq!(request.timeout, Some(Duration::from_secs(30)));
        assert!(request.project.is_dir(), "project must resolve to a real directory");
    }

    #[test]
    fn inspection_modes_reject_ambiguous_or_acting_flags_in_any_order() {
        let dir = TempDir::new().unwrap();
        let parse = |args: &[&str]| {
            let args = args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            parse_run_args(&args, Some(dir.path()))
        };
        for (flag, expected) in
            [("--read-only", InspectionMode::ReadOnly), ("--plan", InspectionMode::Plan)]
        {
            let ParsedRun::Options(request) =
                parse(&[flag, "--new", "--approvals", "deny", "Explain"]).unwrap()
            else {
                panic!("inspection should be executable")
            };
            assert_eq!(request.inspection, Some(expected));
            for other in ["--read-only", "--plan", "--multi-agent", "-m"] {
                assert!(parse(&[other, flag]).is_err());
                assert!(parse(&[flag, other]).is_err());
            }
            assert!(parse(&[flag, "--approvals", "auto"]).is_err());
            assert!(parse(&["--approvals", "auto", flag]).is_err());
        }
    }

    #[test]
    fn run_model_and_provider_require_one_unambiguous_value_each() {
        let dir = TempDir::new().unwrap();
        let parse = |args: &[&str]| {
            let args = args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            parse_run_args(&args, Some(dir.path()))
        };
        let ParsedRun::Options(request) =
            parse(&["--model", " x/y ", "task", "--provider", "api"]).unwrap()
        else {
            panic!("expected a request")
        };
        assert_eq!(request.provider_id.as_deref(), Some("api"));
        assert_eq!(request.model.as_deref(), Some("x/y"));
        assert_eq!(request.prompt, PromptSpec::Literal("task".into()));
        for flag in ["--provider", "--model"] {
            for value in ["", " ", "--json", "name\ninjection", " -"] {
                assert!(parse(&[flag, value]).is_err());
            }
            assert!(parse(&[flag]).is_err());
            assert!(parse(&[flag, "one", flag, "two"]).is_err());
        }
    }

    #[test]
    fn attachment_flags_are_repeatable_bounded_and_reject_duplicates() {
        let dir = TempDir::new().unwrap();
        let parse = |args: &[&str]| {
            let args = args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            parse_run_args(&args, Some(dir.path()))
        };
        for bad in [
            "--file",
            "--file --json",
            "--file ./notes#L2 --file notes#L2-L2 task",
            "--file a --file b --file c --file d --file e --file f --file g --file h --file i task",
        ] {
            assert!(parse(&bad.split_whitespace().collect::<Vec<_>>()).is_err(), "{bad}");
        }
        let ParsedRun::Options(request) = parse(&[
            "--file",
            "notes #1.md#L1",
            "--file",
            "notes #1.md#L2",
            "--",
            "--file",
            "examples",
        ])
        .unwrap() else {
            panic!()
        };
        assert_eq!(request.files.len(), 2);
        assert_eq!(request.files[0].path(), Path::new("notes #1.md"));
        assert_eq!(request.prompt, PromptSpec::Literal("--file examples".into()));
    }

    #[test]
    fn run_session_choice_is_explicit_and_unique() {
        let dir = TempDir::new().unwrap();
        let parse = |args: &[&str]| {
            let args = args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            parse_run_args(&args, Some(dir.path()))
        };
        let id = Ulid::new();
        let id_text = id.to_string();
        for (args, selection) in [
            (vec!["task"], SessionSelection::ProjectDefault),
            (vec!["--new", "task"], SessionSelection::New),
            (vec!["--resume", "active", "task"], SessionSelection::Active),
            (vec!["task", "--resume", &id_text], SessionSelection::Resume(id)),
        ] {
            let ParsedRun::Options(request) = parse(&args).unwrap() else { panic!() };
            assert_eq!(request.session, selection);
            assert_eq!(request.prompt, PromptSpec::Literal("task".into()));
        }
        for bad in [
            "--resume",
            "--resume invalid",
            "--resume --json",
            "--resume active --new",
            "--new --resume active",
            "--resume active --resume active",
            "--new --new",
            "--project --new",
        ] {
            assert!(parse(&bad.split_whitespace().collect::<Vec<_>>()).is_err(), "{bad}");
        }
        let ParsedRun::Options(request) = parse(&["--new", "--", "--resume", "active"]).unwrap()
        else {
            panic!()
        };
        assert_eq!(request.session, SessionSelection::New);
        assert_eq!(request.prompt, PromptSpec::Literal("--resume active".into()));
    }

    #[test]
    fn parse_without_prompt_reads_stdin() {
        let dir = TempDir::new().expect("tempdir");
        let ParsedRun::Options(request) =
            parse_run_args(&["-".to_string()], Some(dir.path())).expect("parse")
        else {
            panic!("expected options");
        };
        assert_eq!(request.prompt, PromptSpec::Stdin);
    }

    #[test]
    fn parse_help_short_circuits() {
        assert!(matches!(
            parse_run_args(&["--help".to_string()], None).expect("parse"),
            ParsedRun::Help
        ));
    }

    #[test]
    fn classify_maps_partial_message_prefixes() {
        // Built from the shared producer constants so classifier and producer
        // cannot drift apart.
        let mut output = sample_partial();
        output.final_message = format!("{USER_INPUT_REQUIRED_PREFIX} which file?");
        assert_eq!(classify(&output, false), ("needs_user", EXIT_NEEDS_USER));

        output.final_message = format!("{MAX_CONTINUATION_ROUNDS_PREFIX} (3).");
        assert_eq!(classify(&output, false), ("iteration_cap", EXIT_ITERATION_CAP));

        output.final_message = "Blocked: no file changes".into();
        assert_eq!(classify(&output, false), ("blocked", EXIT_BLOCKED));

        assert_eq!(classify(&output, true), ("awaiting_approval", EXIT_AWAITING_APPROVAL));
    }

    fn read_ndjson(path: &Path) -> Vec<Value> {
        let text = std::fs::read_to_string(path).expect("events file");
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).expect("each events line is a JSON object"))
            .collect()
    }

    #[test]
    fn parse_reads_observability_flags() {
        let dir = TempDir::new().expect("tempdir");
        let args = vec![
            "hi".to_string(),
            "--run-id".to_string(),
            " nightly-42 ".to_string(),
            "--events-json".to_string(),
            "/tmp/events.ndjson".to_string(),
            "--report-path".to_string(),
            "/tmp/report.json".to_string(),
        ];
        let ParsedRun::Options(request) = parse_run_args(&args, Some(dir.path())).expect("parse")
        else {
            panic!("expected options");
        };
        // `--run-id` is trimmed before it is echoed.
        assert_eq!(request.run_id.as_deref(), Some("nightly-42"));
        assert_eq!(request.events_json.as_deref(), Some(Path::new("/tmp/events.ndjson")));
        assert_eq!(request.report_path.as_deref(), Some(Path::new("/tmp/report.json")));
    }

    #[test]
    fn parse_rejects_invalid_run_id() {
        for bad in ["", "   ", "has\nnewline", "\u{7}"] {
            let args = vec!["--run-id".to_string(), bad.to_string()];
            assert!(parse_run_args(&args, None).is_err(), "must reject run-id {bad:?}");
        }
        let dir = TempDir::new().expect("tempdir");
        let too_long = "x".repeat(RUN_ID_MAX_CHARS + 1);
        assert!(parse_run_args(&["--run-id".to_string(), too_long], Some(dir.path())).is_err());
        let at_limit = "x".repeat(RUN_ID_MAX_CHARS);
        assert!(parse_run_args(&["--run-id".to_string(), at_limit], Some(dir.path())).is_ok());
    }

    #[test]
    fn parse_requires_values_for_observability_flags() {
        for flag in ["--run-id", "--events-json", "--report-path"] {
            let error =
                parse_run_args(&[flag.to_string()], None).expect_err("must require a value");
            assert!(error.to_string().contains("requires"), "{flag}: {error}");
        }
    }

    #[test]
    fn duplicate_export_paths_are_rejected_instead_of_silently_replacing_a_choice() {
        for flag in ["--events-json", "--report-path"] {
            let args = [flag, "first", flag, "second", "task"].map(str::to_owned);
            let error = parse_run_args(&args, None).unwrap_err();
            assert!(error.to_string().contains("only once"));
        }
    }

    #[test]
    fn result_writer_reports_a_broken_pipe_without_panicking() {
        struct Closed;
        impl std::io::Write for Closed {
            fn write(&mut self, _buffer: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        for json in [true, false] {
            let outcome = error_outcome(json, "single", None, &anyhow::anyhow!("unavailable"));
            assert_eq!(
                write_result(&mut Closed, &outcome).unwrap_err().kind(),
                std::io::ErrorKind::BrokenPipe
            );
        }
    }

    #[test]
    fn parse_rejects_stdout_for_events_json() {
        let error = parse_run_args(&["--events-json".to_string(), "-".to_string()], None)
            .expect_err("'-' must be rejected");
        assert!(error.to_string().contains("not allowed"), "{error}");
    }

    #[test]
    fn parse_rejects_mid_form_missing_value() {
        // A missing value must not silently swallow the NEXT flag as its value
        // (e.g. `--events-json --json hi` must not create a file named `--json`
        // or drop back to text mode).
        for flag in ["--run-id", "--events-json", "--report-path"] {
            let args = vec![flag.to_string(), "--json".to_string(), "hi".to_string()];
            let error = parse_run_args(&args, None).expect_err("must not swallow the next flag");
            assert!(error.to_string().contains("requires"), "{flag}: {error}");
        }
        // A bare `-` is a pathological value for all three and is rejected
        // consistently (`--events-json` keeps its dedicated stdout message).
        for flag in ["--run-id", "--events-json", "--report-path"] {
            let args = vec![flag.to_string(), "-".to_string()];
            assert!(parse_run_args(&args, None).is_err(), "{flag} must reject '-'");
        }
    }

    #[tokio::test]
    async fn events_json_captures_progress_and_terminal_done() {
        let dir = TempDir::new().expect("tempdir");
        let events_path = dir.path().join("events.ndjson");
        let (manager, audit) = in_memory_manager().await;
        let provider = TestProvider::tool_call(
            "filesystem",
            json!({"operation": "write", "path": "out.txt", "content": "hi"}),
        );
        let runner: Arc<dyn AgentRunner> =
            Arc::new(ScriptedRunner { provider: Arc::new(provider), audit });
        let mut opts = options(dir.path(), "write a file", true);
        opts.run_id = Some("run-abc".to_string());
        opts.events_json = Some(events_path.clone());
        let outcome = execute_with_runner(opts, runner, AppConfig::default(), Some(manager)).await;
        assert_eq!(outcome.status, "done", "message: {}", outcome.message);

        let lines = read_ndjson(&events_path);
        assert!(lines.len() >= 3, "expected progress lines: {lines:?}");
        // `seq` is strictly monotonic from 1 and `run_id` is echoed on every line.
        for (index, line) in lines.iter().enumerate() {
            assert_eq!(line["seq"].as_u64(), Some(index as u64 + 1), "{line}");
            assert_eq!(line["run_id"], json!("run-abc"), "{line}");
            assert!(line["ts"].is_string(), "{line}");
        }
        let events: Vec<&Value> = lines.iter().map(|line| &line["event"]).collect();
        assert!(
            events.iter().any(|event| event.get("ToolExecutionStarted").is_some()),
            "missing ToolExecutionStarted: {lines:?}"
        );
        assert!(
            events.iter().any(|event| event.get("ToolExecutionFinished").is_some()),
            "missing ToolExecutionFinished: {lines:?}"
        );
        let last = lines.last().expect("terminal line");
        assert_eq!(last["event"], json!("run_finished"));
        assert_eq!(last["status"], json!("done"));
        assert_eq!(last["exit_code"], json!(EXIT_DONE));
        assert!(last["session_id"].is_string(), "{last}");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&events_path).expect("metadata").permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "events file must be private");
        }
    }

    #[tokio::test]
    async fn events_json_reports_durable_queue_drops_before_terminal_line() {
        let dir = TempDir::new().expect("tempdir");
        let events_path = dir.path().join("events.ndjson");
        let bus = EventBus::new(1);
        let mut receiver = bus.subscribe_durable();
        let capacity = receiver.capacity();
        let session_id = Ulid::new();
        let correlation_id = Ulid::new();

        // Force overflow at the real default bound: the core test-only
        // capacity constructor is not reachable from this crate.
        for _ in 0..=capacity {
            bus.publish(Event::new(
                session_id,
                correlation_id,
                concerto_core::event::EventKind::SessionSaved,
            ))
            .expect("publish");
        }
        // Drain the retained events so the writer test file stays small; the
        // cumulative drop count survives draining by contract.
        while receiver.try_recv().is_ok() {}
        assert_eq!(receiver.dropped_events(), 1);

        let writer =
            EventsWriter::spawn(events_path.clone(), Some("run-drops".to_string()), receiver)
                .expect("spawn writer");
        bus.publish(Event::new(
            session_id,
            correlation_id,
            concerto_core::event::EventKind::SessionSaved,
        ))
        .expect("publish");
        writer.finish("done", EXIT_DONE, Some(session_id)).await;
        drop(bus);

        let lines = read_ndjson(&events_path);
        assert_eq!(lines.len(), 3, "drop notice + one event + terminal: {lines:?}");
        assert_eq!(lines[0]["event"], json!("events_dropped"), "{lines:?}");
        assert_eq!(lines[0]["dropped"], json!(1));
        assert_eq!(lines[0]["capacity"], json!(capacity as u64));
        assert_eq!(lines[1]["event"], json!("SessionSaved"), "{lines:?}");
        assert_eq!(lines[2]["event"], json!("run_finished"), "{lines:?}");
        for (index, line) in lines.iter().enumerate() {
            assert_eq!(line["seq"].as_u64(), Some(index as u64 + 1), "{line}");
            assert_eq!(line["run_id"], json!("run-drops"), "{line}");
        }
    }

    #[tokio::test]
    async fn events_json_terminal_line_on_timeout() {
        let dir = TempDir::new().expect("tempdir");
        let events_path = dir.path().join("events.ndjson");
        let (manager, _audit) = in_memory_manager().await;
        let mut opts = options(dir.path(), "hang", true);
        opts.timeout = Some(Duration::from_millis(50));
        opts.events_json = Some(events_path.clone());
        let outcome =
            execute_with_runner(opts, Arc::new(HangingRunner), AppConfig::default(), Some(manager))
                .await;
        assert_eq!(outcome.status, "timeout");
        let lines = read_ndjson(&events_path);
        let last = lines.last().expect("terminal line");
        assert_eq!(last["event"], json!("run_finished"));
        assert_eq!(last["status"], json!("timeout"));
        assert_eq!(last["exit_code"], json!(EXIT_TIMEOUT));
        assert_eq!(last["run_id"], Value::Null);
    }

    #[tokio::test]
    async fn events_json_open_failure_reports_error_outcome() {
        let dir = TempDir::new().expect("tempdir");
        let missing = dir.path().join("no-such-dir").join("events.ndjson");
        let (manager, _audit) = in_memory_manager().await;
        let mut opts = options(dir.path(), "hi", true);
        opts.events_json = Some(missing);
        let outcome = execute_with_runner(
            opts,
            Arc::new(StaticRunner { output: sample_partial() }),
            AppConfig::default(),
            Some(manager),
        )
        .await;
        assert_eq!(outcome.exit_code, EXIT_ERROR);
        assert_eq!(outcome.status, "error");
        assert!(outcome.message.contains("--events-json"), "{}", outcome.message);
    }

    #[tokio::test]
    async fn report_json_includes_tool_calls_on_success() {
        let dir = TempDir::new().expect("tempdir");
        let (manager, audit) = in_memory_manager().await;
        let provider = TestProvider::tool_call(
            "filesystem",
            json!({"operation": "write", "path": "out.txt", "content": "hi"}),
        );
        let runner: Arc<dyn AgentRunner> =
            Arc::new(ScriptedRunner { provider: Arc::new(provider), audit });
        let mut opts = options(dir.path(), "write a file", true);
        opts.run_id = Some("run-abc".to_string());
        let outcome = execute_with_runner(opts, runner, AppConfig::default(), Some(manager)).await;
        assert_eq!(outcome.status, "done", "message: {}", outcome.message);
        // The report is a superset of the stdout object.
        assert_eq!(outcome.report_json["status"], outcome.json["status"]);
        assert_eq!(outcome.report_json["run_id"], json!("run-abc"));
        assert_eq!(outcome.report_json["provider_error_class"], Value::Null);
        let calls = outcome.report_json["tool_calls"].as_array().expect("tool_calls array");
        assert!(!calls.is_empty(), "{}", outcome.report_json);
        assert_eq!(calls[0]["name"], json!("filesystem"));
        assert_eq!(calls[0]["operation"], json!("write"));
        assert_eq!(calls[0]["path"], json!("out.txt"));
        assert_eq!(calls[0]["success"], json!(true));
        assert!(calls[0]["at"].is_string(), "{}", calls[0]);
        assert!(calls[0].get("failure").is_some(), "{}", calls[0]);
        assert!(calls[0].get("input_fingerprint").is_some(), "{}", calls[0]);
    }

    #[tokio::test]
    async fn report_marks_provider_error_class_on_failure() {
        let dir = TempDir::new().expect("tempdir");
        let (manager, _audit) = in_memory_manager().await;
        let mut opts = options(dir.path(), "hi", true);
        opts.run_id = Some("failed-run".to_string());
        let outcome =
            execute_with_runner(opts, Arc::new(FailingRunner), AppConfig::default(), Some(manager))
                .await;
        assert_eq!(outcome.exit_code, EXIT_ERROR);
        assert_eq!(outcome.json["provider_error_class"], json!("PROVIDER_AUTH_FAILURE"));
        assert_eq!(outcome.json["run_id"], json!("failed-run"));
        assert_eq!(outcome.report_json["provider_error_class"], json!("PROVIDER_AUTH_FAILURE"));
        assert_eq!(outcome.report_json["tool_calls"], json!([]));
    }

    #[tokio::test]
    async fn report_carries_provider_error_class_on_ok_path_retry_exhaustion() {
        // Ok-path retry exhaustion: the loop RETURNS (no Err) a Partial output
        // whose provider_error_class marks the exhausted retries, so the full
        // composition must still classify it `blocked`/exit 4 and carry the
        // class into both the stdout JSON and the written report file.
        let dir = TempDir::new().expect("tempdir");
        let (manager, _audit) = in_memory_manager().await;
        let mut output = sample_partial();
        output.provider_error_class =
            Some(concerto_core::failures::PROVIDER_RETRIES_EXHAUSTED_CODE.to_string());
        let mut opts = options(dir.path(), "hi", true);
        opts.run_id = Some("retries-exhausted".to_string());
        let outcome = execute_with_runner(
            opts,
            Arc::new(StaticRunner { output }),
            AppConfig::default(),
            Some(manager),
        )
        .await;
        assert_eq!(outcome.exit_code, EXIT_BLOCKED, "message: {}", outcome.message);
        assert_eq!(outcome.status, "blocked", "message: {}", outcome.message);
        assert_eq!(outcome.json["status"], "blocked");
        let expected = json!(concerto_core::failures::PROVIDER_RETRIES_EXHAUSTED_CODE);
        assert_eq!(outcome.json["provider_error_class"], expected);
        assert_eq!(outcome.report_json["provider_error_class"], expected);
        // The on-disk report file carries the same class as stdout.
        let path = dir.path().join("report.json");
        write_report_if_requested(Some(&outputs::Report::prepare(&path)), &outcome);
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("report")).expect("json");
        assert_eq!(written["status"], "blocked");
        assert_eq!(written["provider_error_class"], expected);
    }

    #[tokio::test]
    async fn report_tool_calls_empty_on_timeout() {
        let dir = TempDir::new().expect("tempdir");
        let (manager, _audit) = in_memory_manager().await;
        let mut opts = options(dir.path(), "hang", true);
        opts.timeout = Some(Duration::from_millis(50));
        let outcome =
            execute_with_runner(opts, Arc::new(HangingRunner), AppConfig::default(), Some(manager))
                .await;
        assert_eq!(outcome.status, "timeout");
        assert_eq!(outcome.report_json["tool_calls"], json!([]));
        assert_eq!(outcome.report_json["provider_error_class"], Value::Null);
    }

    #[test]
    fn write_report_if_requested_writes_private_json() {
        let dir = TempDir::new().expect("tempdir");
        let outcome = error_outcome(true, "single", Some("rid"), &anyhow::anyhow!("boom"));
        let path = dir.path().join("report.json");
        write_report_if_requested(Some(&outputs::Report::prepare(&path)), &outcome);
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("report")).expect("json");
        assert_eq!(written, outcome.report_json);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("metadata").permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "report must be private");
        }
    }

    #[test]
    fn write_report_failure_is_non_fatal() {
        let outcome = error_outcome(true, "single", None, &anyhow::anyhow!("boom"));
        // No path is a no-op; an unwritable path only warns (must not panic).
        write_report_if_requested(None, &outcome);
        let missing = TempDir::new().unwrap();
        let report = outputs::Report::prepare(&missing.path().join("missing/report.json"));
        assert!(report.write(&outcome.report_json).is_err());
    }

    fn sample_partial() -> AgentOutput {
        AgentOutput {
            task_id: TaskId::new(),
            session_id: concerto_core::ids::new_id(),
            final_message: String::new(),
            files_modified: Vec::new(),
            tool_call_count: 0,
            eval_result: None,
            tool_events: Vec::new(),
            verification: Vec::new(),
            project_root: None,
            completion_status: AgentCompletionStatus::Partial,
            provider_metrics: Vec::new(),
            checkpoint_json: None,
            provider_error_class: None,
            recording_integrity: None,
        }
    }
}
