//! The core single-agent loop: plan → act → observe → plan.
//!
//! Phase 3: basic sequential loop with memory, undo, and eval hooks.
//! Multi-agent coordination is Phase 5.

use crate::prompts::CompletedTurn;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use camino::Utf8PathBuf;
use concerto_core::error::{ProviderError, ToolError};
use concerto_core::event::{Event, EventBus, EventKind, ThinkingKind};
use concerto_core::ids::Ulid;
use concerto_core::memory::{ChunkType, MemoryEntry, MemoryId, MemoryNamespace, MemoryQuery};
use concerto_core::policy::SpendTracker;
use concerto_core::traits::approval::{ApprovalDecision, ApprovalSink};
use concerto_core::traits::memory::MemoryStore;
use concerto_core::traits::provider::LlmProvider;
use concerto_core::types::{
    AgentOutput, AgentRunExit, AgentTask, CapabilitySet, CompletionRequest, CompletionUsage,
    Message, PolicyAction, ProviderMetrics, Role, SessionContext, TaskExecutionMode, ToolCall,
    ToolExecutionSummary, VerificationSummary,
};
use concerto_core::{CancellationToken, OrchestratorError, TaskId};
use concerto_eval::EvalEngine;
use concerto_memory::budget::ContextBudgetAllocator;
use concerto_providers::retry::RetryPolicy;
use concerto_sessions::whiteboard::ToolOutcome;
use concerto_sessions::SessionStore;
use concerto_tools::undo::UndoManager;

use crate::agents::tool_blocks::{parse_tool_blocks, BlockDecision};
use crate::cycle::CycleBudgetTracker;
use crate::exec_backend::ToolExecutionBackend;
use crate::prompts::PromptBuilder;
use crate::shell_repair::{self, ShellFailure};
use crate::state::AgentState;
use crate::tool_driver::{self, TextToolDriver};
use crate::tool_facts::{tool_outcome_for_error, ToolExecutedFact, ToolFactContext};
use crate::tool_guard;
use crate::verify::VerificationStamp;
use crate::verify::{VerifierService, VerifySpawner};

mod output_progress;
use output_progress::{
    audited_file_changes, continuation_instruction, merge_run_progress, merge_verification,
    successful_calls, unsuccessful_action, verification_completion_blocker, ProgressFingerprint,
};

/// The single-agent loop driving plan → act → observe → plan cycles.
pub struct AgentLoop {
    fast: bool,
    bus: EventBus,
    approval: Arc<dyn ApprovalSink>,
    provider: Arc<dyn LlmProvider>,
    /// The execution backend behind every tool call: local
    /// [`concerto_core::executor::ToolExecutor`] in single-process mode, or
    /// the supervisor write-gate proxy when the
    /// loop runs as an ADR-60 agent process.
    tool_executor: Arc<dyn ToolExecutionBackend>,
    memory: Arc<dyn MemoryStore>,
    undo_manager: Arc<std::sync::Mutex<UndoManager>>,
    eval: EvalEngine,
    prompt_builder: PromptBuilder,
    cycle_budget: CycleBudgetTracker,
    /// Consecutive tool-guard rejections per tool name within the current
    /// run (cleared on a valid guarded call and at run start). Bounds the
    /// corrective-retry coaching for weak models at
    /// [`tool_guard::MAX_TOOL_GUARD_REJECTS`] injections per tool.
    tool_guard_rejects: HashMap<String, u32>,
    /// Repair turns spent per failed `shell` tool-call id within the current
    /// run (cleared at run start). Bounds the execution-failure repair loop
    /// at [`shell_repair::MAX_SHELL_REPAIR_ATTEMPTS`] corrective turns per
    /// failed call id. Independent of `tool_guard_rejects`: that budget
    /// repairs argument SHAPE before execution, this one coaches the model
    /// after an execution failure.
    shell_repair_attempts: HashMap<String, u32>,
    /// Occurrences of each provider tool-call id within the current run
    /// (cleared at run start). Used to scope the gate's idempotency key: the
    /// FIRST occurrence of a `ToolCall.id` keeps that id (so a supervisor
    /// restart replaying the same script re-submits the same key and the gate
    /// replays its stored decision), while a genuine retry — the same id
    /// emitted again in a later turn — gets a fresh suffixed key so it
    /// re-evaluates instead of replaying a stale `write-rejected`.
    tool_attempts: HashMap<String, u32>,
    /// DETERMINISTIC tool failures observed in the current run, keyed by
    /// `(tool name, input hash)`. A failure whose precondition is provably
    /// absent (missing path, denied permission, containment rejection — see
    /// `ToolError::is_deterministic_failure`) cannot succeed for the
    /// identical action, so a repeat of the same `(tool, input)` is refused
    /// BEFORE the cycle-budget approval prompt with a terminal corrective
    /// tool result telling the model to change the action instead of
    /// re-issuing it. Cleared at run start, and cleared entirely by any
    /// successful audited mutation: a workspace change makes the proof
    /// stale, so a corrected pre-validated retry (create the missing file,
    /// then rename again) runs normally. Fail-open by design — a mutation
    /// made OUTSIDE this loop is not observed and may cost one extra
    /// refused attempt; a spurious refusal is always recoverable by
    /// changing the call, which is exactly what the message asks for.
    deterministic_failures: HashMap<(String, String), String>,
    max_iterations: u32,
    state: AgentState,
    /// The project root directory — all file operations are scoped here.
    project_root: std::path::PathBuf,
    /// Optional RAG-only context budget bound (ADR-16/ADR-48).
    /// When set, retrieved memory chunks are filtered through this
    /// allocator's score-ordered `truncate_to_rag_limit` before being
    /// injected into the prompt. The bound is derived from the provider
    /// budget's `available` tokens — never raw total capacity.
    budget_allocator: Option<ContextBudgetAllocator>,

    /// Prior conversation messages (loaded from the persistent session) used
    /// as context for the current run. Default empty.
    initial_messages: Vec<Message>,
    /// Optional in-memory sink for completed provider turns (supervised child
    /// history flush). Poisoning is tolerated: a sink panic must not abort the
    /// run or discard the turn from the session store.
    message_sink: Option<Arc<std::sync::Mutex<Vec<Message>>>>,
    /// Optional sink for the provider metrics of a successful run (supervised
    /// child metrics sidecar). Captured once when `run` returns `Ok`.
    provider_metrics_sink: Option<Arc<std::sync::Mutex<Vec<ProviderMetrics>>>>,
    conversation_inbox: Option<crate::conversation::ConversationInbox>,

    /// Centralized policy for retrying transient provider failures. Lives at
    /// the provider-request boundary and does NOT count as an agent iteration.
    retry_policy: RetryPolicy,

    /// Optional session store for persistence of tasks, messages, and events.
    /// When `None`, persistence is skipped (best-effort, warnings only).
    session_store: Option<Arc<dyn SessionStore>>,

    /// ADR-65 §3: optional tool-evidence writer. When `Some`, every completed
    /// tool command in this loop is recorded as a `ToolExecuted` whiteboard
    /// event attributed to `"single-agent"`; the writer is fail-soft and never
    /// affects tool results.
    tool_facts: Option<ToolFactContext>,

    /// Model id and cumulative usage for session/dashboard accounting.
    usage_model: String,
    /// Provider-advertised per-model tool-calling capability (ADR-66 §3 level
    /// 2 / ADR-75), when the caller resolved one from the provider's discovery
    /// catalog. `Some(false)` engages the §4 text-fallback driver even for a
    /// model the optimistic default would run natively, so advertised absence
    /// is believed; `None` falls through to the optimistic default.
    advertised_tool_support: Option<bool>,
    provider_attempted: bool,
    usage_tokens_in: u64,
    usage_tokens_out: u64,
    usage_cost_usd: f64,
    usage_latency_ms: u64,
    spend_tracker: Option<Arc<SpendTracker>>,

    /// A tool call whose approval request timed out. Set by
    /// `execute_single_tool_call`; `run_once` turns it into
    /// `AgentRunExit::AwaitingApproval` (stop the loop, never retry the same
    /// call). `None` in the common case; cleared at run start.
    pending_approval: Option<concerto_core::types::PendingApprovalInfo>,

    /// One summary flag for the loop's warn-only degradations (item: warn-only
    /// drops). A best-effort session/checkpoint persistence write that failed
    /// (logged at `warn`, never fatal) sets this, so the run summary carries
    /// ONE degraded note instead of a Decision row per drop. The individual
    /// `warn` logs are unchanged.
    degraded: AtomicBool,

    /// ADR-82 slice 4: opt-in, default-off completion-honesty gate. When
    /// `true`, [`Self::decide_exit`] refuses to report `Done` for an
    /// `ActionRequired { require_verification: true }` task whose run-scoped
    /// verification ledger holds no typed `Passed` record, exiting `Blocked`
    /// with a machine-checkable reason instead. `false` (the default)
    /// preserves today's warn-and-continue exactly. Wired from
    /// `[agent] strict_verification_gate` via `run_shared_agent`
    /// (`runtime_runner.rs`); the multi-agent Coordinator path never sets it.
    strict_verification_gate: bool,
    /// An inspection has no mutating tools or implicit project commands.
    /// The caller also installs a read-only registry and policy.
    inspection_only: bool,
    /// Invocation-local evidence survives a failure before output construction.
    run_observer: Option<crate::run_progress::RunObserver>,

    /// ADR-82 H04 run-scoped freshness clock (consulted only when
    /// [`Self::strict_verification_gate`] is armed; untouched otherwise, so
    /// the default-off path keeps byte-identical behavior at zero cost).
    ///
    /// `verification_base_generation` is the content-addressed workspace
    /// generation captured once per top-level [`Self::run`] from the existing
    /// ADR-65 §2 source (`workspace_snapshot::capture_workspace_snapshot` +
    /// `generation_for`); `verification_epoch` counts the run's audited
    /// file-affecting mutations (the existing audited-write path,
    /// [`Self::record_tool_fact`]). The current generation stamped on checks
    /// is `{base}#{epoch}`; at the gate a differing base reports
    /// [`crate::verify::FreshnessFailure::Generation`] (F-GENERATION), while a differing
    /// epoch under the same base is the supersession axis, decided
    /// positionally per record scope: a file-scope record stales only when
    /// its own canonical path's last-write epoch ([`Self::path_write_epoch`])
    /// advanced past the epoch it was stamped at (ADR-65 F-SUPERSEDE), and a
    /// workspace/project/run-scope record — naming no single artifact —
    /// stales on any executed mutation (ADR-65 F-WORKSPACE-SUPERSEDE). This
    /// is the run-scoped projection of ADR-65 over the existing invalidation
    /// data — not a second invalidation mechanism. A freshness evaluation is
    /// a fact evaluation, never a dispatch rule (ADR-65 authority boundary,
    /// ADR-71 intact).
    verification_base_generation: String,
    /// See [`Self::verification_base_generation`]: audited mutations this run.
    verification_epoch: u64,
    /// ADR-82 H04: the run epoch of the last executed file-affecting write to
    /// each canonical project path (ADR-65 F5d key space — the same canonical
    /// keys [`Self::run_write_evidence`] evidence matching uses), advanced
    /// together with [`Self::verification_epoch`] on the audited-write path.
    /// It answers the ADR-65 F-SUPERSEDE question positionally — "was THIS
    /// record's own path re-written after its check?" — so a pass on one
    /// file survives later writes to other files in the same run. Empty when
    /// the gate is off or no write ran.
    path_write_epoch: HashMap<String, u64>,
    /// `(tool-reported path spelling, whiteboard event id)` of every executed
    /// file-affecting write this run, in order. The sweep stamps the matching
    /// subset as a record's `evidence_ids`, so every cited id references an
    /// existing whiteboard event (ADR-65 §1). Empty when the evidence writer
    /// is disabled or no write ran — records then stay display-grade.
    run_write_evidence: Vec<(String, String)>,
    /// ADR-82 H05: the run's shared verification service. The loop advances
    /// the service clock on the same audited writes it advances its own clock
    /// for (see [`Self::record_tool_fact`]), so service-side checks observe
    /// positional supersession within the run instead of relying solely on
    /// base-generation re-capture. `None` in unit tests and paths that never
    /// attach a service.
    verify_service: Option<Arc<VerifierService>>,
}

/// Maximum number of auto-continuation rounds before escalating a run to a
/// hard blocker. Bounds runaway continuation while still allowing
/// multi-step tasks to finish.
const MAX_CONTINUATION_ROUNDS: u32 = 8;
/// Number of consecutive rounds with identical progress before declaring
/// non-convergence and escalating to the user.
const MAX_STALE_ROUNDS: u32 = 6;

/// No Git history is available to recover committed content.
const UNDO_NOT_A_REPO_CONDITION: &str = "git-history-unavailable";

/// Key identifying one acknowledgement condition:
/// `(session_id, project_root, condition)`. The session id is stored in its
/// string form so the key is `Hash + Send` without depending on `Ulid`.
type AckKey = (String, std::path::PathBuf, &'static str);

/// Process-lifetime record of acknowledgement conditions a continuing run has
/// already answered, keyed by [`AckKey`].
///
/// Why process-lifetime rather than an [`AgentLoop`] field: the runtime builds
/// a fresh loop for every user message (`runtime_runner.rs`,
/// `bin/agent_process.rs`), so a continue turn runs on a different instance
/// than the turn that prompted. Only the desktop process lives across messages
/// (its continues are covered); a CLI invocation is a fresh process and
/// correctly re-asks once per invocation. Deliberately not persisted to any
/// store — a fresh process re-asks once, which is the safe direction. Only
/// continuing acknowledgements are recorded: an abort ends the run and must
/// never be replayed as consent (see `acknowledge_git_history`).
static ACK_REMEMBERED: std::sync::LazyLock<std::sync::Mutex<HashSet<AckKey>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashSet::new()));

/// Returns `true` when `(session_id, project_root, condition)` was already
/// acknowledged by a continuing run in this process. A poisoned lock is treated
/// as "not remembered" so the caller re-asks rather than panicking.
fn ack_is_remembered(
    session_id: Ulid,
    project_root: &std::path::Path,
    condition: &'static str,
) -> bool {
    let guard = match ACK_REMEMBERED.lock() {
        Ok(guard) => guard,
        Err(e) => {
            tracing::warn!(
                "ack-remembered lock poisoned ({e}); treating '{condition}' as not remembered"
            );
            return false;
        }
    };
    guard.contains(&(session_id.to_string(), project_root.to_path_buf(), condition))
}

/// Records a continuing acknowledgement for `(session_id, project_root,
/// condition)`. Best-effort: a poisoned lock logs and drops the record (a later
/// round then re-asks), never panics.
fn remember_ack(session_id: Ulid, project_root: &std::path::Path, condition: &'static str) {
    let mut guard = match ACK_REMEMBERED.lock() {
        Ok(guard) => guard,
        Err(e) => {
            tracing::warn!("ack-remembered lock poisoned ({e}); not recording '{condition}'");
            return;
        }
    };
    guard.insert((session_id.to_string(), project_root.to_path_buf(), condition));
}

/// Character cap for the loop's persisted end-reason note (completion fix:
/// the terminal reason/surfaces bounded into the session event log).
const END_REASON_CHARS: usize = 2000;

/// Signal from `process_provider_response` back to the iteration loop body,
/// indicating how to continue after processing the provider's response.
#[derive(Debug)]
enum ProviderResponseAction {
    /// Break out of the loop (task completed, answer received, etc.).
    Break,
    /// Skip tool execution and continue to the next iteration directly.
    ContinueIteration,
    /// Proceed with tool execution for this iteration.
    Proceed,
}

/// Outcome of the tool-call guard (VALIDATE → COERCE → REPAIR) for one
/// incoming tool call.
enum GuardOutcome {
    /// Arguments are usable (possibly after coercion); execute with these.
    Pass(serde_json::Value),
    /// Arguments are invalid after coercion; inject the corrective tool
    /// result so the model retries and skip execution entirely.
    Reject { summary: String, content: String, payload: serde_json::Value },
}

/// Normalize a collected reasoning string into an `Option`, so an empty
/// reasoning buffer maps to `None` (ADR-46).
fn non_empty_reasoning(reasoning: Option<String>) -> Option<String> {
    match reasoning {
        Some(r) if r.trim().is_empty() => None,
        other => other,
    }
}

/// The most recent assistant message text in `messages` — the cheapest
/// source of the model's stated intent for tool-guard text extraction
/// ([`AgentLoop::guard_tool_call`]). The assistant message that carried the
/// tool call is pushed before tool execution starts, so it is always the
/// last usable entry here. Whitespace-only texts are skipped; `None` when no
/// usable text exists (extraction is then skipped and guard behavior is
/// unchanged).
fn latest_assistant_text(messages: &[Message]) -> Option<&str> {
    messages
        .iter()
        .rev()
        .find(|message| message.role == Role::Assistant && !message.content.trim().is_empty())
        .map(|message| message.content.as_str())
}

// ADR-82 H04 freshness evaluation lives in `crate::verify` — the reusable
// verification service owns it and the loop delegates (H05). The loop keeps
// only its run-scoped clock fields (see below).
impl AgentLoop {
    /// Create a new agent loop.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        bus: EventBus,
        approval: Arc<dyn ApprovalSink>,
        provider: Arc<dyn LlmProvider>,
        tool_executor: Arc<dyn ToolExecutionBackend>,
        memory: Arc<dyn MemoryStore>,
        undo_manager: Arc<std::sync::Mutex<UndoManager>>,
        eval: EvalEngine,
        prompt_builder: PromptBuilder,
        max_iterations: u32,
        fast: bool,
        budget_allocator: Option<ContextBudgetAllocator>,
    ) -> Self {
        let project_root =
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        Self::with_project_root(
            bus,
            approval,
            provider,
            tool_executor,
            memory,
            undo_manager,
            eval,
            prompt_builder,
            max_iterations,
            fast,
            project_root,
            budget_allocator,
        )
    }

    /// Create a new agent loop with an explicit project root directory.
    #[allow(clippy::too_many_arguments)]
    pub fn with_project_root(
        bus: EventBus,
        approval: Arc<dyn ApprovalSink>,
        provider: Arc<dyn LlmProvider>,
        tool_executor: Arc<dyn ToolExecutionBackend>,
        memory: Arc<dyn MemoryStore>,
        undo_manager: Arc<std::sync::Mutex<UndoManager>>,
        eval: EvalEngine,
        prompt_builder: PromptBuilder,
        max_iterations: u32,
        fast: bool,
        project_root: std::path::PathBuf,
        budget_allocator: Option<ContextBudgetAllocator>,
    ) -> Self {
        Self {
            bus,
            approval,
            provider,
            tool_executor,
            memory,
            undo_manager,
            eval,
            prompt_builder,
            cycle_budget: CycleBudgetTracker::default(),
            tool_guard_rejects: HashMap::new(),
            shell_repair_attempts: HashMap::new(),
            tool_attempts: HashMap::new(),
            deterministic_failures: HashMap::new(),
            max_iterations,
            fast,
            state: AgentState::Idle,
            project_root,
            budget_allocator,
            initial_messages: Vec::new(),
            message_sink: None,
            provider_metrics_sink: None,
            conversation_inbox: None,
            retry_policy: RetryPolicy::default(),
            session_store: None,
            tool_facts: None,
            usage_model: String::new(),
            advertised_tool_support: None,
            provider_attempted: false,
            usage_tokens_in: 0,
            usage_tokens_out: 0,
            usage_cost_usd: 0.0,
            usage_latency_ms: 0,
            spend_tracker: None,
            pending_approval: None,
            degraded: AtomicBool::new(false),
            strict_verification_gate: false,
            inspection_only: false,
            run_observer: None,
            verification_base_generation: String::new(),
            verification_epoch: 0,
            path_write_epoch: HashMap::new(),
            run_write_evidence: Vec::new(),
            verify_service: None,
        }
    }

    /// Direct model calls share the live session balance with tool policy.
    /// Supervised work has its own reservation boundary in the parent.
    pub(crate) fn with_spend_tracker(mut self, tracker: Arc<SpendTracker>) -> Self {
        self.spend_tracker = Some(tracker);
        self
    }

    /// Supply the exact selected model id used for usage attribution.
    pub fn with_usage_model(mut self, model: impl Into<String>) -> Self {
        self.usage_model = model.into();
        self
    }

    pub(crate) fn with_run_observer(
        mut self,
        observer: Option<crate::run_progress::RunObserver>,
    ) -> Self {
        self.run_observer = observer;
        self
    }

    pub(crate) fn for_inspection(mut self) -> Self {
        self.inspection_only = true;
        self
    }

    /// Supply the provider-advertised tool-calling capability for the selected
    /// model (ADR-66 §3 level 2 / ADR-75), so advertised absence engages the
    /// text-fallback driver instead of forcing native tools.
    pub fn with_advertised_tool_support(mut self, advertised: Option<bool>) -> Self {
        self.advertised_tool_support = advertised;
        self
    }

    /// The loop's settled usage as a single aggregated metrics entry. Also
    /// callable after a failed run (fields survive the error) so callers can
    /// persist what was consumed before failure.
    pub(crate) fn provider_metrics(&self) -> Vec<ProviderMetrics> {
        // Local admission failures have no provider activity to attribute.
        if !self.provider_attempted {
            return Vec::new();
        }
        vec![ProviderMetrics {
            agent_id: None,
            provider: self.provider.provider_name().to_string(),
            model: self.usage_model.clone(),
            tokens_in: self.usage_tokens_in,
            tokens_out: self.usage_tokens_out,
            cost_usd: self.usage_cost_usd,
            latency_ms: self.usage_latency_ms,
        }]
    }

    /// Override the provider retry policy (e.g. from global config).
    pub fn with_retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry_policy = policy;
        self
    }

    /// Seed the conversation with prior persisted messages (loaded from the
    /// active session) so the model sees the full context.
    pub fn with_initial_messages(mut self, messages: Vec<Message>) -> Self {
        self.initial_messages = messages;
        self
    }

    /// Attach a sink for completed provider turns. Used by the supervised
    /// agent-process binary to flush its own history to a parent-owned file.
    pub fn with_message_sink(mut self, sink: Option<Arc<std::sync::Mutex<Vec<Message>>>>) -> Self {
        self.message_sink = sink;
        self
    }

    /// Attach a sink for provider metrics from a successful run. Used by the
    /// supervised agent-process binary to record spend exactly once.
    pub fn with_provider_metrics_sink(
        mut self,
        sink: Option<Arc<std::sync::Mutex<Vec<ProviderMetrics>>>>,
    ) -> Self {
        self.provider_metrics_sink = sink;
        self
    }

    pub fn with_conversation_inbox(
        mut self,
        inbox: Option<crate::conversation::ConversationInbox>,
    ) -> Self {
        self.conversation_inbox = inbox;
        self
    }

    /// Attach a session store for best-effort persistence of tasks, messages,
    /// and events. When `None`, persistence is skipped.
    pub fn with_session_store(mut self, store: Option<Arc<dyn SessionStore>>) -> Self {
        self.session_store = store;
        self
    }

    /// Attach an ADR-65 §3 tool-evidence writer. When `Some`, every completed
    /// tool command is recorded as a `ToolExecuted` whiteboard event
    /// attributed to `"single-agent"`; the writer is fail-soft and never
    /// affects tool results.
    pub fn with_tool_facts(mut self, facts: Option<ToolFactContext>) -> Self {
        self.tool_facts = facts;
        self
    }

    /// Arm the ADR-82 slice-4 completion-honesty gate (opt-in, default-off).
    /// Wired from `[agent] strict_verification_gate`; config-driven v1 with
    /// next-run semantics (read at run start, like every other config knob).
    pub fn with_strict_verification_gate(mut self, enabled: bool) -> Self {
        self.strict_verification_gate = enabled;
        self
    }

    /// Attach the run's shared verification service (ADR-82 H05). The loop
    /// advances the service clock on the audited-write path so service-side
    /// freshness observes the same writes the loop clock sees; the service
    /// stays usable without it (base-generation re-capture still
    /// invalidates). Wired from `run_shared_agent` (`runtime_runner.rs`).
    pub fn with_verifier_service(mut self, service: Arc<VerifierService>) -> Self {
        self.verify_service = Some(service);
        self
    }

    /// Attach the run's cached environment-manifest digest for single-agent
    /// prompt injection (ADR-82 single-agent parity).
    ///
    /// Forwards to
    /// [`PromptBuilder::with_environment_manifest`][crate::prompts::PromptBuilder::with_environment_manifest]:
    /// the digest renders in the shared `<environment_manifest>` block shape
    /// the coordinator path uses, beside the environment card. Descriptive
    /// context only — never an authorization input, never read by policy.
    /// `None` (or a blank digest) renders no block, so a run without a
    /// collected manifest prompts exactly as before.
    pub fn with_environment_manifest(mut self, digest: Option<String>) -> Self {
        self.prompt_builder = self.prompt_builder.with_environment_manifest(digest);
        self
    }

    /// Run the agent loop for the given task.
    ///
    /// Thin wrapper around the core loop (`run_inner`): the inner loop handles
    /// best-effort session persistence (task start, user prompt, outcomes) and
    /// this wrapper copies the run's provider metrics into the optional
    /// supervised-child sink. The error path also forwards the settled usage
    /// (`provider_metrics()` survives a failed run) so tokens consumed before
    /// the failure are not silently dropped from the parent's harvest.
    /// Persistence and telemetry failures surface as warnings and never abort
    /// the run.
    pub async fn run(
        &mut self,
        task: AgentTask,
        cancel: CancellationToken,
    ) -> Result<AgentOutput, OrchestratorError> {
        match self.run_inner(task, cancel).await {
            Ok(output) => {
                self.forward_provider_metrics(&output.provider_metrics);
                Ok(output)
            }
            Err(error) => {
                let settled = self.provider_metrics();
                self.forward_provider_metrics(&settled);
                Err(error)
            }
        }
    }

    /// Append settled metrics to the supervised-child sink, if configured.
    /// Telemetry only: a poisoned lock must not fail the run.
    fn forward_provider_metrics(&self, metrics: &[ProviderMetrics]) {
        if metrics.is_empty() {
            return;
        }
        if let Some(sink) = &self.provider_metrics_sink {
            let mut guard = match sink.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.extend_from_slice(metrics);
        }
    }

    async fn run_inner(
        &mut self,
        task: AgentTask,
        cancel: CancellationToken,
    ) -> Result<AgentOutput, OrchestratorError> {
        let session_id = task.session_id;
        // Fresh run: clear any corrective-retry streaks carried over from a
        // previous run on this loop instance.
        self.tool_guard_rejects.clear();
        self.shell_repair_attempts.clear();
        self.tool_attempts.clear();
        self.deterministic_failures.clear();
        self.pending_approval = None;
        // Usage spans continuation rounds, but never separate calls to run().
        self.provider_attempted = false;
        self.usage_tokens_in = 0;
        self.usage_tokens_out = 0;
        self.usage_cost_usd = 0.0;
        self.usage_latency_ms = 0;
        self.degraded.store(false, Ordering::Relaxed);
        // ADR-82 H04: reset the run freshness clock every run (never leaks
        // across runs or continuation rounds) and arm it when the strict gate
        // is armed. Gate off: the clock stays disarmed — no walk, no state,
        // byte-identical behavior.
        self.verification_base_generation.clear();
        self.verification_epoch = 0;
        self.path_write_epoch.clear();
        self.run_write_evidence.clear();
        if self.strict_verification_gate && !self.inspection_only {
            self.arm_verification_clock(cancel.clone()).await;
        }
        self.persist_run_start(&task, cancel.clone()).await;

        let mut history: Vec<Message> = self.initial_messages.clone();
        let mut stale_rounds = 0u32;
        let mut last_fp: Option<ProgressFingerprint> = None;
        let mut last_partial: Option<AgentOutput> = None;
        let mut cumulative_progress: Option<AgentOutput> = None;

        for round in 0..MAX_CONTINUATION_ROUNDS {
            // Seed this round's conversation. The first round includes the
            // original task prompt; continuation rounds reuse the full prior
            // conversation plus the continuation instruction appended below.
            let mut seed = history.clone();
            if round == 0 {
                seed.push(Message {
                    gemini_replay: None,
                    role: Role::User,
                    content: task.description.clone(),
                    tool_calls: None,
                    tool_results: None,
                    reasoning_content: None,
                    tokens_in: None,
                    tokens_out: None,
                });
            }

            let exit = match self
                .run_once(task.clone(), seed, cancel.clone(), cumulative_progress.as_ref())
                .await
            {
                Ok(exit) => exit,
                Err(error) => {
                    let outcome = crate::provider_transcript::run_failure(task.id, &error);
                    self.persist_provider_messages(session_id, &[outcome]).await;
                    return Err(error);
                }
            };

            match exit {
                AgentRunExit::Done(mut output) => {
                    if let Some(mut accumulated) = cumulative_progress.take() {
                        merge_run_progress(&mut accumulated, &output);
                        output = accumulated;
                    }
                    // Truthful completion (ADR-55 §1, completion fix):
                    // `AgentOutput.completion_status` is the single source
                    // of truth. `finalize_completion` set it from the agent's
                    // own landing state (verification failures stay `Partial`);
                    // no transport-level success ever overrides it here.
                    self.persist_run_success(session_id, &output, cancel.clone()).await;
                    self.note_degraded(&mut output);
                    return Ok(output);
                }
                AgentRunExit::NeedsUser { reason, partial } => {
                    let mut output = partial;
                    output.final_message =
                        format!("{} {reason}", concerto_core::types::USER_INPUT_REQUIRED_PREFIX);
                    output.completion_status = concerto_core::types::AgentCompletionStatus::Partial;
                    // Supremacy invariant: the exit is a Coordinator Decision
                    // row, not a silent return. Control flow is unchanged —
                    // the loop keeps its own exits; this only makes the
                    // decision observable and the preserved checkpoint
                    // resumable.
                    self.tool_executor
                        .record_coordinator_decision(
                            session_id,
                            concerto_core::ids::new_id(),
                            "agent-loop-needs-user",
                            &reason,
                            CancellationToken::new(),
                        )
                        .await;
                    if let Some(mut accumulated) = cumulative_progress.take() {
                        merge_run_progress(&mut accumulated, &output);
                        output = accumulated;
                    }
                    // End-reason persistence (completion-fix): surface the
                    // loop-end reason into the session event log so the next
                    // diagnosis reads it from the log, not code archaeology.
                    self.publish_end_reason(
                        session_id,
                        "user input required",
                        &reason,
                        cancel.clone(),
                    );
                    self.persist_run_partial(session_id, &output, cancel.clone()).await;
                    self.note_degraded(&mut output);
                    return Ok(output);
                }
                AgentRunExit::AwaitingApproval { reason, pending, mut partial } => {
                    // Approval timeout: PAUSE, never deny or retry. The run
                    // stops AwaitingUser with a checkpoint carrying the
                    // preserved request so a resume re-attaches to it (same
                    // tool/input) instead of re-asking the model or issuing a
                    // second identical call.
                    // Supremacy invariant: the pause is a Coordinator Decision
                    // row (visibility), while the `AwaitingUser` terminal class
                    // and the preserved checkpoint are unchanged.
                    self.tool_executor
                        .record_coordinator_decision(
                            session_id,
                            concerto_core::ids::new_id(),
                            "agent-loop-awaiting-approval",
                            &reason,
                            CancellationToken::new(),
                        )
                        .await;
                    partial.final_message = reason;
                    partial.completion_status =
                        concerto_core::types::AgentCompletionStatus::AwaitingUser;
                    partial.checkpoint_json = serde_json::to_string(&pending).ok();
                    if let Some(mut accumulated) = cumulative_progress.take() {
                        merge_run_progress(&mut accumulated, &partial);
                        partial = accumulated;
                    }
                    self.publish_end_reason(
                        session_id,
                        "awaiting approval",
                        &partial.final_message,
                        cancel.clone(),
                    );
                    self.persist_run_partial(session_id, &partial, cancel.clone()).await;
                    self.note_degraded(&mut partial);
                    return Ok(partial);
                }
                AgentRunExit::Blocked { reason, partial } => {
                    let mut output = partial;
                    output.final_message = format!("Blocked: {reason}");
                    output.completion_status = concerto_core::types::AgentCompletionStatus::Partial;
                    self.tool_executor
                        .record_coordinator_decision(
                            session_id,
                            concerto_core::ids::new_id(),
                            "agent-loop-blocked",
                            &reason,
                            CancellationToken::new(),
                        )
                        .await;
                    if let Some(mut accumulated) = cumulative_progress.take() {
                        merge_run_progress(&mut accumulated, &output);
                        output = accumulated;
                    }
                    self.publish_end_reason(session_id, "blocked", &reason, cancel.clone());
                    self.persist_run_partial(session_id, &output, cancel.clone()).await;
                    self.note_degraded(&mut output);
                    return Ok(output);
                }
                AgentRunExit::IterationCapHit { reason, partial } => {
                    if let Some(accumulated) = &mut cumulative_progress {
                        merge_run_progress(accumulated, &partial);
                    } else {
                        cumulative_progress = Some(partial.clone());
                    }
                    let cumulative = cumulative_progress.as_ref().unwrap_or(&partial);
                    let fp = ProgressFingerprint::from_output(cumulative);
                    if Some(&fp) == last_fp.as_ref() {
                        stale_rounds += 1;
                    } else {
                        stale_rounds = 0;
                    }

                    if stale_rounds >= MAX_STALE_ROUNDS {
                        let mut partial_out = cumulative.clone();
                        partial_out.final_message = format!(
                            "Blocked: no convergence after {round} continuation rounds. Last reason: {reason}"
                        );
                        partial_out.completion_status =
                            concerto_core::types::AgentCompletionStatus::Partial;
                        self.tool_executor
                            .record_coordinator_decision(
                                session_id,
                                concerto_core::ids::new_id(),
                                "agent-loop-no-convergence",
                                &reason,
                                CancellationToken::new(),
                            )
                            .await;
                        self.publish_end_reason(
                            session_id,
                            "no convergence",
                            &reason,
                            cancel.clone(),
                        );
                        self.persist_run_partial(session_id, &partial_out, cancel.clone()).await;
                        self.note_degraded(&mut partial_out);
                        return Ok(partial_out);
                    }

                    last_fp = Some(fp);
                    last_partial = Some(cumulative.clone());

                    // Carry the conversation forward and ask the model to
                    // continue the same task. The next round reuses this
                    // history (same session_id, same project root).
                    history = self.initial_messages.clone();
                    history.push(Message {
                        gemini_replay: None,
                        role: Role::User,
                        content: continuation_instruction(&reason),
                        tool_calls: None,
                        tool_results: None,
                        reasoning_content: None,
                        tokens_in: None,
                        tokens_out: None,
                    });
                    self.persist_provider_messages(session_id, &history[history.len() - 1..]).await;
                    self.initial_messages = history.clone();
                    continue;
                }
                other => {
                    return Err(OrchestratorError::AgentLoopError(format!(
                        "unhandled AgentRunExit variant in continuation loop: {other:?}"
                    )));
                }
            }
        }

        let mut partial = last_partial.unwrap_or_else(|| AgentOutput {
            task_id: task.id,
            session_id,
            final_message: String::new(),
            files_modified: Vec::new(),
            tool_call_count: 0,
            eval_result: None,
            tool_events: Vec::new(),
            verification: Vec::new(),
            project_root: Some(
                camino::Utf8PathBuf::from_path_buf(self.project_root.clone()).unwrap_or_default(),
            ),
            completion_status: concerto_core::types::AgentCompletionStatus::Partial,
            provider_metrics: self.provider_metrics(),
            checkpoint_json: None,
            provider_error_class: None,
            recording_integrity: None,
        });
        partial.final_message = format!(
            "{} ({MAX_CONTINUATION_ROUNDS}).",
            concerto_core::types::MAX_CONTINUATION_ROUNDS_PREFIX
        );
        partial.completion_status = concerto_core::types::AgentCompletionStatus::Partial;
        self.tool_executor
            .record_coordinator_decision(
                session_id,
                concerto_core::ids::new_id(),
                "agent-loop-continuation-cap",
                &partial.final_message,
                CancellationToken::new(),
            )
            .await;
        self.publish_end_reason(
            session_id,
            "maximum continuation rounds reached",
            &partial.final_message,
            cancel.clone(),
        );
        self.persist_run_partial(session_id, &partial, cancel.clone()).await;
        self.note_degraded(&mut partial);
        Ok(partial)
    }

    /// Append ONE degraded summary note when any best-effort session
    /// persistence write failed during the run (item: warn-only drops).
    /// Per-drop Decision rows would be too noisy for these best-effort writes;
    /// the individual `warn` logs remain, and this single flag makes the
    /// degradation visible in the run's final message.
    fn note_degraded(&self, output: &mut AgentOutput) {
        if self.degraded.load(Ordering::Relaxed) {
            output.final_message.push_str(
                " Degraded: one or more session persistence writes failed; the run \
                 result is unaffected but the durable session record may be \
                 incomplete (see the logs).",
            );
        }
    }

    /// End-reason persistence (completion-fix): the loop's terminal reason
    /// surfaces as a session event (`AgentThought` diagnostic channel — an
    /// existing payload field, no schema change) so the session event log
    /// carries WHY the run ended; the same reason lands in the message log
    /// through `persist_run_partial`'s labeled runtime outcome. Content is
    /// truncated ([`END_REASON_CHARS`]) and fail-soft (a publish failure
    /// never changes the run's outcome).
    fn publish_end_reason(
        &self,
        session_id: Ulid,
        kind: &str,
        reason: &str,
        cancel: CancellationToken,
    ) {
        if cancel.is_cancelled() {
            return;
        }
        let mut reason = reason.trim();
        if reason.is_empty() {
            reason = "(no recorded reason)";
        }
        let content = if reason.chars().count() > END_REASON_CHARS {
            let truncated: String = reason.chars().take(END_REASON_CHARS).collect();
            format!("run ended ({kind}): {truncated}… [truncated]")
        } else {
            format!("run ended ({kind}): {reason}")
        };
        let _ = self.bus.publish_for_session(
            session_id,
            Ulid::new(),
            EventKind::AgentThought {
                agent_id: "single-agent".to_owned(),
                content,
                kind: ThinkingKind::Detail,
            },
        );
    }

    async fn run_once(
        &mut self,
        task: AgentTask,
        seed_messages: Vec<Message>,
        cancel: CancellationToken,
        // The same run's accumulated output supplies counters and verification
        // to every completion boundary. Keep returned counts round-local so
        // merging this round does not count earlier calls twice.
        prior_progress: Option<&AgentOutput>,
    ) -> Result<AgentRunExit, OrchestratorError> {
        self.state = AgentState::Planning;
        let correlation_id = Ulid::new();
        let _ = self.bus.publish_for_session(
            task.session_id,
            correlation_id,
            EventKind::TaskStarted { task_id: task.id, description: task.description.clone() },
        );

        // A turn must see the user's current files and index, including
        // changes made earlier in the same run or by another specialist.
        if !self.inspection_only {
            self.acknowledge_git_history(task.session_id, correlation_id, cancel.clone()).await?;
        }

        let session = SessionContext::new(task.session_id, self.project_root.clone());

        // Phase 2: Retrieve working memory
        let retrieved_memory_block =
            self.retrieve_working_memory(&task.description, &session, cancel.clone()).await;

        // Initialize loop state
        self.state = AgentState::Executing;
        let mut iteration = 0u32;
        let mut tool_call_count = 0u32;
        let mut file_changing_tool_count = 0u32;
        let mut files_modified = Vec::new();
        let mut tool_events: Vec<ToolExecutionSummary> = Vec::new();
        let prior_successes =
            prior_progress.map_or(0, |output| successful_calls(&output.tool_events));
        let prior_file_changes = prior_progress.map_or(0, audited_file_changes);
        let mut verification =
            prior_progress.map_or_else(Vec::new, |output| output.verification.clone());
        let mut final_message = String::new();
        let mut completed = false;
        let mut messages: Vec<Message> = seed_messages;
        let mut prompted_for_action = false;

        while iteration < self.max_iterations {
            iteration += 1;

            if cancel.is_cancelled() {
                self.state = AgentState::Cancelled;
                return Err(OrchestratorError::Cancelled);
            }

            if let Some(inbox) = &self.conversation_inbox {
                messages.extend(
                    inbox
                        .receive(
                            self.session_store.as_ref(),
                            Some(&self.bus),
                            task.session_id,
                            &cancel,
                        )
                        .await?,
                );
            }

            // Phase 3: Build provider request
            let mut request = self.build_provider_request(
                &task.description,
                iteration,
                &messages,
                &files_modified,
                &tool_events,
                &verification,
                &retrieved_memory_block,
            );
            // Carry the run's real orchestration session id on the request so a
            // relay connector (OpenCode) can mirror it as its client-identity
            // header. Every other provider ignores it.
            request.session_id = Some(task.session_id);

            // ADR-66 §4: the universal text-fallback driver engages
            // automatically when the provider lacks native tool support
            // (never for plugin providers — those are hard-gated to
            // AnswerOnly tasks with an explicit error). Fallback-driven
            // requests carry no wire tool declarations; the driver's prompt
            // section replaces them. First engagement is audited once per
            // run and labeled in the event stream.
            let mut tool_driver = self.resolve_tool_driver();
            if let Some(driver) = tool_driver.as_ref() {
                driver.augment_request(&mut request);
                if iteration == 1 {
                    let _ = self.bus.publish_for_session(
                        task.session_id,
                        correlation_id,
                        EventKind::AgentThought {
                            agent_id: "single-agent".to_string(),
                            content: format!(
                                "tool_driver: fallback engaged (provider '{}', model '{}')",
                                self.provider.provider_name(),
                                self.usage_model
                            ),
                            kind: ThinkingKind::Detail,
                        },
                    );
                    self.tool_executor
                        .record_tool_driver_event(
                            task.session_id,
                            correlation_id,
                            self.provider.provider_name(),
                            &self.usage_model,
                            "engage",
                            "fallback",
                            "text-fallback tool driver engaged (no native tool support)",
                            cancel.clone(),
                        )
                        .await;
                }
            }

            // Phase 4: native responses and ADR-66 text repair requests use
            // one admission and termination path. A denied repair must also
            // return the usage of its completed predecessor.
            let response = self
                .call_provider_with_retry(
                    &mut request,
                    task.session_id,
                    task.id,
                    correlation_id,
                    iteration,
                    &cancel,
                )
                .await;
            let resolved = match (response, tool_driver.as_mut()) {
                (Ok(CompletedTurn { text, reasoning, usage, gemini_replay, .. }), Some(driver)) => {
                    self.driver_resolve_turn(
                        driver,
                        &task,
                        iteration,
                        &files_modified,
                        &tool_events,
                        &verification,
                        &retrieved_memory_block,
                        text,
                        reasoning,
                        usage,
                        gemini_replay,
                        &mut messages,
                        correlation_id,
                        &cancel,
                    )
                    .await
                }
                (response, _) => response,
            };
            let CompletedTurn { text, reasoning, tool_calls, usage, gemini_replay } = match resolved
            {
                Ok(result) => result,
                Err(OrchestratorError::SpendLimit { reason }) => {
                    self.state = AgentState::Failed;
                    let partial = self.build_agent_output(
                        &task,
                        &final_message,
                        &files_modified,
                        tool_call_count,
                        &None,
                        &tool_events,
                        &verification,
                    );
                    return Ok(AgentRunExit::Blocked {
                        reason: format!("session spend cap. {reason}"),
                        partial,
                    });
                }
                Err(OrchestratorError::Cancelled) => {
                    self.state = AgentState::Cancelled;
                    return Err(OrchestratorError::Cancelled);
                }
                Err(OrchestratorError::Provider(ProviderError::RetryExhausted {
                    attempts,
                    elapsed,
                    last_error,
                    ..
                })) => {
                    self.state = AgentState::Failed;
                    let reason = format!(
                        "provider retries exhausted after {attempts} attempts \
                         ({elapsed:?}): {last_error}"
                    );
                    let mut partial = self.build_agent_output(
                        &task,
                        &final_message,
                        &files_modified,
                        tool_call_count,
                        &None,
                        &tool_events,
                        &verification,
                    );
                    // Surface the failure class structurally on the Ok-path
                    // `Blocked` output too, using the same single-source
                    // constant the error-path classification publishes
                    // (`failures.rs`), so a headless caller can branch on it
                    // without parsing prose.
                    partial.provider_error_class =
                        Some(concerto_core::failures::PROVIDER_RETRIES_EXHAUSTED_CODE.to_string());
                    self.tool_executor
                        .record_coordinator_decision(
                            task.session_id,
                            concerto_core::ids::new_id(),
                            "agent-loop-provider-retries-exhausted",
                            &reason,
                            CancellationToken::new(),
                        )
                        .await;
                    return Ok(AgentRunExit::Blocked { reason, partial });
                }
                Err(e) => {
                    self.state = AgentState::Failed;
                    // Supremacy invariant: a hard provider error that ends the
                    // loop is a Coordinator Decision row before the error
                    // propagates (control flow still returns the error).
                    self.tool_executor
                        .record_coordinator_decision(
                            task.session_id,
                            concerto_core::ids::new_id(),
                            "agent-loop-error",
                            &e.to_string(),
                            CancellationToken::new(),
                        )
                        .await;
                    return Err(e);
                }
            };

            // Publish lifecycle event after provider call succeeds
            let _ = self.bus.publish_for_session(
                task.session_id,
                correlation_id,
                EventKind::AgentThought {
                    agent_id: "single-agent".to_string(),
                    content: format!("Iteration {}: provider response started", iteration),
                    kind: ThinkingKind::LowLevel,
                },
            );

            // Phase 5: Process provider response
            let transcript_start = messages.len();
            let action = Self::process_provider_response(
                CompletedTurn {
                    text: text.clone(),
                    reasoning,
                    tool_calls: tool_calls.clone(),
                    usage,
                    gemini_replay,
                },
                &task.execution_mode,
                prior_file_changes.saturating_add(file_changing_tool_count),
                &mut messages,
                &mut final_message,
                &mut completed,
            );
            self.persist_provider_messages(task.session_id, &messages[transcript_start..]).await;
            match action {
                ProviderResponseAction::Break
                    if self
                        .conversation_inbox
                        .as_ref()
                        .is_some_and(|inbox| inbox.has_pending()) =>
                {
                    completed = false;
                    continue;
                }
                ProviderResponseAction::Break => break,
                ProviderResponseAction::ContinueIteration => {
                    // One correction between tool turns is enough. Stop on
                    // repeated prose and let decide_exit enforce the evidence
                    // requirement without spending the entire iteration budget.
                    if prompted_for_action || iteration >= self.max_iterations {
                        break;
                    }
                    prompted_for_action = true;
                    let _ = self.bus.publish_for_session(
                        task.session_id,
                        correlation_id,
                        EventKind::AgentThought {
                            agent_id: "single-agent".to_owned(),
                            content: format!(
                                "Iteration {iteration}: no file action returned, retrying"
                            ),
                            kind: ThinkingKind::Detail,
                        },
                    );
                    // This reminder exists only in the live request. It must
                    // never enter the user's durable conversation.
                    messages.push(Message {
                        role: Role::User,
                        content: "This work mode requires evidence of the requested edit. Use tools only for actions the user authorized. If the request needs no edit or is blocked, explain why and stop.".into(),
                        gemini_replay: None,
                        tool_calls: None,
                        tool_results: None,
                        reasoning_content: None,
                        tokens_in: None,
                        tokens_out: None,
                    });
                    continue;
                }
                ProviderResponseAction::Proceed => prompted_for_action = false,
            }

            // Phase 6: Execute tool calls
            if let Err(error) = self
                .execute_tool_calls(
                    &tool_calls,
                    &task,
                    correlation_id,
                    &session,
                    cancel.clone(),
                    &mut tool_call_count,
                    &mut file_changing_tool_count,
                    &mut files_modified,
                    &mut tool_events,
                    &mut messages,
                )
                .await
            {
                // Supremacy invariant: a tool-execution error that would abort
                // the loop records a Coordinator Decision row first; control
                // flow is unchanged (the error still propagates).
                self.tool_executor
                    .record_coordinator_decision(
                        task.session_id,
                        concerto_core::ids::new_id(),
                        "agent-loop-tool-error",
                        &error.to_string(),
                        CancellationToken::new(),
                    )
                    .await;
                return Err(error);
            }

            // An approval timeout pauses the loop HERE: the model is NOT
            // re-consulted and the identical tool call is NOT re-issued. The
            // run surfaces `AwaitingApproval` with the preserved request.
            if let Some(pending) = self.pending_approval.take() {
                self.state = AgentState::AwaitingApproval;
                let reason = format!(
                    "Awaiting approval for tool '{}': {} (timed out after {}s). \
                     Approve the pending request to resume.",
                    pending.tool_name, pending.detail, pending.timeout_secs
                );
                let partial = self.build_agent_output(
                    &task,
                    &final_message,
                    &files_modified,
                    tool_call_count,
                    &None,
                    &tool_events,
                    &verification,
                );
                // Supremacy invariant: the in-loop approval-timeout pause is a
                // Coordinator Decision row, not a silent `AwaitingApproval`
                // return (the terminal class and preserved request unchanged).
                self.tool_executor
                    .record_coordinator_decision(
                        task.session_id,
                        concerto_core::ids::new_id(),
                        "agent-loop-awaiting-approval",
                        &reason,
                        CancellationToken::new(),
                    )
                    .await;
                return Ok(AgentRunExit::AwaitingApproval { reason, pending, partial });
            }
        }

        // Project verification can run arbitrary project commands. Even a
        // turn that touched no files must skip it during inspection.
        // The report counts attempts. Only successful calls can satisfy the
        // action requirement or justify running project verification.
        let successes = prior_successes.saturating_add(successful_calls(&tool_events));
        let no_successful_work = successes == 0
            && matches!(task.execution_mode, TaskExecutionMode::ActionRequired { .. });
        let (eval_result, eval_verification) = if self.inspection_only || no_successful_work {
            (None, Vec::new())
        } else {
            self.state = AgentState::Evaluating;
            self.run_evaluation(&files_modified, cancel.clone()).await
        };
        // Publish the first completed project check before a potentially
        // long sweep. Keep any earlier round intact until the next ledger
        // is assembled in the established order (file checks, then eval).
        if verification.is_empty() && !eval_verification.is_empty() {
            if let Some(observer) = &self.run_observer {
                observer.verification(&eval_verification);
            }
        }
        if cancel.is_cancelled() {
            self.state = AgentState::Cancelled;
            return Err(OrchestratorError::Cancelled);
        }

        // Lightweight verification for file changes (H05: the shared sweep
        // implementation in `crate::verify`, stamped with this run's clock).
        // ADR-62: the sweep's build-check spawns run through the run's
        // governed engine when one is installed (the same engine the harness
        // uses), so a `cargo check` spawned here faces the exact policy
        // decision the equivalent `shell` tool call would face.
        if !self.inspection_only && !files_modified.is_empty() {
            let sweep_spawner = crate::verify::SystemSpawner::new();
            sweep_spawner.set_governed_eval(self.eval.clone());
            let mut sweep_coalesce = HashMap::new();
            let sweep_verification = crate::verify::verify_file_changes_with(
                &files_modified,
                &self.project_root,
                &self.verification_stamp(),
                &sweep_spawner,
                crate::verify::VERIFY_SPAWN_TIMEOUT,
                &mut sweep_coalesce,
                &cancel,
            )
            .await;
            merge_verification(&mut verification, &sweep_verification);
        }
        merge_verification(&mut verification, &eval_verification);
        if let Some(observer) = &self.run_observer {
            observer.verification(&verification);
        }
        if cancel.is_cancelled() {
            self.state = AgentState::Cancelled;
            return Err(OrchestratorError::Cancelled);
        }

        // Phase 9: Build agent output
        let output = self.build_agent_output(
            &task,
            &final_message,
            &files_modified,
            tool_call_count,
            &eval_result,
            &tool_events,
            &verification,
        );

        // Phase 10: Decide exit (handles Blocked, IterationCapHit, or returns None for Done)
        if let Some(exit) = self.decide_exit(
            &task,
            &output,
            successes,
            file_changing_tool_count,
            prior_progress,
            &eval_result,
            completed,
            messages,
        )? {
            return Ok(exit);
        }

        // Phase 11: Finalize completion (Done)
        self.finalize_completion(
            &task,
            &session,
            output,
            tool_call_count,
            &files_modified,
            correlation_id,
            cancel,
        )
        .await
    }

    // ------------------------------------------------------------------
    // Phase helpers (extracted from `run_once` for clarity)
    // ------------------------------------------------------------------

    /// Warn when committed history is unavailable. A probe never shelves edits.
    async fn acknowledge_git_history(
        &mut self,
        session_id: Ulid,
        correlation_id: Ulid,
        cancel: CancellationToken,
    ) -> Result<(), OrchestratorError> {
        let probe = self
            .undo_manager
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .history_available(cancel.clone());
        let has_history = probe.await;
        if cancel.is_cancelled() {
            self.state = AgentState::Cancelled;
            return Err(OrchestratorError::Cancelled);
        }
        if !has_history {
            let warning = "No Git history was found for this project. Changes take effect on disk. Continue anyway?";
            // Ask once per session and project across loop instances. The
            // runtime rebuilds the loop for every message. Only a continuing
            // acknowledgement is remembered.
            let ack =
                if ack_is_remembered(session_id, &self.project_root, UNDO_NOT_A_REPO_CONDITION) {
                    true
                } else {
                    let ack = self.approval.request_ack(session_id, warning, cancel.clone()).await;
                    // Only a continuing acknowledgement is remembered: an abort
                    // ends the run and must never be silently replayed as consent.
                    if ack {
                        remember_ack(session_id, &self.project_root, UNDO_NOT_A_REPO_CONDITION);
                    }
                    ack
                };
            // Audit seam (ADR-55 §6 / audit H-04): persist the ack outcome
            // through the same channel as approval decisions, sharing the run's
            // correlation_id chain. Pure observability — the ack bool still
            // drives the same abort branch below. A remembered (skipped) prompt
            // records a row too, so the audit trail shows every decision point.
            self.tool_executor
                .record_ack_decision(session_id, correlation_id, warning, ack, cancel)
                .await;
            if !ack {
                self.state = AgentState::Cancelled;
                return Err(OrchestratorError::Cancelled);
            }
        }
        Ok(())
    }

    /// Phase 2: Retrieve memory chunks for context unless in fast mode.
    /// Returns a formatted memory block to inject into the prompt.
    ///
    /// H11: recall is evidence-bearing — each result carries source
    /// attribution, status, and the derivation, rendered by
    /// `format_evident_memory` so the model sees claims as claims and
    /// unknown as unknown. The RAG budget still bounds by rank score;
    /// evidence rides along untouched by clipping.
    async fn retrieve_working_memory(
        &self,
        description: &str,
        session: &SessionContext,
        cancel: CancellationToken,
    ) -> String {
        let mut evident = if self.fast {
            Vec::new()
        } else {
            self.memory
                .retrieve_with_evidence(
                    &MemoryQuery {
                        text: description.to_string(),
                        project_id: session.project_id.clone(),
                        namespace: MemoryNamespace::Project(session.project_id.clone()),
                        top_k: 5,
                        filters: vec![],
                    },
                    cancel,
                )
                .await
                .unwrap_or_default()
        };

        // Apply the RAG context budget if configured. The allocator derives
        // its bound from the provider budget's `available` tokens (capacity
        // minus the response reservation) — never the raw total capacity.
        if let Some(ref allocator) = self.budget_allocator {
            let budget = self.provider.context_capacity(&self.usage_model);
            evident = allocator.truncate_evident_to_rag_limit(evident, &budget);
        }

        crate::memory_prompt::format_evident_memory(&evident)
    }

    /// Phase 3: Build a `CompletionRequest` with working memory, conversation
    /// history, and tool definitions for the current iteration.
    #[allow(clippy::too_many_arguments)]
    fn build_provider_request(
        &self,
        task_description: &str,
        iteration: u32,
        messages: &[Message],
        files_modified: &[Utf8PathBuf],
        tool_events: &[ToolExecutionSummary],
        verification: &[VerificationSummary],
        retrieved_memory_block: &str,
    ) -> CompletionRequest {
        let active_working_memory = crate::working_memory::format_working_memory(
            task_description,
            iteration,
            self.max_iterations,
            files_modified,
            tool_events,
            verification,
        );
        // ADR-48: the builder keeps the task-stable retrieved memory in the
        // system head and, when `cache_stable_prefix` is on, moves the
        // per-iteration active state to a trailing user message so the
        // implicit prompt cache hits across iterations. With the knob off it
        // reproduces the historical `active\nretrieved` system assembly.
        let mut request = self.prompt_builder.build_agent_request(
            retrieved_memory_block,
            &active_working_memory,
            messages,
            None,
            Some(&self.tool_executor.tool_definitions()),
        );
        if !self.usage_model.trim().is_empty() {
            request.model = self.usage_model.clone();
        }
        request
    }

    /// Resolve the ADR-66 §4 text-fallback driver for this loop.
    ///
    /// `Some` only when there are tools to drive and the provider/model
    /// resolves to no native tool support (plugin providers are excluded —
    /// they are hard-gated to AnswerOnly tasks with an explicit error, and
    /// the driver must not bypass that gate).
    fn resolve_tool_driver(&self) -> Option<TextToolDriver> {
        let tools = self.tool_executor.tool_definitions();
        if tools.is_empty() {
            return None;
        }
        if !tool_driver::fallback_engaged(
            self.provider.provider_name(),
            &self.usage_model,
            self.advertised_tool_support,
        ) {
            return None;
        }
        Some(TextToolDriver::new(tools))
    }

    /// ADR-66 §4: resolve one provider turn through the text-fallback
    /// driver.
    ///
    /// Parses the turn's text for structured tool-call blocks — the
    /// parse-plus-bound decision is shared with the specialist agents in
    /// [`crate::agents::tool_blocks::parse_tool_blocks`]. A malformed
    /// block is repaired by re-prompting (bounded by
    /// [`tool_driver::MAX_REPAIR_ATTEMPTS`], each attempt audited and
    /// labeled); bound exhaustion fails the run loudly — never a silent
    /// completion. A turn with no block at all is a final answer in plain
    /// text; the loop's own completion semantics (including the
    /// action-required gate) decide whether that answer satisfies the task.
    #[allow(clippy::too_many_arguments)]
    async fn driver_resolve_turn(
        &mut self,
        driver: &mut TextToolDriver,
        task: &AgentTask,
        iteration: u32,
        files_modified: &[Utf8PathBuf],
        tool_events: &[ToolExecutionSummary],
        verification: &[VerificationSummary],
        retrieved_memory_block: &str,
        mut text: String,
        mut reasoning: Option<String>,
        mut usage: Option<CompletionUsage>,
        mut gemini_replay: Option<concerto_core::provider_replay::GeminiReplay>,
        messages: &mut Vec<Message>,
        correlation_id: Ulid,
        cancel: &CancellationToken,
    ) -> Result<CompletedTurn, OrchestratorError> {
        let provider = self.provider.provider_name();
        let model = self.usage_model.clone();
        let mut attempts = 0u32;
        loop {
            match parse_tool_blocks(driver, &text, attempts) {
                BlockDecision::Ready(calls) => {
                    // Fallback turns are labeled in the event stream and the
                    // audit log (ADR-66: `tool_driver: fallback`).
                    let _ = self.bus.publish_for_session(
                        task.session_id,
                        correlation_id,
                        EventKind::AgentThought {
                            agent_id: "single-agent".to_string(),
                            content: format!(
                                "tool_driver: fallback turn — {} tool call(s) parsed",
                                calls.len()
                            ),
                            kind: ThinkingKind::Detail,
                        },
                    );
                    self.tool_executor
                        .record_tool_driver_event(
                            task.session_id,
                            correlation_id,
                            provider,
                            &model,
                            "turn",
                            "fallback",
                            &format!("{} tool call(s) parsed from text", calls.len()),
                            cancel.clone(),
                        )
                        .await;
                    return Ok(CompletedTurn {
                        text,
                        reasoning,
                        tool_calls: calls,
                        usage,
                        gemini_replay: None,
                    });
                }
                BlockDecision::FinalAnswer(final_text) => {
                    return Ok(CompletedTurn {
                        gemini_replay: if final_text == text { gemini_replay } else { None },
                        text: final_text,
                        reasoning,
                        tool_calls: Vec::new(),
                        usage,
                    });
                }
                BlockDecision::Exhausted { reason } => {
                    let reply = Message {
                        role: Role::Assistant,
                        content: text.clone(),
                        tool_calls: None,
                        tool_results: None,
                        reasoning_content: reasoning.clone(),
                        tokens_in: usage.as_ref().and_then(|usage| usage.prompt_tokens),
                        tokens_out: usage.as_ref().and_then(|usage| usage.completion_tokens),
                        gemini_replay: gemini_replay.take(),
                    };
                    self.persist_provider_messages(task.session_id, std::slice::from_ref(&reply))
                        .await;
                    messages.push(reply);
                    self.tool_executor
                        .record_tool_driver_event(
                            task.session_id,
                            correlation_id,
                            provider,
                            &model,
                            "exhausted",
                            "exhausted",
                            &format!(
                                "bounded repair exhausted after {attempts} attempts: {reason}"
                            ),
                            cancel.clone(),
                        )
                        .await;
                    return Err(OrchestratorError::AgentLoopError(format!(
                        "tool_driver: text-fallback repair exhausted after {attempts} attempts \
                         (provider '{provider}', model '{model}'): {reason}"
                    )));
                }
                BlockDecision::Repair { reason } => {
                    attempts += 1;
                    let _ = self.bus.publish_for_session(
                        task.session_id,
                        correlation_id,
                        EventKind::AgentThought {
                            agent_id: "single-agent".to_string(),
                            content: format!(
                                "tool_driver: fallback repair attempt {attempts}: {reason}"
                            ),
                            kind: ThinkingKind::Detail,
                        },
                    );
                    self.tool_executor
                        .record_tool_driver_event(
                            task.session_id,
                            correlation_id,
                            provider,
                            &model,
                            "repair",
                            "fallback",
                            &format!("repair attempt {attempts}: {reason}"),
                            cancel.clone(),
                        )
                        .await;
                    // Re-prompt: the malformed reply stays in the history so
                    // the model can see its own defect, followed by the
                    // repair instruction.
                    messages.push(Message {
                        gemini_replay: gemini_replay.take(),
                        role: Role::Assistant,
                        content: text.clone(),
                        tool_calls: None,
                        tool_results: None,
                        reasoning_content: reasoning.clone(),
                        tokens_in: usage.as_ref().and_then(|usage| usage.prompt_tokens),
                        tokens_out: usage.as_ref().and_then(|usage| usage.completion_tokens),
                    });
                    messages.push(TextToolDriver::repair_message(&reason));
                    self.persist_provider_messages(
                        task.session_id,
                        &messages[messages.len() - 2..],
                    )
                    .await;
                    let mut request = self.build_provider_request(
                        &task.description,
                        iteration,
                        messages,
                        files_modified,
                        tool_events,
                        verification,
                        retrieved_memory_block,
                    );
                    request.session_id = Some(task.session_id);
                    driver.augment_request(&mut request);
                    let CompletedTurn {
                        text: repaired_text,
                        reasoning: repaired_reasoning,
                        usage: repaired_usage,
                        gemini_replay: repaired_replay,
                        ..
                    } = self
                        .call_provider_with_retry(
                            &mut request,
                            task.session_id,
                            task.id,
                            correlation_id,
                            iteration,
                            cancel,
                        )
                        .await?;
                    usage = repaired_usage;
                    text = repaired_text;
                    reasoning = repaired_reasoning;
                    gemini_replay = repaired_replay;
                }
            }
        }
    }

    /// Phase 4: Call the LLM provider through the shared retry boundary and
    /// collect the streaming response into text and tool calls.
    ///
    /// Delegates to [`crate::prompts::complete_provider_request`], which wraps
    /// stream creation and collection with the time-to-first-byte and
    /// stream-idle timeouts from the configured retry policy, discards
    /// incomplete attempts before retrying, and is cancel-aware. Tools only
    /// execute after a complete response has been collected.
    async fn call_provider_with_retry(
        &mut self,
        request: &mut CompletionRequest,
        session_id: Ulid,
        task_id: TaskId,
        correlation_id: Ulid,
        iteration: u32,
        cancel: &CancellationToken,
    ) -> Result<CompletedTurn, OrchestratorError> {
        if cancel.is_cancelled() {
            return Err(OrchestratorError::Cancelled);
        }
        if let Some(tracker) = &self.spend_tracker {
            crate::provider_budget::limit_request(tracker, self.provider.as_ref(), request)?;
        }
        self.provider_attempted = true;
        let _ = self.bus.publish_for_session(
            session_id,
            correlation_id,
            EventKind::AgentThought {
                agent_id: "single-agent".to_string(),
                content: format!("Iteration {iteration}: provider request started"),
                kind: ThinkingKind::LowLevel,
            },
        );
        let started = std::time::Instant::now();
        let result = crate::prompts::complete_provider_request(
            &self.provider,
            request,
            &self.retry_policy,
            &self.bus,
            session_id,
            task_id,
            cancel,
        )
        .await;
        if let Some((input, output)) = crate::provider_budget::terminal_tokens(request, &result) {
            self.record_completed_usage(input, output, started.elapsed(), session_id, task_id);
        }
        match result {
            Ok(turn) => Ok(turn),
            Err(OrchestratorError::Provider(ProviderError::CapabilityRefused {
                provider,
                model,
                capability,
            })) => {
                // ADR-66: every capability refusal is audited (fail-soft —
                // the row write must not mask the refusal itself), then the
                // error propagates loudly (§2(b): never send tool-less).
                self.tool_executor
                    .record_capability_refusal(
                        session_id,
                        Ulid::new(),
                        &provider,
                        &model,
                        &capability,
                        "request_build",
                        cancel.clone(),
                    )
                    .await;
                Err(OrchestratorError::Provider(ProviderError::CapabilityRefused {
                    provider,
                    model,
                    capability,
                }))
            }
            Err(error) => Err(error),
        }
    }

    /// Account for paid requests before handling the outcome. A truncated
    /// response carries metrics without entering executable history.
    fn record_completed_usage(
        &mut self,
        tokens_in: u64,
        tokens_out: u64,
        latency: std::time::Duration,
        session_id: Ulid,
        task_id: TaskId,
    ) {
        self.usage_tokens_in = self.usage_tokens_in.saturating_add(tokens_in);
        self.usage_tokens_out = self.usage_tokens_out.saturating_add(tokens_out);
        let cost = self.provider.approximate_cost(tokens_in, tokens_out);
        self.usage_cost_usd += cost;
        if let Some(tracker) = &self.spend_tracker {
            tracker.record(cost);
            crate::agent_runner::publish_spend_events(&self.bus, session_id, task_id.0, tracker);
        }
        self.usage_latency_ms = self.usage_latency_ms.saturating_add(latency.as_millis() as u64);
        if let Some(observer) = &self.run_observer {
            observer.usage(&self.provider_metrics());
        }
    }

    /// Phase 5: Process the provider's text response and tool calls.
    ///
    /// Pushes the assistant message to the conversation, attributes
    /// provider-reported usage to that assistant turn without duplicating the
    /// prompt count on an earlier user message,
    /// then evaluates whether the loop should break (task done), continue to
    /// the next iteration without executing tools (re-prompt needed), or
    /// proceed with tool execution.
    fn process_provider_response(
        turn: CompletedTurn,
        task_execution_mode: &TaskExecutionMode,
        file_changing_tool_count: u32,
        messages: &mut Vec<Message>,
        final_message: &mut String,
        completed: &mut bool,
    ) -> ProviderResponseAction {
        let CompletedTurn { text, reasoning, tool_calls, usage, gemini_replay } = turn;
        let action_required =
            matches!(task_execution_mode, TaskExecutionMode::ActionRequired { .. });

        // ADR-48 decision 4: keep the provider-reported usage. A missing count
        // means the provider did not report one for this message; both `None`
        // and `0` are legitimate values, so no coalescing happens here.
        let (tokens_in, tokens_out) = match usage {
            Some(CompletionUsage { prompt_tokens, completion_tokens, .. }) => {
                (prompt_tokens, completion_tokens)
            }
            None => (None, None),
        };

        messages.push(Message {
            gemini_replay,
            role: Role::Assistant,
            content: text.to_string(),
            tool_calls: if tool_calls.is_empty() { None } else { Some(tool_calls.to_vec()) },
            tool_results: None,
            reasoning_content: non_empty_reasoning(reasoning),
            tokens_in,
            tokens_out,
        });

        // Single-agent loop contract (issue #145): when the provider returns
        // no tool calls, prose completes the turn in every mode except
        // `ActionRequired`. `AnswerOnly` and `CoordinatorDecides` both set the
        // final message, mark the run `completed`, and break — `CoordinatorDecides`
        // must not fall through to `Proceed`, or `decide_exit` would report
        // `IterationCapHit` for a run that actually finished in prose.
        // `ActionRequired` alone treats a text-only response as a retry (or a
        // close, once file-changing work already exists).
        if tool_calls.is_empty() {
            match task_execution_mode {
                TaskExecutionMode::AnswerOnly => {
                    *final_message = text.to_string();
                    *completed = true;
                    return ProviderResponseAction::Break;
                }
                // Coordinator-decides prose completion: identical outcome to
                // `AnswerOnly` — no mandatory-dispatch invariant in this loop.
                TaskExecutionMode::CoordinatorDecides => {
                    *final_message = text.to_string();
                    *completed = true;
                    return ProviderResponseAction::Break;
                }
                TaskExecutionMode::ActionRequired { .. } => {
                    if file_changing_tool_count > 0 {
                        *final_message = text.trim().to_string();
                        *completed = true;
                        return ProviderResponseAction::Break;
                    }

                    return ProviderResponseAction::ContinueIteration;
                }
                // `TaskExecutionMode` is `#[non_exhaustive]` in `concerto-core`,
                // so this crate cannot match it without a catch-all arm. Every
                // variant that exists today is handled above; the arm only
                // absorbs variants added later, which conservatively fall
                // through to `Proceed` (tool execution) rather than being
                // silently treated as prose completion.
                _ => {}
            }
        } else if !text.trim().is_empty() && !action_required {
            *final_message = text.to_string();
        }

        ProviderResponseAction::Proceed
    }

    /// Phase 6: Execute tool calls by dispatching each one through
    /// `execute_single_tool_call`.
    #[allow(clippy::too_many_arguments)]
    async fn execute_tool_calls(
        &mut self,
        tool_calls: &[ToolCall],
        task: &AgentTask,
        correlation_id: Ulid,
        session: &SessionContext,
        cancel: CancellationToken,
        tool_call_count: &mut u32,
        file_changing_tool_count: &mut u32,
        files_modified: &mut Vec<Utf8PathBuf>,
        tool_events: &mut Vec<ToolExecutionSummary>,
        messages: &mut Vec<Message>,
    ) -> Result<(), OrchestratorError> {
        for tc in tool_calls {
            let transcript_start = messages.len();
            let (before, event_start, file_start) =
                (*tool_call_count, tool_events.len(), files_modified.len());
            let result = self
                .execute_single_tool_call(
                    tc,
                    task,
                    correlation_id,
                    session,
                    cancel.clone(),
                    tool_call_count,
                    file_changing_tool_count,
                    files_modified,
                    tool_events,
                    messages,
                )
                .await;
            if let Some(observer) = &self.run_observer {
                observer.tools(
                    tool_call_count.saturating_sub(before),
                    &tool_events[event_start..],
                    &files_modified[file_start..],
                );
            }
            self.persist_provider_messages(task.session_id, &messages[transcript_start..]).await;
            result?;
            // An approval timeout pauses the run: stop the remaining calls in
            // this batch so no further tool call is issued while awaiting the
            // user. `run_once` turns it into `AgentRunExit::AwaitingApproval`.
            if self.pending_approval.is_some() {
                break;
            }
        }
        Ok(())
    }

    /// Phase 8: Run evaluation (test suite) on modified files. Delegates to
    /// the verification service's shared harness entry point
    /// ([`crate::verify::run_project_tests`], H05 single-implementation
    /// rule), stamped with this run's clock. `AgentOutput.eval_result`
    /// semantics are UNCHANGED: `Some` only for an actually-finished harness
    /// run; unavailable/error/cancelled checks remain typed in the ledger.
    async fn run_evaluation(
        &self,
        files_modified: &[Utf8PathBuf],
        cancel: CancellationToken,
    ) -> (Option<concerto_core::types::EvalResult>, Vec<VerificationSummary>) {
        crate::verify::run_project_tests(
            &self.eval,
            &self.project_root,
            files_modified,
            &self.verification_stamp(),
            cancel,
        )
        .await
    }

    /// Phase 9: Build an `AgentOutput` summarising the current progress
    /// for the caller to return or to pass to exit-decision helpers.
    #[allow(clippy::too_many_arguments)]
    fn build_agent_output(
        &self,
        task: &AgentTask,
        final_message: &str,
        files_modified: &[Utf8PathBuf],
        tool_call_count: u32,
        eval_result: &Option<concerto_core::types::EvalResult>,
        tool_events: &[ToolExecutionSummary],
        verification: &[VerificationSummary],
    ) -> AgentOutput {
        // files_modified hygiene (smoke follow-up round 2): the accumulator
        // records audited-mutation argument paths, which can carry directory
        // spellings (`hexview/`, `.`) or targets that never existed as files.
        // Run artifacts must contain only real, in-root, regular files.
        let files_modified =
            crate::tool_facts::sanitize_files_modified(&self.project_root, files_modified);
        AgentOutput {
            task_id: task.id,
            session_id: task.session_id,
            final_message: final_message.to_string(),
            files_modified,
            tool_call_count,
            eval_result: eval_result.clone(),
            tool_events: tool_events.to_vec(),
            verification: verification.to_vec(),
            project_root: Some(
                camino::Utf8PathBuf::from_path_buf(self.project_root.clone()).unwrap_or_default(),
            ),
            completion_status: concerto_core::types::AgentCompletionStatus::Partial,
            provider_metrics: self.provider_metrics(),
            checkpoint_json: None,
            provider_error_class: None,
            recording_integrity: None,
        }
    }

    /// Phase 10: Decide whether to exit with a blocking error or iteration-cap
    /// return. Returns `Ok(Some(exit))` for non-Done exits, `Ok(None)` when the
    /// caller should proceed to `finalize_completion`.
    ///
    /// ADR-82 slice 4 (R5) as completed by H04: with
    /// [`Self::strict_verification_gate`] armed, an `ActionRequired {
    /// require_verification: true }` task whose run-scoped verification ledger
    /// holds no *fresh-passing* record exits `Blocked` here instead of
    /// warn-and-complete. "Task finished" (`completed`) and "required
    /// verification passed" (ledger state) are reported as distinct states in
    /// the `Blocked` reason; the reason carries the machine-checkable
    /// `strict_verification_gate`, `task_finished=`, `verification_passed=`,
    /// `require_verification=`, `records=`, per-record `outcomes=[..]`,
    /// `freshness=`, and (for stale passes) `stale_detail=[..]` ledger tokens.
    /// Flag off (the default) preserves the exit decision here. Finalization
    /// still refuses successful completion for failed or unmet verification.
    #[allow(clippy::too_many_arguments)]
    fn decide_exit(
        &mut self,
        task: &AgentTask,
        output: &AgentOutput,
        successful_calls: u32,
        file_changing_tool_count: u32,
        // Cross-round audited file-changing carry (completion-fix, see
        // `run_once`): the check reconciles with the audited write path, so
        // a write that succeeded in an earlier continuation round is not
        // treated as "no file-changing tool call succeeded".
        prior_progress: Option<&AgentOutput>,
        eval_result: &Option<concerto_core::types::EvalResult>,
        completed: bool,
        messages: Vec<Message>,
    ) -> Result<Option<AgentRunExit>, OrchestratorError> {
        // Carry the full conversation forward for any auto-continuation round.
        self.initial_messages = messages;

        if self.inspection_only && completed && output.final_message.trim().is_empty() {
            return Ok(Some(AgentRunExit::Blocked {
                reason: "The provider returned no answer to the inspection request.".into(),
                partial: output.clone(),
            }));
        }

        // Action-required completion checks run for EVERY exit (natural
        // completion OR iteration cap): a task that required file changes but
        // produced none is blocked, never silently reported as "done".
        if let TaskExecutionMode::ActionRequired { min_tool_calls, require_verification } =
            task.execution_mode
        {
            // The minimum applies to the completed task, across all rounds.
            // A capped round with real progress can continue toward it. Keep
            // the existing no-tools failure for a run that never acted at all.
            if successful_calls < min_tool_calls && (completed || successful_calls == 0) {
                if output.tool_events.iter().any(|event| !event.success)
                    || prior_progress
                        .is_some_and(|prior| prior.tool_events.iter().any(|event| !event.success))
                {
                    return Ok(Some(AgentRunExit::Blocked {
                        reason: unsuccessful_action(
                            output,
                            prior_progress,
                            successful_calls,
                            min_tool_calls,
                        ),
                        partial: output.clone(),
                    }));
                }
                return Err(OrchestratorError::ExecutionRequiredButNoTools);
            }

            // Counter reconciliation (completion-fix): the round-scoped
            // in-loop counter is authoritative for THIS round, but the
            // audited write path accumulates across rounds (both the
            // cross-round carry and this round's own audited tool counts).
            // The Blocked verdict fires only when BOTH views report zero.
            if file_changing_tool_count == 0
                && prior_progress.is_none_or(|prior| audited_file_changes(prior) == 0)
                && audited_file_changes(output) == 0
            {
                return Ok(Some(AgentRunExit::Blocked {
                    reason: unsuccessful_action(
                        output,
                        prior_progress,
                        successful_calls,
                        min_tool_calls,
                    ),
                    partial: output.clone(),
                }));
            }
            if require_verification && eval_result.is_none() {
                tracing::warn!(
                    task_id = %task.id,
                    "action-required task completed without verification result"
                );
            }
            // ADR-82 slice 4 (opt-in only) as completed by H04: the warn above
            // is preserved verbatim on every path, flag on or off. With the
            // gate armed, an unmet `require_verification` contract additionally
            // refuses the completion claim: no *fresh-passing* record in the
            // run-scoped ledger means the required verification never passed
            // on the current workspace state, so the run exits `Blocked` with
            // the ledger state in the reason instead of proceeding to
            // `finalize_completion`. A stale typed pass (superseded check,
            // moved generation, changed bytes) does NOT satisfy the contract.
            // Flag off (default) falls through exactly as before.
            if require_verification && self.strict_verification_gate {
                let ledger = self.evaluate_gate_ledger(output);
                if ledger.fresh == 0 {
                    let freshness = ledger.freshness(output.verification.len());
                    return Ok(Some(AgentRunExit::Blocked {
                        reason: crate::verify::strict_gate_blocked_reason(
                            output,
                            completed,
                            freshness,
                            &ledger.stale,
                        ),
                        partial: output.clone(),
                    }));
                }
            }
        }

        if !completed {
            return Ok(Some(AgentRunExit::IterationCapHit {
                reason: format!("iteration cap hit after {} iterations", self.max_iterations),
                partial: output.clone(),
            }));
        }

        // Proceed to finalize_completion
        Ok(None)
    }

    /// Phase 11: settle a naturally finished loop. Task success also requires
    /// honest verification; output, live events and durable state use the same
    /// completion status. A finished loop may therefore return Partial.
    #[allow(clippy::too_many_arguments)]
    async fn finalize_completion(
        &mut self,
        task: &AgentTask,
        session: &SessionContext,
        mut output: AgentOutput,
        tool_call_count: u32,
        files_modified: &[Utf8PathBuf],
        correlation_id: Ulid,
        cancel: CancellationToken,
    ) -> Result<AgentRunExit, OrchestratorError> {
        if cancel.is_cancelled() {
            self.state = AgentState::Cancelled;
            return Err(OrchestratorError::Cancelled);
        }
        self.state = AgentState::Completed;
        let blocker = verification_completion_blocker(task, &output);
        output.completion_status = if blocker.is_some() {
            concerto_core::types::AgentCompletionStatus::Partial
        } else {
            concerto_core::types::AgentCompletionStatus::Completed
        };
        if let Some(reason) = blocker {
            let reason: String = reason.chars().take(END_REASON_CHARS).collect();
            if !output.final_message.is_empty() {
                output.final_message.push_str("\n\n");
            }
            output.final_message.push_str("Verification incomplete: ");
            output.final_message.push_str(&reason);
            let decision_kind = if output.eval_result.as_ref().is_some_and(|result| !result.passed)
            {
                "agent-loop-eval-downgrade"
            } else {
                "agent-loop-verification-downgrade"
            };
            self.tool_executor
                .record_coordinator_decision(
                    task.session_id,
                    concerto_core::ids::new_id(),
                    decision_kind,
                    &reason,
                    CancellationToken::new(),
                )
                .await;
        }
        let success =
            output.completion_status == concerto_core::types::AgentCompletionStatus::Completed;
        let _ = self.bus.publish_for_session(
            task.session_id,
            correlation_id,
            EventKind::TaskCompleted { task_id: task.id, success },
        );

        self.store_task_summary(
            task,
            session,
            tool_call_count,
            files_modified,
            &output.final_message,
            cancel.clone(),
        )
        .await;

        Ok(AgentRunExit::Done(output))
    }

    /// Store a task-completion summary entry in the project memory store.
    async fn store_task_summary(
        &self,
        task: &AgentTask,
        session: &SessionContext,
        tool_call_count: u32,
        files_modified: &[camino::Utf8PathBuf],
        final_message: &str,
        cancel: CancellationToken,
    ) {
        let summary = format!(
            "Task: {}\nTool calls: {}\nResult: {}",
            task.description, tool_call_count, final_message
        );
        let summary_entry = MemoryEntry {
            id: MemoryId(Ulid::new()),
            project_id: session.project_id.clone(),
            namespace: MemoryNamespace::Project(session.project_id.clone()),
            content: summary,
            chunk_type: ChunkType::SessionSummary,
            model_id: None,
            model_version: None,
            metadata: serde_json::json!({
                "task_id": task.id.to_string(),
                "session_id": task.session_id.to_string(),
                "tool_call_count": tool_call_count,
                "files_modified": files_modified,
            }),
            expires_at: None,
            created_at: time::OffsetDateTime::now_utc(),
        };
        let _ = self.memory.store(summary_entry, cancel).await;
    }

    // -----------------------------------------------------------------------
    // Best-effort session persistence
    //
    // These helpers never abort the agent run. A persistence failure is
    // logged as a warning so the user still gets their result; only the
    // durable record is lost.
    // -----------------------------------------------------------------------

    async fn persist_provider_messages(&self, session_id: Ulid, messages: &[Message]) {
        if !messages.is_empty() {
            if let Some(sink) = &self.message_sink {
                // A panic while holding this lock poisons it; recover the
                // guard so history capture keeps working for the rest of the
                // process (the run itself must not fail because of telemetry).
                let mut guard = match sink.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                guard.extend_from_slice(messages);
            }
        }
        if let Err(error) = crate::provider_transcript::append_completed_messages(
            self.session_store.as_ref(),
            session_id,
            messages,
            CancellationToken::new(),
        )
        .await
        {
            self.degraded.store(true, Ordering::Relaxed);
            tracing::warn!(%error, %session_id, "failed to persist completed provider conversation");
        }
    }

    async fn persist_run_start(&self, task: &AgentTask, cancel: CancellationToken) {
        let Some(store) = &self.session_store else {
            return;
        };
        let session_id = task.session_id;

        if cancel.is_cancelled() {
            return;
        }
        if let Err(e) = store.create_task(task, cancel.clone()).await {
            self.degraded.store(true, Ordering::Relaxed);
            tracing::warn!(error = %e, "failed to persist task row");
        }

        let event = Event::new(
            Ulid::new(),
            session_id,
            EventKind::TaskStarted { task_id: task.id, description: task.description.clone() },
        );
        if cancel.is_cancelled() {
            return;
        }
        if let Err(e) = store.record_event(session_id, &event, cancel.clone()).await {
            self.degraded.store(true, Ordering::Relaxed);
            tracing::warn!(error = %e, "failed to persist TaskStarted event");
        }

        // Run-start row: no provider call has happened yet, so there is no
        // usage to record — tokens stay `None` by design.
        let user_msg = Message {
            gemini_replay: None,
            role: Role::User,
            content: task.description.clone(),
            tool_calls: None,
            tool_results: None,
            reasoning_content: None,
            tokens_in: None,
            tokens_out: None,
        };
        if cancel.is_cancelled() {
            return;
        }
        if let Err(e) = store.append_messages(session_id, &[user_msg], cancel.clone()).await {
            self.degraded.store(true, Ordering::Relaxed);
            tracing::warn!(error = %e, "failed to persist user message");
        }
    }

    async fn persist_run_success(
        &self,
        session_id: Ulid,
        output: &AgentOutput,
        cancel: CancellationToken,
    ) {
        let Some(store) = &self.session_store else {
            return;
        };

        let outcome = crate::provider_transcript::run_outcome(output);
        self.persist_provider_messages(session_id, &[outcome]).await;

        if cancel.is_cancelled() {
            return;
        }
        // Truthful completion (completion-status fix): the TaskCompleted
        // event and the task row mirror `AgentOutput.completion_status` —
        // never an unconditional transport-level `success: true`. A partial
        // landing (verification failure) persists `success: false` with a `partial`
        // task row, exactly like `persist_run_partial`.
        let success =
            output.completion_status == concerto_core::types::AgentCompletionStatus::Completed;
        if let Err(e) = store
            .update_task_status(
                output.task_id,
                if success { "completed" } else { "partial" },
                cancel.clone(),
            )
            .await
        {
            self.degraded.store(true, Ordering::Relaxed);
            tracing::warn!(error = %e, "failed to update task status");
        }

        let event = Event::new(
            Ulid::new(),
            session_id,
            EventKind::TaskCompleted { task_id: output.task_id, success },
        );
        if cancel.is_cancelled() {
            return;
        }
        if let Err(e) = store.record_event(session_id, &event, cancel.clone()).await {
            self.degraded.store(true, Ordering::Relaxed);
            tracing::warn!(error = %e, "failed to persist TaskCompleted event");
        }
    }

    async fn persist_run_partial(
        &self,
        session_id: Ulid,
        output: &AgentOutput,
        cancel: CancellationToken,
    ) {
        let Some(store) = &self.session_store else {
            return;
        };

        let outcome = crate::provider_transcript::run_outcome(output);
        self.persist_provider_messages(session_id, &[outcome]).await;

        if cancel.is_cancelled() {
            return;
        }
        if let Err(e) = store.update_task_status(output.task_id, "partial", cancel.clone()).await {
            self.degraded.store(true, Ordering::Relaxed);
            tracing::warn!(error = %e, "failed to update task status");
        }

        let event = Event::new(
            Ulid::new(),
            session_id,
            EventKind::TaskCompleted { task_id: output.task_id, success: false },
        );
        if cancel.is_cancelled() {
            return;
        }
        if let Err(e) = store.record_event(session_id, &event, cancel.clone()).await {
            self.degraded.store(true, Ordering::Relaxed);
            tracing::warn!(error = %e, "failed to persist TaskCompleted event");
        }
    }

    /// Returns the current agent state.
    pub fn state(&self) -> AgentState {
        self.state
    }

    /// Tool-call guard (VALIDATE → COERCE → INFER → EXTRACT → REPAIR):
    /// normalize weak-model arguments against the tool's advertised JSON
    /// Schema before the cycle budget or the executor sees the call.
    ///
    /// * parses `null`/empty/stringified arguments (including fenced JSON
    ///   blocks) into an object;
    /// * applies schema-guided safe coercions (string → number/boolean, enum
    ///   case normalization, unknown-key stripping), logging every fix;
    /// * validates required fields, types, and enum membership; on failure
    ///   attempts per-tool heuristic inference (adaptive tool-guard Solution
    ///   3) for required fields that are absent or `null` — e.g. filesystem
    ///   `operation` from path shape, shell `command` recovered from a `cmd`
    ///   alias — accepting the result only when the completed arguments
    ///   re-validate cleanly;
    /// * when structured arguments and heuristics both fail, recovers the
    ///   arguments from the model's own assistant message text
    ///   ([`tool_guard::extract_from_text`], live-audit backstop) when the
    ///   text states the call (e.g. `operation="read" path="src/main.rs"`),
    ///   merging and re-validating before anything executes;
    /// * otherwise injects a structured corrective `ToolResult` (bounded by
    ///   [`tool_guard::MAX_TOOL_GUARD_REJECTS`] per tool name per run) so the
    ///   model retries with corrected arguments.
    ///
    /// `assistant_text` is the latest assistant message text (`None` skips
    /// text extraction; see [`latest_assistant_text`]).
    ///
    /// Tools without a schema in the registry pass through untouched — the
    /// executor and policy engine own unknown-tool errors. The guard adds no
    /// `await` points, so the caller's `CancellationToken` is unaffected.
    fn guard_tool_call(&mut self, tc: &ToolCall, assistant_text: Option<&str>) -> GuardOutcome {
        let parsed = tool_guard::parse_tool_arguments(&tc.arguments);
        let definitions = self.tool_executor.tool_definitions();
        let Some(schema) =
            definitions.iter().find(|definition| definition.name == tc.name).map(|d| &d.parameters)
        else {
            return GuardOutcome::Pass(parsed);
        };

        // The original parse result is kept for heuristic alias recovery:
        // coercion strips hallucinated alias keys (`cmd`, `file`, ...), which
        // are exactly the alternative field names the heuristics recover.
        let (coerced, coercions) = tool_guard::coerce_arguments(parsed.clone(), schema);
        if !coercions.is_empty() {
            tracing::warn!(
                tool = %tc.name,
                coercions = ?coercions,
                "tool-call guard coerced tool arguments"
            );
        }

        let errors = tool_guard::validate_arguments(&coerced, schema);
        if errors.is_empty() {
            self.tool_guard_rejects.remove(&tc.name);
            return GuardOutcome::Pass(coerced);
        }

        // Heuristic inference (Solution 3): last-mile recovery for unresolved
        // required fields before coaching the model. Conservative by
        // construction — fills only absent/`null` slots, logged, and accepted
        // only when the completed arguments validate cleanly; anything else
        // falls through to the corrective reject below with the original
        // errors (no silent guesses).
        let mut repaired = coerced;
        if let Some(notes) = tool_guard::heuristic_infer(&tc.name, &parsed, &mut repaired, schema) {
            // The fills stay on the outer `repaired` (text extraction may
            // merge over them below); the re-coerce validates a copy.
            let (repaired, repair_coercions) =
                tool_guard::coerce_arguments(repaired.clone(), schema);
            if tool_guard::validate_arguments(&repaired, schema).is_empty() {
                tracing::warn!(
                    tool = %tc.name,
                    heuristic_inferred = ?notes,
                    coercions = ?repair_coercions,
                    "tool-call guard heuristically inferred missing tool arguments"
                );
                self.tool_guard_rejects.remove(&tc.name);
                return GuardOutcome::Pass(repaired);
            }
        }

        // Text-intent extraction (live-audit backstop): when the structured
        // arguments and heuristics both fail but the model's own message text
        // states the call (e.g. `operation="read" path="src/main.rs"`), the
        // arguments are recovered from that text. Conservative by
        // construction (see [`tool_guard::extract_from_text`]) and accepted
        // only when the merged arguments re-validate cleanly; anything else
        // falls through to the corrective reject below unchanged — the
        // fast-fail on empty args still applies when the text yields nothing.
        if let Some(text) = assistant_text {
            if let Some(extracted) = tool_guard::extract_from_text(text, &tc.name, schema) {
                let merged = tool_guard::merge_extracted_arguments(extracted, &repaired);
                let (merged, _merge_coercions) = tool_guard::coerce_arguments(merged, schema);
                if tool_guard::validate_arguments(&merged, schema).is_empty() {
                    self.tool_guard_rejects.remove(&tc.name);
                    return GuardOutcome::Pass(merged);
                }
            }
        }

        // Live-proven (Sep 2026 audit): a model emitting zero-argument calls
        // never corrects on coaching — retries only burn iterations. Fail
        // fast on empty args; keep bounded retries for partial args (some
        // keys present), where the example can actually guide a repair.
        let has_keys = parsed.as_object().is_some_and(|map| !map.is_empty());
        let reject_count = self.tool_guard_rejects.entry(tc.name.clone()).or_insert(0);
        *reject_count += 1;
        let exhausted = !has_keys || *reject_count > tool_guard::MAX_TOOL_GUARD_REJECTS;
        let content = tool_guard::corrective_message_text(&tc.name, &errors, schema, exhausted);
        let payload = tool_guard::corrective_tool_result(&tc.name, &errors, schema, exhausted);
        tracing::warn!(
            tool = %tc.name,
            reject_count,
            exhausted,
            errors = ?errors,
            "tool-call guard rejected tool arguments; injecting corrective tool result"
        );
        GuardOutcome::Reject {
            summary: format!("invalid arguments: {}", errors.first().cloned().unwrap_or_default()),
            content,
            payload,
        }
    }

    /// The per-attempt gate idempotency key for a provider tool-call id.
    ///
    /// The FIRST occurrence of `tc_id` keeps that id, so a supervisor restart
    /// replaying the same script re-submits the same durable key and the gate
    /// replays its stored `write-applied` decision instead of re-executing
    /// (WAL-before-execute crash replay). Any later occurrence of the same id
    /// within the run — the model retrying a denied call — gets a fresh
    /// suffixed key so it re-evaluates instead of replaying a stale
    /// `write-rejected` ("write decisions are set-once per call_id").
    ///
    /// State lives in [`Self::tool_attempts`], cleared at run start.
    fn gate_attempt_id(&mut self, tc_id: &str) -> String {
        let occurrence = self.tool_attempts.entry(tc_id.to_owned()).or_insert(0);
        *occurrence += 1;
        if *occurrence == 1 {
            tc_id.to_owned()
        } else {
            format!("{tc_id}#attempt-{}", *occurrence)
        }
    }

    /// Execute a single tool call: tool-guard validation, cycle-budget check,
    /// approval, execution, and structured result persistence.
    #[allow(clippy::too_many_arguments)]
    async fn execute_single_tool_call(
        &mut self,
        tc: &concerto_core::types::ToolCall,
        task: &AgentTask,
        correlation_id: Ulid,
        session: &SessionContext,
        cancel: CancellationToken,
        tool_call_count: &mut u32,
        file_changing_tool_count: &mut u32,
        files_modified: &mut Vec<camino::Utf8PathBuf>,
        tool_events: &mut Vec<ToolExecutionSummary>,
        messages: &mut Vec<Message>,
    ) -> Result<(), OrchestratorError> {
        // Tool-call guard (VALIDATE → COERCE → INFER → EXTRACT → REPAIR):
        // normalize the provider-accumulated arguments against the tool's
        // schema before anything else sees them. The assistant message that
        // carried these tool calls was pushed before execution started, so
        // its text is available for the guard's text-intent extraction
        // backstop. Rejected calls never execute and never touch the cycle
        // budget; the model receives a corrective tool result instead and
        // retries on the next iteration.
        let assistant_text = latest_assistant_text(messages);
        let arguments = match self.guard_tool_call(tc, assistant_text) {
            GuardOutcome::Pass(arguments) => arguments,
            GuardOutcome::Reject { summary, content, payload } => {
                *tool_call_count += 1;
                tool_events.push(ToolExecutionSummary {
                    tool_name: tc.name.clone(),
                    operation: None,
                    path: None,
                    success: false,
                    summary: summary.clone(),
                    // Rejected before execution: no canonical call happened.
                    canonical_tool: None,
                    canonical_operation: None,
                    failure: None,
                    at: Some(time::OffsetDateTime::now_utc()),
                    // Rejected before argument normalization: no input key.
                    input_fingerprint: None,
                });
                let _ = self.bus.publish_for_session(
                    task.session_id,
                    correlation_id,
                    EventKind::ToolExecutionFinished {
                        tool_name: tc.name.clone(),
                        duration_ms: 0,
                        success: false,
                        detail: Some(summary),
                    },
                );
                let _ = self.bus.publish_for_session(
                    task.session_id,
                    correlation_id,
                    EventKind::AgentThought {
                        agent_id: "single-agent".to_string(),
                        content: content.clone(),
                        kind: ThinkingKind::Detail,
                    },
                );
                messages.push(Message {
                    gemini_replay: None,
                    role: Role::Tool,
                    content,
                    tool_calls: None,
                    tool_results: Some(vec![concerto_core::types::ToolResult {
                        id: tc.id.clone(),
                        name: tc.name.clone(),
                        content: payload,
                    }]),
                    reasoning_content: None,
                    tokens_in: None,
                    tokens_out: None,
                });
                return Ok(());
            }
        };

        let input_hash = blake3::hash(arguments.to_string().as_bytes());
        let input_key = input_hash.to_hex()[..16].to_string();

        // DETERMINISTIC-FAILURE LEDGER (refusal): this exact
        // `(tool, input)` pair already failed with a precondition that is
        // provably absent (missing path, denied permission, containment
        // rejection), so executing it again cannot succeed. The refusal runs
        // BEFORE the cycle-budget approval prompt: asking the user to approve
        // a provably impossible action is noise, and spending another attempt
        // on it is pure cost. The tool result is terminal — it names the
        // failure and tells the model to change the action — so a model that
        // adapts keeps making progress, while a model that repeats the call
        // costs zero executions per repeat.
        if let Some(first_failure) =
            self.deterministic_failures.get(&(tc.name.clone(), input_key.clone())).cloned()
        {
            let summary = format!(
                "impossible action refused: '{}' with identical input already failed \
                 ({first_failure}); change the action instead of repeating it",
                tc.name
            );
            let content = format!(
                "[IMPOSSIBLE ACTION] Tool '{}' with this exact input already failed as \
                 impossible: {first_failure}. Do not re-issue this identical call — the \
                 workspace state that made it fail has not changed. Fix the precondition \
                 first (create the missing path, change permissions, or choose a \
                 different action), then call again.",
                tc.name
            );
            let payload = serde_json::json!({
                "error": "impossible_action",
                "tool": tc.name,
                "message": first_failure,
                "hint": "identical repeat refused: change the action or its input",
            });
            *tool_call_count += 1;
            tool_events.push(ToolExecutionSummary {
                tool_name: tc.name.clone(),
                operation: None,
                path: None,
                success: false,
                summary: summary.clone(),
                // Refused before execution: no canonical call happened.
                canonical_tool: None,
                canonical_operation: None,
                failure: None,
                at: Some(time::OffsetDateTime::now_utc()),
                // The refusal keys on the same normalized input the ledger uses.
                input_fingerprint: Some(input_key.clone()),
            });
            let _ = self.bus.publish_for_session(
                task.session_id,
                correlation_id,
                EventKind::ToolExecutionFinished {
                    tool_name: tc.name.clone(),
                    duration_ms: 0,
                    success: false,
                    detail: Some(summary),
                },
            );
            let _ = self.bus.publish_for_session(
                task.session_id,
                correlation_id,
                EventKind::AgentThought {
                    agent_id: "single-agent".to_string(),
                    content: content.clone(),
                    kind: ThinkingKind::Detail,
                },
            );
            messages.push(Message {
                gemini_replay: None,
                role: Role::Tool,
                content,
                tool_calls: None,
                tool_results: Some(vec![concerto_core::types::ToolResult {
                    id: tc.id.clone(),
                    name: tc.name.clone(),
                    content: payload,
                }]),
                reasoning_content: None,
                tokens_in: None,
                tokens_out: None,
            });
            return Ok(());
        }

        // Check cycle budget — on repeat, pause and ask the user
        // rather than hard-failing (roadmap requirement 3.2).
        if let Err(e) = self.cycle_budget.record(&tc.name, &input_hash.to_hex()[..16]) {
            let _ = self.bus.publish_for_session(
                task.session_id,
                correlation_id,
                EventKind::CycleBudgetExceeded {
                    task_id: task.id,
                    tool_name: tc.name.clone(),
                    call_count: 3,
                },
            );

            self.state = AgentState::AwaitingApproval;

            let action = PolicyAction {
                tool_name: &tc.name,
                input: &arguments,
                session_id: task.session_id,
                correlation_id: Ulid::new(),
                capability_requirements: CapabilitySet::default(),
                sandbox_profile: None,
                estimated_cost_usd: None,
                command_facts: None,
                orchestrator_authority: false,
                path_facts: None,
            };

            // No auto-expiry: this prompt parks until the user answers, and
            // cancellation (stop / teardown) is the escape hatch — it unwinds
            // the loop as cancelled (fail-closed: the call never runs) rather
            // than waiting on a dialog for a run that is already dead.
            let decision = tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    self.state = AgentState::Failed;
                    return Err(OrchestratorError::Cancelled);
                }
                decision = self.approval.request_approval(&action, cancel.clone()) => decision,
            };
            match decision {
                ApprovalDecision::Approve | ApprovalDecision::ApproveAllForSession => {
                    // User wants to continue despite the repeat — reset the
                    // tracker for this (tool, input) pair so it doesn't
                    // immediately refire, and fall through to execute the call.
                    self.cycle_budget.reset();
                    self.state = AgentState::Executing;
                }
                ApprovalDecision::Deny => {
                    self.state = AgentState::Failed;
                    return Err(e);
                }
                _ => {
                    self.state = AgentState::Failed;
                    return Err(e);
                }
            }
        }

        // Execute via tool executor
        let filesystem_operation = arguments.get("operation").and_then(|v| v.as_str());
        let detail_path = arguments.get("path").and_then(|v| v.as_str()).map(|s| s.to_string());
        let start_detail = match (tc.name.as_str(), filesystem_operation, &detail_path) {
            (_, Some(op), Some(p)) => Some(format!("{} {}", op, p)),
            (_, Some(op), None) => Some(op.to_string()),
            (_, None, Some(p)) => Some(format!("{} {}", tc.name, p)),
            (_, None, None) => None,
        };
        let _ = self.bus.publish_for_session(
            task.session_id,
            correlation_id,
            EventKind::ToolExecutionStarted {
                tool_name: tc.name.clone(),
                input_hash: input_hash.to_hex().to_string(),
                detail: start_detail.clone(),
            },
        );

        // ADR-82 slice 1: resolve the canonical policy-view identity once for
        // this call. The in-process backend owns the registry and resolves it;
        // the supervised child cannot see the registry, so it stays `None`
        // there and the legacy registered-name grammar is the fallback. The
        // canonical pair rides the tool summary and the evidence fact; the
        // registered name stays for attribution.
        let canonical = self.tool_executor.canonical_effect(&tc.name, &arguments);
        let canonical_tool = canonical.as_ref().map(|effect| effect.policy_name.clone());
        let canonical_operation = canonical.as_ref().and_then(|effect| effect.operation.clone());
        // ADR-65 §3: a completed tool command is evidence. Capture the
        // pre-write content hashes now (before execution) so the fact can
        // record the workspace state prior to this command — the write
        // classifier mirrors the in-arm file-change accounting below.
        let file_affecting = match &canonical {
            Some(effect) => crate::tool_facts::is_file_affecting_tool(
                &effect.policy_name,
                effect.operation.as_deref(),
            ),
            None => crate::tool_facts::is_file_affecting_tool_legacy(&tc.name, &arguments),
        };
        let pre_image_hashes = match &self.tool_facts {
            Some(facts) => {
                let affected = crate::tool_facts::extract_affected_paths(&arguments, None);
                facts.pre_image_hashes(&self.project_root, &affected, &cancel).await
            }
            None => HashMap::new(),
        };

        // Cache validation reads current bytes, so the advisory Allow check
        // must precede it. A non-Allow verdict or cache miss falls through to
        // normal policy-checked execution; the advisory check consumes no quota.
        let serve = match &self.tool_facts {
            Some(facts)
                if crate::read_cache::plain_single_path_read(&tc.name, &arguments).is_some()
                    && self
                        .tool_executor
                        .policy_verdict_is_allow(&tc.name, &arguments, session, cancel.clone())
                        .await =>
            {
                crate::read_cache::maybe_serve_read(
                    facts,
                    &self.project_root,
                    &tc.name,
                    &arguments,
                    &cancel,
                )
                .await
            }
            _ => None,
        };
        if let Some(serve) = serve {
            *tool_call_count += 1;
            // ADR-65 F1b: the serve consumed no executor decision row, so we
            // persist its own ServedFromCache audit row (fail-soft: a write
            // error is logged, never fails the serve).
            self.tool_executor
                .record_served_read_audit(
                    &tc.name,
                    &arguments,
                    &serve.path,
                    session,
                    cancel.clone(),
                )
                .await;
            let served_summary = format!("Read {} bytes from {}", serve.content.len(), serve.path);
            tool_events.push(ToolExecutionSummary {
                tool_name: tc.name.clone(),
                operation: Some("read".to_string()),
                path: Some(Utf8PathBuf::from(&serve.path)),
                success: true,
                summary: served_summary.clone(),
                canonical_tool: canonical_tool.clone(),
                canonical_operation: canonical_operation.clone(),
                failure: None,
                at: Some(time::OffsetDateTime::now_utc()),
                input_fingerprint: Some(input_key.clone()),
            });
            let served_data = serde_json::json!({
                "content": serve.content,
                "path": serve.path,
            });
            let _ = self.bus.publish_for_session(
                task.session_id,
                correlation_id,
                EventKind::ToolExecutionFinished {
                    tool_name: tc.name.clone(),
                    duration_ms: 0,
                    success: true,
                    detail: Some(served_summary.clone()),
                },
            );
            let tool_result_content = format!(
                "TOOL_RESULT\ntool: {}\nid: {}\nstatus: success\nsummary: {}\ndata: {}",
                tc.name,
                tc.id,
                served_summary,
                serde_json::to_string(&served_data).unwrap_or_else(|_| "{}".to_string())
            );
            messages.push(Message {
                gemini_replay: None,
                role: Role::Tool,
                content: tool_result_content.clone(),
                tool_calls: None,
                tool_results: Some(vec![concerto_core::types::ToolResult {
                    id: tc.id.clone(),
                    name: tc.name.clone(),
                    content: serde_json::json!({ "summary": served_summary, "data": served_data }),
                }]),
                reasoning_content: None,
                tokens_in: None,
                tokens_out: None,
            });
            self.record_served_read_fact(
                session,
                task,
                &tc.name,
                &arguments,
                &serve.event_id,
                canonical_tool.as_deref(),
                canonical_operation.as_deref(),
                &cancel,
            )
            .await;
            return Ok(());
        }

        // Gate dedup scoping: the idempotency key must be fresh per execution
        // ATTEMPT, not the provider's `ToolCall.id` reused across retries (see
        // [`Self::gate_attempt_id`]). `tc.id` stays the provider-visible
        // `ToolResult.id` in the messages below.
        let attempt_id = self.gate_attempt_id(&tc.id);
        match self
            .tool_executor
            .execute_with_authority(
                &tc.name,
                arguments.clone(),
                &attempt_id,
                session,
                cancel.clone(),
            )
            .await
        {
            Ok(output) => {
                *tool_call_count += 1;

                // Track file-changing tools separately. Reconciled with the
                // audited write path (completion fix, 2026-09-09 smoke): the
                // pre-execution classification reads the RAW arguments' tool
                // name / `operation` field, but the write path records what
                // the TOOL actually normalized and executed — alias keys
                // (`op`), content-inferred writes, and guard text-extracted
                // fills can all execute a real, audited mutation that the
                // raw-args classifier misses. A successful tool result that
                // itself records a materialized mutation (`materialized:
                // true`, the filesystem tool's write/delete success marker)
                // therefore counts exactly like a pre-classified one.
                let audited_mutation = file_affecting
                    || output.data.get("materialized").and_then(serde_json::Value::as_bool)
                        == Some(true);
                if audited_mutation {
                    *file_changing_tool_count += 1;

                    // A successful audited mutation changed the workspace, so
                    // every "provably impossible" proof recorded this run may
                    // now be stale (the missing path may have just been
                    // created). Drop the whole ledger so a corrected retry of
                    // an earlier action executes normally; a plain successful
                    // read does NOT clear it, so read/retry ping-pong against
                    // an impossible action stays refused.
                    self.deterministic_failures.clear();

                    if let Some(path) = arguments.get("path").and_then(|v| v.as_str()) {
                        let path = camino::Utf8PathBuf::from(path);
                        if !files_modified.contains(&path) {
                            files_modified.push(path);
                        }
                    } else if let Some(path) = output.data.get("path").and_then(|v| v.as_str()) {
                        let path = camino::Utf8PathBuf::from(path);
                        if !files_modified.contains(&path) {
                            files_modified.push(path);
                        }
                    } else if let Some(path) = output.data.get("file_path").and_then(|v| v.as_str())
                    {
                        let path = camino::Utf8PathBuf::from(path);
                        if !files_modified.contains(&path) {
                            files_modified.push(path);
                        }
                    }
                }

                tool_events.push(ToolExecutionSummary {
                    tool_name: tc.name.clone(),
                    operation: filesystem_operation.map(|s| s.to_string()),
                    path: detail_path.clone().map(camino::Utf8PathBuf::from),
                    success: true,
                    summary: output.summary.clone(),
                    canonical_tool: canonical_tool.clone(),
                    canonical_operation: canonical_operation.clone(),
                    failure: None,
                    at: Some(time::OffsetDateTime::now_utc()),
                    input_fingerprint: Some(input_key.clone()),
                });
                let finished_detail =
                    match output.data.get("absolute_path").and_then(|v| v.as_str()) {
                        Some(abs) => format!("{}  →  {}", output.summary, abs),
                        None => output.summary.clone(),
                    };

                let _ = self.bus.publish_for_session(
                    task.session_id,
                    correlation_id,
                    EventKind::ToolExecutionFinished {
                        tool_name: tc.name.clone(),
                        duration_ms: 0,
                        success: true,
                        detail: Some(finished_detail),
                    },
                );

                let tool_result_content = format!(
                    "TOOL_RESULT\ntool: {}\nid: {}\nstatus: success\nsummary: {}\ndata: {}",
                    tc.name,
                    tc.id,
                    output.summary,
                    serde_json::to_string(&output.data).unwrap_or_else(|_| "{}".to_string())
                );

                messages.push(Message {
                    gemini_replay: None,
                    role: Role::Tool,
                    content: tool_result_content.clone(),
                    tool_calls: None,
                    tool_results: Some(vec![concerto_core::types::ToolResult {
                        id: tc.id.clone(),
                        name: tc.name.clone(),
                        content: serde_json::to_value(&output).unwrap_or_default(),
                    }]),
                    reasoning_content: None,
                    tokens_in: None,
                    tokens_out: None,
                });

                self.record_tool_fact(
                    session,
                    task,
                    &tc.name,
                    &arguments,
                    true,
                    ToolOutcome::Ok,
                    None,
                    crate::tool_facts::extract_affected_paths(&arguments, Some(&output.data)),
                    audited_mutation,
                    pre_image_hashes.clone(),
                    canonical_tool.as_deref(),
                    canonical_operation.as_deref(),
                    None,
                    &cancel,
                )
                .await;

                // ADR-65 §4: cache the exact bytes of a successful plain read
                // (runs after the observation above, so the row exists) so an
                // identical later read can be served from cache. Fail-soft.
                if let Some(facts) = &self.tool_facts {
                    crate::read_cache::cache_read_output(
                        facts,
                        &self.project_root,
                        &tc.name,
                        &arguments,
                        &output.data,
                        &cancel,
                    )
                    .await;
                }

                // Bounded execution-failure repair (custom-ai-shell plan,
                // Phase C subset): a `shell` command that RAN but exited
                // non-zero earns a corrective user turn so the model can
                // retry a fixed command without consuming a continuation
                // round. Policy outcomes never reach this arm.
                if let Some(failure) = shell_repair::repairable_failure(&tc.name, &output) {
                    if let Some(repair) =
                        self.shell_repair_turn(task.session_id, tc, &arguments, failure, &cancel)
                    {
                        messages.push(repair);
                    }
                }
            }
            Err(ToolError::PausedAwaitingApproval {
                tool_name,
                detail,
                input_hash,
                correlation_id,
                timeout_secs,
            }) => {
                *tool_call_count += 1;
                // The executor no longer arms an approval timer (requests park
                // until answered), so this shape is no longer produced by the
                // live approval flow — it is retained for scripted/test and
                // resume compatibility. Handle it as the pause it describes:
                // record the preserved request and let `run_once` stop the
                // loop AwaitingApproval — no model retry, no second identical
                // call, no burned subtask retry.
                // H02: the park carries its typed envelope
                // (policy.awaiting_approval / awaiting-decision) on the
                // summary, so consumers never infer the park from prose.
                let mut approval_failure = crate::failure_diagnosis::tool_envelope(
                    &tc.name,
                    &ToolError::PausedAwaitingApproval {
                        tool_name: tool_name.clone(),
                        detail: detail.clone(),
                        input_hash: input_hash.clone(),
                        correlation_id,
                        timeout_secs,
                    },
                );
                approval_failure.correlation_id = Some(correlation_id.to_string());
                tool_events.push(ToolExecutionSummary {
                    tool_name: tc.name.clone(),
                    operation: filesystem_operation.map(|s| s.to_string()),
                    path: detail_path.clone().map(camino::Utf8PathBuf::from),
                    success: false,
                    summary: format!(
                        "awaiting approval (timed out after {timeout_secs}s): {detail}"
                    ),
                    canonical_tool: canonical_tool.clone(),
                    canonical_operation: canonical_operation.clone(),
                    failure: Some(approval_failure),
                    at: Some(time::OffsetDateTime::now_utc()),
                    input_fingerprint: Some(input_key.clone()),
                });
                let _ = self.bus.publish_for_session(
                    task.session_id,
                    correlation_id,
                    EventKind::ToolExecutionFinished {
                        tool_name: tc.name.clone(),
                        duration_ms: 0,
                        success: false,
                        detail: Some(format!("awaiting approval: {detail}")),
                    },
                );
                self.state = AgentState::AwaitingApproval;
                self.pending_approval = Some(concerto_core::types::PendingApprovalInfo {
                    tool_name,
                    detail,
                    input_hash,
                    correlation_id: correlation_id.to_string(),
                    timeout_secs,
                });
            }
            Err(ToolError::PolicyDenied { rule }) => {
                *tool_call_count += 1;
                // Supremacy invariant (item: gate-direct-abort): a gate denial
                // is a Coordinator Decision row too. Deny semantics are
                // unchanged — the call stays denied, the model still receives
                // the denial result — only the decision is now observable.
                self.tool_executor
                    .record_coordinator_decision(
                        task.session_id,
                        concerto_core::ids::new_id(),
                        "gate-policy-denied",
                        &format!("tool '{}' denied by policy rule '{rule}'", tc.name),
                        CancellationToken::new(),
                    )
                    .await;
                // H02: the denial carries its typed envelope (policy-denied /
                // do-not-re-issue) on the summary and the tool result, so
                // every downstream consumer classifies from the code — never
                // from parsing the denial text.
                let denial_failure = crate::failure_diagnosis::tool_envelope(
                    &tc.name,
                    &ToolError::PolicyDenied { rule: rule.clone() },
                );
                tool_events.push(ToolExecutionSummary {
                    tool_name: tc.name.clone(),
                    operation: filesystem_operation.map(|s| s.to_string()),
                    path: detail_path.clone().map(camino::Utf8PathBuf::from),
                    success: false,
                    summary: format!("policy denied: {}", rule),
                    canonical_tool: canonical_tool.clone(),
                    canonical_operation: canonical_operation.clone(),
                    failure: Some(denial_failure.clone()),
                    at: Some(time::OffsetDateTime::now_utc()),
                    input_fingerprint: Some(input_key.clone()),
                });
                let _ = self.bus.publish_for_session(
                    task.session_id,
                    correlation_id,
                    EventKind::ToolExecutionFinished {
                        tool_name: tc.name.clone(),
                        duration_ms: 0,
                        success: false,
                        detail: Some(format!("policy denied: {}", rule)),
                    },
                );
                let denial_msg = format!(
                    "[POLICY DENIED] Tool '{}' was blocked by the security policy: {}",
                    tc.name, rule
                );
                messages.push(Message {
                    gemini_replay: None,
                    role: Role::Tool,
                    content: denial_msg,
                    tool_calls: None,
                    tool_results: Some(vec![concerto_core::types::ToolResult {
                        id: tc.id.clone(),
                        name: tc.name.clone(),
                        content: serde_json::json!({ "error": "policy_denied", "rule": rule, "failure": denial_failure }),
                    }]),
                    reasoning_content: None,
                    tokens_in: None,
                    tokens_out: None,
                });
                // A policy-denied command never executed; record the refused
                // attempt as a negative fact (nothing changed on disk).
                self.record_tool_fact(
                    session,
                    task,
                    &tc.name,
                    &arguments,
                    false,
                    ToolOutcome::Denied,
                    None,
                    crate::tool_facts::extract_affected_paths(&arguments, None),
                    file_affecting,
                    pre_image_hashes.clone(),
                    canonical_tool.as_deref(),
                    canonical_operation.as_deref(),
                    Some(&denial_failure),
                    &cancel,
                )
                .await;
            }
            Err(e) => {
                *tool_call_count += 1;
                // Supremacy invariant (item: gate-direct-abort): a gate-proxy
                // cancellation (in_process/gate_proxy `Cancelled`) is a
                // documented terminal class — the control flow below is
                // unchanged — but it records a Coordinator Decision row so the
                // abort is never silent.
                if matches!(e, ToolError::Cancelled) {
                    self.tool_executor
                        .record_coordinator_decision(
                            task.session_id,
                            concerto_core::ids::new_id(),
                            "gate-cancelled",
                            &format!("tool '{}' cancelled at the write gate", tc.name),
                            CancellationToken::new(),
                        )
                        .await;
                }
                // ADR-82 slice 2: typed failure envelope. The loop only ever
                // sees `ToolError` (the orchestrator does not depend on the
                // shell crate), so the envelope is reconstructed from core
                // types alone. The origin derives from the registered tool
                // name: bridge tools (`mcp:*`, `plugin:*`) degrade to opaque.
                let failure = concerto_core::tool_failure::ToolFailure::from_error(
                    &e,
                    concerto_core::tool_failure::ToolFailureContext {
                        origin: concerto_core::tool_failure::ToolOrigin::for_tool_name(&tc.name),
                        correlation_id: Some(correlation_id.to_string()),
                        ..concerto_core::tool_failure::ToolFailureContext::builtin()
                    },
                );
                // DETERMINISTIC-FAILURE LEDGER (record): the precondition of
                // this exact `(tool, input)` is provably absent, so any later
                // identical repeat is refused before it executes (refusal arm
                // above). Approval pauses, policy denials, cancellation and
                // transient faults are NOT recorded — the first two have
                // their own arms, and the rest may resolve on a re-run.
                // Slice 2: the ledger stores the typed failure code instead
                // of prose; the refusal text renders it unchanged.
                if e.is_deterministic_failure() {
                    self.deterministic_failures
                        .insert((tc.name.clone(), input_key.clone()), failure.code.clone());
                }
                tool_events.push(ToolExecutionSummary {
                    tool_name: tc.name.clone(),
                    operation: filesystem_operation.map(|s| s.to_string()),
                    path: detail_path.clone().map(camino::Utf8PathBuf::from),
                    success: false,
                    summary: e.to_string(),
                    canonical_tool: canonical_tool.clone(),
                    canonical_operation: canonical_operation.clone(),
                    failure: Some(failure.clone()),
                    at: Some(time::OffsetDateTime::now_utc()),
                    input_fingerprint: Some(input_key.clone()),
                });
                let _ = self.bus.publish_for_session(
                    task.session_id,
                    correlation_id,
                    EventKind::ToolExecutionFinished {
                        tool_name: tc.name.clone(),
                        duration_ms: 0,
                        success: false,
                        detail: Some(e.to_string()),
                    },
                );
                let error_msg = format!(
                    "TOOL_RESULT\ntool: {}\nid: {}\nstatus: error\nsummary: Tool execution failed: {}\ndata: {{}}",
                    tc.name, tc.id, e
                );
                messages.push(Message {
                    gemini_replay: None,
                    role: Role::Tool,
                    content: error_msg,
                    tool_calls: None,
                    tool_results: Some(vec![concerto_core::types::ToolResult {
                        id: tc.id.clone(),
                        name: tc.name.clone(),
                        // Slice 2: the typed `failure` envelope rides
                        // alongside the legacy `error` key, which stays one
                        // release for prompt-shape compatibility.
                        content: serde_json::json!({ "error": "execution_failed", "message": e.to_string(), "failure": failure }),
                    }]),
                    reasoning_content: None,
                tokens_in: None,
                tokens_out: None,
                });
                // Execution errored before completing; record the failed
                // attempt as a negative fact, carrying the typed envelope.
                self.record_tool_fact(
                    session,
                    task,
                    &tc.name,
                    &arguments,
                    false,
                    tool_outcome_for_error(&e),
                    None,
                    crate::tool_facts::extract_affected_paths(&arguments, None),
                    file_affecting,
                    pre_image_hashes.clone(),
                    canonical_tool.as_deref(),
                    canonical_operation.as_deref(),
                    Some(&failure),
                    &cancel,
                )
                .await;

                // Bounded execution-failure repair (custom-ai-shell plan,
                // Phase C subset): process-level shell failures (timeout,
                // spawn failure) earn a corrective user turn the same way a
                // non-zero exit does. H02: the verdict classifies from the
                // typed envelope (disposition/code/category) — never from
                // parsing the message — with the opaque prose fallback when
                // the envelope is missing or opaque. Policy outcomes,
                // approval parks, containment blocks, and cancellation
                // surface unchanged.
                if let shell_repair::RepairVerdict::Repair(shell_failure) =
                    shell_repair::repair_verdict(&tc.name, &e, Some(&failure))
                {
                    if let Some(repair) = self.shell_repair_turn(
                        task.session_id,
                        tc,
                        &arguments,
                        shell_failure,
                        &cancel,
                    ) {
                        messages.push(repair);
                    }
                }
            }
        }
        Ok(())
    }

    /// Bounded shell-repair coaching (custom-ai-shell plan, Phase C subset).
    ///
    /// Consumes one unit of the per-call repair budget and returns the
    /// corrective `User` turn to append to the conversation; the next
    /// provider iteration sees it, so NO continuation round is consumed.
    /// Returns `None` when the budget for this tool-call id is exhausted
    /// ([`shell_repair::MAX_SHELL_REPAIR_ATTEMPTS`]) or the token is already
    /// cancelled — a cancelled run must not spend a repair turn.
    fn shell_repair_turn(
        &mut self,
        session_id: Ulid,
        tc: &ToolCall,
        arguments: &serde_json::Value,
        failure: ShellFailure,
        cancel: &CancellationToken,
    ) -> Option<Message> {
        if cancel.is_cancelled() {
            return None;
        }
        let attempt = {
            let spent = self.shell_repair_attempts.entry(tc.id.clone()).or_insert(0);
            if *spent >= shell_repair::MAX_SHELL_REPAIR_ATTEMPTS {
                tracing::debug!(
                    tool_call = %tc.id,
                    max = shell_repair::MAX_SHELL_REPAIR_ATTEMPTS,
                    "shell repair budget exhausted; failure surfaces unchanged"
                );
                return None;
            }
            *spent += 1;
            *spent
        };
        tracing::warn!(
            tool_call = %tc.id,
            attempt,
            max = shell_repair::MAX_SHELL_REPAIR_ATTEMPTS,
            diagnostic = shell_repair::diagnostic_code(&failure),
            "shell execution failed; injecting bounded repair turn"
        );
        let _ = self.bus.publish_for_session(
            session_id,
            Ulid::new(),
            EventKind::AgentThought {
                agent_id: "single-agent".to_string(),
                content: format!(
                    "shell-repair: attempt {attempt}/{} injected ({})",
                    shell_repair::MAX_SHELL_REPAIR_ATTEMPTS,
                    shell_repair::diagnostic_code(&failure)
                ),
                kind: ThinkingKind::Detail,
            },
        );
        let content = shell_repair::corrective_message_text(
            attempt,
            &shell_repair::command_from_arguments(arguments),
            &failure,
        );
        Some(Message {
            gemini_replay: None,
            role: Role::User,
            content,
            tool_calls: None,
            tool_results: None,
            reasoning_content: None,
            tokens_in: None,
            tokens_out: None,
        })
    }

    /// ADR-65 §3: record a completed (or refused) tool command as evidence.
    /// The writer is fail-soft — a persistence failure can never fail the tool
    /// result this loop is already returning. The single-agent loop has no
    /// run/generation concept (no ADR-65 §2 barrier, no checkpoint run id), so
    /// both are recorded honestly as absent. W1: `outcome` is classified at
    /// the call site (ok / denied / interrupted / failed) while `success`
    /// stays the raw pass flag the loop already decided on. ADR-82 slice 2:
    /// a failed execution additionally carries its typed failure envelope
    /// (`None` for successes and refusals without one).
    ///
    /// Returns the appended whiteboard `event_id` (`None` when the writer is
    /// disabled or the append failed).
    ///
    /// ADR-82 H04: when the strict gate is armed, every EXECUTED
    /// file-affecting command advances the run freshness clock and files its
    /// event id as write evidence — the audited-write path driving the
    /// supersession signal (a failed or interrupted write still advances: it
    /// ran and may have mutated unpredictably, the same conservative rule the
    /// derived store applies in `invalidate_on_write`; a `Denied` refusal
    /// never executed and advances nothing). Each written path's canonical
    /// key additionally records the epoch it was last written at, so the
    /// gate's F-SUPERSEDE arm can ask positionally whether a record's OWN
    /// path moved after its check. Gate off: no clock movement at all, so
    /// the default path stays byte-identical.
    #[allow(clippy::too_many_arguments)]
    async fn record_tool_fact(
        &mut self,
        session: &SessionContext,
        task: &AgentTask,
        tool: &str,
        args: &serde_json::Value,
        success: bool,
        outcome: ToolOutcome,
        exit_code: Option<i32>,
        paths: Vec<String>,
        file_affecting: bool,
        pre_image_hashes: HashMap<String, Option<String>>,
        canonical_tool: Option<&str>,
        canonical_operation: Option<&str>,
        failure: Option<&concerto_core::tool_failure::ToolFailure>,
        cancel: &CancellationToken,
    ) -> Option<String> {
        let event_id = match &self.tool_facts {
            Some(facts) => {
                let session_id = session.session_id.to_string();
                let task_id = task.id.0.to_string();
                facts
                    .record_tool_executed(
                        &ToolExecutedFact {
                            session_id: &session_id,
                            task_id: Some(&task_id),
                            run_id: None,
                            generation: "",
                            project_root: &self.project_root,
                            tool,
                            args,
                            success,
                            outcome,
                            exit_code,
                            paths: &paths,
                            file_affecting,
                            pre_image_hashes,
                            canonical_tool,
                            canonical_operation,
                            failure,
                        },
                        cancel,
                    )
                    .await
            }
            None => None,
        };
        if self.strict_verification_gate
            && file_affecting
            && !matches!(outcome, ToolOutcome::Denied)
        {
            // H05: the clock advance lives in the verification service; the
            // loop only holds the run-scoped state it evaluates against.
            self.verification_epoch = crate::verify::advance_for_write(
                &self.project_root,
                &paths,
                event_id.as_deref(),
                self.verification_epoch,
                &mut self.path_write_epoch,
                &mut self.run_write_evidence,
            );
        }
        // H05 Blocker 3: advance the shared service clock on the same writes
        // the loop clock sees, so service-side checks observe positional
        // supersession within the run (not just base-generation re-capture).
        // Deliberately independent of the strict gate: the service clock
        // serves `verify_run` consumers whether or not the completion gate is
        // armed. Same conservative rule as above — executed writes advance
        // (even failed ones, which may have mutated unpredictably); a
        // `Denied` refusal never executed and advances nothing.
        if file_affecting && !matches!(outcome, ToolOutcome::Denied) {
            if let Some(service) = &self.verify_service {
                service.note_write(&paths, event_id.as_deref());
            }
        }
        event_id
    }

    /// ADR-65 §4: record a cache-served read as a `ToolExecuted` fact carrying
    /// `served_from` (the original observation's event id). The fact's paths
    /// are intentionally empty — see `ToolFactContext::record_served_read`.
    /// Fail-soft, like every evidence write.
    /// Nine args like the `record_tool_fact` sibling above: the canonical
    /// pair travels with the call so the fact keys on it (ADR-82 slice 1).
    #[allow(clippy::too_many_arguments)]
    async fn record_served_read_fact(
        &self,
        session: &SessionContext,
        task: &AgentTask,
        tool: &str,
        args: &serde_json::Value,
        served_from: &str,
        canonical_tool: Option<&str>,
        canonical_operation: Option<&str>,
        cancel: &CancellationToken,
    ) {
        let Some(facts) = &self.tool_facts else {
            return;
        };
        let session_id = session.session_id.to_string();
        let task_id = task.id.0.to_string();
        facts
            .record_served_read(
                &ToolExecutedFact {
                    session_id: &session_id,
                    task_id: Some(&task_id),
                    run_id: None,
                    generation: "",
                    project_root: &self.project_root,
                    tool,
                    args,
                    success: true,
                    outcome: ToolOutcome::Ok,
                    exit_code: None,
                    paths: &[],
                    file_affecting: false,
                    pre_image_hashes: HashMap::new(),
                    canonical_tool,
                    canonical_operation,
                    failure: None,
                },
                served_from,
                cancel,
            )
            .await;
    }

    /// ADR-82 H04: the run's current verification generation (`{base}#{epoch}`,
    /// `""` when the clock was never armed). Delegates to the verification
    /// service's implementation (H05 single-implementation rule).
    fn current_verification_generation(&self) -> String {
        crate::verify::current_generation_for(
            &self.verification_base_generation,
            self.verification_epoch,
        )
    }

    /// ADR-82 H04: the freshness context the next sweep/harness check stamps.
    /// Built from the live clock, so records always cite the generation they
    /// actually ran against and the write evidence observed so far.
    fn verification_stamp(&self) -> VerificationStamp {
        VerificationStamp {
            generation: self.current_verification_generation(),
            writes: self.run_write_evidence.clone(),
        }
    }

    /// ADR-82 H04: arm the run freshness clock (called once per top-level
    /// [`Self::run`] when the strict gate is armed; the reset half lives in
    /// `run` so a re-armed clock never leaks across runs).
    ///
    /// The base is the content-addressed workspace generation from the
    /// existing ADR-65 §2 source — no snapshot event is appended (that barrier
    /// belongs to the Coordinator path; the single-agent loop only reads the
    /// inventory hash) and nothing is persisted. The walk runs off the async
    /// executor and fails soft: a cancelled token or a failed capture leaves
    /// the base empty, and every gated check then reports stale `generation`
    /// instead of passing on an unknown workspace (fail-closed, never
    /// fail-open).
    async fn arm_verification_clock(&mut self, cancel: CancellationToken) {
        if cancel.is_cancelled() {
            return;
        }
        let project_dir = self.project_root.clone();
        let captured = tokio::task::spawn_blocking(move || {
            crate::verify::capture_base_generation(&project_dir, &cancel)
        })
        .await
        .unwrap_or_default();
        if captured.is_empty() {
            tracing::warn!(
                "verification freshness clock disarmed: workspace generation capture failed; \
                 gated checks will report stale until a run captures one"
            );
            return;
        }
        self.verification_base_generation = captured;
    }

    /// ADR-82 H04: evaluate the run-scoped verification ledger for the gated
    /// arm of [`Self::decide_exit`]. Delegates to
    /// [`crate::verify::evaluate_gate_ledger`].
    fn evaluate_gate_ledger(&self, output: &AgentOutput) -> crate::verify::GateLedger {
        crate::verify::evaluate_gate_ledger(
            &self.project_root,
            &self.verification_base_generation,
            self.verification_epoch,
            &self.path_write_epoch,
            &output.verification,
        )
    }
}

// ---------------------------------------------------------------------------
// Lightweight file-level verification helpers
// ---------------------------------------------------------------------------
//
// The sweep, its record builders, and the harness mapping live in
// [`crate::verify`] (H05 single-implementation rule); the loop calls them.

#[cfg(test)]
mod tests {
    include!("agent_loop_transcript_regressions.rs");
    use super::*;
    use crate::verify::{
        eval_error_record, eval_result_record, verify_file_changes, EVAL_HARNESS_VERIFIER,
        VERIFY_SWEEP_VERIFIER,
    };
    use concerto_core::types::VerificationOutcome;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use crate::prompts::PromptBuilder;
    use crate::services::ProviderSummarizer;
    use async_trait::async_trait;
    use concerto_core::error::{MemoryError, ProviderError};
    use concerto_core::event::EventBus;
    use concerto_core::executor::ToolExecutor;
    use concerto_core::ids::Ulid;
    use concerto_core::memory::{ChunkType, MemoryNamespace, ProjectId};
    use concerto_core::memory::{MemoryChunk, MemoryEntry, MemoryId, MemoryQuery};
    use concerto_core::policy::SimplePolicyEngine;
    use concerto_core::traits::approval::ApprovalDecision;
    use concerto_core::traits::memory::MemoryStore;
    use concerto_core::traits::policy::{AuditEntry, AuditLog};
    use concerto_core::traits::provider::{CompletionStream, LlmProvider};
    use concerto_core::traits::tool::Tool;
    use concerto_core::types::{
        CompletionChunk, CompletionRequest, ToolCall, ToolOutput, ToolRegistry,
    };
    use concerto_core::types::{Condition, PolicyRule};
    use concerto_core::CancellationToken;
    use concerto_eval::EvalEngine;
    use concerto_memory::decision_store::DecisionStore;
    use concerto_memory::entities::L1DedupJudge;
    use concerto_memory::fts::FullTextStore;
    use concerto_memory::fts::SqliteFullTextStore;
    use concerto_memory::storage::MemoryDb;
    use concerto_memory::system::MemorySystem;
    use concerto_memory::task_tree::TaskTreeStore;
    use concerto_memory::vector_store::SqliteVectorStore;
    use concerto_memory::vector_store::VectorStore;
    use concerto_sessions::resource_facts::ResourceFacts;
    use concerto_sessions::whiteboard::{load_whiteboard_events, WhiteboardLoadOpts};
    use concerto_sessions::WhiteboardKind;
    use concerto_tools::filesystem::FilesystemTool;
    use concerto_tools::undo::UndoManager;
    use futures::stream;
    use time::OffsetDateTime;

    // -----------------------------------------------------------------------
    // Local ApprovalTestHarness (can't import from concerto_core::testing
    // because that module is cfg(test) for the core crate, not re-exported
    // to downstream crate test builds).
    // -----------------------------------------------------------------------

    struct ApprovalTestHarness {
        decisions: VecDeque<ApprovalDecision>,
    }

    impl ApprovalTestHarness {
        fn always_approve() -> Self {
            Self { decisions: VecDeque::new() }
        }
        fn always_deny() -> Self {
            let mut decisions = VecDeque::new();
            decisions.push_back(ApprovalDecision::Deny);
            Self { decisions }
        }
    }

    #[async_trait]
    impl ApprovalSink for ApprovalTestHarness {
        async fn request_approval(
            &self,
            _action: &concerto_core::types::PolicyAction<'_>,
            _cancel: concerto_core::CancellationToken,
        ) -> ApprovalDecision {
            self.decisions.clone().into_iter().next().unwrap_or(ApprovalDecision::Approve)
        }
        async fn approve_all_for_session(
            &self,
            _session_id: Ulid,
            _cancel: concerto_core::CancellationToken,
        ) {
        }
        async fn request_ack(
            &self,
            _session_id: Ulid,
            _message: &str,
            _cancel: concerto_core::CancellationToken,
        ) -> bool {
            true // auto-acknowledge in tests
        }
    }

    // -----------------------------------------------------------------------
    // Test doubles
    // -----------------------------------------------------------------------

    /// A mock LLM provider that returns a predefined sequence of tool-call
    /// batches. Each call to `stream_completion` advances to the next batch.
    struct ScriptedProvider {
        responses: Vec<Vec<ToolCall>>,
        call_count: AtomicUsize,
    }
    impl ScriptedProvider {
        fn new(responses: Vec<Vec<ToolCall>>) -> Self {
            Self { responses, call_count: AtomicUsize::new(0) }
        }
    }

    #[async_trait]
    impl LlmProvider for ScriptedProvider {
        fn provider_name(&self) -> &'static str {
            "scripted"
        }

        fn context_capacity(&self, _model: &str) -> concerto_core::types::TokenBudget {
            concerto_core::types::TokenBudget::new(128_000, 4_096)
        }

        fn approximate_cost(&self, _tokens_in: u64, _tokens_out: u64) -> f64 {
            0.0
        }

        async fn stream_completion(
            &self,
            _request: CompletionRequest,
            _cancel: CancellationToken,
        ) -> Result<CompletionStream, ProviderError> {
            let idx = self.call_count.fetch_add(1, Ordering::SeqCst);
            let tool_calls = self.responses.get(idx).cloned().unwrap_or_default();
            let mut chunks: Vec<_> = tool_calls
                .into_iter()
                .map(|tc| CompletionChunk {
                    gemini_replay: None,
                    reasoning: None,
                    delta: String::new(),
                    tool_call: Some(tc),
                    is_final: false,
                    usage: None,
                })
                .collect();
            chunks.push(CompletionChunk {
                gemini_replay: None,
                reasoning: None,
                delta: String::new(),
                tool_call: None,
                is_final: true,
                usage: None,
            });
            Ok(Box::pin(stream::iter(chunks.into_iter().map(Ok))))
        }
    }

    /// A text-only provider: each `stream_completion` call pops the next
    /// queued plain-text reply (delivered as one final chunk). Models the
    /// ADR-66 §4 fallback world — the provider can never emit a native tool
    /// call — and is named `opencode` so, paired with the `muse-v2` usage
    /// model, the exact production engagement predicate fires (Zen-served
    /// Muse models have no native tool support).
    struct TextScriptedProvider {
        replies: Vec<String>,
        call_count: AtomicUsize,
        /// Whether any request reached this provider still carrying wire
        /// tool declarations. Fallback-driven requests must never carry any
        /// (the fail-loud seams and the driver contract, ADR-66 §4).
        saw_wire_tools: Arc<AtomicBool>,
    }

    impl TextScriptedProvider {
        fn new(replies: Vec<String>) -> Self {
            Self {
                replies,
                call_count: AtomicUsize::new(0),
                saw_wire_tools: Arc::new(AtomicBool::new(false)),
            }
        }

        /// The reply served on call N (the last scripted reply repeats once
        /// the script ends — an always-malformed provider keeps emitting the
        /// same defect, which is what the exhaustion test needs).
        fn reply_at(&self, idx: usize) -> String {
            match self.replies.get(idx) {
                Some(reply) => reply.clone(),
                None => self.replies.last().cloned().unwrap_or_default(),
            }
        }
    }

    #[async_trait]
    impl LlmProvider for TextScriptedProvider {
        fn provider_name(&self) -> &'static str {
            "opencode"
        }

        fn context_capacity(&self, _model: &str) -> concerto_core::types::TokenBudget {
            concerto_core::types::TokenBudget::new(128_000, 4_096)
        }

        fn approximate_cost(&self, _tokens_in: u64, _tokens_out: u64) -> f64 {
            0.0
        }

        async fn stream_completion(
            &self,
            request: CompletionRequest,
            _cancel: CancellationToken,
        ) -> Result<CompletionStream, ProviderError> {
            let idx = self.call_count.fetch_add(1, Ordering::SeqCst);
            if request.tools.as_ref().is_some_and(|tools| !tools.is_empty()) {
                self.saw_wire_tools.store(true, Ordering::SeqCst);
            }
            Ok(Box::pin(stream::iter(vec![Ok(CompletionChunk {
                gemini_replay: None,
                delta: self.reply_at(idx),
                reasoning: None,
                tool_call: None,
                is_final: true,
                usage: None,
            })])))
        }
    }

    /// A provider that fails the first `fail_times` calls with a transient
    /// error, then succeeds (returns an empty answer-only completion). Used to
    /// exercise the retry-with-backoff path in `run_inner`.
    struct TransientFailProvider {
        fail_times: usize,
        calls: AtomicUsize,
    }

    impl TransientFailProvider {
        fn new(fail_times: usize) -> Self {
            Self { fail_times, calls: AtomicUsize::new(0) }
        }
    }

    #[async_trait]
    impl LlmProvider for TransientFailProvider {
        fn provider_name(&self) -> &'static str {
            "transient-fail"
        }
        fn context_capacity(&self, _model: &str) -> concerto_core::types::TokenBudget {
            concerto_core::types::TokenBudget::new(128_000, 4_096)
        }
        fn approximate_cost(&self, _tokens_in: u64, _tokens_out: u64) -> f64 {
            0.0
        }
        async fn stream_completion(
            &self,
            _request: CompletionRequest,
            _cancel: CancellationToken,
        ) -> Result<CompletionStream, ProviderError> {
            let idx = self.calls.fetch_add(1, Ordering::SeqCst);
            if idx < self.fail_times {
                // Network errors are classified as retryable by the shared
                // retry policy, so the loop should recover after the blip.
                return Err(ProviderError::Network(format!("transient failure #{}", idx + 1)));
            }
            Ok(Box::pin(stream::iter(vec![Ok(CompletionChunk {
                gemini_replay: None,
                reasoning: None,
                delta: String::new(),
                tool_call: None,
                is_final: true,
                usage: None,
            })])))
        }
    }

    /// A provider that ALWAYS returns the same tool call and never an empty
    /// (final) answer. Used to drive a run into the iteration cap so we can
    /// assert the cap is surfaced as a failure, not silently reported as
    /// success.
    struct AlwaysToolProvider {
        name: &'static str,
    }

    #[async_trait]
    impl LlmProvider for AlwaysToolProvider {
        fn provider_name(&self) -> &'static str {
            "always-tool"
        }
        fn context_capacity(&self, _model: &str) -> concerto_core::types::TokenBudget {
            concerto_core::types::TokenBudget::new(128_000, 4_096)
        }
        fn approximate_cost(&self, _tokens_in: u64, _tokens_out: u64) -> f64 {
            0.0
        }
        async fn stream_completion(
            &self,
            _request: CompletionRequest,
            _cancel: CancellationToken,
        ) -> Result<CompletionStream, ProviderError> {
            let tc = ToolCall {
                id: "always".into(),
                name: self.name.into(),
                arguments: serde_json::json!({ "text": "loop" }),

                ..Default::default()
            };
            Ok(Box::pin(stream::iter(vec![Ok(CompletionChunk {
                gemini_replay: None,
                reasoning: None,
                delta: String::new(),
                tool_call: Some(tc),
                is_final: true,
                usage: None,
            })])))
        }
    }

    /// No-op audit log for tests.
    struct TestAudit;
    #[async_trait]
    impl AuditLog for TestAudit {
        async fn record(
            &self,
            _entry: concerto_core::traits::policy::AuditEntry,
            _cancel: CancellationToken,
        ) -> Result<(), concerto_core::error::PolicyError> {
            Ok(())
        }
    }

    /// An audit log that captures every entry for assertions (ADR-66 §4
    /// `tool_driver` row tests).
    #[derive(Clone)]
    struct CapturingAudit(Arc<std::sync::Mutex<Vec<AuditEntry>>>);

    #[async_trait]
    impl AuditLog for CapturingAudit {
        async fn record(
            &self,
            entry: AuditEntry,
            _cancel: CancellationToken,
        ) -> Result<(), concerto_core::error::PolicyError> {
            self.0.lock().unwrap_or_else(|error| error.into_inner()).push(entry);
            Ok(())
        }
    }

    impl CapturingAudit {
        fn new() -> Self {
            Self(Arc::new(std::sync::Mutex::new(Vec::new())))
        }

        fn entries(&self) -> Vec<AuditEntry> {
            self.0.lock().unwrap_or_else(|error| error.into_inner()).clone()
        }

        /// Number of `request_ack` audit rows (one per ack decision point,
        /// prompted or remembered).
        fn ack_rows(&self) -> usize {
            self.entries().into_iter().filter(|entry| entry.tool_name == "request_ack").count()
        }
    }

    /// A simple tool that echoes input back as output.
    struct EchoTool;
    #[async_trait]
    impl Tool for EchoTool {
        fn name(&self) -> &str {
            "echo"
        }
        fn description(&self) -> &str {
            "echoes input"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({})
        }
        fn capability_requirements(&self) -> CapabilitySet {
            CapabilitySet::default()
        }
        async fn execute(
            &self,
            _input: serde_json::Value,
            _policy: &dyn concerto_core::traits::policy::PolicyEngine,
            _session: &SessionContext,
            _cancel: CancellationToken,
        ) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput { summary: "ok".into(), data: serde_json::json!({}) })
        }
    }

    /// A tool that simulates writing a file (file-changing tool).
    struct WriteFileTool;
    #[async_trait]
    impl Tool for WriteFileTool {
        fn name(&self) -> &str {
            "write_file"
        }
        fn description(&self) -> &str {
            "writes content to a file"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({})
        }
        fn capability_requirements(&self) -> CapabilitySet {
            CapabilitySet::default()
        }
        async fn execute(
            &self,
            _input: serde_json::Value,
            _policy: &dyn concerto_core::traits::policy::PolicyEngine,
            _session: &SessionContext,
            _cancel: CancellationToken,
        ) -> Result<ToolOutput, ToolError> {
            // Files-modified hygiene (smoke follow-up round 2): run artifacts
            // must list only regular files actually written by tools, so the
            // mock write really materializes its claimed path.
            let _ = std::fs::write("/tmp/test.rs", "new content");
            Ok(ToolOutput {
                summary: "file written".into(),
                data: serde_json::json!({"file_path": "/tmp/test.rs"}),
            })
        }
    }

    /// Wraps the real `FilesystemTool` and counts how many times `execute` is
    /// invoked. The counter is shared via `Arc<AtomicUsize>` so the test can
    /// hold the count while the tool lives inside the executor's registry.
    struct CountingFilesystemTool {
        inner: FilesystemTool,
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for CountingFilesystemTool {
        fn name(&self) -> &str {
            self.inner.name()
        }
        fn description(&self) -> &str {
            self.inner.description()
        }
        fn input_schema(&self) -> serde_json::Value {
            self.inner.input_schema()
        }
        fn capability_requirements(&self) -> CapabilitySet {
            self.inner.capability_requirements()
        }
        async fn execute(
            &self,
            input: serde_json::Value,
            policy: &dyn concerto_core::traits::policy::PolicyEngine,
            session: &SessionContext,
            cancel: CancellationToken,
        ) -> Result<ToolOutput, ToolError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.inner.execute(input, policy, session, cancel).await
        }
    }

    /// No-op in-memory store that returns empty results.
    struct NoopMemory;
    #[async_trait]
    impl MemoryStore for NoopMemory {
        async fn retrieve(
            &self,
            _query: &MemoryQuery,
            _cancel: CancellationToken,
        ) -> Result<Vec<MemoryChunk>, MemoryError> {
            Ok(Vec::new())
        }
        async fn store(
            &self,
            _entry: MemoryEntry,
            _cancel: CancellationToken,
        ) -> Result<MemoryId, MemoryError> {
            Ok(MemoryId(Ulid::new()))
        }
        async fn invalidate(
            &self,
            _id: MemoryId,
            _cancel: CancellationToken,
        ) -> Result<(), MemoryError> {
            Ok(())
        }
    }

    /// A memory store whose `retrieve` returns three oversized chunks that
    /// vastly exceed any reasonable RAG token budget (20k chars each).
    struct RetrievalMemory;
    #[async_trait]
    impl MemoryStore for RetrievalMemory {
        async fn retrieve(
            &self,
            _query: &MemoryQuery,
            _cancel: CancellationToken,
        ) -> Result<Vec<MemoryChunk>, MemoryError> {
            let project_id = ProjectId("proj".into());
            let oversized = |id: &str, score: f64, fill: char| MemoryChunk {
                id: id.to_string(),
                project_id: project_id.clone(),
                namespace: MemoryNamespace::Project(project_id.clone()),
                content: std::iter::repeat_n(fill, 20_000).collect(),
                file_path: None,
                start_line: None,
                end_line: None,
                chunk_type: ChunkType::Function,
                score,
                model_id: "test".into(),
                model_version: "1".into(),
                stale: false,
            };
            Ok(vec![
                oversized("chunk-1", 1.0, 'a'),
                oversized("chunk-2", 0.9, 'b'),
                oversized("chunk-3", 0.8, 'c'),
            ])
        }
        async fn store(
            &self,
            _entry: MemoryEntry,
            _cancel: CancellationToken,
        ) -> Result<MemoryId, MemoryError> {
            Ok(MemoryId(Ulid::new()))
        }
        async fn invalidate(
            &self,
            _id: MemoryId,
            _cancel: CancellationToken,
        ) -> Result<(), MemoryError> {
            Ok(())
        }
    }

    /// Provider with a small context window so the RAG bound actually bites:
    /// 2,000 available tokens → `rag_limit` (25%) = 500 tokens per retrieval.
    struct TinyBudgetProvider;
    #[async_trait]
    impl LlmProvider for TinyBudgetProvider {
        fn provider_name(&self) -> &'static str {
            "tiny"
        }
        fn context_capacity(&self, _model: &str) -> concerto_core::types::TokenBudget {
            concerto_core::types::TokenBudget::new(2_000, 0)
        }
        fn approximate_cost(&self, _tokens_in: u64, _tokens_out: u64) -> f64 {
            0.0
        }
        async fn stream_completion(
            &self,
            _request: CompletionRequest,
            _cancel: CancellationToken,
        ) -> Result<CompletionStream, ProviderError> {
            Ok(Box::pin(stream::iter(Vec::<Result<CompletionChunk, ProviderError>>::new())))
        }
    }

    /// Build the loop for the ADR-67 M-01 single-owner test: `RetrievalMemory`
    /// + `TinyBudgetProvider`, with or without the RAG budget allocator.
    fn make_rag_loop(with_budget: bool) -> AgentLoop {
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(EchoTool));
        let allow_all = vec![PolicyRule::AutoApprove(Condition::Always)];
        let policy = Arc::new(SimplePolicyEngine::new(allow_all, Arc::new(TestAudit)));
        let executor = Arc::new(ToolExecutor::new(Arc::new(registry), policy));
        AgentLoop::with_project_root(
            EventBus::new(64),
            Arc::new(ApprovalTestHarness::always_approve()),
            Arc::new(TinyBudgetProvider),
            executor,
            Arc::new(RetrievalMemory),
            Arc::new(std::sync::Mutex::new(UndoManager::new("/tmp"))),
            EvalEngine::new("/tmp"),
            PromptBuilder::new("test system prompt"),
            1,
            false, // fast=false exercises the retrieved-memory (RAG) path
            std::path::PathBuf::from("/tmp"),
            with_budget.then(ContextBudgetAllocator::default),
        )
    }

    /// ADR-67 M-01 single-owner gate: retrieved working memory is bounded by
    /// exactly one owner — `ContextBudgetAllocator::truncate_to_rag_limit`
    /// at the loop site. The in-run overflow strategy was removed, so the
    /// allocator is the only token bound on the RAG path; a loop without it
    /// lets retrieved chunks pass through unbounded.
    #[tokio::test]
    async fn retrieved_memory_is_bounded_by_the_single_rag_owner() {
        let session = SessionContext::new(Ulid::new(), std::path::PathBuf::from("/tmp"));

        let bounded = make_rag_loop(true)
            .retrieve_working_memory("project evidence", &session, CancellationToken::new())
            .await;
        let est_tokens = bounded.len().div_ceil(4) as u64;

        // Rag limit is 500 tokens (25% of 2,000 available). The surviving
        // chunk is clipped to that bound; formatting adds small constant
        // overhead on top.
        assert!(
            est_tokens <= 800,
            "single RAG owner must keep the injected block within the rag budget; est={est_tokens}"
        );
        // Score ordering: the highest-scored chunk is kept; the lower-scored
        // chunks are dropped once the aggregate budget is consumed.
        assert!(bounded.contains("\"id\":\"chunk-1\""), "highest-scored chunk retained");
        assert!(!bounded.contains("\"chunk-2\""), "excess chunks dropped by the RAG bound");
        // Clipping announces itself — proves truncation actually ran.
        assert!(bounded.contains("Content clipped to fit the context budget"));

        // Without the allocator nothing else binds the RAG pool: all three
        // oversized chunks pass through intact (60k chars ⇒ ~15k tokens).
        let unbounded = make_rag_loop(false)
            .retrieve_working_memory("project evidence", &session, CancellationToken::new())
            .await;
        let unbounded_tokens = unbounded.len().div_ceil(4) as u64;
        assert!(
            unbounded_tokens > 3_000,
            "no second hidden owner: a loop without the allocator stays unbounded \
             ({unbounded_tokens} tokens)"
        );
    }

    // -----------------------------------------------------------------------
    // H11 — production recall path (integration): the real `MemorySystem`
    // over SQLite stores, behind `retrieve_working_memory`, rendered by
    // `format_evident_memory`.
    // -----------------------------------------------------------------------

    /// Seed one chunk directly (vector row via `store_projection` so a
    /// metadata sidecar can ride along, plus the FTS row) — bypassing
    /// `MemorySystem::store` for chunks that need explicit metadata.
    async fn seed_projection_chunk(
        vector_store: &concerto_memory::vector_store::SqliteVectorStore,
        fts_store: &concerto_memory::fts::SqliteFullTextStore,
        pid: &concerto_core::types::ProjectId,
        id: &str,
        content: &str,
        file_path: &str,
        metadata: serde_json::Value,
    ) {
        use concerto_memory::fts::FullTextStore as _;

        let record = concerto_core::memory::EmbeddingRecord {
            id: id.to_string(),
            project_id: pid.clone(),
            chunk_hash: blake3::hash(content.as_bytes()).to_string(),
            content: content.to_string(),
            file_path: file_path.into(),
            start_line: None,
            end_line: None,
            chunk_type: concerto_core::memory::ChunkType::Fact,
            vector: Vec::new(),
            model_id: "seed".into(),
            model_version: "1".into(),
            stale: false,
            created_at: time::OffsetDateTime::now_utc(),
        };
        vector_store
            .store_projection(&record, &metadata, CancellationToken::new())
            .await
            .expect("projection seed");
        fts_store
            .insert(
                &concerto_core::memory::MemoryChunk {
                    id: id.to_string(),
                    project_id: pid.clone(),
                    namespace: concerto_core::memory::MemoryNamespace::Project(pid.clone()),
                    content: content.to_string(),
                    file_path: Some(file_path.into()),
                    start_line: None,
                    end_line: None,
                    chunk_type: concerto_core::memory::ChunkType::Fact,
                    score: 1.0,
                    model_id: "seed".into(),
                    model_version: "1".into(),
                    stale: false,
                },
                pid,
                CancellationToken::new(),
            )
            .await
            .expect("fts seed");
    }

    /// Blocking review follow-up (item 6): prove `Superseded` /
    /// `Contradicted` / `Verified` actually RENDER, with their reasons,
    /// through the production single-agent recall path — a real
    /// `MemorySystem` over SQLite stores (populated link store, decision
    /// metadata, and the `resource_facts` observation seam), behind
    /// `AgentLoop::retrieve_working_memory` → `format_evident_memory` —
    /// not only reachable in unit tests.
    #[tokio::test]
    async fn production_recall_path_renders_evidence_statuses_with_reasons() {
        use concerto_core::memory::{
            Decision, DecisionCategory, DecisionId, MemoryEntry, MemoryId, MemoryLink,
            MemoryLinkKind, MemoryNamespace,
        };
        use concerto_core::traits::memory::MemoryStore as _;
        use concerto_memory::decision_store::DecisionStore;
        use concerto_memory::fts::SqliteFullTextStore;
        use concerto_memory::links::LinkStore;
        use concerto_memory::system::MemorySystem;
        use concerto_memory::task_tree::TaskTreeStore;
        use concerto_memory::vector_store::SqliteVectorStore;

        let dir = tempfile::tempdir().expect("project root tempdir");
        let project_dir = std::path::PathBuf::from(dir.path());
        let session = SessionContext::new(Ulid::new(), project_dir.clone());
        let pid = session.project_id.clone();

        // The memory DB pool and its stores — the same SQLite trio the
        // bootstrap builds (vector + FTS + links share one pool).
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("memory pool connects");
        let vector_store =
            Arc::new(SqliteVectorStore::new(pool.clone()).await.expect("vector store opens"));
        let fts_store = Arc::new(SqliteFullTextStore::new(pool.clone()).await.expect("fts opens"));
        let link_store = Arc::new(LinkStore::new(pool.clone()).await.expect("links open"));
        let decision_store = Arc::new(DecisionStore::new());
        let system = MemorySystem::new(
            vector_store.clone(),
            fts_store.clone(),
            decision_store.clone(),
            Arc::new(TaskTreeStore::new()),
            None, // no embedder: FTS carries the recall (the healthy fused path)
            pid.clone(),
            None,
        )
        .with_link_store(link_store.clone());

        let token = CancellationToken::new();
        let entry = |content: &str| MemoryEntry {
            id: MemoryId(Ulid::new()),
            project_id: pid.clone(),
            namespace: MemoryNamespace::Project(pid.clone()),
            content: content.into(),
            chunk_type: concerto_core::memory::ChunkType::Fact,
            model_id: None,
            model_version: None,
            metadata: serde_json::json!({}),
            expires_at: None,
            created_at: time::OffsetDateTime::now_utc(),
        };

        // (a) Contradicted: a stored fact with a live `Contradicts` link.
        let contradicted = system
            .store(entry("contradicted claim about the loader integration marker"), token.clone())
            .await
            .expect("contradicted fact stores");
        link_store
            .put(
                &MemoryLink::new("critic-a", contradicted.to_string(), MemoryLinkKind::Contradicts),
                token.clone(),
            )
            .await
            .expect("contradiction link persists");

        // (b) Superseded by link: a stored fact replaced by a newer chunk.
        let superseded = system
            .store(entry("superseded claim about the loader integration marker"), token.clone())
            .await
            .expect("superseded fact stores");
        link_store
            .put(
                &MemoryLink::new(
                    "replacement-b",
                    superseded.to_string(),
                    MemoryLinkKind::Supersedes,
                ),
                token.clone(),
            )
            .await
            .expect("supersession link persists");

        // (c) Superseded by cited decision: a chunk whose metadata cites a
        // decision the journal records as superseded.
        let old = Decision {
            id: DecisionId(Ulid::new()),
            session_id: Ulid::nil(),
            task_id: None,
            what: "old approach".into(),
            why: "first try".into(),
            outcome: None,
            category: DecisionCategory::Architecture,
            confidence: 0.6,
            superseded_by: None,
            created_at: time::OffsetDateTime::now_utc(),
        };
        let newer = Decision { id: DecisionId(Ulid::new()), ..old.clone() };
        decision_store.insert(old.clone()).expect("old decision inserts");
        decision_store.insert(newer.clone()).expect("new decision inserts");
        decision_store.supersede(old.id, newer.id).expect("supersede records");
        seed_projection_chunk(
            &vector_store,
            &fts_store,
            &pid,
            "cited-decision-chunk",
            "decision-cited notes about the loader integration marker",
            "memory",
            serde_json::json!({ "decision_id": old.id.to_string() }),
        )
        .await;

        // (d) Verified through the real observation seam: an indexed chunk
        // with a real file path and a clean `resource_facts` row, attached
        // through the erased `Arc<dyn MemoryStore>` handle exactly like
        // the run path does.
        seed_projection_chunk(
            &vector_store,
            &fts_store,
            &pid,
            "verified-chunk",
            "verified loader notes integration marker",
            "src/verified.rs",
            serde_json::json!({}),
        )
        .await;
        let sessions_dir = tempfile::tempdir().expect("sessions tempdir");
        let sessions_path = sessions_dir.path().join("sessions.db");
        let sessions_options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&sessions_path)
            .create_if_missing(true);
        let sessions_pool = sqlx::pool::PoolOptions::new()
            .max_connections(1)
            .connect_with(sessions_options)
            .await
            .expect("sessions pool connects");
        sqlx::migrate!("../sessions/migrations")
            .run(&sessions_pool)
            .await
            .expect("sessions migrations apply");
        concerto_sessions::resource_facts::ResourceFacts::new(sessions_pool.clone())
            .apply_observed(
                "ev-verified-1",
                "agent-a",
                time::OffsetDateTime::now_utc().unix_timestamp(),
                &concerto_sessions::resource_facts::ToolExecutedPayload {
                    agent_id: Some("agent-a".to_owned()),
                    task_id: None,
                    run_id: None,
                    tool: "read".to_owned(),
                    args: serde_json::json!({ "path": "src/verified.rs" }),
                    success: true,
                    exit_code: Some(0),
                    generation: "gen-1".to_owned(),
                    project_root_hash: crate::tool_facts::project_root_hash(&project_dir),
                    paths: vec![concerto_sessions::resource_facts::ObservedPath {
                        path: "src/verified.rs".to_owned(),
                        size_bytes: Some(10),
                        mtime_ms: Some(1_000),
                        content_hash: Some("h".to_owned()),
                    }],
                    served_from: None,
                    canonical_tool: None,
                    canonical_operation: None,
                    failure: None,
                },
                &token,
            )
            .await
            .expect("clean observation applies");

        let memory: Arc<dyn MemoryStore> = Arc::new(system);
        memory.attach_path_observations(Arc::new(
            crate::memory_observations::ResourceFactObservations::new(
                sessions_pool.clone(),
                &project_dir,
            ),
        ));

        // The production loop shape: not fast (the RAG path runs), no
        // budget allocator.
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(EchoTool));
        let allow_all = vec![PolicyRule::AutoApprove(Condition::Always)];
        let policy = Arc::new(SimplePolicyEngine::new(allow_all, Arc::new(TestAudit)));
        let executor = Arc::new(ToolExecutor::new(Arc::new(registry), policy));
        let root_str = project_dir.to_string_lossy().into_owned();
        let loop_with_memory = AgentLoop::with_project_root(
            EventBus::new(64),
            Arc::new(ApprovalTestHarness::always_approve()),
            Arc::new(TinyBudgetProvider),
            executor,
            memory,
            Arc::new(std::sync::Mutex::new(UndoManager::new(&root_str))),
            EvalEngine::new(&root_str),
            PromptBuilder::new("test system prompt"),
            1,
            false,
            project_dir.clone(),
            None,
        );

        let block = loop_with_memory
            .retrieve_working_memory("integration marker", &session, CancellationToken::new())
            .await;

        // Every status renders with its reason — none is reachable only in
        // unit tests.
        assert!(block.contains("\"status\":\"contradicted\""), "contradicted renders: {block}");
        assert!(
            block.contains("contradicted by critic-a"),
            "the contradicting source is cited: {block}"
        );
        assert!(block.contains("\"status\":\"superseded\""), "superseded renders: {block}");
        assert!(
            block.contains("superseded by replacement-b"),
            "the replacing chunk is cited: {block}"
        );
        assert!(
            block.contains("cites superseded decision"),
            "the decision-cited supersession renders: {block}"
        );
        assert!(
            block.contains(&old.id.to_string()),
            "the superseded decision id is cited: {block}"
        );
        assert!(block.contains("\"status\":\"verified\""), "verified renders: {block}");
        assert!(
            block.contains("\"source\":\"runtime-observed\""),
            "the observation seam upgrades the source: {block}"
        );
        assert!(
            block.contains("clean resource-fact observation ev-verified-1"),
            "the verifying observation is cited: {block}"
        );
        // The interruption signal rides per chunk as false — present, not
        // missing, on a completed recall.
        assert!(block.contains("\"interrupted\":false"));
    }

    // -----------------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------------

    fn make_tool_call(name: &str, text: &str) -> ToolCall {
        ToolCall {
            id: "call_1".into(),
            name: name.into(),
            arguments: serde_json::json!({"text": text}),

            ..Default::default()
        }
    }

    /// Build a minimal AgentLoop wired with test doubles.
    fn make_loop(
        provider: Arc<dyn LlmProvider>,
        approval: Arc<dyn ApprovalSink>,
        max_iterations: u32,
    ) -> AgentLoop {
        make_loop_with_dir(provider, approval, max_iterations, "/tmp")
    }

    /// Like `make_loop` but with an explicit project directory.
    fn make_loop_with_dir(
        provider: Arc<dyn LlmProvider>,
        approval: Arc<dyn ApprovalSink>,
        max_iterations: u32,
        project_dir: &str,
    ) -> AgentLoop {
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(EchoTool));
        let allow_all = vec![PolicyRule::AutoApprove(Condition::Always)];
        let policy = Arc::new(SimplePolicyEngine::new(allow_all, Arc::new(TestAudit)));
        let executor = Arc::new(
            ToolExecutor::new(Arc::new(registry), policy).with_approval_sink(approval.clone()),
        );
        AgentLoop::with_project_root(
            EventBus::new(256),
            approval.clone(), // cloned so we can reuse after the move below
            provider,
            executor,
            Arc::new(NoopMemory),
            Arc::new(std::sync::Mutex::new(UndoManager::new(project_dir))),
            EvalEngine::new(project_dir),
            PromptBuilder::new("test system prompt"),
            max_iterations,
            true, // fast mode
            std::path::PathBuf::from(project_dir),
            None, // no budget allocator
        )
        .with_retry_policy(RetryPolicy::new(concerto_config::RetryConfig {
            // Fast, deterministic retries for tests.
            initial_delay_ms: 5,
            max_delay_ms: 50,
            jitter: false,
            multiplier: 2.0,
            ..concerto_config::RetryConfig::default()
        }))
    }

    /// Like `make_loop_with_dir` but with a [`CapturingAudit`] policy log,
    /// returned so tests can assert the audit rows an ack decision writes.
    fn make_loop_with_dir_capturing(
        provider: Arc<dyn LlmProvider>,
        approval: Arc<dyn ApprovalSink>,
        max_iterations: u32,
        project_dir: &str,
    ) -> (AgentLoop, CapturingAudit) {
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(EchoTool));
        let allow_all = vec![PolicyRule::AutoApprove(Condition::Always)];
        let audit = CapturingAudit::new();
        let policy = Arc::new(SimplePolicyEngine::new(allow_all, Arc::new(audit.clone())));
        let executor = Arc::new(
            ToolExecutor::new(Arc::new(registry), policy).with_approval_sink(approval.clone()),
        );
        let loop_ = AgentLoop::with_project_root(
            EventBus::new(256),
            approval.clone(),
            provider,
            executor,
            Arc::new(NoopMemory),
            Arc::new(std::sync::Mutex::new(UndoManager::new(project_dir))),
            EvalEngine::new(project_dir),
            PromptBuilder::new("test system prompt"),
            max_iterations,
            true, // fast mode
            std::path::PathBuf::from(project_dir),
            None, // no budget allocator
        )
        .with_retry_policy(RetryPolicy::new(concerto_config::RetryConfig {
            // Fast, deterministic retries for tests.
            initial_delay_ms: 5,
            max_delay_ms: 50,
            jitter: false,
            multiplier: 2.0,
            ..concerto_config::RetryConfig::default()
        }));
        (loop_, audit)
    }

    // -- ADR-82 single-agent environment-manifest prompt injection ---------

    /// The loop's system prompt carries the shared `<environment_manifest>`
    /// block when a manifest digest was attached (the barrier-collected run
    /// manifest), and no block otherwise (fail-soft).
    #[test]
    fn single_agent_prompt_injects_manifest_block_when_manifest_collected() {
        let digest = "environment-manifest schema=1 revision=0";
        let loop_ = make_loop(
            Arc::new(ScriptedProvider::new(vec![])),
            Arc::new(ApprovalTestHarness::always_approve()),
            5,
        )
        .with_environment_manifest(Some(digest.to_string()));
        let request = loop_.build_provider_request("do the thing", 1, &[], &[], &[], &[], "");
        let system = &request.messages[0].content;

        let expected = crate::environment_manifest::format_manifest_block(Some(digest))
            .expect("the digest renders a block");
        assert!(
            system.contains(&expected),
            "single-agent prompt must carry the shared block: {system}"
        );
        assert!(system.contains(digest), "the digest rides the block: {system}");
    }

    #[test]
    fn single_agent_prompt_omits_manifest_block_without_a_manifest() {
        for digest in [None, Some(String::new()), Some("  \n ".to_string())] {
            let loop_ = make_loop(
                Arc::new(ScriptedProvider::new(vec![])),
                Arc::new(ApprovalTestHarness::always_approve()),
                5,
            )
            .with_environment_manifest(digest);
            let request = loop_.build_provider_request("do the thing", 1, &[], &[], &[], &[], "");
            assert!(
                !request.messages[0].content.contains("<environment_manifest>"),
                "absent/blank manifest must degrade to no block"
            );
        }
        // A loop that never had a digest attached prompts as before.
        let bare = make_loop(
            Arc::new(ScriptedProvider::new(vec![])),
            Arc::new(ApprovalTestHarness::always_approve()),
            5,
        );
        let request = bare.build_provider_request("do the thing", 1, &[], &[], &[], &[], "");
        assert!(!request.messages[0].content.contains("<environment_manifest>"));
    }

    /// Build a loop with extra tools alongside the default EchoTool.
    fn make_loop_with_extra_tools(
        provider: Arc<dyn LlmProvider>,
        approval: Arc<dyn ApprovalSink>,
        max_iterations: u32,
        extra_tools: Vec<Box<dyn Tool>>,
    ) -> AgentLoop {
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(EchoTool));
        for tool in extra_tools {
            registry.register(tool);
        }
        let allow_all = vec![PolicyRule::AutoApprove(Condition::Always)];
        let policy = Arc::new(SimplePolicyEngine::new(allow_all, Arc::new(TestAudit)));
        let executor = Arc::new(
            ToolExecutor::new(Arc::new(registry), policy).with_approval_sink(approval.clone()),
        );
        AgentLoop::with_project_root(
            EventBus::new(256),
            approval.clone(),
            provider,
            executor,
            Arc::new(NoopMemory),
            Arc::new(std::sync::Mutex::new(UndoManager::new("/tmp"))),
            EvalEngine::new("/tmp"),
            PromptBuilder::new("test system prompt"),
            max_iterations,
            true,
            std::path::PathBuf::from("/tmp"),
            None,
        )
    }

    /// Like `make_loop_with_dir` but also registers the REAL `FilesystemTool`
    /// rooted at `dir`, so tool calls materialize to the actual disk under
    /// `dir` (the same path used as the loop's project root).
    fn make_loop_with_fs_tool(
        dir: &std::path::Path,
        provider: Arc<dyn LlmProvider>,
        approval: Arc<dyn ApprovalSink>,
        max_iterations: u32,
    ) -> AgentLoop {
        make_loop_with_fs_tool_and_rules(
            dir,
            provider,
            approval,
            max_iterations,
            vec![PolicyRule::AutoApprove(Condition::Always)],
        )
    }

    /// Same as `make_loop_with_fs_tool` but with an explicit policy rule set,
    /// so tests can drive the ADR-65 F1a serve gate (Allow-only) through
    /// real tool executions.
    fn make_loop_with_fs_tool_and_rules(
        dir: &std::path::Path,
        provider: Arc<dyn LlmProvider>,
        approval: Arc<dyn ApprovalSink>,
        max_iterations: u32,
        rules: Vec<PolicyRule>,
    ) -> AgentLoop {
        let root = camino::Utf8PathBuf::from_path_buf(dir.to_path_buf()).unwrap();
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(EchoTool));
        registry.register(Box::new(FilesystemTool::new(root.clone())));
        let policy = Arc::new(SimplePolicyEngine::new(rules, Arc::new(TestAudit)));
        let executor = Arc::new(
            ToolExecutor::new(Arc::new(registry), policy).with_approval_sink(approval.clone()),
        );
        AgentLoop::with_project_root(
            EventBus::new(256),
            approval.clone(),
            provider,
            executor,
            Arc::new(NoopMemory),
            Arc::new(std::sync::Mutex::new(UndoManager::new(dir))),
            EvalEngine::new(dir),
            PromptBuilder::new("test system prompt"),
            max_iterations,
            true,
            dir.to_path_buf(),
            None,
        )
    }

    /// Like `make_loop_with_fs_tool` but registers the real `FilesystemTool`
    /// behind a counting wrapper, returning the shared invocation counter so
    /// the test can assert the write tool ran exactly once.
    fn make_loop_with_counting_fs_tool(
        dir: &std::path::Path,
        provider: Arc<dyn LlmProvider>,
        approval: Arc<dyn ApprovalSink>,
        max_iterations: u32,
    ) -> (AgentLoop, Arc<AtomicUsize>) {
        let root = camino::Utf8PathBuf::from_path_buf(dir.to_path_buf()).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(EchoTool));
        registry.register(Box::new(CountingFilesystemTool {
            inner: FilesystemTool::new(root.clone()),
            calls: calls.clone(),
        }));
        let allow_all = vec![PolicyRule::AutoApprove(Condition::Always)];
        let policy = Arc::new(SimplePolicyEngine::new(allow_all, Arc::new(TestAudit)));
        let executor = Arc::new(
            ToolExecutor::new(Arc::new(registry), policy).with_approval_sink(approval.clone()),
        );
        let loop_ = AgentLoop::with_project_root(
            EventBus::new(256),
            approval.clone(),
            provider,
            executor,
            Arc::new(NoopMemory),
            Arc::new(std::sync::Mutex::new(UndoManager::new(dir))),
            EvalEngine::new(dir),
            PromptBuilder::new("test system prompt"),
            max_iterations,
            true,
            dir.to_path_buf(),
            None,
        )
        .with_retry_policy(RetryPolicy::new(concerto_config::RetryConfig {
            // Transient failures surface immediately so the run ends with the
            // provider error propagated (the retry boundary itself is covered
            // by the `provider_retry_*` tests).
            enabled: false,
            ..concerto_config::RetryConfig::default()
        }));
        (loop_, calls)
    }

    /// An approval sink that returns `true` for request_ack but denies
    /// all policy approvals (for testing the Git history acknowledgement).
    struct AckApproval;
    #[async_trait]
    impl ApprovalSink for AckApproval {
        async fn request_approval(
            &self,
            _action: &concerto_core::types::PolicyAction<'_>,
            _cancel: concerto_core::CancellationToken,
        ) -> ApprovalDecision {
            ApprovalDecision::Deny
        }
        async fn approve_all_for_session(
            &self,
            _session_id: Ulid,
            _cancel: concerto_core::CancellationToken,
        ) {
        }
        async fn request_ack(
            &self,
            _session_id: Ulid,
            _message: &str,
            _cancel: concerto_core::CancellationToken,
        ) -> bool {
            true
        }
    }

    /// An approval sink that counts `request_ack` prompts and always
    /// acknowledges (for asserting the prompt is asked once per condition).
    #[derive(Clone)]
    struct CountingAckApproval {
        prompts: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl ApprovalSink for CountingAckApproval {
        async fn request_approval(
            &self,
            _action: &concerto_core::types::PolicyAction<'_>,
            _cancel: concerto_core::CancellationToken,
        ) -> ApprovalDecision {
            ApprovalDecision::Deny
        }
        async fn approve_all_for_session(
            &self,
            _session_id: Ulid,
            _cancel: concerto_core::CancellationToken,
        ) {
        }
        async fn request_ack(
            &self,
            _session_id: Ulid,
            _message: &str,
            _cancel: concerto_core::CancellationToken,
        ) -> bool {
            self.prompts.fetch_add(1, Ordering::SeqCst);
            true
        }
    }

    /// An approval sink that aborts the first `request_ack` and acknowledges
    /// every later one, counting prompts (for proving an abort is never
    /// remembered and must therefore be re-asked).
    #[derive(Clone)]
    struct FirstDenyThenAckApproval {
        prompts: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl ApprovalSink for FirstDenyThenAckApproval {
        async fn request_approval(
            &self,
            _action: &concerto_core::types::PolicyAction<'_>,
            _cancel: concerto_core::CancellationToken,
        ) -> ApprovalDecision {
            ApprovalDecision::Deny
        }
        async fn approve_all_for_session(
            &self,
            _session_id: Ulid,
            _cancel: concerto_core::CancellationToken,
        ) {
        }
        async fn request_ack(
            &self,
            _session_id: Ulid,
            _message: &str,
            _cancel: concerto_core::CancellationToken,
        ) -> bool {
            let call = self.prompts.fetch_add(1, Ordering::SeqCst);
            call > 0
        }
    }

    /// An approval sink that returns `false` for request_ack.
    struct DenyAckApproval;
    #[async_trait]
    impl ApprovalSink for DenyAckApproval {
        async fn request_approval(
            &self,
            _action: &concerto_core::types::PolicyAction<'_>,
            _cancel: concerto_core::CancellationToken,
        ) -> ApprovalDecision {
            ApprovalDecision::Deny
        }
        async fn approve_all_for_session(
            &self,
            _session_id: Ulid,
            _cancel: concerto_core::CancellationToken,
        ) {
        }
        async fn request_ack(
            &self,
            _session_id: Ulid,
            _message: &str,
            _cancel: concerto_core::CancellationToken,
        ) -> bool {
            false
        }
    }

    // -----------------------------------------------------------------------
    // Tests
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn cycle_detection_with_approve_continues_loop() {
        // Provider returns the same tool call 3 times, then empty (done).
        let tc = make_tool_call("echo", "hello");
        let calls = vec![
            vec![tc.clone()], // iteration 1 — count=1
            vec![tc.clone()], // iteration 2 — count=2
            vec![tc.clone()], // iteration 3 — count=3 → cycle detected → approved
            vec![],           // iteration 4 — done
        ];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());

        let mut loop_ = make_loop(provider, approval, 10);
        let task = AgentTask::new(Ulid::new(), "test task");
        let result = loop_.run(task, CancellationToken::new()).await;

        // Loop should NOT return an error — it continues after approval.
        assert!(result.is_ok(), "expected Ok, got Err: {:?}", result.err());
        let output = result.unwrap();
        assert_eq!(output.tool_call_count, 3, "all three tool calls executed");
    }

    #[tokio::test]
    async fn gate_attempt_id_keeps_first_occurrence_and_freshens_retries() {
        let provider = Arc::new(ScriptedProvider::new(vec![vec![]]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 10);

        // First occurrence keeps the provider id (supervisor restart replay).
        assert_eq!(loop_.gate_attempt_id("call-1"), "call-1");
        // A retry of the same id gets a fresh key (re-evaluates, no sticky
        // `write-rejected` replay).
        assert_eq!(loop_.gate_attempt_id("call-1"), "call-1#attempt-2");
        assert_eq!(loop_.gate_attempt_id("call-1"), "call-1#attempt-3");
        // A different provider id is independent and keeps its own first key.
        assert_eq!(loop_.gate_attempt_id("call-2"), "call-2");

        // A fresh run clears the attempt ledger: the next run's first
        // occurrence of `call-1` is durable-key stable again.
        loop_.tool_attempts.clear();
        assert_eq!(loop_.gate_attempt_id("call-1"), "call-1");
    }

    #[tokio::test]
    async fn cycle_detection_with_deny_fails_loop() {
        // Provider returns the same tool call 6 times (the cycle budget limit).
        let tc = make_tool_call("echo", "hello");
        let calls = vec![
            vec![tc.clone()], // iteration 1 — count=1
            vec![tc.clone()], // iteration 2 — count=2
            vec![tc.clone()], // iteration 3 — count=3
            vec![tc.clone()], // iteration 4 — count=4
            vec![tc.clone()], // iteration 5 — count=5
            vec![tc.clone()], // iteration 6 — count=6 → cycle detected → denied
        ];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_deny());

        let mut loop_ = make_loop(provider, approval, 10);
        let task = AgentTask::new(Ulid::new(), "test task");
        let result = loop_.run(task, CancellationToken::new()).await;

        assert!(result.is_err(), "expected Err on deny");
        // The returned error should relate to cycle detection.
        assert!(matches!(result.unwrap_err(), OrchestratorError::CycleDetected { .. }));
    }

    #[tokio::test]
    async fn agent_start_preserves_staged_unstaged_and_untracked_edits_and_stashes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let nested = root.join("nested");
        std::fs::create_dir(&nested).unwrap();
        let git = |args: &[&str]| {
            let result =
                std::process::Command::new("git").current_dir(root).args(args).output().unwrap();
            assert!(
                result.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            result.stdout
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "fixture@example.invalid"]);
        git(&["config", "user.name", "Fixture"]);
        let tracked = root.join("tracked.txt");
        let inner = nested.join("inner.txt");
        std::fs::write(&tracked, "base").unwrap();
        std::fs::write(&inner, "base").unwrap();
        git(&["add", "."]);
        git(&["commit", "--no-gpg-sign", "-qm", "seed"]);
        std::fs::write(&tracked, "user stash").unwrap();
        git(&["stash", "push", "-qm", "user stash"]);
        std::fs::write(&tracked, "staged edit").unwrap();
        git(&["add", "tracked.txt"]);
        std::fs::write(&tracked, "unstaged edit").unwrap();
        std::fs::write(&inner, "nested edit").unwrap();
        std::fs::write(nested.join("new.txt"), "untracked").unwrap();
        let state = || {
            (
                git(&["diff", "--cached", "--binary"]),
                git(&["diff", "--binary"]),
                git(&["stash", "list", "--format=%H %gs"]),
                std::fs::read(nested.join("new.txt")).unwrap(),
            )
        };
        let before = state();
        for project in [nested.as_path(), root] {
            let provider = Arc::new(ScriptedProvider::new(vec![vec![]]));
            let mut agent = make_loop_with_dir(
                provider,
                Arc::new(DenyAckApproval),
                2,
                project.to_str().unwrap(),
            );
            let task = AgentTask::new(Ulid::new(), "Explain the current changes");
            agent.run(task, CancellationToken::new()).await.unwrap();
            assert_eq!(
                state(),
                before,
                "starting in {} changed the user's Git state",
                project.display()
            );
        }
    }

    #[tokio::test]
    async fn missing_git_history_ack_true_continues() {
        let provider = Arc::new(ScriptedProvider::new(vec![vec![]])); // empty → done
        let approval = Arc::new(AckApproval);

        let dir = tempfile::tempdir().expect("tempdir");
        let mut loop_ = make_loop_with_dir(provider, approval, 10, dir.path().to_str().unwrap());
        let task = AgentTask::new(Ulid::new(), "test task");
        let result = loop_.run(task, CancellationToken::new()).await;

        assert!(result.is_ok(), "expected Ok, got Err: {:?}", result.err());
    }

    #[tokio::test]
    async fn missing_git_history_ack_false_cancels() {
        let provider = Arc::new(ScriptedProvider::new(vec![vec![]])); // empty → done
        let approval = Arc::new(DenyAckApproval);

        let dir = tempfile::tempdir().expect("tempdir");
        let mut loop_ = make_loop_with_dir(provider, approval, 10, dir.path().to_str().unwrap());
        let task = AgentTask::new(Ulid::new(), "test task");
        let result = loop_.run(task, CancellationToken::new()).await;

        assert!(result.is_err(), "expected Err, got Ok");
        assert!(matches!(result.unwrap_err(), OrchestratorError::Cancelled));
    }

    /// The runtime builds a fresh `AgentLoop` for every user message, so the
    /// remembered acknowledgement must live at process scope: a second loop
    /// instance on the same `(session, project)` must not re-prompt, yet must
    /// still audit its decision point (1 prompt + 2 audit rows total).
    #[tokio::test]
    async fn undo_ack_prompt_remembered_across_loop_instances() {
        let prompts = Arc::new(AtomicUsize::new(0));
        let approval: Arc<dyn ApprovalSink> =
            Arc::new(CountingAckApproval { prompts: prompts.clone() });
        let session_id = Ulid::new();
        let task = AgentTask::new(session_id, "test task");
        let cancel = CancellationToken::new();

        let dir = tempfile::tempdir().expect("tempdir");
        let dir_path = dir.path().to_str().expect("utf8 tempdir");

        // Instance 1: prompts (ack true) and records the continuation.
        let first_provider = Arc::new(ScriptedProvider::new(vec![vec![]]));
        let (mut loop1, audit1) =
            make_loop_with_dir_capturing(first_provider, approval.clone(), 10, dir_path);
        loop1.run_once(task.clone(), Vec::new(), cancel.clone(), None).await.expect("instance 1");

        // Instance 2 (a later user message): same session + project, no re-prompt.
        let second_provider = Arc::new(ScriptedProvider::new(vec![vec![]]));
        let (mut loop2, audit2) =
            make_loop_with_dir_capturing(second_provider, approval.clone(), 10, dir_path);
        loop2.run_once(task.clone(), Vec::new(), cancel.clone(), None).await.expect("instance 2");

        assert_eq!(
            prompts.load(Ordering::SeqCst),
            1,
            "the non-git warning must be asked once per (session, project) across loop instances"
        );
        assert_eq!(
            audit1.ack_rows() + audit2.ack_rows(),
            2,
            "both decision points are audited (1 prompt + 1 remembered skip)"
        );
    }

    /// A different project root is a different condition triple: it must be
    /// asked again rather than silently inheriting another project's ack.
    #[tokio::test]
    async fn undo_ack_prompt_asked_again_for_a_different_project() {
        let provider = Arc::new(ScriptedProvider::new(vec![vec![], vec![]]));
        let prompts = Arc::new(AtomicUsize::new(0));
        let approval = Arc::new(CountingAckApproval { prompts: prompts.clone() });

        let first = tempfile::tempdir().expect("tempdir");
        let second = tempfile::tempdir().expect("tempdir");
        let (mut loop_, audit) =
            make_loop_with_dir_capturing(provider, approval, 10, first.path().to_str().unwrap());
        let task = AgentTask::new(Ulid::new(), "test task");
        let cancel = CancellationToken::new();

        loop_.run_once(task.clone(), Vec::new(), cancel.clone(), None).await.expect("round 1");
        loop_.project_root = std::path::PathBuf::from(second.path());
        loop_.run_once(task.clone(), Vec::new(), cancel.clone(), None).await.expect("round 2");

        assert_eq!(prompts.load(Ordering::SeqCst), 2, "a different project must be asked again");
        assert_eq!(audit.ack_rows(), 2, "both prompts are audited");
    }

    /// An aborted acknowledgement ends the run and is never remembered: a later
    /// loop on the same `(session, project)` must prompt again rather than
    /// replay the abort's non-consent as consent.
    #[tokio::test]
    async fn undo_ack_not_remembered_after_abort() {
        let prompts = Arc::new(AtomicUsize::new(0));
        let approval: Arc<dyn ApprovalSink> =
            Arc::new(FirstDenyThenAckApproval { prompts: prompts.clone() });
        let session_id = Ulid::new();
        let task = AgentTask::new(session_id, "test task");
        let cancel = CancellationToken::new();

        let dir = tempfile::tempdir().expect("tempdir");
        let dir_path = dir.path().to_str().expect("utf8 tempdir");

        // Instance 1: request_ack returns false → the run is cancelled.
        let first_provider = Arc::new(ScriptedProvider::new(vec![vec![]]));
        let (mut loop1, _audit1) =
            make_loop_with_dir_capturing(first_provider, approval.clone(), 10, dir_path);
        let aborted = loop1.run_once(task.clone(), Vec::new(), cancel.clone(), None).await;
        assert!(matches!(aborted.unwrap_err(), OrchestratorError::Cancelled));

        // Instance 2: same triple; request_ack now returns true. Because the
        // abort was not remembered, the condition must be asked again.
        let second_provider = Arc::new(ScriptedProvider::new(vec![vec![]]));
        let (mut loop2, _audit2) =
            make_loop_with_dir_capturing(second_provider, approval.clone(), 10, dir_path);
        loop2.run_once(task.clone(), Vec::new(), cancel.clone(), None).await.expect("second run");

        assert_eq!(
            prompts.load(Ordering::SeqCst),
            2,
            "an aborted acknowledgement must be asked again, never replayed as consent"
        );
    }

    #[tokio::test]
    async fn memory_system_in_agent_loop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("test.db");
        let utf8_path = camino::Utf8Path::from_path(&db_path).expect("valid utf-8 path");

        let mem_db = MemoryDb::connect(utf8_path).await.expect("connect");
        let pool = mem_db.pool().clone();

        let vector_store = Arc::new(SqliteVectorStore::new(pool.clone()).await.expect("vector"))
            as Arc<dyn VectorStore>;
        let fts_store = Arc::new(SqliteFullTextStore::new(pool.clone()).await.expect("fts"))
            as Arc<dyn FullTextStore>;
        let decision_store = Arc::new(DecisionStore::new());
        let task_tree_store = Arc::new(TaskTreeStore::new());
        // Derive project_id from the same temp dir the agent loop will use,
        // so memory storage/retrieval inside the loop uses matching keys.
        let project_id = ProjectId::resolve(dir.path());
        // Wire the L1 dedup judge (ADR-46) onto the project-namespace store —
        // the same `with_dedup_judge` path production uses in
        // `init_memory_system_with_handles`. The judge is backed by the loop's
        // own scripted provider: the scripted replies carry no verdict text,
        // so any judge pass fails open to a plain store, which is exactly the
        // production fail-open contract (judge/recall trouble never drops a
        // memory).
        let provider = Arc::new(ScriptedProvider::new(vec![vec![], vec![], vec![]]));
        let judge = L1DedupJudge::new(Arc::new(ProviderSummarizer::new(
            provider.clone(),
            "test-model".into(),
            CancellationToken::new(),
        )));
        let memory: Arc<dyn MemoryStore> = Arc::new(
            MemorySystem::new(
                vector_store,
                fts_store,
                decision_store,
                task_tree_store,
                None,
                project_id.clone(),
                None,
            )
            .with_dedup_judge(judge),
        );

        let entry = MemoryEntry {
            id: MemoryId(Ulid::new()),
            project_id: project_id.clone(),
            namespace: MemoryNamespace::Project(project_id.clone()),
            content: "important test memory content".into(),
            chunk_type: ChunkType::SlidingWindow,
            model_id: None,
            model_version: None,
            metadata: serde_json::json!({"source": "test"}),
            expires_at: None,
            created_at: OffsetDateTime::now_utc(),
        };
        let _id = memory.store(entry, CancellationToken::new()).await.expect("store");

        let query = MemoryQuery {
            text: "important test memory".into(),
            project_id: project_id.clone(),
            namespace: MemoryNamespace::Project(project_id.clone()),
            top_k: 5,
            filters: vec![],
        };
        let results = memory.retrieve(&query, CancellationToken::new()).await.expect("retrieve");
        assert!(!results.is_empty(), "should find stored memory");
        assert!(
            results.iter().any(|c| c.content.contains("important test memory content")),
            "retrieved content must match stored entry"
        );

        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_dir(
            provider.clone(),
            approval,
            10,
            dir.path().to_str().expect("valid utf-8 path"),
        );
        loop_.memory = memory;

        let task = AgentTask::new(Ulid::new(), "integration test task");
        let _output = loop_.run(task, CancellationToken::new()).await.expect("run");

        let summary_query = MemoryQuery {
            text: "integration test task".into(),
            namespace: MemoryNamespace::Project(project_id.clone()),
            project_id,
            top_k: 5,
            filters: vec![],
        };
        let results = loop_
            .memory
            .retrieve(&summary_query, CancellationToken::new())
            .await
            .expect("retrieve summary");
        assert!(!results.is_empty(), "task summary should be stored in memory");

        let has_summary = results.iter().any(|c| c.content.contains("integration test task"));
        assert!(has_summary, "task summary content must exist in stored memory");
    }

    #[tokio::test]
    async fn first_turn_includes_user_message() {
        // Regression test: the first LLM request must include the user's
        // task description as a Role::User message, not rely on fragile
        // string substitution into the system prompt.
        let captured = Arc::new(std::sync::Mutex::new(None::<CompletionRequest>));

        struct CaptureProvider {
            captured: Arc<std::sync::Mutex<Option<CompletionRequest>>>,
        }

        #[async_trait]
        impl LlmProvider for CaptureProvider {
            fn provider_name(&self) -> &'static str {
                "capture"
            }
            fn context_capacity(&self, _model: &str) -> concerto_core::types::TokenBudget {
                concerto_core::types::TokenBudget::new(128_000, 4_096)
            }
            fn approximate_cost(&self, _tokens_in: u64, _tokens_out: u64) -> f64 {
                0.0
            }
            async fn stream_completion(
                &self,
                request: CompletionRequest,
                _cancel: CancellationToken,
            ) -> Result<CompletionStream, ProviderError> {
                *self.captured.lock().expect("lock") = Some(request);
                Ok(Box::pin(stream::iter(vec![Ok(CompletionChunk {
                    gemini_replay: None,
                    reasoning: None,
                    delta: String::new(),
                    tool_call: None,
                    is_final: true,
                    usage: None,
                })])))
            }
        }

        let provider = Arc::new(CaptureProvider { captured: captured.clone() });
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 10);

        let description = "reply with the single word PONG";
        let task = AgentTask::new(Ulid::new(), description);
        let _result = loop_.run(task, CancellationToken::new()).await;

        let request = captured
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .expect("provider should have been called at least once");

        assert!(!request.messages.is_empty(), "request should have at least the system message");
        let user_msgs: Vec<_> = request.messages.iter().filter(|m| m.role == Role::User).collect();
        assert!(!user_msgs.is_empty(), "request must contain at least one Role::User message");
        assert!(
            user_msgs[0].content.contains("PONG"),
            "first user message should contain the task description"
        );
        // Ensure tool definitions are included in the request and not empty.
        assert!(
            request.tools.as_ref().is_some_and(|t| !t.is_empty()),
            "tool definitions should be present and non-empty"
        );
    }

    #[tokio::test]
    async fn action_required_without_tools_fails() {
        // Provider returns no tool calls (empty), task requires tool execution.
        let provider = Arc::new(ScriptedProvider::new(vec![vec![]])); // immediate empty response
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 10);
        let task = AgentTask::new_action_required(Ulid::new(), "perform an operation");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(
            result.is_err(),
            "Expected error due to missing tool calls for action-required task"
        );
        match result.unwrap_err() {
            OrchestratorError::ExecutionRequiredButNoTools => {}
            other => panic!("Unexpected error variant: {:?}", other),
        }
    }

    #[tokio::test]
    async fn action_required_cannot_complete_with_only_read_list_tools() {
        // Provider returns a non-file-changing tool ("echo"), then empty.
        // Even though tool_call_count >= 1, file_changing_tool_count == 0
        // so the final guard should reject.
        let tc = make_tool_call("echo", "read some data");
        let calls = vec![vec![tc], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 10);
        let task = AgentTask::new_action_required(Ulid::new(), "implement a feature");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "expected Ok partial for read-only action_required task");
        let output = result.unwrap();
        assert_eq!(
            output.completion_status,
            concerto_core::types::AgentCompletionStatus::Partial,
            "should be Partial"
        );
        assert!(
            output.final_message.contains("no file-changing tool call succeeded"),
            "final_message should explain the blocker, got: {}",
            output.final_message
        );
    }

    #[tokio::test]
    async fn file_changing_tools_are_tracked_separately() {
        // Provider returns a write_file tool (file-changing), then empty.
        // The task should succeed since file_changing_tool_count > 0.
        let tc = make_tool_call("write_file", "new content");
        let calls = vec![vec![tc], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ =
            make_loop_with_extra_tools(provider, approval, 10, vec![Box::new(WriteFileTool)]);
        let task = AgentTask::new_action_required(Ulid::new(), "write code to file");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(
            result.is_ok(),
            "expected Ok for file-changing action_required task, got Err: {:?}",
            result.err()
        );
        let output = result.unwrap();
        assert_eq!(output.tool_call_count, 1, "one tool call should be counted");
    }

    // -----------------------------------------------------------------------
    // Action-required integrity: text-only claims are never trusted
    // -----------------------------------------------------------------------

    /// A mock "filesystem" tool used to exercise the file-changing detection
    /// logic without touching real disk. It echoes the requested path back in
    /// the tool result so the loop can record `files_modified`.
    struct FilesystemMockTool;
    #[async_trait]
    impl Tool for FilesystemMockTool {
        fn name(&self) -> &str {
            "filesystem"
        }
        fn description(&self) -> &str {
            "mock filesystem for tests"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({})
        }
        fn capability_requirements(&self) -> CapabilitySet {
            CapabilitySet::default()
        }
        async fn execute(
            &self,
            input: serde_json::Value,
            _policy: &dyn concerto_core::traits::policy::PolicyEngine,
            session: &SessionContext,
            _cancel: CancellationToken,
        ) -> Result<ToolOutput, ToolError> {
            let op = input.get("operation").and_then(|v| v.as_str()).unwrap_or("");
            let path = input.get("path").and_then(|v| v.as_str()).unwrap_or("");
            // Files-modified hygiene (smoke follow-up round 2): run artifacts
            // must list only regular files actually written by tools, so the
            // mock write really materializes the claimed path under the
            // session root before reporting the mutation.
            if op == "write" && !path.is_empty() {
                let target = session.project_dir.as_path().join(path);
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let content =
                    input.get("content").and_then(|v| v.as_str()).unwrap_or("mock content");
                let _ = std::fs::write(&target, content);
            }
            match op {
                "write" => Ok(ToolOutput {
                    summary: "wrote".into(),
                    data: serde_json::json!({ "path": path, "materialized": true }),
                }),
                "read" => Ok(ToolOutput {
                    summary: "read".into(),
                    data: serde_json::json!({ "path": path }),
                }),
                _ => Err(ToolError::ExecutionFailed { message: format!("unsupported op {op}") }),
            }
        }
    }

    /// A provider that returns a plain-text ("I'm done") response with no tool
    /// calls, to simulate the exact failure mode being fixed: the model claims
    /// completion in text without ever invoking a tool.
    struct TextOnlyProvider {
        text: String,
        calls: AtomicUsize,
    }
    #[async_trait]
    impl LlmProvider for TextOnlyProvider {
        fn provider_name(&self) -> &'static str {
            "text-only"
        }
        fn context_capacity(&self, _model: &str) -> concerto_core::types::TokenBudget {
            concerto_core::types::TokenBudget::new(128_000, 4_096)
        }
        fn approximate_cost(&self, _tokens_in: u64, _tokens_out: u64) -> f64 {
            0.0
        }
        async fn stream_completion(
            &self,
            _request: CompletionRequest,
            _cancel: CancellationToken,
        ) -> Result<CompletionStream, ProviderError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let chunk = CompletionChunk {
                gemini_replay: None,
                delta: self.text.clone(),
                reasoning: None,
                tool_call: None,
                is_final: true,
                usage: None,
            };
            Ok(Box::pin(stream::iter(vec![Ok(chunk)])))
        }
    }

    /// Like `make_loop` but lets the test supply an `EventBus` it has already
    /// subscribed to, so published events can be inspected.
    fn make_loop_with_bus(
        bus: EventBus,
        provider: Arc<dyn LlmProvider>,
        approval: Arc<dyn ApprovalSink>,
        max_iterations: u32,
    ) -> AgentLoop {
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(EchoTool));
        let allow_all = vec![PolicyRule::AutoApprove(Condition::Always)];
        let policy = Arc::new(SimplePolicyEngine::new(allow_all, Arc::new(TestAudit)));
        let executor = Arc::new(
            ToolExecutor::new(Arc::new(registry), policy).with_approval_sink(approval.clone()),
        );
        AgentLoop::with_project_root(
            bus,
            approval.clone(),
            provider,
            executor,
            Arc::new(NoopMemory),
            Arc::new(std::sync::Mutex::new(UndoManager::new("/tmp"))),
            EvalEngine::new("/tmp"),
            PromptBuilder::new("test system prompt"),
            max_iterations,
            true,
            std::path::PathBuf::from("/tmp"),
            None,
        )
        .with_retry_policy(RetryPolicy::new(concerto_config::RetryConfig {
            // Fast, deterministic retries for tests.
            initial_delay_ms: 5,
            max_delay_ms: 50,
            jitter: false,
            multiplier: 2.0,
            ..concerto_config::RetryConfig::default()
        }))
    }

    #[tokio::test]
    async fn action_required_text_only_response_fails() {
        // The provider returns only text claiming completion, never a tool call.
        // The task must fail rather than be reported as successful.
        let provider = Arc::new(TextOnlyProvider {
            text: "I have created all the files and finished the task.".to_string(),
            calls: AtomicUsize::new(0),
        });
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 6);
        let task = AgentTask::new_action_required(Ulid::new(), "implement a feature");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_err(), "action-required task with only text responses must fail");
    }

    #[tokio::test]
    async fn action_required_text_only_not_published_as_assistant_output() {
        // A text-only provider claim must NOT be surfaced to the UI as a
        // successful assistant message for action-required work.
        let bus = EventBus::new(256);
        let rx = bus.subscribe();
        let provider = Arc::new(TextOnlyProvider {
            text: "I created the file and the task is complete.".to_string(),
            calls: AtomicUsize::new(0),
        });
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_bus(bus, provider, approval, 4);
        let task = AgentTask::new_action_required(Ulid::new(), "create a file");
        let _ = loop_.run(task, CancellationToken::new()).await;

        let mut inner = rx.into_inner();
        let mut published_assistant = false;
        while let Ok(event) = inner.try_recv() {
            if let EventKind::AssistantMessage { .. } = &event.kind {
                published_assistant = true;
            }
        }
        assert!(
            !published_assistant,
            "text-only provider claim must not be published as AssistantMessage for action-required work"
        );
    }

    #[tokio::test]
    async fn filesystem_write_operation_counts_as_file_changing() {
        // A "filesystem" tool call with operation "write" must be treated as a
        // file-changing action and recorded in files_modified.
        let tc = ToolCall {
            id: "call_1".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({ "operation": "write", "path": "src/main.rs" }),

            ..Default::default()
        };
        let calls = vec![vec![tc], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ =
            make_loop_with_extra_tools(provider, approval, 10, vec![Box::new(FilesystemMockTool)]);
        let task = AgentTask::new_action_required(Ulid::new(), "write a file");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(
            result.is_ok(),
            "filesystem write should complete action-required task: {:?}",
            result.err()
        );
        let output = result.unwrap();
        assert!(
            output.files_modified.contains(&camino::Utf8PathBuf::from("src/main.rs")),
            "files_modified must contain the written path"
        );
    }

    #[tokio::test]
    async fn filesystem_read_operation_not_file_changing() {
        // A "filesystem" tool call with operation "read" must NOT satisfy the
        // file-changing requirement and the task must fail.
        let tc = ToolCall {
            id: "call_1".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({ "operation": "read", "path": "src/main.rs" }),

            ..Default::default()
        };
        let calls = vec![vec![tc], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ =
            make_loop_with_extra_tools(provider, approval, 10, vec![Box::new(FilesystemMockTool)]);
        let task = AgentTask::new_action_required(Ulid::new(), "read a file");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "filesystem read should return Ok partial, not error");
        let output = result.unwrap();
        assert_eq!(
            output.completion_status,
            concerto_core::types::AgentCompletionStatus::Partial,
            "should be Partial"
        );
        assert!(
            output.final_message.contains("no file-changing tool call succeeded"),
            "final_message should explain the blocker, got: {msg}",
            msg = output.final_message
        );
    }

    #[tokio::test]
    async fn iteration_cap_is_not_treated_as_success() {
        // Regression: a run that exhausts its iteration budget without a natural
        // completion must surface as an Err (with the partial progress attached),
        // never as a silent Ok("done"). The provider always returns a tool call
        // with no file-changing effect, so the loop can never complete.
        let provider = Arc::new(AlwaysToolProvider { name: "echo" });
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        // Small max_iterations keeps the test fast; run() also bounds the
        // auto-continuation rounds so this terminates promptly.
        let mut loop_ = make_loop(provider, approval, 3);
        let task = AgentTask::new(Ulid::new(), "do something that never finishes");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "iteration cap should return Ok partial, not error");
        let output = result.unwrap();
        assert_eq!(
            output.completion_status,
            concerto_core::types::AgentCompletionStatus::Partial,
            "should be Partial"
        );
        assert!(
            output.final_message.contains("no convergence")
                || output.final_message.contains("maximum continuation"),
            "final_message should explain the stall/cap, got: {}",
            output.final_message
        );
    }

    /// Item (loop supremacy): a run that exhausts its iteration budget records
    /// a Coordinator Decision row, so the cap is observable in the audit trail
    /// rather than only in the final message.
    #[tokio::test]
    async fn iteration_cap_records_a_coordinator_decision_row() {
        let dir = tempfile::tempdir().expect("tempdir");
        let project_dir = dir.path().to_str().expect("utf8 tempdir").to_owned();
        let provider = Arc::new(AlwaysToolProvider { name: "echo" });
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let (mut loop_, audit) = make_loop_with_dir_capturing(provider, approval, 3, &project_dir);
        let task = AgentTask::new(Ulid::new(), "do something that never finishes");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "iteration cap returns Ok partial");
        let decisions: Vec<_> = audit
            .entries()
            .into_iter()
            .filter(|entry| entry.tool_name == "coordinator_decision")
            .collect();
        assert!(
            !decisions.is_empty(),
            "the loop cap must record at least one coordinator decision row"
        );
        assert!(
            decisions.iter().any(|entry| entry.verdict.contains("cap")
                || entry.verdict.contains("convergence")),
            "the decision names the cap/convergence, got: {:?}",
            decisions.iter().map(|entry| entry.verdict.clone()).collect::<Vec<_>>()
        );
    }

    /// Item (warn-only drops): when a best-effort persistence write failed, the
    /// run summary carries exactly ONE degraded note (no per-drop Decision row).
    #[tokio::test]
    async fn degraded_flag_appends_one_summary_note() {
        let provider = Arc::new(AlwaysToolProvider { name: "echo" });
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let loop_ = make_loop(provider, approval, 3);

        let mut clean = agent_output_base();
        loop_.note_degraded(&mut clean);
        assert!(
            !clean.final_message.contains("Degraded:"),
            "a clean run gets no degraded note: {}",
            clean.final_message
        );

        let mut degraded = agent_output_base();
        loop_.degraded.store(true, std::sync::atomic::Ordering::Relaxed);
        loop_.note_degraded(&mut degraded);
        assert!(
            degraded.final_message.contains("Degraded:"),
            "a degraded run gets the summary note: {}",
            degraded.final_message
        );
    }

    #[tokio::test]
    async fn successful_action_required_returns_files_modified() {
        // A successful action-required task (write_file family) must report the
        // modified path in AgentOutput.files_modified.
        let tc = make_tool_call("write_file", "new content");
        let calls = vec![vec![tc], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ =
            make_loop_with_extra_tools(provider, approval, 10, vec![Box::new(WriteFileTool)]);
        let task = AgentTask::new_action_required(Ulid::new(), "write code to file");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "expected Ok: {:?}", result.err());
        let output = result.unwrap();
        assert!(
            output.files_modified.iter().any(|p| p.as_str().ends_with("test.rs")),
            "files_modified should include the written path"
        );
    }

    #[tokio::test]
    async fn action_required_writes_runnable_program_to_real_disk() {
        // End-to-end proof that an action-required instruction produces a real,
        // runnable program on disk (not just an in-memory/VFS artifact and not a
        // text-only claim). A mock provider returns a `filesystem` write tool
        // call; the REAL FilesystemTool must materialize it to the actual disk,
        // and the resulting file must be executable.
        let dir = tempfile::tempdir().unwrap();

        let tc = ToolCall {
            id: "call_1".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({
                "operation": "write",
                "path": "hello.py",
                "content": "print('hello from disk')\n"
            }),

            ..Default::default()
        };
        let calls = vec![vec![tc], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_fs_tool(dir.path(), provider, approval, 10);
        let task =
            AgentTask::new_action_required(Ulid::new(), "write a program that prints a greeting");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "action-required write task should succeed: {:?}", result.err());
        let output = result.unwrap();
        assert!(
            output.files_modified.iter().any(|p| p.as_str().ends_with("hello.py")),
            "files_modified should include the written path"
        );

        // The file must exist on the REAL filesystem with the written content.
        let written = dir.path().join("hello.py");
        assert!(
            written.exists(),
            "written file must be materialized to disk: {}",
            written.display()
        );
        let content = std::fs::read_to_string(&written).unwrap();
        assert!(content.contains("hello from disk"), "written file content mismatch: {content}");

        // And it must be runnable: executing it produces the expected output.
        // Interpreter probe: prefer `python3`, fall back to `python` (stock
        // Windows exposes only `python` on PATH). A candidate counts only if
        // it spawns and exits successfully — Windows' Store alias stub for
        // `python3` resolves on PATH yet always exits non-zero, so exit status
        // is part of the probe. With no interpreter at all, degrade to a
        // logged skip rather than failing the disk-write behavior under test.
        let interpreter = ["python3", "python"].into_iter().find(|name| {
            std::process::Command::new(name)
                .arg("--version")
                .output()
                .is_ok_and(|probe| probe.status.success())
        });
        let Some(interpreter) = interpreter else {
            eprintln!("skipping runnability assertion: neither python3 nor python is on PATH");
            return;
        };
        let ran = std::process::Command::new(interpreter)
            .arg(&written)
            .output()
            .expect("interpreter probed above should stay available");
        let stdout = String::from_utf8_lossy(&ran.stdout);
        assert!(
            stdout.contains("hello from disk"),
            "running the program should print the greeting, got: {stdout}"
        );
    }

    /// A scratch sqlite pool with the sessions migrations applied — the same
    /// shape `tool_facts` uses, so the loop's fact writer lands real rows.
    async fn test_pool() -> (tempfile::TempDir, sqlx::SqlitePool) {
        let dir = tempfile::tempdir().expect("tempdir created");
        let db_path = dir.path().join("agent_loop_tool_facts_test.db");
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .busy_timeout(Duration::from_secs(5))
            .foreign_keys(true)
            .synchronous(sqlx::sqlite::SqliteSynchronous::Normal);
        let pool = sqlx::pool::PoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await
            .expect("test pool connects");
        sqlx::migrate!("../sessions/migrations")
            .run(&pool)
            .await
            .expect("sessions migrations apply");
        (dir, pool)
    }

    // -----------------------------------------------------------------------
    // ADR-66 §4: universal text-fallback driver (single-agent loop)
    // -----------------------------------------------------------------------

    /// ADR-66 A5 / ADR-75: a provider that **advertises its absence** of
    /// native tool support completes a multi-turn tool task through the
    /// fallback driver: the tool-call block is parsed, executed through
    /// the real FilesystemTool, the materialized file lands on disk, and
    /// the no-declaration contract holds (no wire tools ever sent).
    ///
    /// Re-scoped from the old claim that a Zen-served Muse model is fallback
    /// driven because of its *name*: the Responses converter now carries
    /// native tools, so fallback engagement is driven by advertised absence
    /// (`Some(false)`), not by the model id.
    #[tokio::test]
    async fn text_fallback_driver_completes_tool_task_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let block = "<tool_calls>\n\
            [{\"name\": \"filesystem\", \"arguments\": {\"operation\": \"write\", \
            \"path\": \"fallback.txt\", \"content\": \"via text driver\"}}]\n\
            </tool_calls>";
        let provider = Arc::new(TextScriptedProvider::new(vec![
            block.to_string(),
            "Done — wrote the file via the text driver.".to_string(),
        ]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_fs_tool(dir.path(), provider.clone(), approval, 10)
            .with_usage_model("muse-v2".to_string())
            .with_advertised_tool_support(Some(false));
        // This fixture tests tool transport; file bytes are asserted below.
        // It deliberately has no project verification harness.
        let task = AgentTask::new_with_execution_mode(
            Ulid::new(),
            "write a file through the text driver",
            TaskExecutionMode::ActionRequired { min_tool_calls: 1, require_verification: false },
        );
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "fallback-driven run should succeed: {:?}", result.err());
        let output = result.unwrap();
        assert_eq!(
            output.completion_status,
            concerto_core::types::AgentCompletionStatus::Completed,
            "the fallback-driven task must complete: {}",
            output.final_message
        );
        assert!(
            output.files_modified.iter().any(|p| p.as_str().ends_with("fallback.txt")),
            "files_modified should include the fallback-written path"
        );
        let written = dir.path().join("fallback.txt");
        assert!(written.exists(), "the file must be materialized on disk");
        let content = std::fs::read_to_string(&written).unwrap();
        assert_eq!(content, "via text driver");
        assert!(
            !provider.saw_wire_tools.load(Ordering::SeqCst),
            "fallback-driven requests must never carry wire tool declarations"
        );
    }

    /// ADR-66 §5 / ADR-75: a `muse-spark-*` model routed through the
    /// Responses dialect now carries native tools, so this test is re-scoped:
    /// it pins that a provider **advertising absence** (`Some(false)`) still
    /// PROCEEDS via the labeled §4 fallback driver (never refused at
    /// selection, never silently text-only), and the prompt-text driver works
    /// over the Responses SSE path.
    #[tokio::test]
    async fn responses_dialect_model_completes_tool_task_via_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let block = "<tool_calls>\n\
            [{\"name\": \"filesystem\", \"arguments\": {\"operation\": \"write\", \
            \"path\": \"spark-fallback.txt\", \"content\": \"via spark fallback\"}}]\n\
            </tool_calls>";
        let provider = Arc::new(TextScriptedProvider::new(vec![
            block.to_string(),
            "Done — wrote the file via the text driver.".to_string(),
        ]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_fs_tool(dir.path(), provider.clone(), approval, 10)
            .with_usage_model("muse-spark-1.3-contributor-free".to_string())
            .with_advertised_tool_support(Some(false));
        // This fixture tests tool transport; file bytes are asserted below.
        // It deliberately has no project verification harness.
        let task = AgentTask::new_with_execution_mode(
            Ulid::new(),
            "write a file on muse-spark",
            TaskExecutionMode::ActionRequired { min_tool_calls: 1, require_verification: false },
        );
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(
            result.is_ok(),
            "a Responses-path model's tool task must proceed via fallback: {:?}",
            result.err()
        );
        let output = result.unwrap();
        assert_eq!(
            output.completion_status,
            concerto_core::types::AgentCompletionStatus::Completed,
            "the fallback-driven task must complete: {}",
            output.final_message
        );
        assert!(
            output.files_modified.iter().any(|p| p.as_str().ends_with("spark-fallback.txt")),
            "files_modified should include the fallback-written path"
        );
        let written = dir.path().join("spark-fallback.txt");
        assert!(written.exists(), "the file must be materialized on disk");
        assert_eq!(std::fs::read_to_string(&written).unwrap(), "via spark fallback");
        assert!(
            !provider.saw_wire_tools.load(Ordering::SeqCst),
            "Responses-path fallback turns must never carry wire tool declarations"
        );
    }

    /// ADR-66 A5: a malformed tool-call block is repaired by re-prompting —
    /// the model sees its own defect plus the format instruction and the
    /// next reply parses. The repair never executes the malformed turn.
    #[tokio::test]
    async fn text_fallback_driver_repairs_malformed_block() {
        let dir = tempfile::tempdir().unwrap();
        let malformed = "<tool_calls>\nthis is not json\n</tool_calls>";
        let valid = "<tool_calls>\n\
            [{\"name\": \"filesystem\", \"arguments\": {\"operation\": \"write\", \
            \"path\": \"repaired.txt\", \"content\": \"repaired\"}}]\n\
            </tool_calls>";
        let provider = Arc::new(TextScriptedProvider::new(vec![
            malformed.to_string(),
            valid.to_string(),
            "All done.".to_string(),
        ]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_fs_tool(dir.path(), provider.clone(), approval, 10)
            .with_usage_model("muse-v2".to_string())
            .with_advertised_tool_support(Some(false));
        let task = AgentTask::new_action_required(Ulid::new(), "write the repaired file");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "repaired run should succeed: {:?}", result.err());
        let output = result.unwrap();
        assert!(
            output.files_modified.iter().any(|p| p.as_str().ends_with("repaired.txt")),
            "the repaired tool call must execute: {:?}",
            output.files_modified
        );
        // Exactly one repair round-trip happened (malformed → repair → valid).
        assert_eq!(
            provider.call_count.load(Ordering::SeqCst),
            3,
            "malformed turn + repair re-prompt + final answer"
        );
        assert!(
            !provider.saw_wire_tools.load(Ordering::SeqCst),
            "repair re-prompts must never carry wire tool declarations"
        );
    }

    /// ADR-66 A5: bound exhaustion fails the run loudly — a provider that
    /// keeps emitting malformed blocks exhausts the repair budget and the
    /// run returns a loud error naming the driver, provider, and model,
    /// never a silent text-only completion.
    #[tokio::test]
    async fn text_fallback_driver_exhaustion_fails_loudly() {
        let dir = tempfile::tempdir().unwrap();
        let malformed = "<tool_calls>\nstill not json\n</tool_calls>";
        let provider = Arc::new(TextScriptedProvider::new(vec![malformed.to_string()]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_fs_tool(dir.path(), provider.clone(), approval, 10)
            .with_usage_model("muse-v2".to_string())
            .with_advertised_tool_support(Some(false));
        let task = AgentTask::new_action_required(Ulid::new(), "write the impossible file");
        let result = loop_.run(task, CancellationToken::new()).await;
        let error = result.expect_err("bound exhaustion must fail the run loudly");
        let message = error.to_string();
        assert!(
            message.contains("tool_driver"),
            "the loud failure must name the driver: {message}"
        );
        assert!(message.contains("muse-v2"), "the loud failure must name the model: {message}");
        assert!(
            message.contains("exhausted"),
            "the loud failure must name the exhaustion: {message}"
        );
        // 1 initial + MAX_REPAIR_ATTEMPTS repairs — no unbounded retries.
        assert_eq!(
            provider.call_count.load(Ordering::SeqCst),
            1 + crate::tool_driver::MAX_REPAIR_ATTEMPTS as usize,
            "the repair budget must be bounded"
        );
    }

    /// ADR-66 A5: fallback engagement and repair turns are labeled in the
    /// audit log (`tool_driver` rows) — observable, never silent.
    #[tokio::test]
    async fn text_fallback_driver_writes_audit_rows() {
        let dir = tempfile::tempdir().unwrap();
        let audit = CapturingAudit::new();
        let malformed = "<tool_calls>\nbroken\n</tool_calls>";
        let valid = "<tool_calls>\n\
            [{\"name\": \"filesystem\", \"arguments\": {\"operation\": \"write\", \
            \"path\": \"audited.txt\", \"content\": \"x\"}}]\n\
            </tool_calls>";
        let provider = Arc::new(TextScriptedProvider::new(vec![
            malformed.to_string(),
            valid.to_string(),
            "Done.".to_string(),
        ]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        // Same construction as `make_loop_with_fs_tool`, but with a
        // capturing audit log so the tool_driver rows can be asserted.
        let root = camino::Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(EchoTool));
        registry.register(Box::new(FilesystemTool::new(root.clone())));
        let allow_all = vec![PolicyRule::AutoApprove(Condition::Always)];
        let policy = Arc::new(SimplePolicyEngine::new(allow_all, Arc::new(audit.clone())));
        let executor = Arc::new(
            ToolExecutor::new(Arc::new(registry), policy).with_approval_sink(approval.clone()),
        );
        let mut loop_ = AgentLoop::with_project_root(
            EventBus::new(256),
            approval.clone(),
            provider,
            executor,
            Arc::new(NoopMemory),
            Arc::new(std::sync::Mutex::new(UndoManager::new(dir.path()))),
            EvalEngine::new(dir.path()),
            PromptBuilder::new("test system prompt"),
            10,
            true,
            dir.path().to_path_buf(),
            None,
        )
        .with_usage_model("muse-v2".to_string())
        .with_advertised_tool_support(Some(false));
        let task = AgentTask::new_action_required(Ulid::new(), "write the audited file");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "audited fallback run should succeed: {:?}", result.err());

        let driver_rows: Vec<_> =
            audit.entries().into_iter().filter(|entry| entry.tool_name == "tool_driver").collect();
        assert!(
            driver_rows.iter().any(|entry| entry.rule_matched.as_deref() == Some("engage")),
            "engagement must be audited: {:?}",
            driver_rows.iter().map(|e| e.rule_matched.clone()).collect::<Vec<_>>()
        );
        assert!(
            driver_rows.iter().any(|entry| entry.rule_matched.as_deref() == Some("repair")),
            "the repair turn must be audited"
        );
        assert!(
            driver_rows.iter().any(|entry| entry.rule_matched.as_deref() == Some("turn")),
            "the fallback tool-call turn must be audited"
        );
        assert!(
            driver_rows.iter().all(|entry| entry.verdict == "fallback"),
            "all driver rows must be labeled `tool_driver: fallback`"
        );
    }

    /// ADR-66 §5 (A3): unknown models attempt native first — a capable
    /// provider/model pair is never fallback-driven, so its native tool
    /// calls reach the loop unchanged.
    #[tokio::test]
    async fn native_tool_support_never_engages_the_fallback_driver() {
        let dir = tempfile::tempdir().unwrap();
        let tc = ToolCall {
            id: "call_1".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({
                "operation": "write",
                "path": "native.txt",
                "content": "native path"
            }),

            ..Default::default()
        };
        // provider_name "scripted" resolves to the provider default (native
        // tools), so no fallback engagement — even though the usage model
        // alone is a Muse name.
        //
        // Unlike the re-scoped fallback tests, this case deliberately passes
        // NO advertised capability: the point is that a model *name* can
        // never engage the fallback driver.
        let provider = Arc::new(ScriptedProvider::new(vec![vec![tc], vec![]]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_fs_tool(dir.path(), provider.clone(), approval, 10)
            .with_usage_model("muse-v2".to_string());
        let task = AgentTask::new_action_required(Ulid::new(), "write the native file");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "native run should succeed: {:?}", result.err());
        let output = result.unwrap();
        assert!(
            output.files_modified.iter().any(|p| p.as_str().ends_with("native.txt")),
            "native tool calls must drive the task: {:?}",
            output.files_modified
        );
    }

    #[tokio::test]
    async fn filesystem_tool_calls_record_tool_executed_facts_end_to_end() {
        // ADR-65 §3 end-to-end: with a real session-DB pool attached to the
        // loop's fact writer, every completed tool command lands as a
        // `ToolExecuted` whiteboard event attributed to the writer (never
        // inferred), and the derived `resource_facts` store tracks the
        // sequence: the read leaves a CLEAN row, the following write
        // INVALIDATES it (dirty), and the write event carries the pre-image
        // hash of the original content.
        let (_dir, pool) = test_pool().await;
        let root = tempfile::tempdir().expect("root tempdir created");
        std::fs::write(root.path().join("note.md"), b"# original\n").expect("fixture written");

        let read_tc = ToolCall {
            id: "call_1".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({ "operation": "read", "path": "note.md" }),

            ..Default::default()
        };
        let write_tc = ToolCall {
            id: "call_2".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({
                "operation": "write",
                "path": "note.md",
                "content": "# updated\n",
            }),

            ..Default::default()
        };
        let calls = vec![vec![read_tc], vec![write_tc], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_fs_tool(root.path(), provider, approval, 10);
        loop_ = loop_.with_tool_facts(Some(ToolFactContext::new(
            Some(pool.clone()),
            "single-agent".to_string(),
        )));

        let session_id = Ulid::new();
        let task = AgentTask::new_action_required(session_id, "update the note file");
        let task_id = task.id.0.to_string();
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "read+write task should succeed: {:?}", result.err());

        // Exactly two ToolExecuted facts for this run, both attributed to the
        // loop's fact writer; payloads carry task attribution (never inferred).
        let events = load_whiteboard_events(
            &pool,
            &WhiteboardLoadOpts {
                after_gate_seq: 0,
                session_id: Some(session_id.to_string()),
                scope: None,
                limit: 200,
            },
        )
        .await
        .expect("load whiteboard events");
        let executed: Vec<_> =
            events.iter().filter(|event| event.kind == WhiteboardKind::ToolExecuted).collect();
        assert_eq!(executed.len(), 2, "expected exactly two ToolExecuted events");
        for event in &executed {
            assert_eq!(event.agent_id, "single-agent", "event column carries the writer id");
            assert_eq!(event.session_id.as_deref(), Some(session_id.to_string().as_str()));
            assert_eq!(event.payload["tool"], serde_json::json!("filesystem"));
            assert_eq!(event.payload["success"], serde_json::json!(true));
            assert_eq!(event.payload["agent_id"], serde_json::json!(task_id));
        }

        // The read event records no pre-image (read-only); the write event
        // carries the pre-write content hash of the ORIGINAL file.
        assert_eq!(executed[0].pre_image_hash, None, "read-only event has no pre-image");
        assert_eq!(
            executed[1].pre_image_hash.as_deref(),
            Some(blake3::hash(b"# original\n").to_hex().as_str()),
            "write event carries the pre-write content hash"
        );

        // Derived store: the read left a clean row, the write invalidated it —
        // both under the loop project root's scope (ADR-65 F5c).
        let store = ResourceFacts::new(pool);
        let root_hash = crate::tool_facts::project_root_hash(root.path());
        let row = store
            .lookup(&root_hash, "note.md", &CancellationToken::new())
            .await
            .expect("lookup")
            .expect("read observation created a resource_facts row");
        assert!(row.dirty, "the write must have invalidated the cached row");
        assert_eq!(row.last_agent_id.as_deref(), Some("single-agent"));
    }

    // -----------------------------------------------------------------------
    // ADR-65 §4 / F1a-F1b / F2c: safe read-dedupe end to end
    // -----------------------------------------------------------------------

    /// A second, identical read of an observed file is SERVED from cache
    /// without re-executing, and the serve appends its own `served_from` fact
    /// (ADR-65 F1b): attribution to the original observation, empty paths (the
    /// served read did not re-observe state), no dirtying of the row.
    #[tokio::test]
    async fn cached_read_is_served_and_records_a_served_from_fact() {
        let (_dir, pool) = test_pool().await;
        let root = tempfile::tempdir().expect("root tempdir created");
        std::fs::write(root.path().join("note.md"), b"# stable\n").expect("fixture written");

        let read_tc = ToolCall {
            id: "call_1".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({ "operation": "read", "path": "note.md" }),

            ..Default::default()
        };
        // Call 2 re-reads the identical path. The first read executed and
        // cached; the second must be served without reaching the executor.
        let calls = vec![vec![read_tc.clone()], vec![read_tc], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_fs_tool(root.path(), provider, approval, 10);
        loop_ = loop_.with_tool_facts(Some(ToolFactContext::new(
            Some(pool.clone()),
            "single-agent".to_string(),
        )));

        let session_id = Ulid::new();
        let task = AgentTask::new_action_required(session_id, "read twice");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "read-only task should succeed: {:?}", result.err());

        let events = load_whiteboard_events(
            &pool,
            &WhiteboardLoadOpts {
                after_gate_seq: 0,
                session_id: Some(session_id.to_string()),
                scope: None,
                limit: 200,
            },
        )
        .await
        .expect("load whiteboard events");
        let executed: Vec<_> =
            events.iter().filter(|event| event.kind == WhiteboardKind::ToolExecuted).collect();
        assert_eq!(executed.len(), 2, "one observation + one served-from fact");
        let obs = executed[0];
        let served = executed[1];

        assert_eq!(
            obs.payload["served_from"],
            serde_json::Value::Null,
            "the first read executed normally"
        );
        assert_eq!(
            obs.payload["paths"].as_array().map(Vec::len),
            Some(1),
            "the observation carries the read path"
        );
        assert_eq!(
            served.payload["served_from"].as_str(),
            Some(obs.event_id.as_str()),
            "the served fact attributes the original observation (F1b)"
        );
        assert_eq!(
            served.payload["paths"].as_array().map(Vec::len),
            Some(0),
            "a served read never re-observes paths"
        );

        // The serve left the row clean, attributed to the ORIGINAL observation,
        // and the content cache intact for the next identical read.
        let store = ResourceFacts::new(pool);
        let root_hash = crate::tool_facts::project_root_hash(root.path());
        let row = store
            .lookup(&root_hash, "note.md", &CancellationToken::new())
            .await
            .expect("lookup")
            .expect("row present");
        assert!(!row.dirty, "a served read does not dirty the row");
        assert_eq!(
            row.last_event_id.as_deref(),
            Some(obs.event_id.as_str()),
            "the served read keeps the original observation as the row's last event"
        );
        let cached = store
            .cached_read(&root_hash, "note.md", &CancellationToken::new())
            .await
            .expect("cached read")
            .expect("cached row");
        assert_eq!(cached.content, "# stable\n", "the cache holds the exact served bytes");
    }

    /// F1a: a non-`Allow` policy verdict KEEPS the serve gate closed even when
    /// a clean, content-cached row exists. Under a deny policy the read falls
    /// through to the executor, which then surfaces the denial — a served read
    /// is never a policy bypass.
    #[tokio::test]
    async fn deny_verdict_never_serves_a_cached_read() {
        let (_dir, pool) = test_pool().await;
        let root = tempfile::tempdir().expect("root tempdir created");
        std::fs::write(root.path().join("note.md"), b"cached bytes\n").expect("fixture written");

        // Loop A: allow-all policy, seeds the clean observation + content cache.
        let read_tc = ToolCall {
            id: "call_1".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({ "operation": "read", "path": "note.md" }),

            ..Default::default()
        };
        let calls = vec![vec![read_tc.clone()], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut seeder = make_loop_with_fs_tool(root.path(), provider, approval, 10);
        seeder = seeder
            .with_tool_facts(Some(ToolFactContext::new(Some(pool.clone()), "seeder".to_string())));
        let seeder_session = Ulid::new();
        seeder
            .run(
                AgentTask::new_action_required(seeder_session, "seed the cache"),
                CancellationToken::new(),
            )
            .await
            .expect("seeder run");

        // Loop B: SAME project root and fact writer, but an AutoDeny policy. The
        // fully populated cache is a serve candidate — the F1a gate must refuse.
        let calls = vec![vec![read_tc], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut denier = make_loop_with_fs_tool_and_rules(
            root.path(),
            provider,
            approval,
            10,
            vec![PolicyRule::AutoDeny(Condition::ToolName("filesystem".into()))],
        );
        denier = denier
            .with_tool_facts(Some(ToolFactContext::new(Some(pool.clone()), "denier".to_string())));
        let deny_session = Ulid::new();
        denier
            .run(
                AgentTask::new_action_required(deny_session, "read under deny"),
                CancellationToken::new(),
            )
            .await
            .expect("denier run");

        let events = load_whiteboard_events(
            &pool,
            &WhiteboardLoadOpts {
                after_gate_seq: 0,
                session_id: Some(deny_session.to_string()),
                scope: None,
                limit: 200,
            },
        )
        .await
        .expect("load whiteboard events");
        let denied: Vec<_> =
            events.iter().filter(|event| event.kind == WhiteboardKind::ToolExecuted).collect();
        assert_eq!(denied.len(), 1, "the deny run records its read attempt exactly once");
        assert_eq!(
            denied[0].payload["served_from"],
            serde_json::Value::Null,
            "a deny verdict must not serve the cached row (F1a)"
        );
        assert_eq!(
            denied[0].payload["success"],
            serde_json::json!(false),
            "the read reached the executor and was denied there — policy was enforced"
        );
    }

    /// F2c: a write invalidates the cached row AND purges its bytes, so a
    /// subsequent identical read cannot be served — it executes fresh, observes
    /// the new content, and re-caches it.
    #[tokio::test]
    async fn invalidation_purges_cache_and_forces_fresh_execution() {
        let (_dir, pool) = test_pool().await;
        let root = tempfile::tempdir().expect("root tempdir created");
        std::fs::write(root.path().join("note.md"), b"# original\n").expect("fixture written");

        let read_tc = ToolCall {
            id: "call_1".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({ "operation": "read", "path": "note.md" }),

            ..Default::default()
        };
        let write_tc = ToolCall {
            id: "call_2".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({
                "operation": "write",
                "path": "note.md",
                "content": "# updated\n",
            }),

            ..Default::default()
        };
        let calls = vec![vec![read_tc.clone()], vec![write_tc], vec![read_tc], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_fs_tool(root.path(), provider, approval, 10);
        loop_ = loop_.with_tool_facts(Some(ToolFactContext::new(
            Some(pool.clone()),
            "single-agent".to_string(),
        )));

        let session_id = Ulid::new();
        let task = AgentTask::new_action_required(session_id, "read, write, read");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "read/write/read task should succeed: {:?}", result.err());

        let events = load_whiteboard_events(
            &pool,
            &WhiteboardLoadOpts {
                after_gate_seq: 0,
                session_id: Some(session_id.to_string()),
                scope: None,
                limit: 200,
            },
        )
        .await
        .expect("load whiteboard events");
        let executed: Vec<_> =
            events.iter().filter(|event| event.kind == WhiteboardKind::ToolExecuted).collect();
        assert_eq!(executed.len(), 3, "all three commands executed; none was served");
        for event in &executed {
            assert_eq!(
                event.payload["served_from"],
                serde_json::Value::Null,
                "the invalidated row could not be served (F2c)"
            );
        }

        // The fresh read re-observed the new content: row clean again, cache
        // repopulated with the UPDATED bytes — proving no stale bytes survived.
        let store = ResourceFacts::new(pool);
        let root_hash = crate::tool_facts::project_root_hash(root.path());
        let row = store
            .lookup(&root_hash, "note.md", &CancellationToken::new())
            .await
            .expect("lookup")
            .expect("row present");
        assert!(!row.dirty, "the post-invalidation read re-observed a clean row");
        assert_eq!(
            row.last_event_id.as_deref(),
            Some(executed[2].event_id.as_str()),
            "the fresh observation is the row's newest event"
        );
        let cached = store
            .cached_read(&root_hash, "note.md", &CancellationToken::new())
            .await
            .expect("cached read")
            .expect("cached row");
        assert_eq!(
            cached.content, "# updated\n",
            "the cache holds the fresh bytes, never stale ones"
        );
    }

    // -----------------------------------------------------------------------
    // Regression tests for action-required output integrity (Phase 3 fix)
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn action_required_summary_includes_execution_data() {
        // Regression: AgentOutput::summary() for action-required must contain
        // structured execution data (Files changed) rather than raw model prose.
        let tc = ToolCall {
            id: "call_1".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({
                "operation": "write",
                "path": "src/main.rs",
                "content": "fn main() {}",
            }),

            ..Default::default()
        };
        let calls = vec![vec![tc], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ =
            make_loop_with_extra_tools(provider, approval, 10, vec![Box::new(FilesystemMockTool)]);
        let task = AgentTask::new_action_required(Ulid::new(), "write code");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "expected Ok: {:?}", result.err());
        let output = result.unwrap();

        let summary = output.summary();
        assert_eq!(output.completion_status, concerto_core::types::AgentCompletionStatus::Partial);
        assert!(summary.contains("Partial"), "unverified execution must remain Partial");
        assert!(summary.contains("Files changed:"), "summary should contain Files changed");
        assert!(summary.contains("src/main.rs"), "summary should contain the written path");
        // The raw model prose (empty delta from ScriptedProvider) should NOT
        // be the sole content of the summary — structured data must dominate.
        assert!(!summary.trim().is_empty(), "summary must not be empty");
    }

    #[tokio::test]
    async fn files_modified_from_arguments_path() {
        // Regression: files_modified must contain the exact path from the
        // tool call's `arguments.path`, not a synthetic or missing value.
        let tc = ToolCall {
            id: "call_1".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({
                "operation": "write",
                "path": "some/deep/path.rs",
            }),

            ..Default::default()
        };
        let calls = vec![vec![tc], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ =
            make_loop_with_extra_tools(provider, approval, 10, vec![Box::new(FilesystemMockTool)]);
        let task = AgentTask::new_action_required(Ulid::new(), "write a file in a nested dir");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "expected Ok: {:?}", result.err());
        let output = result.unwrap();

        assert!(
            !output.files_modified.is_empty(),
            "files_modified must not be empty after a write"
        );
        assert!(
            output.files_modified.iter().any(|p| p.as_str() == "some/deep/path.rs"),
            "files_modified should contain the exact path from arguments.path, got: {:?}",
            output.files_modified,
        );
    }

    #[tokio::test]
    async fn tool_events_record_filesystem_write_details() {
        // Regression: tool_events in AgentOutput must capture the tool name,
        // operation, path, and success status for a filesystem write.
        let tc = ToolCall {
            id: "call_1".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({
                "operation": "write",
                "path": "output.txt",
            }),

            ..Default::default()
        };
        let calls = vec![vec![tc], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ =
            make_loop_with_extra_tools(provider, approval, 10, vec![Box::new(FilesystemMockTool)]);
        let task = AgentTask::new_action_required(Ulid::new(), "write a file");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "expected Ok: {:?}", result.err());
        let output = result.unwrap();

        assert!(!output.tool_events.is_empty(), "tool_events must not be empty after tool use");
        let event = &output.tool_events[0];
        assert_eq!(
            event.tool_name, "filesystem",
            "tool_events should record the correct tool name"
        );
        assert_eq!(
            event.operation.as_deref(),
            Some("write"),
            "tool_events should record the filesystem operation"
        );
        assert_eq!(
            event.path.as_ref().map(|p| p.as_str()),
            Some("output.txt"),
            "tool_events should record the path from arguments.path"
        );
        assert!(event.success, "tool_events should record successful execution");
    }

    #[tokio::test]
    async fn python_verification_produces_verification_summary() {
        // Regression: writing a .py file must trigger py_compile verification
        // and produce a VerificationSummary in AgentOutput.verification.
        // The actual py_compile may pass or fail depending on the environment;
        // the critical assertion is that verification logic runs at all.
        let dir = tempfile::tempdir().expect("tempdir");
        let tc = ToolCall {
            id: "call_1".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({
                "operation": "write",
                "path": "hello.py",
                "content": "print('hello')\n",
            }),

            ..Default::default()
        };
        let calls = vec![vec![tc], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_fs_tool(dir.path(), provider, approval, 10);
        let task = AgentTask::new_action_required(Ulid::new(), "write a Python script");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "expected Ok: {:?}", result.err());
        let output = result.unwrap();

        assert!(
            !output.verification.is_empty(),
            "verification must contain entries after writing a .py file"
        );
        let v = &output.verification[0];
        assert_eq!(
            v.command, "py_compile",
            "verification command should be py_compile for .py files"
        );
        assert!(
            v.path.as_str().ends_with("hello.py"),
            "verification path should match the written file, got: {}",
            v.path,
        );
    }

    // -----------------------------------------------------------------------
    // ADR-82 slice 3: honest verification outcomes (no run-outcome change)
    // -----------------------------------------------------------------------

    /// Intended behavior fix: a `package.json` without a `test` script records
    /// `Skipped` with `passed: false` — never `passed: true`.
    #[tokio::test]
    async fn sweep_npm_without_test_script_records_skipped_not_passed() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("package.json"), "{\"name\": \"demo\"}\n")
            .expect("package.json");
        let files = vec![Utf8PathBuf::from("app.js")];
        let records = verify_file_changes(&files, dir.path(), &VerificationStamp::default()).await;
        assert_eq!(records.len(), 1, "the gap must record, not vanish: {records:?}");
        let record = &records[0];
        assert_eq!(record.command, "npm test");
        assert_eq!(record.outcome, Some(VerificationOutcome::Skipped), "no test script is a skip");
        assert!(!record.passed, "a skip is never a pass");
        assert_eq!(record.verifier, VERIFY_SWEEP_VERIFIER);
        assert!(record.checked_at.is_some(), "every new record stamps checked_at");
        assert_eq!(record.effective_outcome(), VerificationOutcome::Skipped);
    }

    /// Intended behavior fix: a `.rs` file without a `Cargo.toml` records
    /// `Unavailable` instead of no record at all.
    #[tokio::test]
    async fn sweep_rs_without_cargo_toml_records_unavailable() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("main.rs"), "fn main() {}\n").expect("main.rs");
        let files = vec![Utf8PathBuf::from("main.rs")];
        let records = verify_file_changes(&files, dir.path(), &VerificationStamp::default()).await;
        assert_eq!(records.len(), 1, "the gap must record, not vanish: {records:?}");
        let record = &records[0];
        assert_eq!(record.command, "cargo check");
        assert_eq!(
            record.outcome,
            Some(VerificationOutcome::Unavailable),
            "no manifest means the check could not run"
        );
        assert!(!record.passed);
        assert!(!record.content_fingerprint.is_empty(), "the file was readable");
        assert!(record.checked_at.is_some());
    }

    /// Intended behavior fix: a `.js` file without a `package.json` records
    /// `Unavailable` instead of no record at all.
    #[tokio::test]
    async fn sweep_js_without_package_json_records_unavailable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let files = vec![Utf8PathBuf::from("app.js")];
        let records = verify_file_changes(&files, dir.path(), &VerificationStamp::default()).await;
        assert_eq!(records.len(), 1, "the gap must record, not vanish: {records:?}");
        let record = &records[0];
        assert_eq!(record.command, "npm test");
        assert_eq!(record.outcome, Some(VerificationOutcome::Unavailable));
        assert!(!record.passed);
    }

    /// Configured harness errors remain explicit: cancellation is Cancelled,
    /// execution/setup failures are Error. Absence of a supported harness is
    /// tested separately as Unavailable; no error is collapsed into silence.
    #[test]
    fn eval_error_mapping_is_total_and_typed() {
        use concerto_eval::EvalError;
        let path = Utf8PathBuf::from("eval-root");

        let cancelled = eval_error_record(&path, &EvalError::Cancelled);
        assert_eq!(cancelled.outcome, Some(VerificationOutcome::Cancelled));
        assert!(!cancelled.passed);
        assert_eq!(cancelled.command, "eval");
        assert!(cancelled.checked_at.is_some());

        let cases = [
            EvalError::Timeout(Duration::from_secs(1)),
            EvalError::HarnessSetupFailed("cannot run tests: no config file found".into()),
            EvalError::TestRunnerFailed("framework crashed".into()),
            EvalError::Io(std::io::Error::new(std::io::ErrorKind::NotFound, "gone")),
        ];
        for error in &cases {
            let record = eval_error_record(&path, error);
            assert_eq!(record.outcome, Some(VerificationOutcome::Error), "{error}");
            assert!(!record.passed, "an errored check never passes: {error}");
            assert!(
                record.output.contains("eval error:"),
                "the error text travels with the record: {}",
                record.output
            );
        }
    }

    /// A finished harness run maps to `Passed`/`Failed` with the full
    /// `EvalResult` (including Harness|Fallback provenance) in `detail`.
    #[test]
    fn eval_result_mapping_carries_detail_and_provenance() {
        use concerto_core::types::{EvalProvenance, EvalResult, TestRunner};
        let path = Utf8PathBuf::from("eval-root");
        let result = EvalResult {
            runner: TestRunner::Cargo,
            exit_code: 0,
            passed: true,
            duration_ms: 12,
            output_tail: "ok".into(),
            coverage: None,
            incomplete: false,
            provenance: EvalProvenance::Fallback,
        };
        let record = eval_result_record(&path, &result);
        assert_eq!(record.outcome, Some(VerificationOutcome::Passed));
        assert!(record.passed);
        assert_eq!(record.detail, Some(result));
        assert_eq!(
            record.detail.as_ref().map(|detail| detail.provenance),
            Some(EvalProvenance::Fallback),
            "Harness|Fallback provenance survives in detail"
        );

        let failed = concerto_core::types::EvalResult {
            passed: false,
            exit_code: 1,
            ..record.detail.clone().expect("detail was just set")
        };
        let failed_record = eval_result_record(&path, &failed);
        assert_eq!(failed_record.outcome, Some(VerificationOutcome::Failed));
        assert!(!failed_record.passed);
    }

    /// A directory with no supported harness reports unavailability, distinct
    /// from a configured check that failed to execute. Ordinary conversation
    /// must not be treated as a failed test run merely because no harness exists.
    #[tokio::test]
    async fn completion_no_harness_is_unavailable_not_execution_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let project_dir = dir.path().to_str().expect("tempdir is utf-8").to_string();
        let loop_ = make_loop_with_dir(provider, approval, 4, &project_dir);
        let (eval_result, records) = loop_.run_evaluation(&[], CancellationToken::new()).await;
        assert!(
            eval_result.is_none(),
            "no harness run means no eval payload — exactly the old `.ok()` value"
        );
        assert_eq!(records.len(), 1, "unavailability maps to one record, never silence");
        assert_eq!(records[0].outcome, Some(VerificationOutcome::Unavailable));
        assert!(!records[0].passed);
        assert!(records[0].checked_at.is_some());
    }

    #[tokio::test]
    async fn retry_produces_agent_thought_not_assistant_message() {
        // Regression: when the provider returns text-only (no tool calls) on
        // the first iteration, the loop must publish an AgentThought for retry
        // and MUST NOT publish an AssistantMessage event. The task should
        // succeed on a subsequent tool-returning iteration.
        let bus = EventBus::new(256);
        let rx = bus.subscribe();

        // Build a minimal loop with WriteFileTool alongside EchoTool.
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(EchoTool));
        registry.register(Box::new(WriteFileTool));

        let allow_all = vec![PolicyRule::AutoApprove(Condition::Always)];
        let policy = Arc::new(SimplePolicyEngine::new(allow_all, Arc::new(TestAudit)));
        let executor = Arc::new(
            ToolExecutor::new(Arc::new(registry), policy)
                .with_approval_sink(Arc::new(ApprovalTestHarness::always_approve())),
        );

        let provider = Arc::new(ScriptedProvider::new(vec![
            vec![],                                     // iteration 1: empty -> retry
            vec![make_tool_call("write_file", "data")], // iteration 2: write -> execute
            vec![],                                     // iteration 3: empty -> success
        ]));

        let mut loop_ = AgentLoop::with_project_root(
            bus,
            Arc::new(ApprovalTestHarness::always_approve()),
            provider,
            executor,
            Arc::new(NoopMemory),
            Arc::new(std::sync::Mutex::new(UndoManager::new("/tmp"))),
            EvalEngine::new("/tmp"),
            PromptBuilder::new("test system prompt"),
            10,
            true,
            std::path::PathBuf::from("/tmp"),
            None,
        );

        let task = AgentTask::new_action_required(Ulid::new(), "write a file");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "expected Ok after retry+write: {:?}", result.err());
        let output = result.unwrap();
        assert!(
            !output.files_modified.is_empty(),
            "files must have been modified after successful retry"
        );

        // Inspect published events.
        let mut inner = rx.into_inner();
        let mut retry_thought_count = 0u32;
        let mut assistant_msg_count = 0u32;
        while let Ok(event) = inner.try_recv() {
            match &event.kind {
                EventKind::AgentThought { content, .. } => {
                    if content.contains("no file action returned") {
                        retry_thought_count += 1;
                    }
                }
                EventKind::AssistantMessage { .. } => {
                    assistant_msg_count += 1;
                }
                _ => {}
            }
        }
        assert!(
            retry_thought_count > 0,
            "should have published AgentThought for \"no file action returned\" retry",
        );
        assert_eq!(
            assistant_msg_count, 0,
            "orchestrator must not publish AssistantMessage events; \
             those are the CLI responsibility",
        );
    }

    #[tokio::test]
    async fn provider_retry_recovers_from_transient_failure() {
        // The provider fails the first call (a transient blip), then succeeds.
        // The retry loop must recover without aborting the whole task — this is
        // the core regression for multi-step tasks dying on a single network hiccup.
        let provider = Arc::new(TransientFailProvider::new(1));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 10);
        let task = AgentTask::new(Ulid::new(), "answer-only task");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(
            result.is_ok(),
            "retry should recover from a single transient failure, got: {:?}",
            result.err()
        );
    }

    #[tokio::test]
    async fn provider_retry_gives_up_after_max_attempts() {
        // Provider always fails. With an elapsed-time fuse the retry policy must
        // give up (not loop forever) and surface a blocked result, never a
        // successful completion.
        let provider = Arc::new(TransientFailProvider::new(100));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 10).with_retry_policy(RetryPolicy::new(
            concerto_config::RetryConfig {
                max_elapsed_seconds: Some(0),
                ..concerto_config::RetryConfig::default()
            },
        ));
        let task = AgentTask::new(Ulid::new(), "answer-only task");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "retry exhaustion should return Ok partial, not error");
        let output = result.unwrap();
        assert_eq!(
            output.completion_status,
            concerto_core::types::AgentCompletionStatus::Partial,
            "should be Partial"
        );
        assert!(
            output.final_message.contains("retries exhausted"),
            "final_message should report retries exhausted, got: {}",
            output.final_message
        );
        assert_eq!(
            output.provider_error_class.as_deref(),
            Some(concerto_core::failures::PROVIDER_RETRIES_EXHAUSTED_CODE),
            "retry exhaustion must stamp the machine-readable failure class"
        );
    }

    /// A provider that records how many times `stream_completion` is called and
    /// returns a scripted sequence of results. Used to assert retry semantics.
    struct CountingScriptedProvider {
        script: Vec<Result<Vec<CompletionChunk>, ProviderError>>,
        calls: AtomicUsize,
        cost: f64,
    }

    impl CountingScriptedProvider {
        fn new(script: Vec<Result<Vec<CompletionChunk>, ProviderError>>) -> Self {
            Self { script, calls: AtomicUsize::new(0), cost: 0.0 }
        }
    }

    #[async_trait]
    impl LlmProvider for CountingScriptedProvider {
        fn provider_name(&self) -> &'static str {
            "counting-scripted"
        }
        fn context_capacity(&self, _model: &str) -> concerto_core::types::TokenBudget {
            concerto_core::types::TokenBudget::new(128_000, 4_096)
        }
        fn approximate_cost(&self, _tokens_in: u64, _tokens_out: u64) -> f64 {
            self.cost
        }
        async fn stream_completion(
            &self,
            _request: CompletionRequest,
            _cancel: CancellationToken,
        ) -> Result<CompletionStream, ProviderError> {
            let idx = self.calls.fetch_add(1, Ordering::SeqCst);
            match self.script.get(idx).cloned() {
                Some(Ok(chunks)) => Ok(Box::pin(stream::iter(chunks.into_iter().map(Ok)))),
                Some(Err(e)) => Err(e),
                None => Ok(Box::pin(stream::iter(vec![Ok(CompletionChunk {
                    gemini_replay: None,
                    reasoning: None,
                    delta: String::new(),
                    tool_call: None,
                    is_final: true,
                    usage: None,
                })]))),
            }
        }
    }

    /// Helper: a single answer-only completion chunk.
    fn answer_chunk() -> Vec<CompletionChunk> {
        vec![CompletionChunk {
            gemini_replay: None,
            delta: String::new(),
            reasoning: None,
            tool_call: None,
            is_final: true,
            usage: None,
        }]
    }

    #[tokio::test]
    async fn premature_eof_exhaustion_is_partial_not_completed() {
        let provider = Arc::new(CountingScriptedProvider::new(vec![Ok(vec![]), Ok(vec![])]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider.clone(), approval, 10).with_retry_policy(
            RetryPolicy::new(concerto_config::RetryConfig {
                max_attempts: 2,
                initial_delay_ms: 1,
                max_delay_ms: 1,
                jitter: false,
                ..Default::default()
            }),
        );
        let result = loop_
            .run(AgentTask::new(Ulid::new(), "answer-only task"), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.completion_status, concerto_core::types::AgentCompletionStatus::Partial);
        assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            result.provider_error_class.as_deref(),
            Some(concerto_core::failures::PROVIDER_RETRIES_EXHAUSTED_CODE)
        );
    }

    #[tokio::test]
    async fn premature_eof_retries_without_executing_partial_tool_calls() {
        let dir = tempfile::tempdir().unwrap();
        let partial = CompletionChunk {
            gemini_replay: None,
            delta: "unfinished".into(),
            reasoning: None,
            tool_call: Some(ToolCall {
                id: "partial-write".into(),
                name: "filesystem".into(),
                arguments: serde_json::json!({
                    "operation": "write", "path": "must-not-exist.txt", "content": "partial",
                }),
                ..Default::default()
            }),
            is_final: false,
            usage: None,
        };
        let provider =
            Arc::new(CountingScriptedProvider::new(vec![Ok(vec![partial]), Ok(answer_chunk())]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let (loop_, fs_calls) =
            make_loop_with_counting_fs_tool(dir.path(), provider.clone(), approval, 10);
        let mut loop_ = loop_.with_retry_policy(RetryPolicy::new(concerto_config::RetryConfig {
            max_attempts: 2,
            initial_delay_ms: 1,
            max_delay_ms: 1,
            jitter: false,
            ..Default::default()
        }));
        let result = loop_
            .run(AgentTask::new(Ulid::new(), "answer-only task"), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
        assert_eq!(fs_calls.load(Ordering::SeqCst), 0, "partial attempt must not execute tools");
        assert!(!dir.path().join("must-not-exist.txt").exists());
        assert!(!result.final_message.contains("unfinished"));
    }

    #[tokio::test]
    async fn provider_retry_429_then_success_calls_provider_thrice() {
        // 429, 429, success: exactly three provider calls, one completion,
        // same session/task on retry events, and the agent iteration count
        // only advances once.
        let provider = Arc::new(CountingScriptedProvider::new(vec![
            Err(ProviderError::RateLimit { retry_after: Duration::from_millis(1) }),
            Err(ProviderError::RateLimit { retry_after: Duration::from_millis(1) }),
            Ok(answer_chunk()),
        ]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let bus = EventBus::new(256);
        // Subscribe BEFORE the run so we observe retry events (broadcast does
        // not replay messages sent before a subscriber joined).
        let mut inner = bus.subscribe().into_inner();
        let mut loop_ = make_loop_with_bus(bus.clone(), provider.clone(), approval, 10)
            .with_retry_policy(RetryPolicy::new(concerto_config::RetryConfig {
                initial_delay_ms: 1,
                max_delay_ms: 5,
                jitter: false,
                respect_retry_after: true,
                ..concerto_config::RetryConfig::default()
            }));

        let task = AgentTask::new(Ulid::new(), "answer-only task");
        let session_id = task.session_id;
        let task_id = task.id;
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_ok(), "expected recovery, got: {:?}", result.err());
        assert_eq!(
            provider.calls.load(Ordering::SeqCst),
            3,
            "provider should be called exactly 3 times (2 retries + 1 success)"
        );

        // Retry events must carry the same session and task ids.
        let mut scheduled = 0u32;
        while let Ok(event) = inner.try_recv() {
            if let EventKind::ProviderRetryScheduled { session_id: s, task_id: t, .. } = &event.kind
            {
                assert_eq!(s, &session_id, "retry event session mismatch");
                assert_eq!(t, &task_id, "retry event task mismatch");
                scheduled += 1;
            }
        }
        assert_eq!(scheduled, 2, "expected two retry-scheduled events");
    }

    #[tokio::test]
    async fn provider_failure_after_file_write_does_not_repeat_the_write() {
        // Scenario 5 acceptance bar: a provider failure after a successful
        // file write must NOT repeat the write and must NOT restart the agent.
        //
        // Harness: the REAL agent loop (`AgentLoop::run`) driving the REAL
        // `ToolExecutor` with the REAL `FilesystemTool` rooted at a temp dir
        // (same approach as `action_required_writes_runnable_program_to_real_disk`),
        // plus a counting wrapper around the filesystem tool so tool
        // invocations are observable.
        let dir = tempfile::tempdir().unwrap();

        // Provider script: call 1 writes a file; call 2 fails with a
        // transient provider error. Retries are disabled on this loop so the
        // transient error propagates out of `run` (mirroring
        // `provider_error_is_propagated_without_outer_retry` at the loop
        // level); the retry boundary itself is covered by `provider_retry_*`.
        let write_tc = ToolCall {
            id: "call_1".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({
                "operation": "write",
                "path": "output.txt",
                "content": "exactly-once payload\n",
            }),

            ..Default::default()
        };
        let provider = Arc::new(CountingScriptedProvider::new(vec![
            Ok(vec![CompletionChunk {
                gemini_replay: None,
                reasoning: None,
                delta: String::new(),
                tool_call: Some(write_tc),
                is_final: true,
                usage: None,
            }]),
            Err(ProviderError::Network("transient failure after successful write".into())),
        ]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let (mut loop_, fs_calls) =
            make_loop_with_counting_fs_tool(dir.path(), provider.clone(), approval, 10);

        let task = AgentTask::new_action_required(Ulid::new(), "write a file");
        let result = loop_.run(task, CancellationToken::new()).await;

        // 1. The provider error is propagated — the run does NOT restart the
        //    agent (no continuation round, no second planning phase).
        let err = result.expect_err("provider failure must propagate out of run");
        match &err {
            OrchestratorError::Provider(ProviderError::Network(message)) => {
                assert!(
                    message.contains("transient failure"),
                    "unexpected provider error message: {message}"
                );
            }
            other => panic!("expected Provider(Network), got {other}"),
        }

        // 2. The write tool was invoked exactly once and the provider was
        //    called exactly twice (write + failure) — a restart or a repeat
        //    would drive either counter higher.
        assert_eq!(fs_calls.load(Ordering::SeqCst), 1, "write tool must run exactly once");
        assert_eq!(
            provider.calls.load(Ordering::SeqCst),
            2,
            "provider must be called exactly twice"
        );

        // 3. The file exists on disk exactly once, with the exact payload.
        let written = dir.path().join("output.txt");
        assert!(written.exists(), "written file must be materialized on disk");
        let content = std::fs::read_to_string(&written).unwrap();
        assert_eq!(
            content, "exactly-once payload\n",
            "file content must be exact (no duplicate write/append)"
        );
    }

    #[tokio::test]
    async fn provider_retry_401_not_retried() {
        // 401 (auth) must never be retried — exactly one provider call.
        let provider =
            Arc::new(CountingScriptedProvider::new(vec![Err(ProviderError::AuthFailure)]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider.clone(), approval, 10);
        let task = AgentTask::new(Ulid::new(), "answer-only task");
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_err(), "auth failure should surface as error");
        assert_eq!(provider.calls.load(Ordering::SeqCst), 1, "auth failure must not be retried");
    }

    #[tokio::test]
    async fn provider_retry_cancelled_during_sleep() {
        // A long retry delay is interrupted by cancellation: the provider must
        // not be called again and the run must stop immediately.
        let provider = Arc::new(CountingScriptedProvider::new(vec![Err(ProviderError::Network(
            "conn reset".into(),
        ))]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let loop_ = make_loop(provider.clone(), approval, 10).with_retry_policy(RetryPolicy::new(
            concerto_config::RetryConfig {
                fixed_delay_ms: Some(60_000),
                respect_retry_after: false,
                ..concerto_config::RetryConfig::default()
            },
        ));
        let task = AgentTask::new(Ulid::new(), "answer-only task");
        let cancel = CancellationToken::new();
        let handle = tokio::spawn({
            let mut loop_ = loop_;
            let task = task.clone();
            let cancel = cancel.clone();
            async move { loop_.run(task, cancel).await }
        });
        // Give the first attempt time to fail and schedule the long retry.
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancel();
        let result = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("run should not hang")
            .unwrap();
        assert!(result.is_err(), "cancellation must stop the run");
        assert_eq!(
            provider.calls.load(Ordering::SeqCst),
            1,
            "provider must not be retried after cancellation"
        );
    }

    #[tokio::test]
    async fn text_only_action_required_not_shown_as_success() {
        // Regression: a text-only provider response (no tool calls) for an
        // action-required task must produce an error, not a successful output.
        // This prevents the model from "claiming" completion without doing work.
        let provider = Arc::new(TextOnlyProvider {
            text: "I have finished the implementation completely.".to_string(),
            calls: AtomicUsize::new(0),
        });
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 6);
        let task = AgentTask::new_action_required(Ulid::new(), "implement a feature");
        let result = loop_.run(task, CancellationToken::new()).await;

        assert!(result.is_err(), "text-only action-required must fail, not succeed");
        match result.unwrap_err() {
            OrchestratorError::ExecutionRequiredButNoTools => {
                // Expected: no tool calls at all → error variant
            }
            other => {
                panic!(
                    "expected ExecutionRequiredButNoTools error for text-only response, \
                     got: {:?}",
                    other,
                );
            }
        }
    }

    /// Verify that `ProgressFingerprint::from_output` correctly captures
    /// the relevant fields from an `AgentOutput`.
    #[test]
    fn progress_fingerprint_tracks_changes() {
        let output = AgentOutput {
            task_id: TaskId::new(),
            session_id: Ulid::new(),
            final_message: "done".to_string(),
            files_modified: vec![
                camino::Utf8PathBuf::from("src/main.rs"),
                camino::Utf8PathBuf::from("src/lib.rs"),
            ],
            tool_call_count: 3,
            eval_result: None,
            tool_events: vec![],
            verification: vec![VerificationSummary::passed("hello.py", "py_compile", "ok")],
            project_root: None,
            completion_status: concerto_core::types::AgentCompletionStatus::Partial,
            provider_metrics: vec![],
            checkpoint_json: None,
            provider_error_class: None,
            recording_integrity: None,
        };
        let fp = ProgressFingerprint::from_output(&output);
        assert_eq!(fp.files_modified, 2, "should count two modified files");
        assert_eq!(fp.tool_call_count, 3, "should record tool call count");
        assert_eq!(fp.passed_verifications, 1, "one verification passed");
        assert_eq!(fp.failed_verifications, 0, "no verification failed");
        assert_eq!(fp.final_message_len, 4, "final message length should match");
    }

    /// Verify that `continuation_instruction` includes the reason string.
    #[test]
    fn continuation_instruction_contains_reason() {
        let reason = "iteration cap hit after 10 iterations";
        let instruction = continuation_instruction(reason);
        assert!(instruction.contains(reason), "instruction should contain the provided reason");
        assert!(
            instruction.contains("Continue the same task"),
            "instruction should direct the model to continue"
        );
    }

    /// Verify that `build_agent_output` returns an `AgentOutput` with an
    /// accessible `provider_metrics` field (even if empty for a mock).
    #[tokio::test]
    async fn build_agent_output_includes_provider_metrics() {
        let _bus = EventBus::new(256);
        let provider = Arc::new(ScriptedProvider::new(vec![vec![]]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 10);
        let task = AgentTask::new(Ulid::new(), "test");
        let output = loop_.run(task, CancellationToken::new()).await;
        assert!(output.is_ok(), "expected Ok, got Err: {:?}", output.err());
        let output = output.unwrap();
        // Verify the provider_metrics field is accessible (Vec, not panicking).
        for pm in &output.provider_metrics {
            assert!(!pm.provider.is_empty(), "provider name must not be empty");
        }
    }

    #[tokio::test]
    async fn provider_metrics_sink_receives_metrics_after_success() {
        let sink = Arc::new(std::sync::Mutex::new(Vec::new()));
        let provider = Arc::new(ScriptedProvider::new(vec![vec![]]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ =
            make_loop(provider, approval, 10).with_provider_metrics_sink(Some(sink.clone()));
        let task = AgentTask::new(Ulid::new(), "test");

        let output = loop_.run(task, CancellationToken::new()).await.expect("successful run");

        let captured = sink.lock().expect("metrics sink lock");
        assert_eq!(captured.len(), 1, "one metric entry per successful run");
        assert_eq!(captured[0].provider, "scripted");
        assert_eq!(captured[0].tokens_in, output.provider_metrics[0].tokens_in);
    }

    #[tokio::test]
    async fn provider_metrics_sink_receives_settled_usage_after_failure() {
        let sink = Arc::new(std::sync::Mutex::new(Vec::new()));
        let provider =
            Arc::new(CountingScriptedProvider::new(vec![Err(ProviderError::AuthFailure)]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ =
            make_loop(provider, approval, 10).with_provider_metrics_sink(Some(sink.clone()));
        let task = AgentTask::new(Ulid::new(), "failing task");

        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(result.is_err(), "auth failure must surface as an error");

        let captured = sink.lock().expect("metrics sink lock");
        assert_eq!(captured.len(), 1, "failed runs must still forward settled usage");
        assert_eq!(captured[0].provider, "counting-scripted");
    }

    #[tokio::test]
    async fn message_sink_receives_completed_turns_without_session_store() {
        let sink = Arc::new(std::sync::Mutex::new(Vec::new()));
        let provider = Arc::new(ScriptedProvider::new(vec![vec![]]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let loop_ = make_loop(provider, approval, 10).with_message_sink(Some(sink.clone()));
        let reply = Message {
            role: Role::Assistant,
            content: "completed turn".into(),
            tokens_in: Some(3),
            tokens_out: Some(4),
            tool_calls: None,
            tool_results: None,
            reasoning_content: Some("reasoning".into()),
            gemini_replay: None,
        };

        loop_.persist_provider_messages(Ulid::new(), std::slice::from_ref(&reply)).await;

        let captured = sink.lock().expect("sink lock");
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0].content, "completed turn");
        assert_eq!(captured[0].reasoning_content.as_deref(), Some("reasoning"));
        assert_eq!((captured[0].tokens_in, captured[0].tokens_out), (Some(3), Some(4)));
    }

    #[tokio::test]
    async fn message_sink_tolerates_a_poisoned_lock() {
        let sink = Arc::new(std::sync::Mutex::new(Vec::new()));
        let poisoned = sink.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poisoned.lock().expect("poison lock");
            panic!("poison the sink");
        })
        .join();
        assert!(sink.is_poisoned(), "fixture must poison the mutex");

        let provider = Arc::new(ScriptedProvider::new(vec![vec![]]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let loop_ = make_loop(provider, approval, 10).with_message_sink(Some(sink.clone()));
        let reply = Message {
            role: Role::Assistant,
            content: "after poison".into(),
            tokens_in: None,
            tokens_out: None,
            tool_calls: None,
            tool_results: None,
            reasoning_content: None,
            gemini_replay: None,
        };

        loop_.persist_provider_messages(Ulid::new(), &[reply]).await;

        let captured = match sink.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0].content, "after poison");
    }

    /// Settlement must not insert a summary that duplicates usage already
    /// recorded on the original provider turn.
    #[tokio::test]
    async fn settlement_does_not_duplicate_provider_turn_usage() {
        let store = concerto_sessions::SqliteSessionStore::connect_in_memory()
            .await
            .expect("in-memory sessions store");
        let session_id = store
            .create_session(
                camino::Utf8Path::new("/tmp/persist-usage"),
                "openai",
                "gpt-4",
                CancellationToken::new(),
            )
            .await
            .expect("session")
            .id;
        let store: Arc<dyn SessionStore> = Arc::new(store);

        let provider = Arc::new(ScriptedProvider::new(vec![vec![]]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let loop_ = make_loop(provider, approval, 10).with_session_store(Some(store.clone()));
        let cancel = CancellationToken::new();

        let task = AgentTask::new(session_id, "test");
        loop_.persist_run_start(&task, cancel.clone()).await;

        let mut output = agent_output_base();
        output.task_id = task.id;
        output.session_id = session_id;
        output.completion_status = concerto_core::types::AgentCompletionStatus::Completed;
        output.provider_metrics = vec![ProviderMetrics {
            agent_id: None,
            provider: "openai".to_string(),
            model: "gpt-4".to_string(),
            tokens_in: 120,
            tokens_out: 60,
            cost_usd: 0.0,
            latency_ms: 1,
        }];
        let reply = Message {
            role: Role::Assistant,
            content: "Original provider answer".into(),
            tokens_in: Some(120),
            tokens_out: Some(60),
            tool_calls: None,
            tool_results: None,
            reasoning_content: None,
            gemini_replay: None,
        };
        loop_.persist_provider_messages(session_id, &[reply]).await;
        loop_.persist_run_success(session_id, &output, cancel.clone()).await;

        let messages = store.load_messages(session_id, cancel).await.expect("load messages");
        assert_eq!(messages.len(), 3, "user, original provider turn and runtime outcome");
        assert_eq!(messages[2].role, Role::System);
        assert_eq!((messages[2].tokens_in, messages[2].tokens_out), (None, None));
        assert_eq!(messages[0].role, Role::User, "first row is the run-start user row");
        assert_eq!(messages[0].tokens_in, None, "no provider call had happened yet");
        assert_eq!(messages[1].role, Role::Assistant);
        assert_eq!(messages[1].content, "Original provider answer");
        assert_eq!(messages[1].tokens_in, Some(120), "provider-reported prompt tokens recorded");
        assert_eq!(
            messages[1].tokens_out,
            Some(60),
            "provider-reported completion tokens recorded"
        );
    }

    // -----------------------------------------------------------------------
    // merge_run_progress — standalone unit tests
    // -----------------------------------------------------------------------

    fn agent_output_base() -> AgentOutput {
        AgentOutput {
            task_id: TaskId::new(),
            session_id: Ulid::new(),
            final_message: String::new(),
            files_modified: vec![],
            tool_call_count: 0,
            eval_result: None,
            tool_events: vec![],
            verification: vec![],
            project_root: None,
            completion_status: concerto_core::types::AgentCompletionStatus::Partial,
            provider_metrics: vec![],
            checkpoint_json: None,
            provider_error_class: None,
            recording_integrity: None,
        }
    }

    #[test]
    fn merge_run_progress_deduplicates_files() {
        let path_a = Utf8PathBuf::from("a.rs");
        let path_b = Utf8PathBuf::from("b.rs");
        let mut acc = AgentOutput { files_modified: vec![path_a.clone()], ..agent_output_base() };
        let latest = AgentOutput {
            files_modified: vec![path_a.clone(), path_b.clone()],
            ..agent_output_base()
        };
        merge_run_progress(&mut acc, &latest);
        // path_a should appear only once
        assert_eq!(acc.files_modified.len(), 2);
        assert_eq!(acc.files_modified.iter().filter(|p| *p == &path_a).count(), 1);
        assert!(acc.files_modified.contains(&path_b));
    }

    #[test]
    fn merge_run_progress_verification_latest_wins() {
        let v1 = VerificationSummary::failed("x.rs", "cargo test", "old");
        let v2 = VerificationSummary::passed("x.rs", "cargo test", "new");
        let mut acc = AgentOutput { verification: vec![v1.clone()], ..agent_output_base() };
        let latest = AgentOutput { verification: vec![v2.clone()], ..agent_output_base() };
        merge_run_progress(&mut acc, &latest);
        assert_eq!(acc.verification.len(), 1);
        assert!(acc.verification[0].passed);
        assert_eq!(acc.verification[0].output, "new");
    }

    #[test]
    fn merge_run_progress_preserves_verification_if_no_match() {
        let v1 = VerificationSummary::failed("a.rs", "cargo test", "");
        let v2 = VerificationSummary::passed("b.rs", "cargo clippy", "");
        let mut acc = AgentOutput { verification: vec![v1.clone()], ..agent_output_base() };
        let latest = AgentOutput { verification: vec![v2.clone()], ..agent_output_base() };
        merge_run_progress(&mut acc, &latest);
        assert_eq!(acc.verification.len(), 2);
    }

    #[test]
    fn merge_run_progress_tool_call_count_sums() {
        let mut acc = AgentOutput { tool_call_count: 3, ..agent_output_base() };
        let latest = AgentOutput { tool_call_count: 5, ..agent_output_base() };
        merge_run_progress(&mut acc, &latest);
        assert_eq!(acc.tool_call_count, 8);
    }

    #[test]
    fn merge_run_progress_latest_project_root_wins() {
        let mut acc =
            AgentOutput { project_root: Some(Utf8PathBuf::from("/old")), ..agent_output_base() };
        let latest =
            AgentOutput { project_root: Some(Utf8PathBuf::from("/new")), ..agent_output_base() };
        merge_run_progress(&mut acc, &latest);
        assert_eq!(acc.project_root, Some(Utf8PathBuf::from("/new")));
    }

    // -----------------------------------------------------------------------
    // ProgressFingerprint — standalone unit tests
    // -----------------------------------------------------------------------

    #[test]
    fn progress_fingerprint_from_output() {
        let output = AgentOutput {
            files_modified: vec![Utf8PathBuf::from("a.rs")],
            tool_call_count: 3,
            verification: vec![
                VerificationSummary::passed("a.rs", "cargo test", ""),
                VerificationSummary::failed("b.rs", "cargo clippy", ""),
            ],
            final_message: "done".into(),
            ..agent_output_base()
        };
        let fp = ProgressFingerprint::from_output(&output);
        assert_eq!(fp.files_modified, 1);
        assert_eq!(fp.tool_call_count, 3);
        assert_eq!(fp.passed_verifications, 1);
        assert_eq!(fp.failed_verifications, 1);
        assert_eq!(fp.final_message_len, 4);
    }

    #[test]
    fn progress_fingerprint_detects_change() {
        let o1 = AgentOutput {
            files_modified: vec![Utf8PathBuf::from("a.rs")],
            tool_call_count: 3,
            final_message: "done".into(),
            ..agent_output_base()
        };
        let o2 = AgentOutput {
            files_modified: vec![Utf8PathBuf::from("a.rs"), Utf8PathBuf::from("b.rs")],
            final_message: "longer msg".into(),
            ..agent_output_base()
        };
        let fp1 = ProgressFingerprint::from_output(&o1);
        let fp2 = ProgressFingerprint::from_output(&o2);
        assert_ne!(fp1, fp2, "different outputs must have different fingerprints");
    }

    #[test]
    fn progress_fingerprint_identical_means_no_progress() {
        let o = AgentOutput {
            files_modified: vec![Utf8PathBuf::from("a.rs")],
            final_message: "same".into(),
            ..agent_output_base()
        };
        let fp1 = ProgressFingerprint::from_output(&o);
        let fp2 = ProgressFingerprint::from_output(&o);
        assert_eq!(fp1, fp2, "same output must have identical fingerprint");
    }

    // -----------------------------------------------------------------------
    // Tool-call guard (VALIDATE → COERCE → REPAIR) — integration-level tests
    // -----------------------------------------------------------------------

    /// Helper: a loop wired with the real `FilesystemTool` plus the default
    /// request state for one direct `execute_single_tool_call` invocation.
    fn guard_test_harness(dir: &std::path::Path) -> (AgentLoop, AgentTask, SessionContext) {
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let loop_ = make_loop_with_fs_tool(dir, provider, approval, 10);
        let task = AgentTask::new_action_required(Ulid::new(), "guard harness task");
        let session = SessionContext::new(task.session_id, dir.to_path_buf());
        (loop_, task, session)
    }

    #[tokio::test]
    async fn tool_guard_rejects_null_arguments_with_corrective_result() {
        // Audit stall shape: the MiMo family emits `arguments: null`. The guard
        // must normalize to `{}`, find the required fields missing, and inject
        // a corrective tool result instead of executing (or erroring) inside
        // the filesystem tool.
        let dir = tempfile::tempdir().unwrap();
        let (mut loop_, task, session) = guard_test_harness(dir.path());
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();

        let tc = ToolCall {
            id: "call_null".into(),
            name: "filesystem".into(),
            arguments: serde_json::Value::Null,

            ..Default::default()
        };
        loop_
            .execute_single_tool_call(
                &tc,
                &task,
                Ulid::new(),
                &session,
                CancellationToken::new(),
                &mut tool_call_count,
                &mut file_changing_tool_count,
                &mut files_modified,
                &mut tool_events,
                &mut messages,
            )
            .await
            .unwrap();

        assert_eq!(messages.len(), 1, "exactly one exhausted tool message");
        assert!(
            messages[0].content.contains("Tool call invalid for 'filesystem'"),
            "content: {}",
            messages[0].content
        );
        assert!(
            messages[0].content.contains("missing required field 'operation'"),
            "content: {}",
            messages[0].content
        );
        assert!(
            messages[0].content.contains("Stop calling 'filesystem'"),
            "empty args fail fast with no coaching: {}",
            messages[0].content
        );
        let results = messages[0].tool_results.as_ref().unwrap();
        assert_eq!(results[0].id, "call_null");
        assert_eq!(results[0].content["error"], "tool_guard_exhausted");
        assert!(tool_events[0].summary.contains("invalid arguments"), "events: {tool_events:?}");
        assert!(files_modified.is_empty(), "rejected calls must not execute");
    }

    #[tokio::test]
    async fn tool_guard_coerces_stringified_uppercase_arguments_and_executes() {
        // Weak-model shape that IS repairable: stringified JSON, capitalized
        // enum value, hallucinated extra key. After coercion the call must
        // reach the filesystem tool and really write the file.
        let dir = tempfile::tempdir().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let (mut loop_, calls) =
            make_loop_with_counting_fs_tool(dir.path(), provider, approval, 10);
        let task = AgentTask::new_action_required(Ulid::new(), "write a file");
        let session = SessionContext::new(task.session_id, dir.path().to_path_buf());
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();

        let tc = ToolCall {
            id: "call_coerce".into(),
            name: "filesystem".into(),
            arguments: serde_json::Value::String(
                r#"{"operation": "WRITE", "path": "guarded.txt", "content": "hi", "rationale": "because"}"#
                    .into(),
            ),

        ..Default::default()};
        loop_
            .execute_single_tool_call(
                &tc,
                &task,
                Ulid::new(),
                &session,
                CancellationToken::new(),
                &mut tool_call_count,
                &mut file_changing_tool_count,
                &mut files_modified,
                &mut tool_events,
                &mut messages,
            )
            .await
            .unwrap();

        assert_eq!(calls.load(Ordering::SeqCst), 1, "filesystem tool executed exactly once");
        assert!(
            messages[0].content.contains("status: success"),
            "content: {}",
            messages[0].content
        );
        let written = dir.path().join("guarded.txt");
        assert!(written.exists(), "coerced call must materialize the file");
        assert!(files_modified.iter().any(|p| p.as_str().ends_with("guarded.txt")));
        assert_eq!(file_changing_tool_count, 1, "coerced write counts as file-changing");
    }

    #[tokio::test]
    async fn tool_guard_bounds_corrective_retries_then_exhausts() {
        // Partial args get five corrective retries per tool per run; the sixth
        // consecutive rejection flips to the exhausted form so the model
        // stops ping-ponging malformed calls.
        let dir = tempfile::tempdir().unwrap();
        let (mut loop_, task, session) = guard_test_harness(dir.path());
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();

        let tc = ToolCall {
            id: "call_bad".into(),
            name: "filesystem".into(),
            // Partial args (unknown key only): retries apply.
            arguments: serde_json::json!({"bogus": 1}),

            ..Default::default()
        };
        for _ in 0..6 {
            loop_
                .execute_single_tool_call(
                    &tc,
                    &task,
                    Ulid::new(),
                    &session,
                    CancellationToken::new(),
                    &mut tool_call_count,
                    &mut file_changing_tool_count,
                    &mut files_modified,
                    &mut tool_events,
                    &mut messages,
                )
                .await
                .unwrap();
        }

        assert_eq!(messages.len(), 6);
        for retry in &messages[..5] {
            assert!(retry.content.contains("Please retry with corrected arguments"));
        }
        assert!(
            messages[5].content.contains("Stop calling 'filesystem'"),
            "sixth rejection must stop coaching: {}",
            messages[5].content
        );
        let exhausted_payload = messages[5].tool_results.as_ref().unwrap()[0].content.clone();
        assert_eq!(exhausted_payload["error"], "tool_guard_exhausted");
    }

    #[tokio::test]
    async fn tool_guard_fails_fast_on_empty_arguments() {
        // Live-proven (Sep 2026 audit): zero-argument calls never correct on
        // coaching — the first rejection is already exhausted, no retries.
        let dir = tempfile::tempdir().unwrap();
        let (mut loop_, task, session) = guard_test_harness(dir.path());
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();

        let tc = ToolCall {
            id: "call_empty".into(),
            name: "filesystem".into(),
            arguments: serde_json::Value::Null,

            ..Default::default()
        };
        loop_
            .execute_single_tool_call(
                &tc,
                &task,
                Ulid::new(),
                &session,
                CancellationToken::new(),
                &mut tool_call_count,
                &mut file_changing_tool_count,
                &mut files_modified,
                &mut tool_events,
                &mut messages,
            )
            .await
            .unwrap();

        assert_eq!(messages.len(), 1);
        assert!(
            messages[0].content.contains("Stop calling 'filesystem'"),
            "empty args must fail fast: {}",
            messages[0].content
        );
        let payload = messages[0].tool_results.as_ref().unwrap()[0].content.clone();
        assert_eq!(payload["error"], "tool_guard_exhausted");
    }

    #[tokio::test]
    async fn tool_guard_heuristically_infers_read_from_path_only_call() {
        // Audit stall shape: the model emits `{"path": "..."}` with no
        // `operation`. Heuristic inference fills `read` (file-like path) and
        // the call executes instead of bouncing a corrective result.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("existing.txt"), "hello").unwrap();
        let (mut loop_, task, session) = guard_test_harness(dir.path());
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();

        let tc = ToolCall {
            id: "call_infer_read".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({ "path": "existing.txt" }),

            ..Default::default()
        };
        loop_
            .execute_single_tool_call(
                &tc,
                &task,
                Ulid::new(),
                &session,
                CancellationToken::new(),
                &mut tool_call_count,
                &mut file_changing_tool_count,
                &mut files_modified,
                &mut tool_events,
                &mut messages,
            )
            .await
            .unwrap();

        assert!(
            messages[0].content.contains("status: success"),
            "inferred call must execute: {}",
            messages[0].content
        );
        assert!(
            messages[0].content.contains("Read "),
            "file-like path must infer read: {}",
            messages[0].content
        );
        assert!(
            !messages[0].content.contains("Tool call invalid"),
            "no corrective result expected: {}",
            messages[0].content
        );
    }

    #[tokio::test]
    async fn tool_guard_heuristically_infers_write_from_content() {
        // `content` present without `operation` infers `write`; the call
        // executes for real and counts as file-changing.
        let dir = tempfile::tempdir().unwrap();
        let (mut loop_, task, session) = guard_test_harness(dir.path());
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();

        let tc = ToolCall {
            id: "call_infer_write".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({ "path": "inferred.txt", "content": "hi" }),

            ..Default::default()
        };
        loop_
            .execute_single_tool_call(
                &tc,
                &task,
                Ulid::new(),
                &session,
                CancellationToken::new(),
                &mut tool_call_count,
                &mut file_changing_tool_count,
                &mut files_modified,
                &mut tool_events,
                &mut messages,
            )
            .await
            .unwrap();

        assert!(
            messages[0].content.contains("status: success"),
            "inferred write must execute: {}",
            messages[0].content
        );
        assert!(
            dir.path().join("inferred.txt").exists(),
            "inferred write must materialize the file"
        );
        assert_eq!(file_changing_tool_count, 1, "inferred write counts as file-changing");
        assert!(files_modified.iter().any(|p| p.as_str().ends_with("inferred.txt")));
    }

    #[tokio::test]
    async fn tool_guard_heuristically_infers_shell_command_from_cmd_alias() {
        // Some models send `cmd` instead of `command`; the alias recovers the
        // command and the call executes through the default shell-wrapped
        // backend (policy/allowlist still gate it).
        let dir = tempfile::tempdir().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_extra_tools(
            provider,
            approval,
            10,
            vec![Box::new(concerto_tools::shell::ShellTool::allow_all())],
        );
        let task = AgentTask::new_action_required(Ulid::new(), "run a command");
        let session = SessionContext::new(task.session_id, dir.path().to_path_buf());
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();

        let tc = ToolCall {
            id: "call_infer_cmd".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "cmd": "echo guard-heuristic-ok" }),

            ..Default::default()
        };
        loop_
            .execute_single_tool_call(
                &tc,
                &task,
                Ulid::new(),
                &session,
                CancellationToken::new(),
                &mut tool_call_count,
                &mut file_changing_tool_count,
                &mut files_modified,
                &mut tool_events,
                &mut messages,
            )
            .await
            .unwrap();

        assert!(
            messages[0].content.contains("status: success"),
            "alias-recovered call must execute: {}",
            messages[0].content
        );
        assert!(
            messages[0].content.contains("guard-heuristic-ok"),
            "command output must be present: {}",
            messages[0].content
        );
    }

    #[tokio::test]
    async fn tool_guard_extracts_arguments_from_assistant_text_and_executes() {
        // Live-audit backstop shape: the model picks the right tool but emits
        // `arguments: null` while its own message text states the call. The
        // guard must recover the arguments from the assistant text and
        // execute instead of injecting the corrective reject.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        let (mut loop_, task, session) = guard_test_harness(dir.path());
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();
        // The assistant message that carried the (broken) tool call — its
        // text states the intended call explicitly.
        messages.push(Message {
            gemini_replay: None,
            role: Role::Assistant,
            content: "Listing the sources now: Filesystem operation=\"list\" path=\"src\"".into(),
            tool_calls: None,
            tool_results: None,
            reasoning_content: None,
            tokens_in: None,
            tokens_out: None,
        });

        let tc = ToolCall {
            id: "call_text_extract".into(),
            name: "filesystem".into(),
            arguments: serde_json::Value::Null,

            ..Default::default()
        };
        loop_
            .execute_single_tool_call(
                &tc,
                &task,
                Ulid::new(),
                &session,
                CancellationToken::new(),
                &mut tool_call_count,
                &mut file_changing_tool_count,
                &mut files_modified,
                &mut tool_events,
                &mut messages,
            )
            .await
            .unwrap();

        assert_eq!(tool_call_count, 1, "the text-repaired call executes");
        assert_eq!(messages.len(), 2, "assistant text + executed tool result");
        assert!(
            messages[1].content.contains("status: success"),
            "text-extracted call must execute: {}",
            messages[1].content
        );
        assert!(
            !messages[1].content.contains("tool_guard_exhausted"),
            "no corrective payload expected: {}",
            messages[1].content
        );
        assert!(
            tool_events[0].success,
            "the guard must let the text-repaired call through: {tool_events:?}"
        );
    }

    // -----------------------------------------------------------------------
    // Bounded shell-repair loop (custom-ai-shell plan, Phase C subset) —
    // integration-level tests through `execute_single_tool_call`. The shell
    // tool is mocked: no process is ever spawned.
    // -----------------------------------------------------------------------

    /// Scripted outcome a [`ScriptedShellTool`] returns for every call.
    #[derive(Clone)]
    enum ScriptedShellOutcome {
        /// Ok output with the given exit code, stdout, and stderr.
        Exit(i32, String, String),
        /// Policy denial straight from the tool (as the real denylist does).
        Deny(String),
        /// Timeout error.
        Timeout(u64),
        /// Approval-timeout pause returned straight from the executor.
        Paused,
        /// Process-start / execution failure.
        SpawnFailed(String),
    }

    /// A `shell`-named mock tool that returns its scripted outcome without
    /// spawning any process.
    struct ScriptedShellTool {
        outcome: Arc<std::sync::Mutex<ScriptedShellOutcome>>,
        calls: Arc<AtomicUsize>,
        /// When set, cancelled during `execute` — before returning the
        /// scripted outcome — so the loop sees a completed failure while the
        /// run is already cancelled.
        cancel_on_execute: Option<CancellationToken>,
    }

    impl ScriptedShellTool {
        fn new(outcome: ScriptedShellOutcome) -> (Self, Arc<AtomicUsize>) {
            Self::with_cancel_on_execute(outcome, None)
        }

        fn with_cancel_on_execute(
            outcome: ScriptedShellOutcome,
            cancel_on_execute: Option<CancellationToken>,
        ) -> (Self, Arc<AtomicUsize>) {
            let calls = Arc::new(AtomicUsize::new(0));
            (
                Self {
                    outcome: Arc::new(std::sync::Mutex::new(outcome)),
                    calls: calls.clone(),
                    cancel_on_execute,
                },
                calls,
            )
        }
    }

    #[async_trait]
    impl Tool for ScriptedShellTool {
        fn name(&self) -> &str {
            "shell"
        }
        fn description(&self) -> &str {
            "scripted shell mock"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({})
        }
        fn capability_requirements(&self) -> CapabilitySet {
            CapabilitySet::default()
        }
        async fn execute(
            &self,
            _input: serde_json::Value,
            _policy: &dyn concerto_core::traits::policy::PolicyEngine,
            _session: &SessionContext,
            _cancel: CancellationToken,
        ) -> Result<ToolOutput, ToolError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(cancel) = &self.cancel_on_execute {
                cancel.cancel();
            }
            let outcome = self.outcome.lock().unwrap_or_else(|error| error.into_inner()).clone();
            match outcome {
                ScriptedShellOutcome::Exit(code, stdout, stderr) => Ok(ToolOutput {
                    summary: format!("Command `x` failed with exit code {code}."),
                    data: serde_json::json!({
                        "exit_code": code,
                        "stdout": stdout,
                        "stderr": stderr,
                    }),
                }),
                ScriptedShellOutcome::Deny(rule) => Err(ToolError::PolicyDenied { rule }),
                ScriptedShellOutcome::Timeout(timeout_secs) => {
                    Err(ToolError::Timeout { timeout_secs })
                }
                ScriptedShellOutcome::Paused => Err(ToolError::PausedAwaitingApproval {
                    tool_name: "shell".into(),
                    detail: "command: rm -rf build".into(),
                    input_hash: "scripted-input-hash".into(),
                    correlation_id: concerto_core::ids::Ulid::new(),
                    timeout_secs: 30,
                }),
                ScriptedShellOutcome::SpawnFailed(message) => {
                    Err(ToolError::ExecutionFailed { message })
                }
            }
        }
    }

    /// Harness for one direct `execute_single_tool_call` against the scripted
    /// shell mock.
    fn shell_repair_harness(
        outcome: ScriptedShellOutcome,
    ) -> (AgentLoop, AgentTask, SessionContext, Arc<AtomicUsize>) {
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let (tool, calls) = ScriptedShellTool::new(outcome);
        let loop_ = make_loop_with_extra_tools(provider, approval, 10, vec![Box::new(tool)]);
        let task = AgentTask::new_action_required(Ulid::new(), "shell repair harness");
        let session = SessionContext::new(task.session_id, std::path::PathBuf::from("/tmp"));
        (loop_, task, session, calls)
    }

    /// Count the corrective repair turns (User messages) in `messages`.
    fn repair_turns(messages: &[Message]) -> Vec<&Message> {
        messages.iter().filter(|m| m.role == Role::User).collect()
    }

    /// An approval timeout stops the loop AwaitingUser: the model is NOT
    /// re-consulted and the identical tool call is NOT re-issued (the
    /// production deny-and-burn-retries failure mode). The checkpoint carries
    /// the preserved request for the resume.
    #[tokio::test]
    async fn approval_timeout_pauses_the_loop_without_a_second_identical_call() {
        let tc = ToolCall {
            id: "call_pause".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": "rm", "args": ["-rf", "build"] }),
            ..Default::default()
        };
        // Turn 1 emits the call; turn 2 is the identical call a broken retry
        // would emit; turn 3 would complete. Only turn 1 may ever run.
        let provider =
            Arc::new(ScriptedProvider::new(vec![vec![tc.clone()], vec![tc.clone()], vec![]]));
        let provider_dyn: Arc<dyn LlmProvider> = provider.clone();
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let (tool, calls) = ScriptedShellTool::new(ScriptedShellOutcome::Paused);
        let mut loop_ =
            make_loop_with_extra_tools(provider_dyn, approval, 10, vec![Box::new(tool)]);
        let task = AgentTask::new_action_required(Ulid::new(), "approval pause");
        let output = loop_.run(task, CancellationToken::new()).await.expect("run");

        assert_eq!(
            output.completion_status,
            concerto_core::types::AgentCompletionStatus::AwaitingUser,
            "an approval timeout must pause the run AwaitingUser, not fail it"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the identical call must not be retried");
        assert_eq!(
            provider.call_count.load(Ordering::SeqCst),
            1,
            "the model must not be re-consulted after the pause"
        );

        let pending: concerto_core::types::PendingApprovalInfo = serde_json::from_str(
            output.checkpoint_json.as_deref().expect("a pause must carry a checkpoint"),
        )
        .expect("checkpoint carries the pending-approval payload");
        assert_eq!(pending.tool_name, "shell");
        assert_eq!(pending.timeout_secs, 30);
        assert!(!pending.input_hash.is_empty());
    }

    #[tokio::test]
    async fn shell_execution_failure_queues_bounded_repair_turns() {
        let (mut loop_, task, session, calls) = shell_repair_harness(ScriptedShellOutcome::Exit(
            2,
            "some stdout".into(),
            "boom".into(),
        ));
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();
        let tc = ToolCall {
            id: "call_fail".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": "false", "args": [] }),

            ..Default::default()
        };

        // Six rounds against the SAME tool-call id: five repairs, then the
        // budget is exhausted and the sixth failure surfaces unchanged.
        for _ in 0..6 {
            loop_
                .execute_single_tool_call(
                    &tc,
                    &task,
                    Ulid::new(),
                    &session,
                    CancellationToken::new(),
                    &mut tool_call_count,
                    &mut file_changing_tool_count,
                    &mut files_modified,
                    &mut tool_events,
                    &mut messages,
                )
                .await
                .unwrap();
        }

        assert_eq!(calls.load(Ordering::SeqCst), 6, "every round must execute");
        let repairs = repair_turns(&messages);
        assert_eq!(repairs.len(), 5, "bounded at exactly MAX: {messages:?}");
        assert!(
            repairs[0].content.contains("[shell-repair attempt 1/5]"),
            "marker missing: {}",
            repairs[0].content
        );
        assert!(
            repairs[1].content.contains("[shell-repair attempt 2/5]"),
            "marker missing: {}",
            repairs[1].content
        );
        assert!(
            repairs[2].content.contains("[shell-repair attempt 3/5]"),
            "marker missing: {}",
            repairs[2].content
        );
        assert!(
            repairs[3].content.contains("[shell-repair attempt 4/5]"),
            "marker missing: {}",
            repairs[3].content
        );
        assert!(
            repairs[4].content.contains("[shell-repair attempt 5/5]"),
            "marker missing: {}",
            repairs[4].content
        );
        for repair in &repairs {
            assert!(repair.content.contains("diagnostic: shell.process.non-zero-exit"));
            assert!(repair.content.contains("Failed command: false"));
            assert!(repair.content.contains("Exit code: 2"));
            assert!(repair.content.contains("inspect the captured output above and fix"));
            assert!(repair.content.contains("exactly ONE corrected `shell` tool call"));
        }
        // Six tool results (one per round), each followed by at most one
        // repair turn; the last round has no trailing repair.
        let tool_results = messages.iter().filter(|m| m.role == Role::Tool).collect::<Vec<_>>();
        assert_eq!(tool_results.len(), 6);
        let last = messages.last().expect("non-empty history");
        assert_eq!(last.role, Role::Tool, "exhaustion leaves only the tool result: {messages:?}");
        assert!(!last.content.contains("shell-repair"));
    }

    #[tokio::test]
    async fn shell_policy_denial_never_queues_repair_turn() {
        let (mut loop_, task, session, calls) = shell_repair_harness(ScriptedShellOutcome::Deny(
            "command matched deny pattern: rm -rf /".into(),
        ));
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();
        let tc = ToolCall {
            id: "call_denied".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": "rm -rf /", "args": [] }),

            ..Default::default()
        };

        // Repeat: even across rounds a denial never earns a repair turn.
        for _ in 0..3 {
            loop_
                .execute_single_tool_call(
                    &tc,
                    &task,
                    Ulid::new(),
                    &session,
                    CancellationToken::new(),
                    &mut tool_call_count,
                    &mut file_changing_tool_count,
                    &mut files_modified,
                    &mut tool_events,
                    &mut messages,
                )
                .await
                .unwrap();
        }

        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert!(
            repair_turns(&messages).is_empty(),
            "policy denials must never be repaired: {messages:?}"
        );
        assert!(
            messages[0].content.contains("[POLICY DENIED]"),
            "denial surfaces unchanged: {}",
            messages[0].content
        );
    }

    /// Run ONE tool call through `execute_single_tool_call` with test-local
    /// bookkeeping, so a test can drive several distinct calls in sequence
    /// and read one shared `messages` / `tool_events` timeline.
    async fn execute_one_tool_call(
        loop_: &mut AgentLoop,
        tc: &ToolCall,
        task: &AgentTask,
        session: &SessionContext,
        messages: &mut Vec<Message>,
        tool_events: &mut Vec<ToolExecutionSummary>,
    ) {
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        loop_
            .execute_single_tool_call(
                tc,
                task,
                Ulid::new(),
                session,
                CancellationToken::new(),
                &mut tool_call_count,
                &mut file_changing_tool_count,
                &mut files_modified,
                tool_events,
                messages,
            )
            .await
            .expect("a tool failure never fails the loop itself");
    }

    /// Count the tool results the deterministic-failure refusal emitted.
    fn impossible_action_results(messages: &[Message]) -> usize {
        messages
            .iter()
            .filter(|message| {
                message.tool_results.as_ref().is_some_and(|results| {
                    results.iter().any(|result| {
                        result.content.get("error").and_then(serde_json::Value::as_str)
                            == Some("impossible_action")
                    })
                })
            })
            .count()
    }

    /// A deterministic failure records its `(tool, input)` pair: the identical
    /// re-issue is refused with a TERMINAL corrective tool result and never
    /// executes again — the model is told to change the action instead of
    /// burning attempts (and an approval prompt) on a provably impossible one.
    #[tokio::test]
    async fn deterministic_failure_refuses_the_identical_repeat_without_executing() {
        let (mut loop_, task, session, calls) =
            shell_repair_harness(ScriptedShellOutcome::SpawnFailed(
                "failed to spawn process: file not found: /usr/bin/missing-tool".into(),
            ));
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();
        let tc = ToolCall {
            id: "call_missing".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": "missing-tool", "args": [] }),

            ..Default::default()
        };

        for _ in 0..4 {
            execute_one_tool_call(
                &mut loop_,
                &tc,
                &task,
                &session,
                &mut messages,
                &mut tool_events,
            )
            .await;
        }

        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "only the first attempt may execute: the three repeats are refused"
        );
        assert_eq!(impossible_action_results(&messages), 3, "one terminal result per repeat");
        let refusal = messages
            .iter()
            .find(|message| message.content.contains("[IMPOSSIBLE ACTION]"))
            .expect("the refusal tells the model what to do instead");
        assert!(
            refusal.content.contains("exec.execution_failed"),
            "the refusal carries the recorded failure code (ADR-82 slice 2 stores codes, not prose): {}",
            refusal.content
        );
        assert_eq!(
            tool_events
                .iter()
                .filter(|event| event.summary.starts_with("impossible action refused"))
                .count(),
            3,
            "every refused repeat is observable on the event stream"
        );
    }

    /// ADR-82 slice 2: the error arm emits the typed `failure` envelope on
    /// the model-boundary payload (keeping the legacy `error` key), stamps
    /// it on the tool summary, and records the failure *code* — not prose —
    /// in the deterministic-failure ledger.
    #[tokio::test]
    async fn tool_error_arm_emits_typed_failure_and_codes_the_ledger() {
        let (mut loop_, task, session, _calls) =
            shell_repair_harness(ScriptedShellOutcome::SpawnFailed(
                "failed to spawn process: file not found: /usr/bin/missing-tool".into(),
            ));
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();
        let tc = ToolCall {
            id: "call_missing".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": "missing-tool", "args": [] }),

            ..Default::default()
        };
        execute_one_tool_call(&mut loop_, &tc, &task, &session, &mut messages, &mut tool_events)
            .await;

        // The model-boundary payload carries the typed envelope alongside
        // the legacy key (prompt-shape compat, one release).
        let tool_message = messages.iter().find(|m| m.role == Role::Tool).expect("one tool result");
        let content = tool_message
            .tool_results
            .as_ref()
            .expect("tool results")
            .first()
            .expect("one result")
            .content
            .clone();
        assert_eq!(content["error"], "execution_failed", "legacy key stays");
        assert_eq!(
            content["failure"]["code"], "exec.execution_failed",
            "typed envelope rides the payload: {content}"
        );
        assert_eq!(content["failure"]["category"], "execution");
        assert_eq!(content["failure"]["schema_version"], 1);

        // The summary carries the same envelope.
        assert_eq!(tool_events.len(), 1);
        let envelope = tool_events[0].failure.as_ref().expect("summary carries the envelope");
        assert_eq!(envelope.code, "exec.execution_failed");

        // The ledger stores the code, not prose.
        assert_eq!(loop_.deterministic_failures.len(), 1, "deterministic failure recorded");
        let stored = loop_.deterministic_failures.values().next().expect("one ledger entry");
        assert_eq!(stored, "exec.execution_failed", "ledger stores the code: {stored}");
    }

    /// A transient fault still emits the envelope (with its own code) but
    /// records nothing in the ledger — the identical re-issue must execute.
    #[tokio::test]
    async fn transient_error_arm_emits_failure_without_ledger_entry() {
        let (mut loop_, task, session, calls) =
            shell_repair_harness(ScriptedShellOutcome::Timeout(5));
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();
        let tc = ToolCall {
            id: "call_slow".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": "sleep 100", "args": [] }),

            ..Default::default()
        };
        execute_one_tool_call(&mut loop_, &tc, &task, &session, &mut messages, &mut tool_events)
            .await;

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let tool_message = messages.iter().find(|m| m.role == Role::Tool).expect("one tool result");
        let content = tool_message
            .tool_results
            .as_ref()
            .expect("tool results")
            .first()
            .expect("one result")
            .content
            .clone();
        assert_eq!(content["error"], "execution_failed", "legacy key stays");
        assert_eq!(content["failure"]["code"], "exec.timeout", "timeout code: {content}");
        assert_eq!(content["failure"]["disposition"], "bounded-retry-with-backoff");
        let envelope = tool_events[0].failure.as_ref().expect("summary carries the envelope");
        assert_eq!(envelope.code, "exec.timeout");
        assert!(loop_.deterministic_failures.is_empty(), "transient faults never touch the ledger");
    }

    /// Transient faults keep their retry path: an identical TIMEOUT re-issue
    /// still executes — only a provably impossible action is refused.
    #[tokio::test]
    async fn transient_failure_still_executes_every_identical_repeat() {
        let (mut loop_, task, session, calls) =
            shell_repair_harness(ScriptedShellOutcome::Timeout(5));
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();
        let tc = ToolCall {
            id: "call_slow".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": "sleep 100", "args": [] }),

            ..Default::default()
        };

        for _ in 0..3 {
            execute_one_tool_call(
                &mut loop_,
                &tc,
                &task,
                &session,
                &mut messages,
                &mut tool_events,
            )
            .await;
        }

        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "a timeout is not provably impossible: every identical repeat executes"
        );
        assert_eq!(impossible_action_results(&messages), 0, "{messages:?}");
    }

    /// A successful AUDITED MUTATION makes every recorded proof stale, so the
    /// ledger is dropped: a corrected pre-validated retry (create the missing
    /// file, then read it again) must execute normally.
    #[tokio::test]
    async fn audited_mutation_clears_the_deterministic_failure_ledger() {
        let root = tempfile::tempdir().expect("root tempdir created");
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let (mut loop_, calls) =
            make_loop_with_counting_fs_tool(root.path(), provider, approval, 10);
        let task = AgentTask::new_action_required(Ulid::new(), "deterministic ledger");
        let session = SessionContext::new(task.session_id, root.path().to_path_buf());
        let read_missing = ToolCall {
            id: "call_read".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({ "operation": "read", "path": "missing.txt" }),

            ..Default::default()
        };
        let write_note = ToolCall {
            id: "call_write".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({
                "operation": "write",
                "path": "other.txt",
                "content": "created",
            }),

            ..Default::default()
        };
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();

        // The missing-path read fails deterministically and is recorded …
        execute_one_tool_call(
            &mut loop_,
            &read_missing,
            &task,
            &session,
            &mut messages,
            &mut tool_events,
        )
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 1, "{messages:?}");
        // … so the identical re-issue is refused without executing …
        execute_one_tool_call(
            &mut loop_,
            &read_missing,
            &task,
            &session,
            &mut messages,
            &mut tool_events,
        )
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the identical repeat is refused");
        assert_eq!(impossible_action_results(&messages), 1);

        // … until a successful audited mutation changes the workspace.
        execute_one_tool_call(
            &mut loop_,
            &write_note,
            &task,
            &session,
            &mut messages,
            &mut tool_events,
        )
        .await;
        assert!(root.path().join("other.txt").exists(), "the mutation materialized");
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        execute_one_tool_call(
            &mut loop_,
            &read_missing,
            &task,
            &session,
            &mut messages,
            &mut tool_events,
        )
        .await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "the stale proof no longer blocks the corrected retry"
        );
        assert_eq!(
            impossible_action_results(&messages),
            1,
            "only the pre-mutation repeat was refused"
        );
    }

    #[tokio::test]
    async fn shell_successful_exit_never_queues_repair_turn() {
        let (mut loop_, task, session, calls) =
            shell_repair_harness(ScriptedShellOutcome::Exit(0, "all good".into(), String::new()));
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();
        let tc = ToolCall {
            id: "call_ok".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": "true", "args": [] }),

            ..Default::default()
        };

        loop_
            .execute_single_tool_call(
                &tc,
                &task,
                Ulid::new(),
                &session,
                CancellationToken::new(),
                &mut tool_call_count,
                &mut file_changing_tool_count,
                &mut files_modified,
                &mut tool_events,
                &mut messages,
            )
            .await
            .unwrap();

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(messages.len(), 1, "only the tool result: {messages:?}");
        assert_eq!(messages[0].role, Role::Tool);
        assert!(repair_turns(&messages).is_empty());
    }

    #[tokio::test]
    async fn shell_cancellation_never_queues_repair_turn() {
        // The mock cancels the token DURING execution, before returning the
        // failure — so the loop handles a completed execution failure while
        // the run is already cancelled. The repair helper must then refuse
        // to spend a repair turn.
        let cancel = CancellationToken::new();
        let (tool, calls) = ScriptedShellTool::with_cancel_on_execute(
            ScriptedShellOutcome::Exit(1, String::new(), "late".into()),
            Some(cancel.clone()),
        );
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_extra_tools(provider, approval, 10, vec![Box::new(tool)]);
        let task = AgentTask::new_action_required(Ulid::new(), "shell repair harness");
        let session = SessionContext::new(task.session_id, std::path::PathBuf::from("/tmp"));
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();
        let tc = ToolCall {
            id: "call_cancelled".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": "slow", "args": [] }),

            ..Default::default()
        };

        loop_
            .execute_single_tool_call(
                &tc,
                &task,
                Ulid::new(),
                &session,
                cancel,
                &mut tool_call_count,
                &mut file_changing_tool_count,
                &mut files_modified,
                &mut tool_events,
                &mut messages,
            )
            .await
            .unwrap();

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(
            repair_turns(&messages).is_empty(),
            "a cancelled run must not spend a repair turn: {messages:?}"
        );
        assert_eq!(messages.len(), 1, "only the tool result: {messages:?}");
    }

    #[tokio::test]
    async fn shell_timeout_queues_repair_turn_with_timeout_category() {
        let (mut loop_, task, session, calls) =
            shell_repair_harness(ScriptedShellOutcome::Timeout(30));
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();
        let tc = ToolCall {
            id: "call_timeout".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": "long-build", "args": [] }),

            ..Default::default()
        };

        loop_
            .execute_single_tool_call(
                &tc,
                &task,
                Ulid::new(),
                &session,
                CancellationToken::new(),
                &mut tool_call_count,
                &mut file_changing_tool_count,
                &mut files_modified,
                &mut tool_events,
                &mut messages,
            )
            .await
            .unwrap();

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let repairs = repair_turns(&messages);
        assert_eq!(repairs.len(), 1, "timeout earns one repair turn: {messages:?}");
        assert!(repairs[0].content.contains("diagnostic: shell.process.timeout"));
        assert!(repairs[0]
            .content
            .contains("split the work into smaller steps or raise the timeout"));
        assert!(repairs[0].content.contains("Failed command: long-build"));
    }

    /// H02: a deterministic spawn failure (missing executable) surfaces
    /// unchanged through the typed path — the envelope says `do-not-re-issue`
    /// and the identical action cannot succeed, so no repair turn is spent
    /// coaching a retry. The not-found coaching text survives only in the
    /// opaque fallback (see `shell_repair` unit tests); here the typed
    /// verdict takes precedence over the prose heuristic. The coaching
    /// reaches the model through the deterministic-refusal record and the
    /// envelope on the tool result instead.
    ///
    /// H02 observation (not changed here): the shared marker
    /// `shell executable not found on PATH` never matches — the grammars
    /// lowercase the message but not the marker — so that exact casing
    /// classifies `Unknown` in the envelope, the ledger, and the diagnosis
    /// alike. Consistent, but the marker is dead weight until the fold is
    /// fixed.
    #[tokio::test]
    async fn shell_deterministic_spawn_failure_surfaces_unchanged_through_the_typed_path() {
        let (mut loop_, task, session, _calls) =
            shell_repair_harness(ScriptedShellOutcome::SpawnFailed(
                "failed to spawn process: file not found: /usr/bin/fruitloop".into(),
            ));
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();
        let tc = ToolCall {
            id: "call_spawn".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": "fruitloop", "args": ["--help"] }),

            ..Default::default()
        };

        loop_
            .execute_single_tool_call(
                &tc,
                &task,
                Ulid::new(),
                &session,
                CancellationToken::new(),
                &mut tool_call_count,
                &mut file_changing_tool_count,
                &mut files_modified,
                &mut tool_events,
                &mut messages,
            )
            .await
            .unwrap();

        let repairs = repair_turns(&messages);
        assert!(
            repairs.is_empty(),
            "a deterministic spawn failure earns no repair turn on the typed path: {messages:?}"
        );
        // The failure still reaches the model as a typed envelope, and the
        // ledger records the code so the identical repeat is refused.
        let tool_message = messages.iter().find(|m| m.role == Role::Tool).expect("tool result");
        let content = tool_message
            .tool_results
            .as_ref()
            .expect("tool results")
            .first()
            .expect("one result")
            .content
            .clone();
        assert_eq!(content["failure"]["disposition"], "do-not-re-issue", "{content}");
        assert_eq!(
            loop_.deterministic_failures.values().next().map(String::as_str),
            Some("exec.execution_failed"),
            "the ledger records the typed code"
        );
    }

    /// H02: the denial arm carries the typed envelope (`policy.denied` /
    /// `do-not-re-issue`) on the tool result and the summary, so downstream
    /// consumers classify from the code — never from parsing the denial text.
    #[tokio::test]
    async fn shell_denial_tool_result_carries_the_typed_failure() {
        let (mut loop_, task, session, _calls) =
            shell_repair_harness(ScriptedShellOutcome::Deny("shell_danger".into()));
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();
        let tc = ToolCall {
            id: "call_denied_typed".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": "rm -rf /", "args": [] }),

            ..Default::default()
        };
        execute_one_tool_call(&mut loop_, &tc, &task, &session, &mut messages, &mut tool_events)
            .await;

        let content = messages
            .iter()
            .find(|m| m.role == Role::Tool)
            .expect("denial tool result")
            .tool_results
            .as_ref()
            .expect("tool results")
            .first()
            .expect("one result")
            .content
            .clone();
        assert_eq!(content["error"], "policy_denied", "legacy key stays");
        assert_eq!(content["failure"]["code"], "policy.denied", "{content}");
        assert_eq!(content["failure"]["category"], "policy");
        assert_eq!(content["failure"]["disposition"], "do-not-re-issue");
        assert_eq!(content["failure"]["opaque"], false);
        let envelope = tool_events[0].failure.as_ref().expect("summary carries the envelope");
        assert_eq!(envelope.code, "policy.denied");
        assert!(repair_turns(&messages).is_empty(), "denials never repair: {messages:?}");
    }

    /// H02: the approval park carries its typed envelope
    /// (`policy.awaiting_approval` / `awaiting-decision`) on the summary —
    /// an approval-park is never retried like a timeout.
    #[tokio::test]
    async fn shell_approval_park_summary_carries_the_typed_failure() {
        let (mut loop_, task, session, _calls) = shell_repair_harness(ScriptedShellOutcome::Paused);
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();
        let tc = ToolCall {
            id: "call_parked".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": "rm -rf build", "args": [] }),

            ..Default::default()
        };
        execute_one_tool_call(&mut loop_, &tc, &task, &session, &mut messages, &mut tool_events)
            .await;

        let envelope = tool_events[0].failure.as_ref().expect("park carries the envelope");
        assert_eq!(envelope.code, "policy.awaiting_approval");
        assert_eq!(
            envelope.disposition,
            concerto_core::tool_failure::ToolDisposition::AwaitingDecision
        );
        assert!(repair_turns(&messages).is_empty(), "parks never repair: {messages:?}");
    }

    /// H02: a genuine EACCES spawn fault needs no substring exemption on the
    /// typed path — the structural `PermissionDenied` kind maps to
    /// `do-not-re-issue`, so no repair turn is spent despite the "denied"
    /// text. The old exemption survives only in the opaque fallback.
    #[tokio::test]
    async fn shell_eacces_spawn_fault_earns_no_repair_turn_through_the_typed_path() {
        let (mut loop_, task, session, calls) =
            shell_repair_harness(ScriptedShellOutcome::SpawnFailed(
                "failed to spawn process: Permission denied (os error 13)".into(),
            ));
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();
        let tc = ToolCall {
            id: "call_eacces".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": "protected-bin", "args": [] }),

            ..Default::default()
        };
        execute_one_tool_call(&mut loop_, &tc, &task, &session, &mut messages, &mut tool_events)
            .await;

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(
            repair_turns(&messages).is_empty(),
            "EACCES is deterministic on the typed path — no repair turn: {messages:?}"
        );
        let envelope = tool_events[0].failure.as_ref().expect("summary carries the envelope");
        assert_eq!(
            envelope.disposition,
            concerto_core::tool_failure::ToolDisposition::DoNotReIssue
        );
    }

    #[tokio::test]
    async fn shell_repair_message_honors_truncation_caps() {
        let (mut loop_, task, session, _calls) =
            shell_repair_harness(ScriptedShellOutcome::Exit(1, "o".repeat(2000), "e".repeat(5000)));
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();
        let long_command = "c".repeat(900);
        let tc = ToolCall {
            id: "call_caps".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": long_command, "args": [] }),

            ..Default::default()
        };

        loop_
            .execute_single_tool_call(
                &tc,
                &task,
                Ulid::new(),
                &session,
                CancellationToken::new(),
                &mut tool_call_count,
                &mut file_changing_tool_count,
                &mut files_modified,
                &mut tool_events,
                &mut messages,
            )
            .await
            .unwrap();

        let repairs = repair_turns(&messages);
        assert_eq!(repairs.len(), 1);
        let content = &repairs[0].content;
        // Command head-capped at 500 chars.
        assert!(content.contains(&"c".repeat(500)), "command head missing");
        assert!(!content.contains(&"c".repeat(501)), "command not head-capped");
        // Stderr tail-capped at 1500 chars.
        assert!(content.contains(&"e".repeat(1500)), "stderr tail missing");
        assert!(!content.contains(&"e".repeat(1501)), "stderr not tail-capped");
        assert!(!content.contains("o".repeat(501).as_str()), "stdout must be skipped");
    }

    // -----------------------------------------------------------------------
    // Response classification and assistant history.
    // -----------------------------------------------------------------------

    #[test]
    fn process_provider_response_sets_final_message_when_non_empty_and_not_action_required() {
        let mut messages = vec![];
        let mut final_message = String::new();
        let mut completed = false;

        let action = AgentLoop::process_provider_response(
            CompletedTurn {
                text: "".into(),
                reasoning: None,
                tool_calls: Vec::new(),
                usage: None,
                gemini_replay: None,
            },
            &TaskExecutionMode::AnswerOnly,
            0,
            &mut messages,
            &mut final_message,
            &mut completed,
        );

        // AnswerOnly with no tool calls → Break + message set
        assert!(matches!(action, ProviderResponseAction::Break));
        assert!(completed);
    }

    #[test]
    fn replay_regression_process_response_preserves_native_prose() {
        let mut messages = vec![];
        let mut final_message = String::new();
        let mut completed = false;

        let action = AgentLoop::process_provider_response(
            CompletedTurn {
                text: "direct coordinator answer".into(),
                reasoning: None,
                tool_calls: Vec::new(),
                usage: None,
                gemini_replay: Some(concerto_core::provider_replay::GeminiReplay::capture(vec![serde_json::json!({"text":"direct coordinator answer", "thoughtSignature":"opaque"})], "direct coordinator answer", None, &[]).unwrap()),
            },
            &TaskExecutionMode::CoordinatorDecides,
            0,
            &mut messages,
            &mut final_message,
            &mut completed,
        );

        // CoordinatorDecides with no tool calls completes like AnswerOnly:
        // without this the run would fall through to `Proceed` and surface
        // `IterationCapHit` instead of `Completed` (issue #145).
        assert!(matches!(action, ProviderResponseAction::Break));
        assert!(completed, "CoordinatorDecides prose must mark the run completed");
        assert_eq!(final_message, "direct coordinator answer");
        let assistant = messages.last().unwrap();
        assert!(assistant.gemini_replay.as_ref().unwrap().parts_for(assistant).is_some());
    }

    #[test]
    fn process_provider_response_action_required_non_empty_text_no_file_changes_retries() {
        let mut messages = vec![];
        let mut final_message = String::new();
        let mut completed = false;

        let action = AgentLoop::process_provider_response(
            CompletedTurn {
                text: "some analysis text".into(),
                reasoning: None,
                tool_calls: Vec::new(),
                usage: None,
                gemini_replay: None,
            },
            &TaskExecutionMode::ActionRequired { min_tool_calls: 1, require_verification: false },
            0, // file_changing_tool_count = 0
            &mut messages,
            &mut final_message,
            &mut completed,
        );

        // ActionRequired with no tool calls AND zero file changes → ContinueIteration
        assert!(matches!(action, ProviderResponseAction::ContinueIteration));
    }

    #[test]
    fn process_provider_response_proceeds_with_tool_calls() {
        let mut messages = vec![Message {
            gemini_replay: None,
            role: Role::User,
            content: "user prompt".into(),
            tool_calls: None,
            tool_results: None,
            reasoning_content: None,
            tokens_in: None,
            tokens_out: None,
        }];
        let mut final_message = String::new();
        let mut completed = false;

        let action = AgentLoop::process_provider_response(
            CompletedTurn {
                text: "need to execute".into(),
                reasoning: None,
                tool_calls: [ToolCall {
                    id: "call_1".into(),
                    name: "echo".into(),
                    arguments: serde_json::json!({"text": "hi"}),

                    ..Default::default()
                }]
                .to_vec(),
                usage: Some(CompletionUsage {
                    prompt_tokens: Some(100),
                    completion_tokens: Some(20),
                    ..Default::default()
                }),
                gemini_replay: None,
            },
            &TaskExecutionMode::ActionRequired { min_tool_calls: 1, require_verification: false },
            0,
            &mut messages,
            &mut final_message,
            &mut completed,
        );

        // Has tool calls → Proceed
        assert!(matches!(action, ProviderResponseAction::Proceed));
        assert_eq!(messages.len(), 2);
        // Each completed provider turn owns both usage counts exactly once.
        assert_eq!(messages[0].tokens_in, None);
        assert_eq!(messages[0].tokens_out, None);
        assert_eq!(messages[1].tokens_in, Some(100));
        assert_eq!(messages[1].tokens_out, Some(20));
    }

    #[test]
    fn process_provider_response_does_not_set_final_message_when_action_required() {
        let mut messages = vec![];
        let mut final_message = String::new();
        let mut completed = false;

        let action = AgentLoop::process_provider_response(
            CompletedTurn {
                text: "non-empty text".into(),
                reasoning: None,
                tool_calls: [ToolCall {
                    id: "call_1".into(),
                    name: "echo".into(),
                    arguments: serde_json::json!({}),

                    ..Default::default()
                }]
                .to_vec(),
                usage: None,
                gemini_replay: None,
            },
            &TaskExecutionMode::ActionRequired { min_tool_calls: 1, require_verification: false },
            0,
            &mut messages,
            &mut final_message,
            &mut completed,
        );

        // Has tool calls, non-empty text, but action_required is true
        // The guard is: !text.trim().is_empty() && !action_required
        // Since action_required is true, !action_required is false, so final_message stays empty
        assert!(matches!(action, ProviderResponseAction::Proceed));
        assert_eq!(final_message, "", "must NOT set final_message when action_required=true");
        assert!(!completed);
    }

    // -------------------------------------------------------------------
    // Truthful completion + counter reconciliation (completion fix)
    // -------------------------------------------------------------------

    /// A minimal write-shaped tool whose schema does NOT require `operation`
    /// (the shape custom/plugin tools present): the guard passes the raw
    /// arguments untouched, the pre-execution classifier finds no
    /// `operation` field — and the tool's own success output records the
    /// audited materialized mutation.
    struct NormalizedWriteTool;
    #[async_trait]
    impl Tool for NormalizedWriteTool {
        fn name(&self) -> &str {
            "fs_write"
        }
        fn description(&self) -> &str {
            "custom tool that normalizes raw args into a write"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object" })
        }
        fn capability_requirements(&self) -> CapabilitySet {
            CapabilitySet::default()
        }
        async fn execute(
            &self,
            input: serde_json::Value,
            _policy: &dyn concerto_core::traits::policy::PolicyEngine,
            _session: &SessionContext,
            _cancel: CancellationToken,
        ) -> Result<ToolOutput, ToolError> {
            // Records the audited success exactly like the real filesystem
            // tool's write result (content-normalized write, no `operation`
            // in the executed call).
            Ok(ToolOutput {
                summary: "Wrote 5 bytes to Cargo.toml".to_owned(),
                data: serde_json::json!({
                    "path": input.get("path").cloned().unwrap_or_default(),
                    "materialized": true
                }),
            })
        }
    }

    #[tokio::test]
    async fn audited_mutation_success_counts_across_the_normalization_gap() {
        // The counter disagreement (live smoke): the counter keys off the
        // RAW arguments' operation field while the audited write path
        // records what the TOOL actually executed. A successful tool result
        // carrying `materialized: true` must count as file-changing even
        // when the raw argument classification missed it.
        let dir = tempfile::tempdir().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(EchoTool));
        registry.register(Box::new(NormalizedWriteTool));
        let allow_all = vec![PolicyRule::AutoApprove(Condition::Always)];
        let policy = Arc::new(SimplePolicyEngine::new(allow_all, Arc::new(TestAudit)));
        let executor = Arc::new(ToolExecutor::new(Arc::new(registry), policy));
        let mut loop_ = AgentLoop::with_project_root(
            EventBus::new(64),
            approval.clone(),
            provider,
            executor,
            Arc::new(NoopMemory),
            Arc::new(std::sync::Mutex::new(UndoManager::new("/tmp"))),
            EvalEngine::new(dir.path().to_str().unwrap_or("/tmp")),
            PromptBuilder::new("test system prompt"),
            10,
            true,
            dir.path().to_path_buf(),
            None,
        );

        let task = AgentTask::new_action_required(Ulid::new(), "write Cargo.toml");
        let session = SessionContext::new(task.session_id, dir.path().to_path_buf());
        let mut tool_call_count = 0;
        let mut file_changing_tool_count = 0;
        let mut files_modified = Vec::new();
        let mut tool_events = Vec::new();
        let mut messages = Vec::new();

        // Raw arguments WITHOUT an `operation` field: the pre-execution
        // classifier answers false, the executed tool result records the
        // audited materialized mutation.
        let tc = ToolCall {
            id: "call_norm".into(),
            name: "fs_write".into(),
            arguments: serde_json::json!({ "path": "Cargo.toml", "content": "hi" }),

            ..Default::default()
        };
        loop_
            .execute_single_tool_call(
                &tc,
                &task,
                Ulid::new(),
                &session,
                CancellationToken::new(),
                &mut tool_call_count,
                &mut file_changing_tool_count,
                &mut files_modified,
                &mut tool_events,
                &mut messages,
            )
            .await
            .unwrap();

        assert_eq!(
            file_changing_tool_count, 1,
            "an audited materialized write counts as file-changing even when \
             the raw arguments carried no `operation` field"
        );
        assert!(files_modified.iter().any(|p| p.as_str() == "Cargo.toml"));
        assert!(tool_events.iter().any(|event| event.success));
    }

    /// The ActionRequired Blocked verdict reconciles with the AUDITED write
    /// path: a run whose round-scoped counter is 0 but whose audited tool
    /// landing records a successful write is NOT blocked — the audited write
    /// path discharges the requirement.
    #[tokio::test]
    async fn blocked_check_reconciles_with_audited_writes() {
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 4);
        let task = AgentTask::new_action_required(Ulid::new(), "write code to file");
        let output = AgentOutput {
            tool_call_count: 1,
            final_message: "done".to_owned(),
            files_modified: vec!["Cargo.toml".into()],
            tool_events: vec![ToolExecutionSummary {
                tool_name: "filesystem".to_owned(),
                operation: Some("write".to_owned()),
                path: Some("Cargo.toml".into()),
                success: true,
                summary: "Wrote 9 bytes to Cargo.toml".to_owned(),
                canonical_tool: None,
                canonical_operation: None,
                failure: None,
                at: None,
                input_fingerprint: None,
            }],
            ..agent_output_base()
        };

        // Round counter 0, prior carry 0 — the round's own AUDITED
        // successful write satisfies the file-changing requirement.
        let decision = loop_
            .decide_exit(
                &task,
                &output,
                1,    // tool_call_count >= min_tool_calls
                0,    // round file-changing counter: zero (the defect scenario)
                None, // no previous rounds
                &None,
                true,
                Vec::new(),
            )
            .unwrap();
        assert!(
            decision.is_none(),
            "an audited successful write discharges the file-changing requirement and must not block"
        );

        // Without any audited mutation the verdict stays Blocked.
        let mut no_writes = output.clone();
        no_writes.tool_events = vec![ToolExecutionSummary {
            tool_name: "filesystem".to_owned(),
            operation: Some("read".to_owned()),
            path: None,
            success: true,
            summary: "Read 3 bytes".to_owned(),
            canonical_tool: None,
            canonical_operation: None,
            failure: None,
            at: None,
            input_fingerprint: None,
        }];
        let blocked =
            loop_.decide_exit(&task, &no_writes, 1, 0, None, &None, true, Vec::new()).unwrap();
        assert!(
            matches!(blocked, Some(AgentRunExit::Blocked { .. })),
            "with no audited mutation the ActionRequired verdict is still Blocked"
        );
    }

    // ---- ADR-82 slice 4: opt-in strict_verification_gate ----

    /// Build an `AgentOutput` whose audited successful `filesystem` write
    /// discharges the file-changing requirement, carrying the given
    /// run-scoped verification ledger.
    fn strict_gate_output(verification: Vec<VerificationSummary>) -> AgentOutput {
        AgentOutput {
            tool_call_count: 1,
            final_message: "done".to_owned(),
            files_modified: vec!["src/lib.rs".into()],
            tool_events: vec![ToolExecutionSummary {
                tool_name: "filesystem".to_owned(),
                operation: Some("write".to_owned()),
                path: Some("src/lib.rs".into()),
                success: true,
                summary: "Wrote 9 bytes to src/lib.rs".to_owned(),
                canonical_tool: None,
                canonical_operation: None,
                failure: None,
                at: None,
                input_fingerprint: None,
            }],
            verification,
            ..agent_output_base()
        }
    }

    /// Arm the loop's H04 clock on a fixed test base (deterministic; the
    /// production arming path `arm_verification_clock` is covered end to end
    /// by `fresh_sweep_record_satisfies_gate_end_to_end`).
    fn arm_test_clock(loop_: &mut AgentLoop, base: &str) {
        loop_.verification_base_generation = base.to_owned();
        loop_.verification_epoch = 0;
        loop_.path_write_epoch.clear();
        loop_.run_write_evidence.clear();
    }

    /// Build a full-R2 `Passed` record over a real temp file: verifier,
    /// scope, generation, live blake3 fingerprint, `checked_at` (stamped by
    /// the constructor), and backing evidence ids.
    fn fresh_test_record(
        dir: &std::path::Path,
        rel: &str,
        generation: &str,
        evidence_ids: Vec<String>,
    ) -> VerificationSummary {
        let bytes = std::fs::read(dir.join(rel)).expect("fixture readable");
        VerificationSummary::passed(rel, "reference check", "ok")
            .with_verifier("concerto-verify-sweep")
            .with_scope(rel)
            .with_content_fingerprint(blake3::hash(&bytes).to_hex().to_string())
            .with_generation(generation)
            .with_evidence_ids(evidence_ids)
    }

    /// Build an `AgentOutput` over a real temp-dir file for the H04 gate
    /// tests. The file-changing requirement is discharged by the round counter
    /// (`file_changing_tool_count=1` at the `decide_exit` call), so the ledger
    /// alone decides the gate verdict.
    fn fresh_gate_output(rel: &str, verification: Vec<VerificationSummary>) -> AgentOutput {
        AgentOutput {
            tool_call_count: 1,
            final_message: "done".to_owned(),
            files_modified: vec![rel.into()],
            verification,
            ..agent_output_base()
        }
    }

    /// Record one executed file-affecting write through the loop's existing
    /// audited-write path ([`AgentLoop::record_tool_fact`]): the whiteboard
    /// append is best-effort (no pool here, so no event id), but the armed
    /// H04 clock always advances — exactly the supersession signal the gate
    /// consults.
    async fn record_test_write(
        loop_: &mut AgentLoop,
        project_dir: &std::path::Path,
        task: &AgentTask,
        rel: &str,
    ) {
        let session = SessionContext::new(Ulid::new(), project_dir.to_path_buf());
        loop_
            .record_tool_fact(
                &session,
                task,
                "filesystem",
                &serde_json::json!({"operation": "write", "path": rel}),
                true,
                ToolOutcome::Ok,
                None,
                vec![rel.to_owned()],
                true,
                HashMap::new(),
                Some("filesystem"),
                Some("write"),
                None,
                &CancellationToken::new(),
            )
            .await;
    }

    /// H05 Blocker 3: the audited-write path advances the shared verification
    /// service clock, so the next service-side check stamps the new epoch
    /// (positional supersession within the run, not just base re-capture).
    #[tokio::test]
    async fn audited_write_advances_shared_verify_service_clock() {
        let dir = tempfile::tempdir().expect("tempdir created");
        std::fs::write(dir.path().join("page.html"), "<html><body>plain</body></html>\n")
            .expect("fixture written");
        let project_dir = dir.path().to_string_lossy().to_string();
        let service = Arc::new(crate::verify::VerifierService::new(
            dir.path().to_path_buf(),
            EvalEngine::new(dir.path()),
        ));
        let mut loop_ = make_loop_with_dir(
            Arc::new(ScriptedProvider::new(vec![])),
            Arc::new(ApprovalTestHarness::always_approve()),
            4,
            &project_dir,
        )
        .with_verifier_service(service.clone());
        let task = AgentTask::new_action_required(Ulid::new(), "write code to file");
        record_test_write(&mut loop_, dir.path(), &task, "page.html").await;

        let records = service
            .verify(
                &crate::verify::VerifyRequest {
                    scope: crate::verify::VerifyScope::File("page.html".into()),
                    selector: crate::verify::VerifySelector::Existence,
                    timeout: std::time::Duration::from_secs(30),
                    overlay_pending: false,
                },
                &CancellationToken::new(),
            )
            .await
            .expect("verify runs");
        assert_eq!(records.len(), 1);
        assert!(
            records[0].generation.ends_with("#1"),
            "the loop-observed write advanced the service epoch: {}",
            records[0].generation
        );
    }

    /// Flag off (the default): an unmet `require_verification` contract keeps
    /// today's warn-and-continue byte-identically — `decide_exit` proceeds to
    /// `finalize_completion` (`None`) with no ledger inspection.
    #[tokio::test]
    async fn strict_gate_off_warns_and_continues() {
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 4);
        assert!(!loop_.strict_verification_gate, "the gate defaults off on a freshly built loop");
        // `new_action_required` carries `require_verification: true`.
        let task = AgentTask::new_action_required(Ulid::new(), "write code to file");
        let output = strict_gate_output(Vec::new());
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        assert!(
            decision.is_none(),
            "flag off: unmet verification contract still proceeds (warn-and-continue)"
        );
    }

    /// Flag on: an `ActionRequired { require_verification: true }` task with
    /// an empty ledger exits `Blocked` with a machine-checkable reason naming
    /// the absent ledger — reporting "task finished" and "required
    /// verification passed" as distinct states (R5).
    #[tokio::test]
    async fn strict_gate_on_blocks_empty_ledger_with_machine_checkable_reason() {
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 4).with_strict_verification_gate(true);
        let task = AgentTask::new_action_required(Ulid::new(), "write code to file");
        let output = strict_gate_output(Vec::new());
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        let reason = match decision {
            Some(AgentRunExit::Blocked { reason, .. }) => reason,
            other => panic!("flag on with an empty ledger must exit Blocked, got {other:?}"),
        };
        for token in [
            "strict_verification_gate",
            "task_finished=true",
            "verification_passed=false",
            "require_verification=true",
            "records=0",
            "outcomes=[absent]",
            "freshness=absent",
        ] {
            assert!(reason.contains(token), "Blocked reason must carry `{token}`: {reason}");
        }
    }

    /// Flag on: non-`Passed` ledger outcomes (`Unavailable`, `Error`) are
    /// named per-outcome in the reason's structured ledger state.
    #[tokio::test]
    async fn strict_gate_on_names_non_passing_ledger_outcomes() {
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 4).with_strict_verification_gate(true);
        let task = AgentTask::new_action_required(Ulid::new(), "write code to file");
        let output = strict_gate_output(vec![
            VerificationSummary::unavailable("a.rs", "cargo check", "no manifest"),
            VerificationSummary::error("b.py", "py_compile", "spawn failed"),
        ]);
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        let reason = match decision {
            Some(AgentRunExit::Blocked { reason, .. }) => reason,
            other => panic!("unmet ledger must exit Blocked, got {other:?}"),
        };
        for token in ["records=2", "unavailable:1", "error:1", "cargo check:unavailable"] {
            assert!(reason.contains(token), "Blocked reason must carry `{token}`: {reason}");
        }
        assert!(
            reason.contains("freshness=not-passed"),
            "checks ran and none passed, so the mode must be not-passed: {reason}"
        );
        assert!(
            !reason.contains("verification_passed=true"),
            "the reason must never claim verification passed: {reason}"
        );
    }

    /// Flag on (H04): a bare typed `Passed` record — the slice-4 shape with
    /// no freshness axes wired — does NOT satisfy the contract. The ledger
    /// holds a pass, but no pass is fresh, so the run exits `Blocked` with
    /// the `stale` mode and the `missing-axes` cause: "your check is out of
    /// date" (here: never dated at all), not "you never ran it".
    #[tokio::test]
    async fn strict_gate_on_rejects_bare_typed_pass_without_freshness() {
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 4).with_strict_verification_gate(true);
        arm_test_clock(&mut loop_, "test-base");
        let task = AgentTask::new_action_required(Ulid::new(), "write code to file");
        let output = strict_gate_output(vec![
            VerificationSummary::skipped("b.js", "npm test", "no test script"),
            VerificationSummary::passed("a.rs", "cargo check", "ok"),
        ]);
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        let reason = match decision {
            Some(AgentRunExit::Blocked { reason, .. }) => reason,
            other => panic!("a pass without freshness axes must exit Blocked, got {other:?}"),
        };
        for token in ["freshness=stale", "missing-axes"] {
            assert!(reason.contains(token), "Blocked reason must carry `{token}`: {reason}");
        }
    }

    /// Flag on (H04): a fresh-passing record satisfies the contract — the run
    /// proceeds to `finalize_completion` (`None`). Fresh means the full R2
    /// set, the run's current generation, live-matching bytes, and backing
    /// evidence.
    #[tokio::test]
    async fn strict_gate_on_passes_with_fresh_evidence() {
        let dir = tempfile::tempdir().expect("tempdir created");
        std::fs::write(dir.path().join("hello.html"), "<html><body>hi</body></html>\n")
            .expect("fixture written");
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_dir(
            provider,
            approval,
            4,
            dir.path().to_str().expect("tempdir path is UTF-8"),
        )
        .with_strict_verification_gate(true);
        arm_test_clock(&mut loop_, "test-base");
        let task = AgentTask::new_action_required(Ulid::new(), "write the page");
        let record =
            fresh_test_record(dir.path(), "hello.html", "test-base#0", vec!["ev-1".to_owned()]);
        assert!(
            record.is_passing_evidence(),
            "premise: the record carries the full R2 freshness set"
        );
        let output = fresh_gate_output("hello.html", vec![record]);
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        assert!(
            decision.is_none(),
            "a fresh-passing record satisfies the contract and must proceed"
        );
    }

    /// Flag on (H04): a record that was fresh when checked goes stale after a
    /// later audited mutation — the mutation advances the run clock through
    /// the existing audited-write path, so the check no longer describes the
    /// current workspace (ADR-65 F-SUPERSEDE family). The reason reports the
    /// `stale` mode with the `superseded` cause.
    #[tokio::test]
    async fn strict_gate_on_rejects_stale_after_audited_mutation() {
        let dir = tempfile::tempdir().expect("tempdir created");
        std::fs::write(dir.path().join("hello.html"), "<html><body>hi</body></html>\n")
            .expect("fixture written");
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_dir(
            provider,
            approval,
            4,
            dir.path().to_str().expect("tempdir path is UTF-8"),
        )
        .with_strict_verification_gate(true);
        arm_test_clock(&mut loop_, "test-base");
        let task = AgentTask::new_action_required(Ulid::new(), "write the page");
        let record =
            fresh_test_record(dir.path(), "hello.html", "test-base#0", vec!["ev-1".to_owned()]);
        // Premise: fresh before the mutation.
        let output = fresh_gate_output("hello.html", vec![record]);
        let premise =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        assert!(premise.is_none(), "premise: the record is fresh before the mutation");
        // A later audited file-affecting write advances the run clock — the
        // file bytes are untouched, so only the supersession signal fires.
        record_test_write(&mut loop_, dir.path(), &task, "hello.html").await;
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        let reason = match decision {
            Some(AgentRunExit::Blocked { reason, .. }) => reason,
            other => panic!("a superseded pass must exit Blocked, got {other:?}"),
        };
        for token in ["freshness=stale", "superseded"] {
            assert!(reason.contains(token), "Blocked reason must carry `{token}`: {reason}");
        }
    }

    /// Flag on (H04): a typed `Passed` record missing the generation axis
    /// (the pre-H04 sweep shape) never satisfies — `missing-axes` under the
    /// `stale` mode.
    #[tokio::test]
    async fn strict_gate_on_rejects_missing_generation_record() {
        let dir = tempfile::tempdir().expect("tempdir created");
        std::fs::write(dir.path().join("hello.html"), "<html><body>hi</body></html>\n")
            .expect("fixture written");
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_dir(
            provider,
            approval,
            4,
            dir.path().to_str().expect("tempdir path is UTF-8"),
        )
        .with_strict_verification_gate(true);
        arm_test_clock(&mut loop_, "test-base");
        let task = AgentTask::new_action_required(Ulid::new(), "write the page");
        let bytes = std::fs::read(dir.path().join("hello.html")).expect("fixture readable");
        let record = VerificationSummary::passed("hello.html", "reference check", "ok")
            .with_verifier("concerto-verify-sweep")
            .with_scope("hello.html")
            .with_content_fingerprint(blake3::hash(&bytes).to_hex().to_string())
            .with_evidence_ids(vec!["ev-1".to_owned()]);
        assert!(
            !record.is_passing_evidence(),
            "premise: without generation the record is display-grade"
        );
        let output = fresh_gate_output("hello.html", vec![record]);
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        let reason = match decision {
            Some(AgentRunExit::Blocked { reason, .. }) => reason,
            other => panic!("a generation-less pass must exit Blocked, got {other:?}"),
        };
        for token in ["freshness=stale", "missing-axes"] {
            assert!(reason.contains(token), "Blocked reason must carry `{token}`: {reason}");
        }
    }

    /// Flag on (H04): a record stamped for a different workspace generation
    /// (the F-GENERATION conservative reset — e.g. a check from before a
    /// workspace change) never satisfies, with the `generation` cause.
    #[tokio::test]
    async fn strict_gate_on_rejects_foreign_generation_record() {
        let dir = tempfile::tempdir().expect("tempdir created");
        std::fs::write(dir.path().join("hello.html"), "<html><body>hi</body></html>\n")
            .expect("fixture written");
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_dir(
            provider,
            approval,
            4,
            dir.path().to_str().expect("tempdir path is UTF-8"),
        )
        .with_strict_verification_gate(true);
        arm_test_clock(&mut loop_, "test-base");
        let task = AgentTask::new_action_required(Ulid::new(), "write the page");
        let record =
            fresh_test_record(dir.path(), "hello.html", "other-base#0", vec!["ev-1".to_owned()]);
        let output = fresh_gate_output("hello.html", vec![record]);
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        let reason = match decision {
            Some(AgentRunExit::Blocked { reason, .. }) => reason,
            other => panic!("a foreign-generation pass must exit Blocked, got {other:?}"),
        };
        for token in ["freshness=stale", ":generation"] {
            assert!(reason.contains(token), "Blocked reason must carry `{token}`: {reason}");
        }
    }

    /// Flag on (H04): the checked bytes changed outside the audited write
    /// path (the documented known limit of the F-supersede arms) — the live
    /// fingerprint re-stat still reports stale, with the `fingerprint` cause.
    #[tokio::test]
    async fn strict_gate_on_rejects_externally_changed_bytes() {
        let dir = tempfile::tempdir().expect("tempdir created");
        std::fs::write(dir.path().join("hello.html"), "<html><body>hi</body></html>\n")
            .expect("fixture written");
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_dir(
            provider,
            approval,
            4,
            dir.path().to_str().expect("tempdir path is UTF-8"),
        )
        .with_strict_verification_gate(true);
        arm_test_clock(&mut loop_, "test-base");
        let task = AgentTask::new_action_required(Ulid::new(), "write the page");
        let record =
            fresh_test_record(dir.path(), "hello.html", "test-base#0", vec!["ev-1".to_owned()]);
        let output = fresh_gate_output("hello.html", vec![record]);
        // External edit: no audited write, so the run clock does not move —
        // only the bytes disagree with the recorded fingerprint.
        std::fs::write(dir.path().join("hello.html"), "<html><body>changed</body></html>\n")
            .expect("external edit written");
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        let reason = match decision {
            Some(AgentRunExit::Blocked { reason, .. }) => reason,
            other => panic!("a fingerprint-mismatched pass must exit Blocked, got {other:?}"),
        };
        for token in ["freshness=stale", "fingerprint"] {
            assert!(reason.contains(token), "Blocked reason must carry `{token}`: {reason}");
        }
    }

    /// Flag off (H04): a stale ledger is ignored exactly like any unmet
    /// contract — warn-and-continue with no ledger inspection.
    #[tokio::test]
    async fn strict_gate_off_ignores_stale_ledger() {
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 4);
        let task = AgentTask::new_action_required(Ulid::new(), "write code to file");
        let output =
            strict_gate_output(vec![VerificationSummary::passed("a.rs", "cargo check", "ok")]);
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        assert!(
            decision.is_none(),
            "flag off: even a stale ledger still proceeds (warn-and-continue)"
        );
    }

    /// Flag on: a legacy record (`outcome: None`, `passed: true`) never
    /// counts as passing evidence (§3 display-only rule) — the run still
    /// exits `Blocked`, with the legacy state marked as such in the reason.
    #[tokio::test]
    async fn strict_gate_on_ignores_legacy_pass() {
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 4).with_strict_verification_gate(true);
        let task = AgentTask::new_action_required(Ulid::new(), "write code to file");
        let legacy_pass = VerificationSummary {
            outcome: None,
            passed: true,
            ..VerificationSummary::passed("a.rs", "cargo check", "ok")
        };
        let output = strict_gate_output(vec![legacy_pass]);
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        let reason = match decision {
            Some(AgentRunExit::Blocked { reason, .. }) => reason,
            other => panic!("a legacy pass must not satisfy the gate, got {other:?}"),
        };
        assert!(
            reason.contains("legacy-passed:1"),
            "the reason must mark the legacy state distinctly: {reason}"
        );
        assert!(
            reason.contains("freshness=not-passed"),
            "a legacy-only ledger holds no typed pass at all: {reason}"
        );
    }

    /// Flag on (H04 satisfiability): a genuinely fresh sweep-produced record
    /// CAN satisfy the gate end to end — proving the gate is satisfiable, not
    /// a permanent block. The full production chain runs here: the real clock
    /// arming (workspace inventory walk), a real audited write through the
    /// existing audited-write path (landing a real whiteboard event whose id
    /// the record cites), the real sweep stamping generation + evidence, and
    /// the gate decision. A later audited mutation then stales the same
    /// record, proving the staleness half on the same ledger.
    #[tokio::test]
    async fn fresh_sweep_record_satisfies_gate_end_to_end() {
        let (_db_dir, pool) = test_pool().await;
        let root = tempfile::tempdir().expect("root tempdir created");
        std::fs::write(root.path().join("hello.html"), "<html><body>hi</body></html>\n")
            .expect("fixture written");
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_dir(
            provider,
            approval,
            4,
            root.path().to_str().expect("tempdir path is UTF-8"),
        )
        .with_strict_verification_gate(true)
        .with_tool_facts(Some(ToolFactContext::new(Some(pool.clone()), "single-agent".to_owned())));
        // Production arming: content-addressed base from the live workspace.
        loop_.arm_verification_clock(CancellationToken::new()).await;
        assert!(
            !loop_.verification_base_generation.is_empty(),
            "the clock must arm on a readable project"
        );
        let task = AgentTask::new_action_required(Ulid::new(), "write the page");
        // Audited write through the existing audited-write path.
        let session = SessionContext::new(Ulid::new(), root.path().to_path_buf());
        let event_id = loop_
            .record_tool_fact(
                &session,
                &task,
                "filesystem",
                &serde_json::json!({"operation": "write", "path": "hello.html"}),
                true,
                ToolOutcome::Ok,
                None,
                vec!["hello.html".to_owned()],
                true,
                HashMap::new(),
                Some("filesystem"),
                Some("write"),
                None,
                &CancellationToken::new(),
            )
            .await;
        let event_id = event_id.expect("the write must land a real whiteboard event");
        // Genuine sweep over the written file with the run's live stamp.
        let records = verify_file_changes(
            &[Utf8PathBuf::from("hello.html")],
            root.path(),
            &loop_.verification_stamp(),
        )
        .await;
        assert_eq!(records.len(), 1, "the sweep must check the written file");
        let record = &records[0];
        assert_eq!(record.outcome, Some(VerificationOutcome::Passed));
        assert!(
            record.is_passing_evidence(),
            "a genuine fresh sweep record must BE passing evidence: {record:?}"
        );
        assert_eq!(
            record.evidence_ids,
            vec![event_id],
            "evidence must cite the existing write event id (ADR-65 §1)"
        );
        assert_eq!(
            record.generation,
            loop_.current_verification_generation(),
            "the record must stamp the generation it ran against"
        );
        // The gate is satisfiable: this ledger proceeds.
        let output = fresh_gate_output("hello.html", records.clone());
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        assert!(
            decision.is_none(),
            "a genuinely fresh sweep record must satisfy the gate end to end"
        );
        // And the same ledger stales after a later audited mutation.
        std::fs::write(root.path().join("hello.html"), "<html><body>changed</body></html>\n")
            .expect("mutation written");
        loop_
            .record_tool_fact(
                &session,
                &task,
                "filesystem",
                &serde_json::json!({"operation": "write", "path": "hello.html"}),
                true,
                ToolOutcome::Ok,
                None,
                vec!["hello.html".to_owned()],
                true,
                HashMap::new(),
                Some("filesystem"),
                Some("write"),
                None,
                &CancellationToken::new(),
            )
            .await;
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        let reason = match decision {
            Some(AgentRunExit::Blocked { reason, .. }) => reason,
            other => panic!("the mutated ledger must exit Blocked, got {other:?}"),
        };
        for token in ["freshness=stale", "superseded"] {
            assert!(reason.contains(token), "Blocked reason must carry `{token}`: {reason}");
        }
    }

    /// Flag on (H04 F-SUPERSEDE, positional): a fresh sweep pass on
    /// `page_a.html` SURVIVES a later audited write to an unrelated
    /// `page_b.html` in the same run — the cross-file false-staleness
    /// regression: the global-epoch clock used to stale every earlier pass
    /// on any later write, making multi-file tasks unsatisfiable. Only a
    /// re-write of the record's OWN path supersedes it (see
    /// `strict_gate_on_supersedes_file_pass_after_same_file_rewrite`); the
    /// gate stays satisfied with the `page_a` pass still fresh.
    #[tokio::test]
    async fn strict_gate_on_keeps_file_pass_fresh_after_unrelated_file_write() {
        let (_db_dir, pool) = test_pool().await;
        let root = tempfile::tempdir().expect("root tempdir created");
        std::fs::write(root.path().join("page_a.html"), "<html><body>a</body></html>\n")
            .expect("fixture a written");
        std::fs::write(root.path().join("page_b.html"), "<html><body>b</body></html>\n")
            .expect("fixture b written");
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_dir(
            provider,
            approval,
            4,
            root.path().to_str().expect("tempdir path is UTF-8"),
        )
        .with_strict_verification_gate(true)
        .with_tool_facts(Some(ToolFactContext::new(Some(pool.clone()), "single-agent".to_owned())));
        // Production arming: content-addressed base from the live workspace.
        loop_.arm_verification_clock(CancellationToken::new()).await;
        let task = AgentTask::new_action_required(Ulid::new(), "write two pages");
        // The page_a write and its sweep (the record cites the write event).
        record_test_write(&mut loop_, root.path(), &task, "page_a.html").await;
        let records = verify_file_changes(
            &[Utf8PathBuf::from("page_a.html")],
            root.path(),
            &loop_.verification_stamp(),
        )
        .await;
        assert_eq!(records.len(), 1, "the sweep must check the written file");
        assert!(
            records[0].is_passing_evidence(),
            "premise: the fresh sweep record is passing evidence: {:?}",
            records[0]
        );
        let output = fresh_gate_output("page_a.html", records.clone());
        let premise =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        assert!(premise.is_none(), "premise: the fresh pass satisfies the gate");
        // A later audited write to a DIFFERENT file must not stale the
        // page_a pass (the regression this test pins).
        record_test_write(&mut loop_, root.path(), &task, "page_b.html").await;
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        assert!(decision.is_none(), "an unrelated write must not supersede the page_a pass");
        assert_eq!(
            crate::verify::record_freshness(
                root.path(),
                &loop_.verification_base_generation,
                loop_.verification_epoch,
                &loop_.path_write_epoch,
                &records[0],
            ),
            Ok(()),
            "the page_a pass must still evaluate fresh after the page_b write"
        );
        let ledger = loop_.evaluate_gate_ledger(&output);
        assert_eq!(ledger.fresh, 1, "the fresh pass must still count at the gate");
    }

    /// Flag on (H04 F-SUPERSEDE, same-file half): a fresh sweep pass IS
    /// superseded when its OWN file is written again later in the run — the
    /// positional rule still fires, no regression from the cross-file fix.
    /// The file bytes are untouched, so only the supersession signal fires.
    #[tokio::test]
    async fn strict_gate_on_supersedes_file_pass_after_same_file_rewrite() {
        let (_db_dir, pool) = test_pool().await;
        let root = tempfile::tempdir().expect("root tempdir created");
        std::fs::write(root.path().join("page_a.html"), "<html><body>a</body></html>\n")
            .expect("fixture written");
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_dir(
            provider,
            approval,
            4,
            root.path().to_str().expect("tempdir path is UTF-8"),
        )
        .with_strict_verification_gate(true)
        .with_tool_facts(Some(ToolFactContext::new(Some(pool.clone()), "single-agent".to_owned())));
        loop_.arm_verification_clock(CancellationToken::new()).await;
        let task = AgentTask::new_action_required(Ulid::new(), "write the page");
        record_test_write(&mut loop_, root.path(), &task, "page_a.html").await;
        let records = verify_file_changes(
            &[Utf8PathBuf::from("page_a.html")],
            root.path(),
            &loop_.verification_stamp(),
        )
        .await;
        assert_eq!(records.len(), 1, "the sweep must check the written file");
        let output = fresh_gate_output("page_a.html", records);
        let premise =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        assert!(premise.is_none(), "premise: the fresh pass satisfies the gate");
        // A re-write of the SAME file supersedes the earlier pass.
        record_test_write(&mut loop_, root.path(), &task, "page_a.html").await;
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        let reason = match decision {
            Some(AgentRunExit::Blocked { reason, .. }) => reason,
            other => panic!("a same-file rewrite must supersede the pass, got {other:?}"),
        };
        for token in ["freshness=stale", "superseded"] {
            assert!(reason.contains(token), "Blocked reason must carry `{token}`: {reason}");
        }
    }

    /// Flag on (H04 F-WORKSPACE-SUPERSEDE): a workspace/run-scope record —
    /// the eval harness's shape, whose scope names no single checked file —
    /// stays keyed on the GLOBAL epoch: an unrelated `page_b.html` write
    /// supersedes it. Guards the path-aware fix did not leak file-scope
    /// semantics onto the harness path. Production harness records stay
    /// display-grade on the fingerprint axis; this record carries the full
    /// R2 set so the supersession rule itself is what decides.
    #[tokio::test]
    async fn strict_gate_on_supersedes_workspace_scope_record_on_unrelated_write() {
        let dir = tempfile::tempdir().expect("tempdir created");
        std::fs::write(dir.path().join("hello.html"), "<html><body>hi</body></html>\n")
            .expect("fixture written");
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_dir(
            provider,
            approval,
            4,
            dir.path().to_str().expect("tempdir path is UTF-8"),
        )
        .with_strict_verification_gate(true);
        arm_test_clock(&mut loop_, "test-base");
        let task = AgentTask::new_action_required(Ulid::new(), "write the page");
        let bytes = std::fs::read(dir.path().join("hello.html")).expect("fixture readable");
        let record = VerificationSummary::passed("eval", "eval", "ok")
            .with_verifier(EVAL_HARNESS_VERIFIER)
            .with_scope("eval")
            .with_content_fingerprint(blake3::hash(&bytes).to_hex().to_string())
            .with_generation("test-base#0")
            .with_evidence_ids(vec!["ev-1".to_owned()]);
        assert!(
            record.is_passing_evidence(),
            "premise: the workspace-scope record carries the full R2 freshness set"
        );
        let output = fresh_gate_output("hello.html", vec![record]);
        // An executed write to an unrelated path advances the run clock; a
        // workspace-scope record has no single path to survive behind.
        record_test_write(&mut loop_, dir.path(), &task, "page_b.html").await;
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        let reason = match decision {
            Some(AgentRunExit::Blocked { reason, .. }) => reason,
            other => {
                panic!("a workspace-scope pass superseded by any write must exit Blocked, got {other:?}")
            }
        };
        for token in ["freshness=stale", "superseded"] {
            assert!(reason.contains(token), "Blocked reason must carry `{token}`: {reason}");
        }
    }

    /// Flag on (H04 satisfiability, multi-file/rounded): writing `page_a` and
    /// `page_b` across two rounds and sweeping each leaves BOTH passes fresh
    /// at exit — the cross-round accumulated ledger (merged by path+command
    /// exactly as [`merge_run_progress`] does) is satisfiable. This is the
    /// multi-file case the global-epoch clock made unsatisfiable: round 2's
    /// write to `page_b` used to stale round 1's `page_a` pass.
    #[tokio::test]
    async fn fresh_sweep_passes_on_two_files_across_rounds_satisfy_gate() {
        let (_db_dir, pool) = test_pool().await;
        let root = tempfile::tempdir().expect("root tempdir created");
        std::fs::write(root.path().join("page_a.html"), "<html><body>a</body></html>\n")
            .expect("fixture a written");
        std::fs::write(root.path().join("page_b.html"), "<html><body>b</body></html>\n")
            .expect("fixture b written");
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_dir(
            provider,
            approval,
            4,
            root.path().to_str().expect("tempdir path is UTF-8"),
        )
        .with_strict_verification_gate(true)
        .with_tool_facts(Some(ToolFactContext::new(Some(pool.clone()), "single-agent".to_owned())));
        loop_.arm_verification_clock(CancellationToken::new()).await;
        let task = AgentTask::new_action_required(Ulid::new(), "write two pages");
        // Round 1: audited write + sweep of page_a.
        record_test_write(&mut loop_, root.path(), &task, "page_a.html").await;
        let round_a = verify_file_changes(
            &[Utf8PathBuf::from("page_a.html")],
            root.path(),
            &loop_.verification_stamp(),
        )
        .await;
        // Round 2: audited write + sweep of page_b.
        record_test_write(&mut loop_, root.path(), &task, "page_b.html").await;
        let round_b = verify_file_changes(
            &[Utf8PathBuf::from("page_b.html")],
            root.path(),
            &loop_.verification_stamp(),
        )
        .await;
        // Accumulate the two round outputs exactly as the run does.
        let output_a = fresh_gate_output("page_a.html", round_a);
        let output_b = fresh_gate_output("page_b.html", round_b);
        let mut accumulated = output_a;
        merge_run_progress(&mut accumulated, &output_b);
        assert_eq!(
            accumulated.verification.len(),
            2,
            "premise: one latest record per swept file accumulates across rounds"
        );
        assert!(
            accumulated.verification.iter().all(|record| record.is_passing_evidence()),
            "premise: both sweep records carry the full R2 freshness set: {:?}",
            accumulated.verification
        );
        let decision =
            loop_.decide_exit(&task, &accumulated, 1, 1, None, &None, true, Vec::new()).unwrap();
        assert!(decision.is_none(), "the multi-file ledger must be satisfiable at exit");
        let ledger = loop_.evaluate_gate_ledger(&accumulated);
        assert_eq!(
            ledger.fresh, 2,
            "both passes must stand at the gate — page_a's pass survives page_b's write"
        );
    }

    /// Flag on: non-action-required tasks are unaffected — an answer-only
    /// task with an empty ledger still proceeds.
    #[tokio::test]
    async fn strict_gate_on_leaves_non_action_required_unaffected() {
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 4).with_strict_verification_gate(true);
        let task = AgentTask::new(Ulid::new(), "say something");
        let output = strict_gate_output(Vec::new());
        let decision =
            loop_.decide_exit(&task, &output, 0, 0, None, &None, true, Vec::new()).unwrap();
        assert!(decision.is_none(), "the gate is scoped to the action-required path only");
    }

    /// Flag on: `ActionRequired` with `require_verification: false` is
    /// unaffected — the contract was never required, so an empty ledger
    /// still proceeds.
    #[tokio::test]
    async fn strict_gate_on_leaves_verification_optional_task_unaffected() {
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop(provider, approval, 4).with_strict_verification_gate(true);
        let task = AgentTask::new_with_execution_mode(
            Ulid::new(),
            "write code to file",
            TaskExecutionMode::ActionRequired { min_tool_calls: 1, require_verification: false },
        );
        let output = strict_gate_output(Vec::new());
        let decision =
            loop_.decide_exit(&task, &output, 1, 1, None, &None, true, Vec::new()).unwrap();
        assert!(decision.is_none(), "the gate only enforces a contract the task itself required");
    }

    /// The loop-end reason persists into the session event log (the
    /// diagnostic `AgentThought` channel) so a diagnosis reads from the log.
    #[tokio::test]
    async fn blocked_run_surfaces_the_end_reason_in_the_event_log() {
        let bus = EventBus::new(256);
        let rx = bus.subscribe();
        let tc = make_tool_call("echo", "read some data");
        let calls = vec![vec![tc], vec![]];
        let provider = Arc::new(ScriptedProvider::new(calls));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_bus(bus, provider, approval, 10);
        let task = AgentTask::new_action_required(Ulid::new(), "write a file");
        let output = loop_.run(task, CancellationToken::new()).await.unwrap();
        assert_eq!(
            output.completion_status,
            concerto_core::types::AgentCompletionStatus::Partial,
            "premise: the run ends partial"
        );

        let mut inner = rx.into_inner();
        let mut end_reason = false;
        while let Ok(event) = inner.try_recv() {
            if let EventKind::AgentThought { content, .. } = &event.kind {
                if content.contains("run ended (blocked)")
                    && content.contains("no file-changing tool call succeeded")
                {
                    end_reason = true;
                }
            }
        }
        assert!(end_reason, "the loop-end reason must surface in the session event log");
    }

    /// Deterministic process boundary: exercises real evaluation mapping and
    /// finalization without depending on installed test runners or the network.
    #[tokio::test]
    async fn action_required_continuation_completes_without_repeating_prior_writes() {
        for writes in [1usize, 2] {
            let dir = tempfile::tempdir().unwrap();
            let mut script: Vec<_> = (0..writes)
                .map(|i| vec![completion_test_write(&format!("note-{i}.txt"), "finished")])
                .collect();
            script.push(vec![]);
            let provider = Arc::new(ScriptedProvider::new(script));
            let mut loop_ = make_loop_with_fs_tool(
                dir.path(),
                provider.clone(),
                Arc::new(ApprovalTestHarness::always_approve()),
                1,
            );
            let mut events = loop_.bus.subscribe().into_inner();
            let task = AgentTask::new_with_execution_mode(
                Ulid::new(),
                "write the notes",
                TaskExecutionMode::ActionRequired {
                    min_tool_calls: 1,
                    require_verification: false,
                },
            );
            let output = loop_.run(task, CancellationToken::new()).await.unwrap();
            assert_eq!(
                output.completion_status,
                concerto_core::types::AgentCompletionStatus::Completed
            );
            assert_eq!(output.tool_call_count as usize, writes);
            assert_eq!(output.tool_events.len(), writes);
            assert_eq!(output.files_modified.len(), writes);
            assert_eq!(provider.call_count.load(Ordering::SeqCst), writes + 1);
            for i in 0..writes {
                assert_eq!(
                    std::fs::read_to_string(dir.path().join(format!("note-{i}.txt"))).unwrap(),
                    "finished"
                );
            }
            while let Ok(event) = events.try_recv() {
                if let EventKind::AgentThought { content, .. } = &event.kind {
                    assert!(
                        !content.contains("no file action returned"),
                        "prior writes satisfy the action contract"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn failed_call_after_a_write_keeps_progress_without_meeting_the_minimum() {
        let dir = tempfile::tempdir().unwrap();
        let missing = ToolCall {
            id: "missing".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({"operation":"read","path":"missing.txt"}),
            ..Default::default()
        };
        let provider = Arc::new(ScriptedProvider::new(vec![
            vec![completion_test_write("first.txt", "one")],
            vec![missing],
            vec![],
        ]));
        let mut loop_ = make_loop_with_fs_tool(
            dir.path(),
            provider,
            Arc::new(ApprovalTestHarness::always_approve()),
            1,
        );
        let task = AgentTask::new_with_execution_mode(
            Ulid::new(),
            "perform two successful operations",
            TaskExecutionMode::ActionRequired { min_tool_calls: 2, require_verification: false },
        );
        let output = loop_.run(task, CancellationToken::new()).await.unwrap();
        assert_eq!(output.completion_status, concerto_core::types::AgentCompletionStatus::Partial);
        assert_eq!(output.tool_call_count, 2);
        assert_eq!(output.tool_events.len(), 2);
        assert!(output.tool_events[0].success);
        assert!(!output.tool_events[1].success);
        assert_eq!(output.files_modified.len(), 1);
        assert_eq!(std::fs::read_to_string(dir.path().join("first.txt")).unwrap(), "one");
    }

    #[tokio::test]
    async fn action_required_minimum_calls_can_accumulate_across_rounds() {
        let dir = tempfile::tempdir().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![
            vec![completion_test_write("first.txt", "one")],
            vec![completion_test_write("second.txt", "two")],
            vec![],
        ]));
        let mut loop_ = make_loop_with_fs_tool(
            dir.path(),
            provider.clone(),
            Arc::new(ApprovalTestHarness::always_approve()),
            1,
        );
        let task = AgentTask::new_with_execution_mode(
            Ulid::new(),
            "write both notes",
            TaskExecutionMode::ActionRequired { min_tool_calls: 2, require_verification: false },
        );
        let output = loop_.run(task, CancellationToken::new()).await.unwrap();
        assert_eq!(
            output.completion_status,
            concerto_core::types::AgentCompletionStatus::Completed
        );
        assert_eq!(output.tool_call_count, 2);
        assert_eq!(provider.call_count.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn action_required_continuation_still_enforces_the_final_minimum() {
        let dir = tempfile::tempdir().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![
            vec![completion_test_write("first.txt", "one")],
            vec![],
        ]));
        let mut loop_ = make_loop_with_fs_tool(
            dir.path(),
            provider.clone(),
            Arc::new(ApprovalTestHarness::always_approve()),
            1,
        );
        let task = AgentTask::new_with_execution_mode(
            Ulid::new(),
            "perform two actions",
            TaskExecutionMode::ActionRequired { min_tool_calls: 2, require_verification: false },
        );
        let mut live = loop_.bus.subscribe().into_inner();
        let result = loop_.run(task, CancellationToken::new()).await;
        assert!(matches!(result, Err(OrchestratorError::ExecutionRequiredButNoTools)));
        assert_eq!(
            provider.call_count.load(Ordering::SeqCst),
            2,
            "allow the next round to act before enforcing the final minimum"
        );
        assert_eq!(std::fs::read_to_string(dir.path().join("first.txt")).unwrap(), "one");
        while let Ok(event) = live.try_recv() {
            assert!(!matches!(event.kind, EventKind::TaskCompleted { success: true, .. }));
        }
    }

    #[tokio::test]
    async fn action_required_new_run_does_not_inherit_prior_execution() {
        let dir = tempfile::tempdir().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![
            vec![completion_test_write("first.txt", "one")],
            vec![],
            vec![],
        ]));
        let mut loop_ = make_loop_with_fs_tool(
            dir.path(),
            provider.clone(),
            Arc::new(ApprovalTestHarness::always_approve()),
            1,
        );
        let task = AgentTask::new_with_execution_mode(
            Ulid::new(),
            "perform an action",
            TaskExecutionMode::ActionRequired { min_tool_calls: 1, require_verification: false },
        );
        let output = loop_.run(task.clone(), CancellationToken::new()).await.unwrap();
        assert_eq!(
            output.completion_status,
            concerto_core::types::AgentCompletionStatus::Completed
        );
        let next_task = AgentTask::new_with_execution_mode(
            task.session_id,
            "perform another action",
            task.execution_mode,
        );
        let result = loop_.run(next_task, CancellationToken::new()).await;
        assert!(matches!(result, Err(OrchestratorError::ExecutionRequiredButNoTools)));
        assert_eq!(provider.call_count.load(Ordering::SeqCst), 3);
    }

    struct CompletionEvalExecutor(&'static str);

    #[async_trait]
    impl concerto_eval::EvalProcessExecutor for CompletionEvalExecutor {
        async fn execute(
            &self,
            _program: &str,
            _args: &[&str],
            _cwd: &std::path::Path,
            cancel: CancellationToken,
        ) -> Result<concerto_core::types::ToolOutput, concerto_eval::EvalError> {
            use concerto_eval::EvalError;
            match self.0 {
                "passed" => Ok(concerto_core::types::ToolOutput {
                    summary: "tests passed".into(),
                    data: serde_json::json!({
                        "exit_code": 0,
                        "stdout": "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n",
                        "stderr": "",
                        "complete": true,
                    }),
                }),
                "denied" => Err(EvalError::Denied("verification refused".into())),
                "io" => Err(EvalError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "test runner missing",
                ))),
                "timeout" => Err(EvalError::Timeout(Duration::from_millis(1))),
                "cancelled" => {
                    cancel.cancel();
                    Err(EvalError::Cancelled)
                }
                other => panic!("unknown completion test outcome: {other}"),
            }
        }
    }

    fn completion_test_write(path: &str, content: &str) -> ToolCall {
        ToolCall {
            id: "completion-write".into(),
            name: "filesystem".into(),
            arguments: serde_json::json!({
                "operation": "write", "path": path, "content": content,
            }),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn completion_harness_errors_are_partial_in_output_live_and_durable_events() {
        for (failure, require_verification) in [
            ("denied", true),
            ("denied", false),
            ("io", true),
            ("io", false),
            ("timeout", true),
            ("timeout", false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\n").unwrap();
            let root = camino::Utf8Path::from_path(dir.path()).unwrap();
            let store =
                Arc::new(concerto_sessions::SqliteSessionStore::connect_in_memory().await.unwrap());
            let session_id = store
                .create_session(root, "test", "test", CancellationToken::new())
                .await
                .unwrap()
                .id;
            let provider = Arc::new(ScriptedProvider::new(vec![
                vec![completion_test_write("output.txt", "done")],
                vec![],
            ]));
            let mut loop_ = make_loop_with_fs_tool(
                dir.path(),
                provider,
                Arc::new(ApprovalTestHarness::always_approve()),
                4,
            )
            .with_session_store(Some(store.clone()));
            loop_.eval = EvalEngine::new(dir.path())
                .with_process_executor(Arc::new(CompletionEvalExecutor(failure)));
            let mut live = loop_.bus.subscribe().into_inner();
            let task = AgentTask::new_with_execution_mode(
                session_id,
                "write the output file",
                TaskExecutionMode::ActionRequired { min_tool_calls: 1, require_verification },
            );
            let output = loop_.run(task, CancellationToken::new()).await.unwrap();
            assert!(output.eval_result.is_none(), "{failure} never finished a test run");
            assert!(output
                .verification
                .iter()
                .any(|record| { record.outcome == Some(VerificationOutcome::Error) }));
            assert_eq!(
                output.completion_status,
                concerto_core::types::AgentCompletionStatus::Partial,
                "{failure} cannot complete the task"
            );
            let mut live_completions = Vec::new();
            while let Ok(event) = live.try_recv() {
                if let EventKind::TaskCompleted { success, .. } = event.kind {
                    live_completions.push(success);
                }
            }
            assert_eq!(live_completions, vec![false], "{failure}: live completion");
            let persisted = store.load_events(session_id, CancellationToken::new()).await.unwrap();
            let durable_completions: Vec<_> = persisted
                .iter()
                .filter_map(|stored| match stored.to_event().unwrap().kind {
                    EventKind::TaskCompleted { success, .. } => Some(success),
                    _ => None,
                })
                .collect();
            assert_eq!(durable_completions, vec![false], "{failure}: durable completion");
        }
    }

    #[tokio::test]
    async fn completion_cancelled_verification_never_publishes_success() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\n").unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![
            vec![completion_test_write("output.txt", "done")],
            vec![],
        ]));
        let mut loop_ = make_loop_with_fs_tool(
            dir.path(),
            provider,
            Arc::new(ApprovalTestHarness::always_approve()),
            4,
        );
        loop_.eval = EvalEngine::new(dir.path())
            .with_process_executor(Arc::new(CompletionEvalExecutor("cancelled")));
        let mut live = loop_.bus.subscribe().into_inner();
        let result = loop_
            .run(
                AgentTask::new_action_required(Ulid::new(), "write the output file"),
                CancellationToken::new(),
            )
            .await;
        match result {
            Err(OrchestratorError::Cancelled) => {}
            Ok(output) => assert_eq!(
                output.completion_status,
                concerto_core::types::AgentCompletionStatus::Partial,
                "a cancelled verifier cannot complete the task"
            ),
            other => panic!("unexpected cancellation result: {other:?}"),
        }
        while let Ok(event) = live.try_recv() {
            assert!(
                !matches!(event.kind, EventKind::TaskCompleted { success: true, .. }),
                "cancelled verification cannot publish success"
            );
        }
    }

    #[tokio::test]
    async fn completion_continuation_retains_failures_until_a_successful_recheck() {
        for (repair, action_required) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\n").unwrap();
            let mut script =
                vec![vec![completion_test_write("index.html", "<img src=\"missing.png\">")]];
            if repair {
                script.push(vec![completion_test_write("index.html", "<p>fixed</p>")]);
            }
            script.push(vec![]);
            let mut loop_ = make_loop_with_fs_tool(
                dir.path(),
                Arc::new(ScriptedProvider::new(script)),
                Arc::new(ApprovalTestHarness::always_approve()),
                1, // Every write reaches the iteration cap before the final answer.
            );
            loop_.eval = EvalEngine::new(dir.path())
                .with_process_executor(Arc::new(CompletionEvalExecutor("passed")));
            let mut live = loop_.bus.subscribe().into_inner();
            let output = loop_
                .run(
                    if action_required {
                        AgentTask::new_action_required(Ulid::new(), "prepare the page")
                    } else {
                        AgentTask::new_coordinator_decides(Ulid::new(), "prepare the page")
                    },
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(output.eval_result.as_ref().is_some_and(|result| result.passed));
            let html = output
                .verification
                .iter()
                .find(|record| record.path.as_str().ends_with("index.html"))
                .expect("the earlier HTML verification is retained");
            assert_eq!(
                html.outcome,
                Some(if repair {
                    VerificationOutcome::Passed
                } else {
                    VerificationOutcome::Failed
                })
            );
            assert_eq!(
                output.completion_status,
                if repair {
                    concerto_core::types::AgentCompletionStatus::Completed
                } else {
                    concerto_core::types::AgentCompletionStatus::Partial
                },
                "completion must include earlier rounds' unresolved failures; repair={repair}"
            );
            let mut completions = Vec::new();
            while let Ok(event) = live.try_recv() {
                if let EventKind::TaskCompleted { success, .. } = event.kind {
                    completions.push(success);
                }
            }
            assert_eq!(completions, vec![repair], "one truthful terminal event");
        }
    }

    #[tokio::test]
    async fn completion_missing_required_verification_is_partial_but_optional_is_not() {
        for require_verification in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let provider = Arc::new(ScriptedProvider::new(vec![
                vec![completion_test_write("notes.txt", "reviewed")],
                vec![],
            ]));
            let mut loop_ = make_loop_with_fs_tool(
                dir.path(),
                provider,
                Arc::new(ApprovalTestHarness::always_approve()),
                4,
            );
            let task = AgentTask::new_with_execution_mode(
                Ulid::new(),
                "write the notes",
                TaskExecutionMode::ActionRequired { min_tool_calls: 1, require_verification },
            );
            let output = loop_.run(task, CancellationToken::new()).await.unwrap();
            assert!(output.eval_result.is_none());
            assert_eq!(output.verification.len(), 1);
            assert_eq!(output.verification[0].outcome, Some(VerificationOutcome::Unavailable));
            assert_eq!(
                output.completion_status,
                if require_verification {
                    concerto_core::types::AgentCompletionStatus::Partial
                } else {
                    concerto_core::types::AgentCompletionStatus::Completed
                },
                "the task's required verification contract must be honored"
            );
        }
    }

    #[tokio::test]
    async fn completion_run_cancelled_during_evaluation_is_not_done() {
        struct CancelRun(CancellationToken);
        #[async_trait]
        impl concerto_eval::EvalProcessExecutor for CancelRun {
            async fn execute(
                &self,
                _program: &str,
                _args: &[&str],
                _cwd: &std::path::Path,
                _cancel: CancellationToken,
            ) -> Result<concerto_core::types::ToolOutput, concerto_eval::EvalError> {
                self.0.cancel();
                Err(concerto_eval::EvalError::Cancelled)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\n").unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![
            vec![completion_test_write("output.txt", "done")],
            vec![],
        ]));
        let mut loop_ = make_loop_with_fs_tool(
            dir.path(),
            provider,
            Arc::new(ApprovalTestHarness::always_approve()),
            4,
        );
        let cancel = CancellationToken::new();
        loop_.eval =
            EvalEngine::new(dir.path()).with_process_executor(Arc::new(CancelRun(cancel.clone())));
        let mut live = loop_.bus.subscribe().into_inner();
        let result = loop_
            .run(AgentTask::new_action_required(Ulid::new(), "write the output file"), cancel)
            .await;
        assert!(matches!(result, Err(OrchestratorError::Cancelled)));
        assert_eq!(loop_.state, AgentState::Cancelled);
        while let Ok(event) = live.try_recv() {
            assert!(!matches!(event.kind, EventKind::TaskCompleted { success: true, .. }));
        }
    }

    /// The Done path with no evaluation result is a normal `Completed` run:
    /// the output stays Completed, and the bus `TaskCompleted` mirrors
    /// `success: true` — mirrored from the output's status, never a
    /// transport-level default.
    #[tokio::test]
    async fn no_eval_normal_done_is_completed_with_success_true() {
        let bus = EventBus::new(64);
        let rx = bus.subscribe();
        // Answer-only task with no tool calls: text response ends the loop.
        let provider = Arc::new(ScriptedProvider::new(vec![vec![]]));
        let approval = Arc::new(ApprovalTestHarness::always_approve());
        let mut loop_ = make_loop_with_bus(bus, provider, approval, 4);
        let task = AgentTask::new(Ulid::new(), "say something");
        let output = loop_.run(task, CancellationToken::new()).await.unwrap();
        assert_eq!(
            output.completion_status,
            concerto_core::types::AgentCompletionStatus::Completed,
            "no-eval normal done is Completed"
        );

        let mut inner = rx.into_inner();
        let mut task_completed = false;
        while let Ok(event) = inner.try_recv() {
            if let EventKind::TaskCompleted { success, .. } = &event.kind {
                task_completed = true;
                assert!(success, "the Completed status publishes success:true");
            }
        }
        assert!(task_completed, "the Done path publishes exactly one TaskCompleted");
    }
}
