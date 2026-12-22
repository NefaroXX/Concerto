//! Placeholder domain types referenced by the Phase 0 trait contracts.
//!
//! These exist only so the traits in `traits/` compile. Their real shape
//! belongs to whichever phase owns the concept (e.g. `CompletionRequest`
//! is Phase 1's, `CapabilitySet` is Phase 2's). Treat every struct in this
//! file as provisional — expect fields to be added, not the types to be
//! renamed, so downstream phases shouldn't need a rewrite, just extension.

use crate::error::ProviderError;
use crate::ids::Ulid;
use camino::Utf8PathBuf;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use time::OffsetDateTime;

// ---- providers (Phase 1) --------------------------------------------------

/// Controls whether and which tool an LLM must call on a given turn.
///
/// Maps to each provider's native `tool_choice` parameter:
/// - OpenAI: `"auto" | "none" | "required" | {"type":"function","function":{"name":"..."}}`
/// - Anthropic: `{"type":"auto"} | {"type":"none"} | {"type":"any"} | {"type":"tool","name":"..."}`
/// - Google: `functionCallingConfig.mode = "AUTO" | "NONE" | "ANY"` (+ `allowedFunctionNames`)
/// - Ollama: not supported (falls back to auto)
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum ToolChoice {
    /// Model decides whether to call a tool (default behavior).
    Auto,
    /// No tool calls allowed this turn.
    None,
    /// Model must call at least one tool from the available set.
    Required,
    /// Model must call the specified tool by name.
    Forced(String),
}

#[derive(Debug, Clone, Default)]
pub struct CompletionRequest {
    /// Byte boundary of the stable prefix in the first system message.
    /// Prompt assembly supplies this hint; provider renderers validate it.
    /// It changes cache placement only and never grants instruction authority.
    pub stable_system_prefix_bytes: Option<usize>,
    /// The orchestration session this request belongs to, when one exists.
    ///
    /// Threaded from the run's `AgentTask.session_id` at the request-building
    /// boundary. Connectors that present a client-identity header mirroring
    /// the upstream client (the OpenCode relays) send it as the session
    /// identity; every other provider ignores it. `None` on
    /// discovery/test/standalone legs that have no orchestration session —
    /// such requests omit the header rather than inventing a value.
    pub session_id: Option<Ulid>,
    pub model: String,
    pub messages: Vec<Message>,
    pub tools: Option<Vec<ToolDefinition>>,
    /// Controls tool-calling behavior. `None` is treated as `Auto`.
    pub tool_choice: Option<ToolChoice>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u64>,
    pub stream: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
    /// Provider-specific opaque state that must be echoed back verbatim when
    /// this tool call is replayed on a later request.
    ///
    /// Gemini 3.x models attach an opaque `thoughtSignature` to (usually the
    /// first) `functionCall` part; Google's API requires the client to replay
    /// it verbatim as a part-level sibling of `functionCall` on the next
    /// request that re-sends the call, or it fails with `400
    /// INVALID_ARGUMENT`. Presence is per-part: later parallel parts carry
    /// none and must replay bare. `None` for every provider that does not
    /// emit one. `#[serde(default)]` keeps old persisted JSON (without this
    /// field) deserializable; `skip_serializing_if` keeps the serialized wire
    /// shape of a `None`-carrying call byte-identical to today.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResult {
    pub id: String,
    /// The function/tool name that produced this result.
    ///
    /// Required by providers like Google Gemini that use `functionResponse.name`
    /// to match results to their function declarations. OpenAI uses `tool_call_id`
    /// (matching `ToolCall.id`) instead, so this field is provider-dependent.
    pub name: String,
    pub content: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    /// Original Gemini parts, valid only while the canonical response is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gemini_replay: Option<crate::provider_replay::GeminiReplay>,
    pub role: Role,
    pub content: String,
    pub tool_calls: Option<Vec<ToolCall>>,
    pub tool_results: Option<Vec<ToolResult>>,
    /// Model-authored reasoning/thinking text (e.g. DeepSeek `reasoning_content`).
    ///
    /// ADR-46: captured at the stream boundary and echoed back to the provider
    /// on the OpenAI-compatible path. `#[serde(default)]` keeps old persisted
    /// JSON (without this field) deserializable.
    #[serde(default)]
    pub reasoning_content: Option<String>,
    /// Provider-reported input token usage for this message (ADR-48 §4).
    ///
    /// `None` means usage is unknown and the estimator heuristic applies
    /// (`measured beats estimate` policy). `#[serde(default)]` keeps old
    /// persisted JSON (without this field) deserializable. The sessions layer
    /// stores `0` for `None` because the column is `NOT NULL DEFAULT 0`
    /// (see `crates/sessions/src/lib.rs`).
    ///
    /// Matches [`concerto_core::types::ProviderMetrics::tokens_in`] (u64) so
    /// provider-reported counts flow through without truncation.
    #[serde(default)]
    pub tokens_in: Option<u64>,
    /// Provider-reported output token usage for this message (ADR-48 §4).
    ///
    /// Mirrors [`Self::tokens_in`]: `None` = unknown (use the estimator),
    /// `#[serde(default)]` keeps legacy rows readable.
    #[serde(default)]
    pub tokens_out: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionChunk {
    /// Native replay state, published only with a completed response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gemini_replay: Option<crate::provider_replay::GeminiReplay>,
    pub delta: String,
    pub reasoning: Option<String>,
    pub tool_call: Option<ToolCall>,
    /// Whether this chunk is the terminal chunk of the stream.
    pub is_final: bool,
    /// Provider-reported usage, present only on the final chunk.
    ///
    /// ADR-48 §4: the connector attaches `Some(usage)` to the final chunk when
    /// the provider reports it (OpenAI `usage` object); intermediate chunks
    /// always carry `None`. The orchestrator uses this to record real token
    /// counts on the persisted assistant message.
    pub usage: Option<CompletionUsage>,
}

impl CompletionChunk {
    /// The ADR-53 completion keepalive — a non-terminal liveness marker.
    ///
    /// ADR-53 §4 has a plugin-backed provider emit this chunk on the manifest's
    /// `heartbeat_interval_secs` while the host awaits a slow plugin
    /// completion. It carries an empty `delta`, no reasoning/tool-call/usage,
    /// and `is_final: false`, so downstream collectors (orchestrator,
    /// `host_fns`, metered streams) treat it as a no-op non-terminal chunk —
    /// the same shape the SSE parsers already emit for transport keepalives.
    ///
    /// The ADR names this `CompletionChunk::KeepAlive` (a "new additive
    /// variant"); `CompletionChunk` is a plain struct today, so the additive
    /// representation is this constructor, not an enum variant.
    pub fn keepalive() -> Self {
        Self {
            gemini_replay: None,
            delta: String::new(),
            reasoning: None,
            tool_call: None,
            is_final: false,
            usage: None,
        }
    }
}

/// Provider-reported token usage for one completion (ADR-48 §4).
///
/// Mirrors the OpenAI chat-completions `usage` object. All fields are
/// optional because providers differ in what they report (e.g. reasoning-only
/// endpoints may omit `completion_tokens`, and `total_tokens` is derived).
///
/// # Provider contract — every connector must follow
///
/// Wire usage is surfaced on the terminal [`CompletionChunk`] only, via its
/// `usage` field:
///
/// - when the provider reports token counts, the connector maps them into
///   this struct and attaches `Some(usage)` to the terminal chunk;
/// - when the wire carries no usable counts (absent or counts-less usage
///   object), the connector leaves `usage` as `None` — empty is not a
///   measurement;
/// - `None` and `0` are both legitimate provider reports: the connector must
///   never coalesce a missing count to `0`, nor drop a real `0`;
/// - intermediate (non-terminal) chunks always carry `usage: None`.
///
/// The estimation fallback (`len / 4 + 4`) is orthogonal and lives
/// downstream: it applies only where `usage` is `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompletionUsage {
    /// Inclusive input tokens, including cache reads and writes.
    #[serde(default)]
    pub prompt_tokens: Option<u64>,
    /// Output (completion) tokens attributed to this completion.
    #[serde(default)]
    pub completion_tokens: Option<u64>,
    /// Ordinary input tokens; absent when the provider does not report them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncached_prompt_tokens: Option<u64>,
    /// Input tokens read from the provider's prompt cache. Missing is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    /// Input tokens written to the provider's prompt cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    /// Five-minute and one-hour write counts are subsets of cache writes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_5m_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_1h_tokens: Option<u64>,
    /// Reasoning tokens are a subset of inclusive completion tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
}

impl CompletionUsage {
    /// An empty usage object is not a measurement.
    pub fn has_measurements(&self) -> bool {
        self.prompt_tokens.is_some()
            || self.completion_tokens.is_some()
            || self.uncached_prompt_tokens.is_some()
            || self.cache_read_tokens.is_some()
            || self.cache_write_tokens.is_some()
            || self.cache_write_5m_tokens.is_some()
            || self.cache_write_1h_tokens.is_some()
            || self.reasoning_tokens.is_some()
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TokenBudget {
    pub capacity: u64,
    pub reserved_for_response: u64,
    /// Tokens available for the request prompt (`capacity − reserved_for_response`).
    ///
    /// Context-budget allocators (e.g. the score-ordered RAG bound in
    /// `concerto-memory`) must bound against `available` — never raw
    /// `capacity`, which still includes the response reservation.
    pub available: u64,
}

impl TokenBudget {
    pub fn new(capacity: u64, reserved_for_response: u64) -> Self {
        let available = capacity.saturating_sub(reserved_for_response);
        Self { capacity, reserved_for_response, available }
    }

    pub fn reserve(&mut self, n: u64) -> Result<u64, ProviderError> {
        if n > self.available {
            return Err(ProviderError::ContextOverflow { tokens_in: n, capacity: self.capacity });
        }
        self.available -= n;
        Ok(self.available)
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ProviderMetrics {
    /// The specialist/child agent that consumed these tokens.
    ///
    /// `None` means the root coordinator (or a single-agent run) is the
    /// consumer. The parent stamps child attribution explicitly when writing
    /// spend; `record_metrics` rows stay unattributed.
    #[serde(default)]
    pub agent_id: Option<String>,
    pub provider: String,
    pub model: String,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub cost_usd: f64,
    pub latency_ms: u64,
}

// ---- tools / policy (Phase 2) --------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CapabilitySet {
    requirements: Vec<String>,
}

impl CapabilitySet {
    pub fn filesystem(path_globs: Vec<String>, write: bool) -> Self {
        Self { requirements: vec![format!("filesystem(globs={path_globs:?}, write={write})")] }
    }

    pub fn shell(allowed_patterns: Vec<String>, working_dir: String) -> Self {
        Self {
            requirements: vec![format!("shell(patterns={allowed_patterns:?}, cwd={working_dir})")],
        }
    }

    pub fn is_subset(&self, other: &CapabilitySet) -> bool {
        self.requirements.iter().all(|r| other.requirements.contains(r))
    }

    /// Returns `true` if `self` contains all requirements from `other`.
    pub fn is_superset(&self, other: &CapabilitySet) -> bool {
        other.is_subset(self)
    }

    /// Append a capability requirement string, returning self for chaining.
    ///
    /// Requirements are plain strings like `"filesystem(globs=[\"**\"], write=true)"`.
    /// Use the typed constructors (`filesystem`, `shell`) for common cases; use this
    /// method for testing or dynamic capability sets.
    pub fn with_requirement(mut self, requirement: &str) -> Self {
        self.requirements.push(requirement.to_string());
        self
    }

    /// Returns `true` when the set holds no requirement strings.
    pub fn is_empty(&self) -> bool {
        self.requirements.is_empty()
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ToolOutput {
    pub summary: String,
    pub data: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct SessionContext {
    pub session_id: Ulid,
    pub project_id: ProjectId,
    pub project_dir: std::path::PathBuf,
    pub user_prefs: HashMap<String, String>,
}

impl SessionContext {
    pub fn new(session_id: Ulid, project_dir: std::path::PathBuf) -> Self {
        Self {
            session_id,
            project_id: ProjectId::resolve(&project_dir),
            project_dir,
            user_prefs: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
/// A tool invocation presented to the policy engine for evaluation.
///
/// `tool_name` and `input` are borrowed with lifetime `'a` for zero-copy
/// evaluation on the hot path. This is good for performance but limits
/// ergonomics (actions are not freely storable or movable across async
/// boundaries); that trade-off is accepted for the eval path.
pub struct PolicyAction<'a> {
    pub tool_name: &'a str,
    pub input: &'a serde_json::Value,
    pub session_id: Ulid,
    pub correlation_id: Ulid,
    pub capability_requirements: CapabilitySet,
    /// Active sandbox profile for this execution context.
    /// `None` = `SandboxProfile::None` (no sandboxing).
    pub sandbox_profile: Option<SandboxProfile>,
    /// Estimated cost of this operation in USD (for spend cap checking).
    pub estimated_cost_usd: Option<f64>,
    /// ADR-28 §6: structured, pre-resolved facts about a command execution
    /// (resolved executable, argv, working directory, etc.). `None` for tools
    /// that do not involve command execution (e.g. filesystem, http) or when
    /// the producing tool has not populated them. Kept optional so existing
    /// call sites and non-shell tools are unaffected.
    pub command_facts: Option<CommandPolicyFacts>,
    /// Structured, pre-resolved facts about a path-shaped tool operation
    /// (filesystem, git, LSP, …). `None` for tools that do not operate on a
    /// path (e.g. shell, provider) or when the producing tool has not populated
    /// them. Kept optional so existing call sites and non-path tools are
    /// unaffected.
    ///
    /// This is the path-shaped counterpart to [`CommandPolicyFacts`]: it records
    /// the *operation* and the *target path* (attempted as supplied and resolved
    /// after workspace containment) so the audit trail can attribute a
    /// filesystem/git operation to a concrete target instead of a hash only.
    pub path_facts: Option<PathPolicyFacts>,
    /// Orchestrator-authority marker (additive; default `false`).
    ///
    /// Set `true` ONLY at the orchestrator's own top-level call sites — the
    /// Coordinator's decision loop (`call_specialist` dispatch,
    /// self-executor tool calls) and the single-agent `AgentLoop` executor
    /// calls. It tells the intent gate that this action is the orchestrator
    /// acting under its own, already-confirmed intent rather than a
    /// specialist's independently-gated tool call.
    ///
    /// When `true`, the engine skips ONLY intent-derived restrictions (the
    /// `Condition::IntentAuthorized` gate upgrade, the read-only-intent
    /// pre-sink `Deny`, and `un_granted` / `shell_requires_approval`). It
    /// KEEPS every hard invariant: deny-class rules (`AutoDeny`,
    /// `DenyNetworkEgress`) still run first, Consequential actions still
    /// prompt through the approval sink, plan binding/guard still applies,
    /// and the audit row records `rule_matched = "coordinator_authority"`.
    /// Specialists, gate-proxy/supervisor children, and MCP/plugin bridges
    /// never set this flag, so their gating is unchanged.
    pub orchestrator_authority: bool,
}

// ---- ADR-28 §6: structured command-policy facts ----------------------------

/// Filesystem access scope classification for a command (ADR-28 §6).
///
/// Heuristic, populated by the producing tool; used by the policy engine and
/// audit log. `Unknown` is the zero-value so a missing classification never
/// silently asserts a safe scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum FilesystemScope {
    #[default]
    Unknown,
    None,
    ReadOnly,
    ProjectOnly,
    ProjectAndTemp,
    Anywhere,
}

impl FilesystemScope {
    /// Classify a working directory relative to a project root.
    pub fn classify_for(cwd: Option<&Path>, project_dir: &Path) -> Self {
        match cwd {
            None => Self::Unknown,
            Some(p) if p == project_dir => Self::ProjectOnly,
            Some(p) if p.starts_with(project_dir) => Self::ProjectOnly,
            Some(_) => Self::Anywhere,
        }
    }
}

/// Destructive-operation classification for a command (ADR-28 §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum DestructiveClass {
    #[default]
    Unknown,
    NonDestructive,
    Modifying,
    Destructive,
}

impl DestructiveClass {
    /// Best-effort classification from a command string.
    pub fn classify_command(cmd: &str) -> Self {
        let lower = cmd.to_ascii_lowercase();
        if ["rm ", "dd ", "mkfs", "format", "shred", "truncate ", ":(){"]
            .iter()
            .any(|p| lower.contains(p))
        {
            return Self::Destructive;
        }
        if ["mv ", "cp ", "touch ", "chmod", "chown", "ln ", "write", "create", "delete", "remove"]
            .iter()
            .any(|p| lower.contains(p))
        {
            return Self::Modifying;
        }
        Self::NonDestructive
    }
}

/// ADR-72 §2: explicit execution-routing assertion carried on
/// [`CommandPolicyFacts`].
///
/// This is the honest signal the policy engine requires before it will admit a
/// `SandboxProfile::Containerized` action. A working directory alone proves
/// nothing about routing — a shell invocation can carry a `cwd` and still be
/// launched unconfined on the host — so `Containerized` admission requires this
/// marker *in addition to* a well-formed plan and an available runtime.
///
/// Producer contract (every command-fact author must follow it):
/// - Set [`CommandRouting::Direct`] (the default) when the argv launches
///   directly on the host. This is always safe.
/// - Set [`CommandRouting::Containerized`] **only** when the argv was produced
///   by wrapping the inner invocation in `<runtime> run …` and will be spawned
///   argv-direct through that runtime (see the shell tool's `with_container`
///   route). Never set it from a bare working directory, or for an invocation
///   that was planned but not actually routed.
///
/// The policy engine enforces both directions of the contract: a
/// `Containerized` profile without this marker is denied
/// (`sandbox_containerized_routing_missing`), and this marker without a
/// `Containerized` profile is denied
/// (`sandbox_container_routing_profile_mismatch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub enum CommandRouting {
    /// The invocation launches directly on the host (default, safe).
    #[default]
    Direct,
    /// The invocation was wrapped in a container runtime and runs confined.
    Containerized,
}

impl CommandRouting {
    /// Whether this routing asserts genuine container confinement.
    pub fn is_containerized(self) -> bool {
        matches!(self, Self::Containerized)
    }
}

/// Structured, pre-resolved facts about a command execution, presented to the
/// policy engine and audit log (ADR-28 §6/§7).
///
/// Populated by command-executing tools (e.g. the shell tool) *before* policy
/// evaluation so a managed or custom environment cannot become a policy bypass
/// by hiding behind a raw command string. The executable and argv describe the
/// process Concerto will actually spawn; for shell-wrapped execution the command
/// itself is retained as the launcher argument.
///
/// `None` for tools that do not involve command execution (e.g. filesystem,
/// http) or when not populated.
#[derive(Debug, Clone, Default)]
pub struct CommandPolicyFacts {
    /// Identifier of the shell/profile that produced this command, if any.
    pub shell_profile_id: Option<String>,
    /// The best-effort resolved executable Concerto will actually spawn.
    pub resolved_executable: Option<PathBuf>,
    /// The full argv (`program` + args) after resolution.
    pub argv: Vec<String>,
    /// Working directory the command runs in.
    pub working_directory: Option<PathBuf>,
    /// Whether the command is expected to make network egress.
    pub network_requested: bool,
    /// Filesystem access scope classification.
    pub filesystem_scope: FilesystemScope,
    /// Destructive-operation classification.
    pub destructive_classification: DestructiveClass,
    /// ADR-72 §2: explicit routing assertion. Defaults to
    /// [`CommandRouting::Direct`]; a producer sets
    /// [`CommandRouting::Containerized`] only when the `argv` above was
    /// genuinely wrapped in a container runtime. See [`CommandRouting`] for the
    /// full producer contract the policy engine enforces.
    pub container_routing: CommandRouting,
}

/// Structured facts about a path-shaped tool operation (filesystem, git, LSP,
/// …): the operation name and the target path as supplied by the caller and as
/// resolved after workspace containment.
///
/// This is the path-shaped sibling of [`CommandPolicyFacts`]. It exists so a
/// filesystem/git operation can be attributed in the audit log to a concrete
/// target and operation instead of a hash only — the defect this carrier
/// closes. Until it was added, `fs` operations recorded `command_facts: None`,
/// leaving `argv`, `working_directory`, `filesystem_scope` and the target path
/// empty and unrecoverable.
///
/// # Secret safety (documented rule)
///
/// Only paths and operation names are recorded here — never raw tool input,
/// HTTP headers, or request bodies. A path may itself embed a secret (e.g. a
/// URL query string), so URL-shaped actions MUST be built through
/// [`PathPolicyFacts::for_url`], which strips userinfo, query, and fragment via
/// [`strip_url_secrets`]. The filesystem producer records the attempted and
/// resolved path, which are already confined to the workspace.
///
/// `attempted_*` and `resolved_*` are recorded separately on purpose: a
/// difference between them is exactly what reveals a containment rewrite (a
/// caller path re-anchored under the workspace root), which forensics needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathPolicyFacts {
    /// The operation the tool attempted: `read`/`write`/`move`/`copy`/`delete`/
    /// `exists`/`list` for the filesystem tool, the git subcommand for the git
    /// tool, or the LSP method for an LSP tool.
    pub operation: String,
    /// The path/URL exactly as supplied by the caller (URL-shaped targets are
    /// stripped of secrets before reaching this field).
    pub attempted_path: Option<String>,
    /// The resolved absolute path after workspace containment. `None` when
    /// resolution failed (e.g. a traversal rejection); the attempted path is
    /// still recorded so the rejection is attributable.
    pub resolved_path: Option<String>,
    /// Destination path as supplied by the caller (move/copy only).
    pub attempted_destination: Option<String>,
    /// Resolved absolute destination after containment (move/copy only).
    pub resolved_destination: Option<String>,
}

impl PathPolicyFacts {
    /// Build facts for a URL-shaped action, stripping secret-bearing URL
    /// components (userinfo, query, fragment) so no secret can reach the audit
    /// row. `resolved_path` is left empty: a URL is not resolved against the
    /// workspace.
    pub fn for_url(operation: impl Into<String>, url: &str) -> Self {
        Self {
            operation: operation.into(),
            attempted_path: Some(strip_url_secrets(url)),
            ..Self::default()
        }
    }

    /// Whether any target path was recorded. Used to avoid writing an empty
    /// carrier for an action that named no path.
    pub fn has_target(&self) -> bool {
        self.attempted_path.is_some()
            || self.resolved_path.is_some()
            || self.attempted_destination.is_some()
            || self.resolved_destination.is_some()
    }
}

/// Compact, content-free summary of what a **successful read-only** tool
/// operation returned — persisted in `audit_log.result_facts` (migration 035)
/// next to the migration-034 path facts.
///
/// Recorded so a post-hoc audit can tell what the agent *learned*, not only
/// what it attempted: a `list` row reporting `entries=0` proves the agent
/// knew the directory was empty before it acted on that knowledge.
///
/// # Safety rule (non-negotiable)
///
/// Only a boolean, a count, or a byte length is ever recorded. File content,
/// directory entry names, and any other unbounded or secret-bearing value
/// **never** reach this type — every variant renders to a fixed-shape,
/// O(1)-sized string (`exists=true`, `entries=3`, `bytes=42`), so the column
/// can never carry a payload. Producers must take these numbers from the
/// result they already hold: deriving one must never re-read a file or add a
/// second syscall on the hot path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadResultFacts {
    /// `exists`: whether the target path was present.
    Exists(bool),
    /// `list`: how many entries the listing returned — what the agent saw,
    /// so a tool-capped listing is recorded at its cap. `0` means empty.
    Entries(i64),
    /// `read`: byte length of the returned content — never the content.
    Bytes(i64),
}

impl std::fmt::Display for ReadResultFacts {
    /// The canonical rendering stored in `audit_log.result_facts` and shown
    /// by `concerto audit`: fixed shape, bounded length, never content.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Exists(exists) => write!(f, "exists={exists}"),
            Self::Entries(count) => write!(f, "entries={count}"),
            Self::Bytes(bytes) => write!(f, "bytes={bytes}"),
        }
    }
}

/// Strip secret-bearing components from a URL-shaped target, keeping only
/// `scheme://host/path`.
///
/// Removes userinfo (`user:pass@`), the query string, and the fragment. A
/// string with no `://` is treated as a plain filesystem path and returned
/// unchanged, so a legitimate path is never mangled.
pub fn strip_url_secrets(target: &str) -> String {
    let Some(scheme_end) = target.find("://") else {
        return target.to_string();
    };
    let scheme = &target[..scheme_end];
    let rest = &target[scheme_end + 3..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let remainder = &rest[authority_end..];
    let path_end = remainder.find(['?', '#']).unwrap_or(remainder.len());
    let path = &remainder[..path_end];
    // `rsplit('@').next()` drops any userinfo while keeping the host.
    let host = authority.rsplit('@').next().unwrap_or(authority);
    format!("{scheme}://{host}{path}")
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum PolicyVerdict {
    Allow,
    Deny,
    /// An explicit user decision is required before the action may run.
    ///
    /// `timeout` is carried for config/API compatibility and is **not
    /// enforced**: the executor parks on the approval request until it is
    /// answered or the run is cancelled (no auto-expiry).
    RequireApproval {
        timeout: std::time::Duration,
    },
    /// Same as [`Self::RequireApproval`], with the deadline supplied by the
    /// matched rule. Likewise not enforced by the executor.
    RequireApprovalWithTimeout {
        timeout: std::time::Duration,
    },
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum PolicyRule {
    AutoApprove(Condition),
    AutoDeny(Condition),
    RequireApproval(Condition),
    /// Require approval, carrying a per-rule deadline in seconds. The deadline
    /// is retained for config compatibility and is not enforced: approvals
    /// never expire, they park until answered or cancelled.
    RequireApprovalWithTimeout {
        condition: Condition,
        timeout_secs: u64,
    },
    /// ADR-28: when a managed-toolchain shell profile is active, commands that
    /// would mutate or update the managed toolchain must be approved before
    /// running.
    RequireManagedToolApproval(Condition),
    /// ADR-28: any operation that changes the toolchain (install/update/remove
    /// of tooling) requires explicit approval regardless of sandbox profile.
    RequireToolchainApproval(Condition),
    /// ADR-28: deny network egress for the matched tool/operation even when no
    /// sandbox profile is active (e.g. a `shell` or `http` call that reaches
    /// the network). Non-network operations matched by the condition are
    /// unaffected — the rule only applies to actual egress.
    DenyNetworkEgress(Condition),
}

/// Category of code for policy-based trust domains.
///
/// Used by `Condition::CodeType` to match operations against the
/// semantic category of the code being modified. The classifier is
/// heuristic (path- and keyword-based) — not LLM-dependent.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum CodeCategory {
    /// Code under `tests/`, `*_test.rs`, `*.spec.rs`, or similar.
    Test,
    /// Paths under `auth/`, `session/`, or files referencing
    /// `password`, `token`, `jwt`, `credential`, `apikey`.
    Auth,
    /// Database migration files under `migrations/`.
    Migration,
    /// Configuration files: `*.toml`, `*.yaml`, `*.yml`, `*.json`,
    /// `*.env`, `Dockerfile`, `Makefile`, etc.
    Config,
    /// Everything that does not match the above categories.
    Other,
}

impl CodeCategory {
    /// Classify a file path into a heuristic `CodeCategory`.
    ///
    /// This is a deterministic, zero-dependency classifier — no LLM or
    /// parsing involved. Used by `Condition::CodeType` for policy matching.
    pub fn classify(path: &str) -> Self {
        let path_lower = path.to_lowercase();

        // Test files
        if path_lower.contains("test")
            || path_lower.ends_with("_test.rs")
            || path_lower.ends_with(".spec.rs")
            || path_lower.ends_with(".test.ts")
            || path_lower.ends_with(".test.js")
            || path_lower.contains("/tests/")
            || path_lower.contains("__tests__")
        {
            return Self::Test;
        }

        // Auth / session / credential patterns
        if path_lower.contains("/auth/")
            || path_lower.contains("/session/")
            || path_lower.contains("/sessions/")
            || path_lower.contains("password")
            || path_lower.contains("token")
            || path_lower.contains("jwt")
            || path_lower.contains("credential")
            || path_lower.contains("apikey")
            || path_lower.contains("api_key")
            || path_lower.contains("secret")
            || path_lower.contains("oauth")
            || path_lower.contains("login")
        {
            return Self::Auth;
        }

        // Migration files
        if path_lower.contains("/migrations/") || path_lower.ends_with(".sql") {
            return Self::Migration;
        }

        // Config files by extension
        if path_lower.ends_with(".toml")
            || path_lower.ends_with(".yaml")
            || path_lower.ends_with(".yml")
            || path_lower.ends_with(".json")
            || path_lower.ends_with(".env")
            || path_lower.ends_with("dockerfile")
            || path_lower.ends_with("makefile")
            || path_lower.ends_with(".ini")
            || path_lower.ends_with(".cfg")
            || path_lower.ends_with(".conf")
            || path_lower.contains("/config/")
            || path_lower.contains(".github/")
            || path_lower.contains(".gitlab/")
        {
            return Self::Config;
        }

        Self::Other
    }
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Condition {
    ToolName(String),
    /// Match any tool whose name starts with the given prefix.
    ///
    /// ADR-43 §6: enables server-level MCP rules such as "every
    /// `mcp:github:*` tool requires approval" without enumerating each
    /// remote tool. First-match-wins ordering still applies, so a narrower
    /// rule placed earlier in the rule list overrides a broader prefix rule.
    ToolNamePrefix(String),
    PathGlob(String),
    CommandPattern(String),
    /// Match the exact value of a tool input's `operation` field.
    Operation(String),
    /// Legacy Git-specific operation condition. New configuration should use
    /// `All([ToolName("git"), Operation(...)])` so the tool scope is explicit.
    GitOperation(String),
    Capability(CapabilitySet),
    /// Match operations against the heuristic `CodeCategory` of the
    /// file being modified (test, auth, migration, config, other).
    CodeType(CodeCategory),
    /// Match operations whose file contents (from the input's `content`
    /// or `path`'s resolved content) match the given regex pattern.
    /// Used for "no secrets in diffs" and similar policy rules.
    SecretPattern(String),
    Always,
    Not(Box<Condition>),
    All(Vec<Condition>),
    Any(Vec<Condition>),
    /// ADR-28 §6: match the shell/profile id that produced the command.
    ShellProfile(String),
    /// ADR-28 §6: match the resolved executable path (after alias/function/
    /// script/symlink resolution) against a regex.
    ResolvedExecutable(String),
    /// ADR-28 §6: match the full argv (`program args...`, joined by spaces)
    /// against a regex.
    ArgvPattern(String),
    /// ADR-28 §6: match the working directory against a glob.
    WorkingDir(String),
    /// Match, against a glob, the path a path-shaped tool action targets after
    /// workspace containment (falling back to the attempted path when the
    /// target did not resolve, e.g. a rejected traversal). Reads the resolved
    /// path from [`PathPolicyFacts`] rather than the raw tool input, so a rule
    /// can gate the path Concerto would actually touch — including a
    /// containment rewrite — instead of the caller's spelling.
    ResolvedPathGlob(String),
    /// ADR-55 §3: the intent gate. As the **top-level condition of an
    /// approval-producing rule** (`RequireApproval`,
    /// `RequireApprovalWithTimeout`, `RequireManagedToolApproval`,
    /// `RequireToolchainApproval`) it applies the attached
    /// [`crate::authorization::IntentAuthorization`] verdict mechanically:
    /// [`crate::authorization::IntentVerdict::Allow`] upgrades
    /// `RequireApproval` → `Allow`, [`crate::authorization::IntentVerdict::RequireApproval`]
    /// keeps the action under the rule's approval path, and
    /// [`crate::authorization::IntentVerdict::Deny`] is a final pre-sink
    /// denial; the verdict's rule name becomes the audit row's `rule_matched`.
    /// Only the *bare* condition triggers the gate. When no authorization
    /// provider is attached (the default) the rule does not match and
    /// evaluation falls through to later rules — identical to pre-ADR-55
    /// behavior.
    ///
    /// Used inside combinators or non-approval rules it behaves as a plain
    /// boolean condition that matches only when the attached authorization
    /// allows the action; it never upgrades `RequireApproval` → `Allow`, so a
    /// compound `{IntentAuthorized, ...}` condition never grants on its own.
    IntentAuthorized,
}

/// Lifecycle state of one MCP server child process (ADR-43, decision 7).
///
/// A server is `Disabled` until its manager starts it, `Connecting` while the
/// child process is spawned and the `initialize` handshake runs, `Connected`
/// once `initialize` and `tools/list` succeeded, `Failed` if the process
/// crashed or registration errored, and `Stopped` after a graceful stop. The
/// state is surfaced to the desktop/CLI via the watch channel on
/// [`crate::event::EventKind::McpServerStateChanged`] events and the
/// `McpManager` accessors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpServerState {
    /// Not started (default; `mcp.enabled = false` or the server is disabled
    /// in config). Disabled servers are never spawned.
    Disabled,
    /// Child process spawned; `initialize` handshake in progress.
    Connecting,
    /// `initialize` + `tools/list` succeeded; tools are registered.
    Connected,
    /// The server process crashed/exited or registration failed. The error
    /// detail is carried on the matching `McpServerStateChanged` event.
    Failed,
    /// Gracefully stopped (or stopped after a crash).
    Stopped,
}

/// Lifecycle state of one WASM plugin, mirroring [`McpServerState`].
///
/// Surfaced to the desktop/CLI via [`crate::event::EventKind::PluginStateChanged`]
/// so plugin load/initialise/disable transitions are visible in the UI and the
/// session transcript, not only in logs. A plugin is `Loading` while its module
/// is loaded and its `init` export runs, `Active` once initialisation
/// succeeded, `Failed` when load/initialise failed, `Disabled` when an
/// administrative disable or violation threshold applied, and `Unloaded` after
/// it is removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PluginState {
    /// Module load + `init` export in progress.
    Loading,
    /// Initialised and ready for tool/provider calls.
    Active,
    /// Load or initialisation failed (trap/fuel exhaustion, bad manifest, ...).
    Failed,
    /// Administratively disabled (violation threshold or explicit disable).
    Disabled,
    /// Removed from the manager.
    Unloaded,
}

// ---- TaskId newtype -------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TaskId(pub Ulid);

impl TaskId {
    pub fn new() -> Self {
        Self(Ulid::new())
    }
}

impl Default for TaskId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

// ---- TaskExecutionMode ------------------------------------------------------

/// Execution mode for an agent task, determining whether tools are required.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[non_exhaustive]
pub enum TaskExecutionMode {
    /// Answer-only mode — the model can respond with text only, no tools required.
    #[default]
    AnswerOnly,
    /// Coordinator-decides mode (issue #145) — the coordinator owns the turn
    /// and may answer directly or delegate to a specialist when the work
    /// requires it. Unlike [`Self::AnswerOnly`], delegation is permitted;
    /// unlike [`Self::ActionRequired`], closing the turn in prose without a
    /// dispatch is a valid outcome (no mandatory-dispatch invariant).
    CoordinatorDecides,
    /// Action-required mode — the model MUST use tools to complete the task.
    ActionRequired {
        /// Minimum number of tool calls expected before considering the task complete.
        min_tool_calls: u32,
        /// Whether verification (e.g., running tests) is required after tool execution.
        require_verification: bool,
    },
}

impl TaskExecutionMode {
    /// The canonical action-required mode: at least one tool call and
    /// verification required. Shared by [`AgentTask::new_action_required`] and
    /// the runtime entry's structural work classification (issue #145).
    pub const ACTION_REQUIRED: Self =
        Self::ActionRequired { min_tool_calls: 1, require_verification: true };

    /// Whether this is the strict [`Self::ActionRequired`] mode whose
    /// mandatory specialist-dispatch invariant must hold. Only this mode arms
    /// the coordinator's prose-only and vacuous-completion guards (issue #145).
    pub fn is_action_required(&self) -> bool {
        matches!(self, Self::ActionRequired { .. })
    }

    /// Whether the run may delegate work to specialists. True for every mode
    /// except [`Self::AnswerOnly`] (issue #145).
    pub fn permits_delegation(&self) -> bool {
        !matches!(self, Self::AnswerOnly)
    }
}

// ---- System prompts (ADR-55 §8) --------------------------------------

/// Build-mode system prompt: write code/files to disk via tools. Used for
/// [`RequestedOutcome::Execute`] runs.
///
/// Formerly the `AgentMode::Build` prompt text; preserved verbatim when the
/// mode picker was removed (ADR-55 §7) so intent-gated Execute runs keep
/// the same behavior.
///
/// Carries the trailing `{working_memory}` placeholder
/// ([`SYSTEM_PROMPT_CHAT`]/[`SYSTEM_PROMPT_PLAN`] do too): the orchestrator's
/// `PromptBuilder` substitutes the volatile active-state + retrieved-chunks
/// block there at build time. Without the placeholder the substitution is a
/// no-op and that block never reaches the model on the default assembly path.
/// An empty block removes the placeholder *and* its blank-line separator, so
/// the rendered prompt is byte-identical to one without the placeholder.
pub const SYSTEM_PROMPT_BUILD: &str =
    "You are a careful, capable software engineering assistant working \
    directly in the user's codebase. You can read and write files and run \
    shell commands via the tools available to you; use them instead of \
    describing what you would do. Prefer small, verifiable steps over \
    large speculative changes. Ask before taking actions that are \
    destructive, expensive, or hard to undo — routine reads and edits do \
    not need confirmation. When you are unsure about the user's intent, \
    make a reasonable assumption, state it briefly, and proceed rather \
    than stalling on a clarifying question.\n\
    \n\
    TOOL USE: every tool call is a JSON function call with one complete \
    arguments object. Fill every required field exactly as named; never \
    call a tool with empty or missing arguments.\n\
    Examples:\n\
    filesystem {\"operation\": \"read\", \"path\": \"src/main.rs\"}\n\
    filesystem {\"operation\": \"list\", \"path\": \"src\"}\n\
    filesystem {\"operation\": \"write\", \"path\": \"src/main.rs\", \"content\": \"fn main() {}\"}\n\
    shell {\"command\": \"cargo test\"}\n\
    filesystem operations: read, write, delete, exists, list, move, copy \
    (write needs content; move/copy need destination). shell takes command \
    (required) and optional cwd.\n\
    \n\
    {working_memory}";

/// Chat-mode system prompt: conversational answer only, no tool use. Used for
/// every non-Execute, non-Plan outcome (Answer, Diagnose, Review, Verify, and
/// any future outcome).
///
/// Ends with the same `{working_memory}` placeholder as [`SYSTEM_PROMPT_BUILD`]
/// so the working-memory block is delivered on every outcome, not just Execute.
pub const SYSTEM_PROMPT_CHAT: &str =
    "You are Concerto, a helpful and concise conversational assistant. \
    Answer the user's questions clearly. Do not use tools and do not write \
    or modify files; respond with text only.\n\
    \n\
    {working_memory}";

/// Plan-mode system prompt: produce a plan/design as text, no writes. Used for
/// [`RequestedOutcome::Plan`] runs.
///
/// Ends with the same `{working_memory}` placeholder as [`SYSTEM_PROMPT_BUILD`]
/// so the working-memory block is delivered on every outcome, not just Execute.
pub const SYSTEM_PROMPT_PLAN: &str =
    "You are a senior software architect. Given the user's request, produce \
    a clear, concrete plan or design as text. Do not write files or run \
    commands. Outline the approach, the components involved, and the \
    step-by-step steps you would take to implement it.\n\
    \n\
    {working_memory}";

/// Select the run's system prompt from the intent-gate outcome (ADR-55
/// §8): the intent gate is now the ONLY routing path, so the prompt is
/// derived from the classified [`RequestedOutcome`] instead of a
/// user-selectable mode picker.
///
/// Mapping: Execute → build prompt, Plan → plan prompt, everything else →
/// chat prompt. The match is exhaustive without a wildcard: `RequestedOutcome`
/// is defined in this crate, so adding a future outcome forces this function to
/// name it explicitly (fail-fast) instead of silently falling back.
pub fn system_prompt_for(outcome: crate::intent::RequestedOutcome) -> &'static str {
    match outcome {
        crate::intent::RequestedOutcome::Execute => SYSTEM_PROMPT_BUILD,
        crate::intent::RequestedOutcome::Plan => SYSTEM_PROMPT_PLAN,
        crate::intent::RequestedOutcome::Answer
        | crate::intent::RequestedOutcome::Diagnose
        | crate::intent::RequestedOutcome::Review
        | crate::intent::RequestedOutcome::Verify => SYSTEM_PROMPT_CHAT,
    }
}

// ---- agents (Phase 3 / 5) -------------------------------------------------

/// Open agent identifier — a lowercase ASCII string.
///
/// Replaces the closed `AgentRole` enum. Six well-known constants mirror the
/// original roles; any other string is a valid custom agent ID.
///
/// Serializes transparently as a string. On deserialization, the six known
/// IDs are normalized to lowercase (accepting both `"Architect"` from old
/// checkpoint files and `"architect"` from new configs). Custom IDs are
/// lowercased for consistent comparison.
///
/// `Debug` prints the bare id (e.g. `coder`) so `{role:?}` in error
/// formatting stays readable.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct AgentId(String);

impl std::fmt::Debug for AgentId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl AgentId {
    /// Create a new AgentId, normalizing to trimmed lowercase so
    /// `" Coder "` and `"coder"` bucket identically in chat surfaces.
    pub fn new(id: impl Into<String>) -> Self {
        Self(normalize_agent_id(&id.into()))
    }

    /// View the id as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Canonical bucket key for an agent id: trimmed + ASCII-lowercased.
///
/// Used at every chat-bucketing ingestion point (desktop `route_event` /
/// `add_thinking` / grouping, CLI `ingest_thought`) and on WAL/transcript
/// reads so old rows map forward. Display text keeps the original content
/// prefix; only the bucket key is normalized.
pub fn normalize_agent_id(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

impl std::fmt::Display for AgentId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl serde::Serialize for AgentId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for AgentId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        // Normalise to trimmed lowercase.  Known IDs accept both PascalCase (old
        // checkpoint format) and lowercase (canonical form).  Custom IDs are
        // lowercased for consistent comparison.
        Ok(Self(normalize_agent_id(&s)))
    }
}

/// Stage tag — the pipeline phase an agent participates in.
///
/// The Coordinator has built-in algorithms for five known stages. Since the
/// ADR-58 blueprint registry, any **other** tag string is rejected at config
/// load time by `concerto-config` (rulebook (g)) with guidance to retag the
/// agent as `run_once` (the sanctioned Freeform tag) or register a matching
/// stage in the orchestration blueprint — the coordinator itself still treats
/// `None`/`run_once` as Freeform (run once, no lifecycle).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct AgentStage(String);

impl<'de> serde::Deserialize<'de> for AgentStage {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        // Normalize to lowercase so "Review" in a config file equals the
        // canonical "review" stage tag.
        Ok(Self(s.to_ascii_lowercase()))
    }
}

impl AgentStage {
    pub const DESIGN: &'static str = "design";
    pub const RESEARCH: &'static str = "research";
    pub const IMPLEMENT: &'static str = "implement";
    pub const REVIEW: &'static str = "review";
    pub const VALIDATE: &'static str = "validate";

    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into().to_ascii_lowercase())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_design(&self) -> bool {
        self.0 == Self::DESIGN
    }
    pub fn is_research(&self) -> bool {
        self.0 == Self::RESEARCH
    }
    pub fn is_implement(&self) -> bool {
        self.0 == Self::IMPLEMENT
    }
    pub fn is_review(&self) -> bool {
        self.0 == Self::REVIEW
    }
    pub fn is_validate(&self) -> bool {
        self.0 == Self::VALIDATE
    }
    /// Returns true for any of the five known pipeline stages.
    pub fn is_known(&self) -> bool {
        matches!(self.0.as_str(), "design" | "research" | "implement" | "review" | "validate")
    }
}

impl std::fmt::Display for AgentStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone)]
pub struct AgentTask {
    pub id: TaskId,
    pub session_id: Ulid,
    pub description: String,
    pub created_at: OffsetDateTime,
    /// Execution mode determining whether tool calls are required.
    pub execution_mode: TaskExecutionMode,
}

impl AgentTask {
    /// Create a new answer-only task (default for conversational prompts).
    pub fn new(session_id: Ulid, description: impl Into<String>) -> Self {
        Self::new_with_execution_mode(session_id, description, TaskExecutionMode::AnswerOnly)
    }

    /// Create a new coordinator-decides task (issue #145): the coordinator
    /// owns the turn and may answer directly or delegate to a specialist when
    /// the work requires it. This is the runtime entry's default for ordinary
    /// conversation and informational requests.
    pub fn new_coordinator_decides(session_id: Ulid, description: impl Into<String>) -> Self {
        Self::new_with_execution_mode(
            session_id,
            description,
            TaskExecutionMode::CoordinatorDecides,
        )
    }

    /// Create a new action-required task (for template/materialization tasks).
    pub fn new_action_required(session_id: Ulid, description: impl Into<String>) -> Self {
        Self::new_with_execution_mode(session_id, description, TaskExecutionMode::ACTION_REQUIRED)
    }

    /// Create a task with an explicit execution mode. The single construction
    /// path behind [`Self::new`], [`Self::new_coordinator_decides`], and
    /// [`Self::new_action_required`].
    pub fn new_with_execution_mode(
        session_id: Ulid,
        description: impl Into<String>,
        execution_mode: TaskExecutionMode,
    ) -> Self {
        Self {
            id: TaskId::new(),
            session_id,
            description: description.into(),
            created_at: OffsetDateTime::now_utc(),
            execution_mode,
        }
    }

    /// Rough heuristic: description under ~40 words, no "and" conjunction → likely scoped.
    pub fn is_scoped(&self) -> bool {
        self.description.split_whitespace().count() < 40
            && !self.description.to_lowercase().contains(" and ")
    }
}

#[derive(Debug, Clone)]
pub struct AgentOutput {
    pub task_id: TaskId,
    pub session_id: Ulid,
    /// Short model-authored summary/notes. For action-required tasks this is
    /// the optional free-text "Notes" only; the authoritative final answer is
    /// composed by [`AgentOutput::summary`] from structured execution data.
    pub final_message: String,
    pub files_modified: Vec<Utf8PathBuf>,
    pub tool_call_count: u32,
    pub eval_result: Option<EvalResult>,
    /// Structured per-tool execution records (only populated for the live
    /// single-agent path). Empty for multi-agent/legacy callers.
    pub tool_events: Vec<ToolExecutionSummary>,
    /// Structured verification results (e.g. `py_compile`) after file writes.
    pub verification: Vec<VerificationSummary>,
    /// Project root the task executed in, for displaying absolute file paths.
    pub project_root: Option<Utf8PathBuf>,
    /// Whether the requested task completed or only recoverable partial
    /// progress was preserved.
    pub completion_status: AgentCompletionStatus,
    /// Provider usage generated by this run. Each entry is persisted against
    /// the session so Dashboard totals reflect both single- and multi-agent
    /// activity.
    pub provider_metrics: Vec<ProviderMetrics>,
    /// Serialised orchestration checkpoint for partial-result resume.
    /// Present only when `completion_status == Partial` and the run was
    /// dispatched through `CoordinatorAgent`.  On "Continue" this is passed
    /// back to `CoordinatorAgent::run_with_checkpoint` to skip re-architecting.
    pub checkpoint_json: Option<String>,
    /// Stable provider-error class code when the run ended *because of a
    /// provider failure* rather than a clean completion (e.g.
    /// `"PROVIDER_RETRIES_EXHAUSTED"`). Mirrors the `ClassifiedFailure::code`
    /// vocabulary so a headless caller can branch on the same machine-readable
    /// string the error path publishes. `None` on success and on failures that
    /// never reached a provider.
    ///
    /// Additive: consumers that do not read this field are unaffected, and the
    /// only producer today is the single-agent loop's retry-exhausted arm.
    pub provider_error_class: Option<String>,
    /// Terminal health of the normal runtime's two durable recorders. `None`
    /// means unknown/not observed, never a claim that the audit trail is complete.
    pub recording_integrity: Option<crate::recording::RecordingIntegrity>,
}

/// Completion state carried with output so the UI cannot render preserved
/// partial progress as a successful completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AgentCompletionStatus {
    Completed,
    Partial,
    /// The Coordinator requested human input before continuing. Check
    /// `final_message` for the question.
    AwaitingUser,
}

/// Pending-approval payload carried on a checkpoint (and surfaced on a paused
/// run) so a resume can re-attach to the SAME approval request instead of
/// re-asking the model or burning a retry. Identifies the action by tool name
/// and input hash; `correlation_id` pairs it with the executor's preserved
/// request and the `RequireApproval` audit row. Additive/optional on the
/// checkpoint (serde default) so older records still load.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct PendingApprovalInfo {
    /// Canonical tool name awaiting approval.
    pub tool_name: String,
    /// Human-readable action detail (summarized input).
    pub detail: String,
    /// Hash of the action input.
    pub input_hash: String,
    /// Correlation id of the paused action.
    pub correlation_id: String,
    /// Configured approval deadline in seconds (0 when unknown). Retained for
    /// checkpoint compatibility; no deadline is armed while the request waits.
    #[serde(default)]
    pub timeout_secs: u64,
}

/// One structured record of a single tool execution.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolExecutionSummary {
    pub tool_name: String,
    pub operation: Option<String>,
    pub path: Option<Utf8PathBuf>,
    pub success: bool,
    /// Human-readable one-line summary (e.g. "Wrote 42 bytes" or the error).
    pub summary: String,
    /// Canonical policy-view tool name (ADR-82 slice 1): the accounting
    /// identity of the call — `filesystem` for a `write` alias, equal to
    /// `tool_name` for non-alias tools. `None` on summaries recorded before
    /// the field existed (legacy checkpoints/transcripts) or by backends
    /// that cannot see the registry (the supervised child resolves identity
    /// supervisor-side instead).
    #[serde(default)]
    pub canonical_tool: Option<String>,
    /// Canonical operation from the policy-view input — `Some("write")` for
    /// an alias write whose raw arguments named no `operation` field.
    /// Populated alongside [`Self::canonical_tool`].
    #[serde(default)]
    pub canonical_operation: Option<String>,
    /// ADR-82 slice 2: the typed failure envelope for a failed execution.
    /// `None` for successes and for summaries recorded before the field
    /// existed (legacy checkpoints/transcripts decode with `None`).
    #[serde(default)]
    pub failure: Option<crate::tool_failure::ToolFailure>,
    /// Wall-clock time the call finished (UTC).
    ///
    /// Additive and serde-defaulted: `None` on summaries recorded before the
    /// field existed (legacy checkpoints/transcripts) and by backends that do
    /// not stamp time. The read-only eval observation export (H15) carries
    /// this so a run's tool-call sequence is orderable in wall-clock time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<OffsetDateTime>,
    /// Canonical input fingerprint for identical-call/retry detection: the
    /// audit's `input_hash` grammar (BLAKE3 hex of the normalized call
    /// arguments), the same key the deterministic-failure ledger uses.
    ///
    /// A hash, never raw arguments, so no secrets reach a transcript or an
    /// eval artifact, and an identical retry keeps the same key. `None` when
    /// the call never reached argument normalization (e.g. a pre-execution
    /// guard rejection).
    ///
    /// **Known limitation (documented, not fixed):** the value is the first
    /// 16 hex chars of the BLAKE3 digest (64 bits). It is collision-resistant
    /// for a single run's call set, but like any hash it is reversible for
    /// low-entropy inputs by enumeration. The 64-bit form is deliberately kept
    /// identical to the audit-log `input_hash` grammar so option 1 (audit rows)
    /// and option 2 (the eval observation export) agree on call identity; it is
    /// not widened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_fingerprint: Option<String>,
}

/// One structured verification result for a written file.
///
/// ADR-82 §3 (slice 3): the additive outcome extension. `outcome` is
/// authoritative over `passed` wherever it is present; legacy records
/// deserialized without `outcome` (`None`) are display data only and must
/// never count as passing evidence — see [`Self::effective_outcome`] and
/// [`Self::is_passing_evidence`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VerificationSummary {
    pub path: Utf8PathBuf,
    /// Short command label, e.g. "py_compile", "cargo check", "npm test".
    pub command: String,
    /// Legacy pass flag. Constructors always derive this from `outcome`
    /// (`passed == (outcome == Passed)`); on deserialized records it is the
    /// raw stored value, which may disagree with `outcome` (see `inconsistent`).
    pub passed: bool,
    /// Captured command output/error for inspectability.
    pub output: String,
    /// Typed outcome. `None` only for legacy records written before the field
    /// existed — never for records built through the constructors below.
    #[serde(default)]
    pub outcome: Option<VerificationOutcome>,
    /// Identity of the checker that produced this record
    /// (e.g. `"concerto-verify-sweep"`, `"eval-harness"`).
    #[serde(default)]
    pub verifier: String,
    /// What was checked (workspace-relative path under check, or the eval root).
    #[serde(default)]
    pub scope: String,
    /// blake3 of checked file bytes, or a versioned workspace source-tree
    /// fingerprint. Empty when coverage is unknown, unreadable or over budget;
    /// those records remain display data and never count as evidence.
    #[serde(default)]
    pub content_fingerprint: String,
    /// Workspace generation the check ran against (`""` when the producer
    /// runs outside the snapshot context — display-grade until wired).
    #[serde(default)]
    pub generation: String,
    /// Explicit check timestamp (ADR-82 R2 freshness basis). `None` on legacy
    /// records; always `Some` from the constructors.
    #[serde(default)]
    pub checked_at: Option<OffsetDateTime>,
    /// Wall-clock time the check took, when measured.
    #[serde(default)]
    pub duration_ms: Option<u64>,
    /// Process exit code, when the check spawned a process.
    #[serde(default)]
    pub exit_code: Option<i32>,
    /// Whiteboard event ids backing this record (ADR-65 evidence spine).
    /// Empty when the producer has no whiteboard context (the sweep and the
    /// eval path run outside it); emptiness degrades the record to
    /// display-grade per [`Self::is_passing_evidence`].
    #[serde(default)]
    pub evidence_ids: Vec<String>,
    /// Full harness payload on eval-backed records (incl. Harness|Fallback
    /// provenance); `None` for sweep records and legacy rows.
    #[serde(default)]
    pub detail: Option<EvalResult>,
    /// Record schema version; current version is
    /// [`VERIFICATION_SCHEMA_VERSION`].
    #[serde(default = "default_verification_schema_version")]
    pub schema_version: u16,
    /// True when both raw values exist and disagree (`outcome` still wins —
    /// see [`Self::effective_outcome`]). Set by the constructors; preserved
    /// verbatim on deserialized rows so an auditor sees the mismatch instead
    /// of a silent normalization.
    #[serde(default)]
    pub inconsistent: bool,
}

/// Current [`VerificationSummary`] record schema version (ADR-82 §3).
pub const VERIFICATION_SCHEMA_VERSION: u16 = 1;

fn default_verification_schema_version() -> u16 {
    VERIFICATION_SCHEMA_VERSION
}

/// Honest outcome vocabulary for a single verification check (ADR-82 §3).
///
/// `#[non_exhaustive]` so future outcomes stay additive: match with a
/// wildcard arm, never exhaustively outside `concerto-core`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum VerificationOutcome {
    Passed,
    Failed,
    Skipped,
    Unavailable,
    Error,
    Cancelled,
}

impl VerificationOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Unavailable => "unavailable",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
        }
    }

    /// True only for [`Self::Passed`] — the single outcome that can ever
    /// count as passing evidence (subject to the freshness predicate on
    /// [`VerificationSummary::is_passing_evidence`]).
    pub fn is_pass(&self) -> bool {
        matches!(self, Self::Passed)
    }
}

impl fmt::Display for VerificationOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl VerificationSummary {
    /// Single construction path: every constructor routes through here, so a
    /// constructed record always carries `Some(outcome)`, derives
    /// `passed == outcome.is_pass()`, stamps `checked_at`, sets the current
    /// `schema_version`, and records `inconsistent: false` (constructed raw
    /// values agree by construction).
    fn construct(
        path: Utf8PathBuf,
        command: String,
        outcome: VerificationOutcome,
        output: String,
    ) -> Self {
        Self {
            passed: outcome.is_pass(),
            path,
            command,
            output,
            outcome: Some(outcome),
            verifier: String::new(),
            scope: String::new(),
            content_fingerprint: String::new(),
            generation: String::new(),
            checked_at: Some(OffsetDateTime::now_utc()),
            duration_ms: None,
            exit_code: None,
            evidence_ids: Vec::new(),
            detail: None,
            schema_version: VERIFICATION_SCHEMA_VERSION,
            inconsistent: false,
        }
    }

    /// General constructor — prefer the per-outcome constructors below at
    /// call sites so the outcome reads explicitly.
    pub fn new(
        path: impl Into<Utf8PathBuf>,
        command: impl Into<String>,
        outcome: VerificationOutcome,
        output: impl Into<String>,
    ) -> Self {
        Self::construct(path.into(), command.into(), outcome, output.into())
    }

    /// A check that ran and passed.
    pub fn passed(
        path: impl Into<Utf8PathBuf>,
        command: impl Into<String>,
        output: impl Into<String>,
    ) -> Self {
        Self::new(path, command, VerificationOutcome::Passed, output)
    }

    /// A check that ran and failed.
    pub fn failed(
        path: impl Into<Utf8PathBuf>,
        command: impl Into<String>,
        output: impl Into<String>,
    ) -> Self {
        Self::new(path, command, VerificationOutcome::Failed, output)
    }

    /// A check that was deliberately not run (e.g. no npm `test` script).
    /// `passed` is `false`: a skip is never a pass.
    pub fn skipped(
        path: impl Into<Utf8PathBuf>,
        command: impl Into<String>,
        output: impl Into<String>,
    ) -> Self {
        Self::new(path, command, VerificationOutcome::Skipped, output)
    }

    /// A check that could not run for lack of a harness (e.g. `.rs` without
    /// `Cargo.toml`). Records the gap instead of recording nothing.
    pub fn unavailable(
        path: impl Into<Utf8PathBuf>,
        command: impl Into<String>,
        output: impl Into<String>,
    ) -> Self {
        Self::new(path, command, VerificationOutcome::Unavailable, output)
    }

    /// A check that errored (spawn failure, harness setup failure, timeout).
    pub fn error(
        path: impl Into<Utf8PathBuf>,
        command: impl Into<String>,
        output: impl Into<String>,
    ) -> Self {
        Self::new(path, command, VerificationOutcome::Error, output)
    }

    /// A check cancelled before it could report.
    pub fn cancelled(
        path: impl Into<Utf8PathBuf>,
        command: impl Into<String>,
        output: impl Into<String>,
    ) -> Self {
        Self::new(path, command, VerificationOutcome::Cancelled, output)
    }

    /// Set the verifier identity (R2 freshness basis).
    pub fn with_verifier(mut self, verifier: impl Into<String>) -> Self {
        self.verifier = verifier.into();
        self
    }

    /// Set the checked scope (R2 freshness basis).
    pub fn with_scope(mut self, scope: impl Into<String>) -> Self {
        self.scope = scope.into();
        self
    }

    /// Set the blake3 content fingerprint of the checked bytes (R2 freshness basis).
    pub fn with_content_fingerprint(mut self, fingerprint: impl Into<String>) -> Self {
        self.content_fingerprint = fingerprint.into();
        self
    }

    /// Set the workspace generation the check ran against (R2 freshness basis).
    pub fn with_generation(mut self, generation: impl Into<String>) -> Self {
        self.generation = generation.into();
        self
    }

    /// Override the check timestamp (defaults to construction time).
    pub fn with_checked_at(mut self, checked_at: OffsetDateTime) -> Self {
        self.checked_at = Some(checked_at);
        self
    }

    /// Set the measured check duration.
    pub fn with_duration_ms(mut self, duration_ms: u64) -> Self {
        self.duration_ms = Some(duration_ms);
        self
    }

    /// Set the spawned process exit code.
    pub fn with_exit_code(mut self, exit_code: i32) -> Self {
        self.exit_code = Some(exit_code);
        self
    }

    /// Set the backing whiteboard event ids (ADR-65 evidence spine).
    pub fn with_evidence_ids(mut self, evidence_ids: Vec<String>) -> Self {
        self.evidence_ids = evidence_ids;
        self
    }

    /// Attach the full harness payload (eval-backed records).
    pub fn with_detail(mut self, detail: EvalResult) -> Self {
        self.detail = Some(detail);
        self
    }

    /// Resolve the outcome for **display only** (transcripts, summaries,
    /// stall-detection counters).
    ///
    /// A present `outcome` wins. A legacy record (`outcome: None`) resolves
    /// through the stored `passed` flag so old rows keep rendering exactly as
    /// written. **This resolution must never count as verification evidence**:
    /// historical rows contain `passed: true` for skipped checks, and no
    /// reclassification can tell them apart — use
    /// [`Self::is_passing_evidence`] for any evidence decision.
    pub fn effective_outcome(&self) -> VerificationOutcome {
        match self.outcome {
            Some(outcome) => outcome,
            None if self.passed => VerificationOutcome::Passed,
            None => VerificationOutcome::Failed,
        }
    }

    /// Display label for [`Self::effective_outcome`] (summary rendering).
    pub fn outcome_label(&self) -> &'static str {
        self.effective_outcome().as_str()
    }

    /// Recompute the mismatch predicate from the raw stored values: true when
    /// both exist and disagree. Constructors set the stored `inconsistent`
    /// flag consistently with this; deserialized rows carry whatever was
    /// recorded, and this method re-derives it either way.
    pub fn computed_inconsistent(&self) -> bool {
        match self.outcome {
            Some(outcome) => self.passed != outcome.is_pass(),
            None => false,
        }
    }

    /// Whether this record may count as fresh passing evidence (ADR-82 §3 R2).
    ///
    /// Deliberately strict: requires `outcome == Passed`, agreement of the raw
    /// values, the current schema version, and the complete freshness basis
    /// (verifier, scope, generation, content fingerprint, explicit
    /// `checked_at`, evidence ids). Anything missing or stale degrades the
    /// record to display-grade. No completion logic consults this yet — slice
    /// 3 ships the data fields only; the opt-in gate (slice 4) is the
    /// consumer.
    pub fn is_passing_evidence(&self) -> bool {
        self.outcome.is_some_and(|outcome| outcome.is_pass())
            && !self.computed_inconsistent()
            && self.schema_version == VERIFICATION_SCHEMA_VERSION
            && !self.verifier.is_empty()
            && !self.scope.is_empty()
            && !self.generation.is_empty()
            && !self.content_fingerprint.is_empty()
            && self.checked_at.is_some()
            && !self.evidence_ids.is_empty()
    }
}

/// Prefix the single-agent loop writes into [`AgentOutput::final_message`] when
/// the model signals it needs user input before continuing (`NeedsUser` arm of
/// the continuation loop). Published so downstream status mapping matches the
/// producer exactly instead of re-typing the prose: the headless `concerto run`
/// interface classifies `Partial` outcomes by this prefix to pick
/// `needs_user` (exit 2).
pub const USER_INPUT_REQUIRED_PREFIX: &str = "User input required:";

/// Prefix the single-agent loop writes into [`AgentOutput::final_message`] when
/// the maximum continuation-round cap is reached. Published for the same reason
/// as [`USER_INPUT_REQUIRED_PREFIX`]: the headless runner maps it to
/// `iteration_cap` (exit 5). The numeric round count is appended by the producer
/// as `(<n>)` — this constant covers only the stable prose prefix.
pub const MAX_CONTINUATION_ROUNDS_PREFIX: &str = "Blocked: reached maximum continuation rounds";

/// Explicit outcome of a single agent run attempt (`AgentLoop::run_once`).
///
/// This replaces the previous "iteration cap = silent success" behavior.
/// Hitting the iteration cap is its own signal (`IterationCapHit`) so the
/// higher-level runner can auto-continue the same session or escalate, never
/// reporting a false `Done`.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum AgentRunExit {
    /// The task completed and, when required, verification passed.
    Done(AgentOutput),
    /// The model indicated it needs user input before it can proceed.
    NeedsUser { reason: String, partial: AgentOutput },
    /// An approval request timed out. The run is PAUSED awaiting the user
    /// (never a denial, never a model retry): `pending` carries the preserved
    /// request so a resume re-attaches to it, and `partial` carries the
    /// progress made so far. The run surfaces as `AwaitingUser`.
    AwaitingApproval { reason: String, pending: PendingApprovalInfo, partial: AgentOutput },
    /// A real blocker stopped progress (e.g. minimum tool calls unmet, or no
    /// file-changing action succeeded).
    Blocked { reason: String, partial: AgentOutput },
    /// The iteration cap was hit without a natural completion. Carries the
    /// partial progress so the runner can continue the same session.
    IterationCapHit { reason: String, partial: AgentOutput },
}

impl AgentOutput {
    /// Compose the authoritative final answer from structured execution data.
    ///
    /// For action-required tasks this is built from real `files_modified`,
    /// `verification`, and (optionally) `final_message` notes — never from
    /// unverified provider prose. For conversational (answer-only) tasks it
    /// returns `final_message`. A separate warning is appended when the runtime
    /// reports incomplete recording; the model's original message is unchanged.
    pub fn summary(&self) -> String {
        self.with_recording_warning(self.execution_summary())
    }

    /// Reply-only presentation still surfaces recording degradation without
    /// injecting a runtime annotation into the model-authored message.
    pub fn reply_summary(&self) -> String {
        self.with_recording_warning(self.final_message.clone())
    }

    fn with_recording_warning(&self, mut summary: String) -> String {
        if let Some(warning) = self.recording_integrity.as_ref().and_then(|health| health.warning())
        {
            summary.push_str("\n\n");
            summary.push_str(&warning);
        }
        summary
    }

    fn execution_summary(&self) -> String {
        let has_execution = !self.files_modified.is_empty()
            || !self.verification.is_empty()
            || !self.tool_events.is_empty();

        if !has_execution {
            return self.final_message.clone();
        }

        let mut s = match self.completion_status {
            AgentCompletionStatus::Completed => String::from("Completed.\n\n"),
            AgentCompletionStatus::Partial => String::from("Partial progress preserved.\n\n"),
            AgentCompletionStatus::AwaitingUser => {
                return self.final_message.clone();
            }
        };
        s.push_str("Files changed:\n");
        for p in &self.files_modified {
            s.push_str(&format!("- {}\n", p));
        }

        if !self.verification.is_empty() {
            s.push_str("\nVerification:\n");
            for v in &self.verification {
                s.push_str(&format!("- {}: {} {}\n", v.path, v.command, v.outcome_label()));
            }
        }

        let notes = self.final_message.trim();
        if !notes.is_empty() {
            s.push_str(&format!("\nNotes:\n{}", notes));
        }

        if let Some(root) = &self.project_root {
            let display_root = root.as_str().strip_prefix(r"\\?\").unwrap_or(root.as_str());
            s.push_str(&format!("\nProject root:\n{display_root}"));
        }

        s
    }
}

/// Coverage measurement from a coverage tool run.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CoverageInfo {
    /// Tool used to collect coverage.
    pub tool: CoverageTool,
    /// Line coverage percentage (0.0 – 100.0).
    pub line_percent: f64,
    /// Function coverage percentage (0.0 – 100.0), if available.
    pub function_percent: Option<f64>,
    /// Branch coverage percentage (0.0 – 100.0), if available.
    pub branch_percent: Option<f64>,
    /// Raw output tail from the coverage tool for debugging.
    pub raw_tail: String,
}

/// Supported coverage collection tools.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub enum CoverageTool {
    LlvmCov,
    Tarpaulin,
    /// Generic fallback for unrecognised tools.
    Other(String),
}

impl fmt::Display for CoverageTool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CoverageTool::LlvmCov => write!(f, "llvm-cov"),
            CoverageTool::Tarpaulin => write!(f, "tarpaulin"),
            CoverageTool::Other(s) => write!(f, "{s}"),
        }
    }
}

/// Result of running a project's test suite after agent completion.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EvalResult {
    pub runner: TestRunner,
    pub exit_code: i32,
    pub passed: bool,
    pub duration_ms: u64,
    pub output_tail: String,
    /// Optional coverage measurement collected alongside the test run.
    #[serde(default)]
    pub coverage: Option<CoverageInfo>,
    /// True when the captured process output was incomplete (a stream was
    /// truncated at the capture limit or a pipe read failed). A passing
    /// prefix cannot certify a run whose later evidence was discarded.
    #[serde(default)]
    pub incomplete: bool,
    /// Where this result came from: the project's detected harness, or the
    /// plain `cargo test` fallback used when no eval config was found.
    #[serde(default)]
    pub provenance: EvalProvenance,
}

/// Provenance of an [`EvalResult`].
///
/// Declared so an unvalidated project is never confused with a properly
/// harnessed one: the coordinator's validation report records whether the
/// result came from the project's own detected runner or from the no-config
/// `cargo test` fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum EvalProvenance {
    /// Ran through the project's detected harness (`cargo`/`npm`/`pytest`/`make`).
    #[default]
    Harness,
    /// No eval config was found; ran a plain `cargo test` fallback.
    Fallback,
}

impl fmt::Display for EvalProvenance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EvalProvenance::Harness => write!(f, "harness"),
            EvalProvenance::Fallback => write!(f, "fallback"),
        }
    }
}

/// Detected test runner for a project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum TestRunner {
    Cargo,
    Npm,
    Pytest,
    Make,
    Unknown(String),
}

impl fmt::Display for TestRunner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TestRunner::Cargo => write!(f, "cargo"),
            TestRunner::Npm => write!(f, "npm"),
            TestRunner::Pytest => write!(f, "pytest"),
            TestRunner::Make => write!(f, "make"),
            TestRunner::Unknown(s) => write!(f, "{s}"),
        }
    }
}

/// Registry of available tools, keyed by tool name.
#[derive(Default)]
pub struct ToolRegistry {
    // Keep provider tool prefixes stable across processes and registration orders.
    tools: std::collections::BTreeMap<String, Box<dyn crate::traits::tool::Tool>>,
}

impl ToolRegistry {
    pub fn register(&mut self, tool: Box<dyn crate::traits::tool::Tool>) {
        self.tools.insert(tool.name().to_string(), tool);
    }

    pub fn get(&self, name: &str) -> Option<&dyn crate::traits::tool::Tool> {
        self.tools.get(name).map(|t| t.as_ref())
    }

    pub fn remove(&mut self, name: &str) {
        self.tools.remove(name);
    }

    /// Remove and return the tool registered under `name`, if any.
    ///
    /// Used by the MCP manager (ADR-43 §4) to unregister a server's tools on
    /// stop without silently clobbering a later registration of the same
    /// name. Unlike [`Self::register`] (which overwrites), this returns the
    /// displaced tool so callers can fail loudly instead.
    pub fn unregister(&mut self, name: &str) -> Option<Box<dyn crate::traits::tool::Tool>> {
        self.tools.remove(name)
    }

    pub fn capability_filter(&self, caps: &CapabilitySet) -> Vec<&dyn crate::traits::tool::Tool> {
        self.tools
            .values()
            .map(|t| t.as_ref())
            .filter(|t| t.capability_requirements().is_subset(caps))
            .collect()
    }

    /// True when at least one registered tool *requires* a capability that
    /// `caps` satisfies.
    ///
    /// Tools with empty capability requirements (LSP tools, MCP bridge) are
    /// offered to every agent but never count here: a capability-free agent
    /// must still get the strict forced-contract treatment rather than an
    /// auto tool choice it did not earn.
    pub fn has_capability_gated_tools(&self, caps: &CapabilitySet) -> bool {
        self.tools.values().any(|t| {
            let required = t.capability_requirements();
            !required.is_empty() && required.is_subset(caps)
        })
    }

    /// Return all registered tools as [`ToolDefinition`]s for passing to an LLM.
    pub fn all_tool_definitions(&self) -> Vec<ToolDefinition> {
        self.tools
            .values()
            .map(|t| ToolDefinition {
                name: t.name().to_string(),
                description: t.description().to_string(),
                parameters: t.input_schema(),
            })
            .collect()
    }
}

// ---- ProjectId --------------------------------------------------------------

/// Project identity — blake3 hash of the canonicalised project directory.
///
/// `project_id = blake3(canonicalize(project_dir))` is computed once at
/// startup by `ProjectIdHelper` and reused across every module that
/// needs project-scoped storage. The newtype prevents accidental mixing
/// of project IDs with raw strings.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProjectId(pub String);

impl ProjectId {
    /// Git repos: blake3 of the default remote URL (stable across clones/moves).
    /// Non-git directories: blake3 of the canonicalized absolute path.
    pub fn resolve(project_dir: &Path) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        {
            use gix::discover;
            if let Ok(repo) = discover(project_dir) {
                if let Some(Ok(remote)) = repo.find_default_remote(gix::remote::Direction::Fetch) {
                    if let Some(url_ref) = remote.url(gix::remote::Direction::Fetch) {
                        let bstring = url_ref.to_bstring();
                        return Self(blake3::hash(bstring.as_ref()).to_hex().to_string());
                    }
                }
            }
        }
        // Fallback: canonicalize path and hash it
        let canonical = project_dir.canonicalize().unwrap_or_else(|_| project_dir.to_path_buf());
        Self(blake3::hash(canonical.to_string_lossy().as_bytes()).to_hex().to_string())
    }
}

impl std::fmt::Display for ProjectId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

// ---- Phase 5: structured agent output types ---------------------------------

/// Structured architecture plan produced by the design stage.
///
/// All `Vec` fields default to empty when absent so a partial-but-valid JSON
/// response from the LLM does not needlessly cause a retry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesignDoc {
    #[serde(default)]
    pub goals: Vec<String>,
    #[serde(default)]
    pub constraints: Vec<String>,
    #[serde(default)]
    pub proposed_files: Vec<Utf8PathBuf>,
    pub interface_sketch: String,
    #[serde(default)]
    pub risks: Vec<String>,
}

/// Structured output mode for a config-driven agent (ADR-35 follow-up).
///
/// `Freeform` (the default) keeps the historical free-text result semantics;
/// `DesignDoc` routes the agent through the typed `submit_design_doc`
/// submission contract (audit H-01) so the accepted design document is
/// validated field-by-field and surfaced as canonical JSON. `ResearchReport`
/// and `ReviewReport` generalize the same typed submission machinery to the
/// researcher and reviewer stages (ADR-35 phase 4 — those agents are now
/// config-driven seeds backed by the generic specialist).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputMode {
    /// Unstructured text output (historical behavior).
    #[default]
    Freeform,
    /// Structured DesignDoc output via the `submit_design_doc` tool.
    DesignDoc,
    /// Structured research output via the `submit_research_report` tool.
    ResearchReport,
    /// Structured review output via the `submit_review_report` tool.
    ReviewReport,
}

/// Canonical typed input for the `submit_design_doc` submission contract.
///
/// The provider-facing JSON schema is generated from this exact type via
/// `schemars::schema_for!` — there is no hand-maintained duplicate. The
/// `files`/`interface` serde aliases accept the legacy field names the
/// previous hand-built schema exposed, so models that learned the old
/// contract still submit successfully.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SubmitDesignDocInput {
    #[serde(default)]
    pub goals: Vec<String>,
    #[serde(default)]
    pub constraints: Vec<String>,
    #[serde(default, alias = "files")]
    #[schemars(with = "Vec<String>")]
    pub proposed_files: Vec<Utf8PathBuf>,
    #[serde(alias = "interface")]
    pub interface_sketch: String,
    #[serde(default)]
    pub risks: Vec<String>,
}

impl From<SubmitDesignDocInput> for DesignDoc {
    /// Adopt an accepted submission as the persisted design document. The
    /// coordinator's existing snapshot path keeps working because the agent
    /// surfaces this exact document as its canonical JSON summary.
    fn from(input: SubmitDesignDocInput) -> Self {
        Self {
            goals: input.goals,
            constraints: input.constraints,
            proposed_files: input.proposed_files,
            interface_sketch: input.interface_sketch,
            risks: input.risks,
        }
    }
}

/// Structured research output by the research stage.
///
/// All `Vec` fields default to empty when absent so a partial-but-valid JSON
/// response from the LLM does not needlessly cause a retry. `JsonSchema` is
/// derived so the provider-facing `submit_research_report` schema is
/// generated from this exact type (single source of truth, audit H-01).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ResearchReport {
    #[serde(default)]
    #[schemars(with = "Vec<String>")]
    pub relevant_files: Vec<Utf8PathBuf>,
    #[serde(default)]
    pub code_snippets: Vec<CodeSnippet>,
    #[serde(default)]
    pub facts: Vec<String>,
    #[serde(default)]
    pub unknowns: Vec<String>,
}

/// A code snippet with file path and line range.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CodeSnippet {
    #[schemars(with = "String")]
    pub file: Utf8PathBuf,
    /// Declared as `[u32; 2]` for schema purposes: schemars renders the Rust
    /// tuple `(u32, u32)` as a draft-2020-12 `prefixItems` tuple, which Google
    /// Gemini rejects (`INVALID_ARGUMENT` on unknown name), while a sized
    /// array emits `items` + `minItems`/`maxItems` — accepted by every
    /// provider. Serde serializes tuples and sized arrays identically, so the
    /// wire contract (`[start, end]`) is unchanged.
    #[schemars(with = "[u32; 2]")]
    pub lines: (u32, u32),
    pub content: String,
}

/// Structured review output by the review stage.
///
/// All `Vec` fields default to empty when absent so a partial-but-valid JSON
/// response from the LLM does not needlessly cause a retry. `JsonSchema` is
/// derived so the provider-facing `submit_review_report` schema is generated
/// from this exact type (single source of truth, audit H-01).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReviewReport {
    pub verdict: ReviewVerdict,
    #[serde(default)]
    pub issues: Vec<Issue>,
    #[serde(default)]
    pub suggestions: Vec<String>,
}

/// Review verdict — pass, fail, or needs revision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[non_exhaustive]
pub enum ReviewVerdict {
    Pass,
    Fail,
    NeedsRevision,
}

/// A single issue found during review.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Issue {
    pub severity: Severity,
    #[schemars(with = "Option<String>")]
    pub file: Option<Utf8PathBuf>,
    pub line: Option<u32>,
    pub description: String,
}

/// Severity level for review issues.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[non_exhaustive]
pub enum Severity {
    Critical,
    Major,
    Minor,
    Info,
}

// ---- Phase 5: SubTask -------------------------------------------------------

/// Status of a subtask in the task graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum SubTaskStatus {
    /// Declared but not yet dispatched: a coordinator `declare_obligations`
    /// decision created obligation-bearing work that no specialist has taken
    /// up. Open (blocks completion like any unfinished work) but never
    /// auto-dispatched by the graph loop — only an explicit `call_specialist`
    /// adoption (by `task_id`) or an `update_obligations` release to
    /// `Pending` moves it toward execution.
    Declared,
    Pending,
    Blocked,
    Running,
    AwaitingReview,
    NeedsRevision,
    Completed,
    Failed,
}

impl SubTaskStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Declared => "declared",
            Self::Pending => "pending",
            Self::Blocked => "blocked",
            Self::Running => "running",
            Self::AwaitingReview => "awaiting_review",
            Self::NeedsRevision => "needs_revision",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    /// Parse a status name. An unrecognized name still resolves to
    /// [`Self::Pending`] (W9: fail toward the armed guards rather than
    /// fabricating a terminal state) — but never silently: the unknown
    /// string is logged at WARN so a corrupt/renamed status is diagnosable.
    pub fn from_name(s: &str) -> Self {
        match s {
            "declared" => Self::Declared,
            // Explicit arm: `"pending"` is a real name and must not be
            // logged as unknown by the fallback below.
            "pending" => Self::Pending,
            "blocked" => Self::Blocked,
            "running" => Self::Running,
            "awaiting_review" => Self::AwaitingReview,
            "needs_revision" => Self::NeedsRevision,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            unknown => {
                tracing::warn!(
                    status = unknown,
                    "unknown SubTaskStatus name; defaulting to Pending"
                );
                Self::Pending
            }
        }
    }
}

/// A single work unit in the multi-agent task graph.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubTask {
    pub id: TaskId,
    pub parent_id: Option<TaskId>,
    pub session_id: Ulid,
    pub role: AgentId,
    pub description: String,
    pub status: SubTaskStatus,
    pub dependencies: Vec<TaskId>,
    pub deliverable: Option<String>,
    pub created_at: OffsetDateTime,
    pub completed_at: Option<OffsetDateTime>,
}

impl SubTask {
    pub fn new(session_id: Ulid, role: AgentId, description: impl Into<String>) -> Self {
        Self {
            id: TaskId::new(),
            parent_id: None,
            session_id,
            role,
            description: description.into(),
            status: SubTaskStatus::Pending,
            dependencies: Vec::new(),
            deliverable: None,
            created_at: OffsetDateTime::now_utc(),
            completed_at: None,
        }
    }
}

// ---- Phase 5: AgentRunResult ------------------------------------------------

/// Outcome of a single agent run.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub enum AgentOutcome {
    Success,
    NeedsRevision { reason: String },
    Failed { error: String },
    Blocked { on: Vec<TaskId> },
}

/// Result of running a single specialist agent on a subtask.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRunResult {
    /// Runtime-observed canonical checks. Missing on legacy checkpoints.
    /// A transported record is evidence only after current-state validation.
    #[serde(default)]
    pub verification: Vec<VerificationSummary>,
    pub task_id: TaskId,
    pub role: AgentId,
    pub outcome: AgentOutcome,
    pub summary: String,
    pub files_modified: Vec<Utf8PathBuf>,
    pub tool_call_count: u32,
    pub cost_usd: f64,
    pub latency_ms: u64,
    /// Provider name used for this run (e.g., "openai", "anthropic").
    pub provider: String,
    /// Exact model id used for this specialist run.
    #[serde(default)]
    pub model: String,
    /// Estimated input tokens consumed.
    pub tokens_in: u64,
    /// Estimated output tokens produced.
    pub tokens_out: u64,
}

// ---- Phase 5: AgentContext --------------------------------------------------

/// In-process specialist conversation history (H39b).
///
/// `seed` holds prior completed turns restored from an agent-scoped store
/// before a run; it is prompt context only and is never written back.
/// `produced` collects the completed turns this run actually created, so a
/// caller can persist exactly the delta after the run. Restored turns are
/// therefore never duplicated into the agent stream, and root conversation
/// `messages` are never touched.
///
/// `produced` is run-local: it starts empty even when `seed` is non-empty and
/// is shared through a clone (the runner keeps a handle while the agent owns
/// the cloned context).
#[derive(Debug, Clone, Default)]
pub struct AgentHistory {
    seed: Vec<Message>,
    produced: Arc<Mutex<Vec<Message>>>,
    usage: Arc<Mutex<AgentRunUsage>>,
}

/// Usage accumulated by completed provider requests during one in-process
/// specialist run.
///
/// The history object is shared by every clone of the run's `AgentContext`,
/// so the agent can keep incrementing usage while `AgentRunner` reads the same
/// accumulator after the run, including when the agent returns an error. Cost
/// is accumulated per completed request (using the provider's own pricing), so
/// a later provider failure never refunds the tokens already consumed.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AgentRunUsage {
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub cost_usd: f64,
    pub measured_requests: u32,
}

/// Maximum number of restored messages kept in an in-process agent prompt seed.
///
/// This bounds prompt growth only: the agent-scoped session stream
/// (`agent_messages`) still accumulates every completed turn. Trimming the
/// seed keeps a long-lived specialist from growing its prompt without bound
/// while preserving the most recent turns that matter for continuity.
pub const MAX_AGENT_HISTORY_MESSAGES: usize = 512;

/// Bound a restored agent history seed to the most recent
/// [`MAX_AGENT_HISTORY_MESSAGES`] messages.
///
/// Over the cap, the oldest messages are discarded first, then leading
/// `Role::Tool` messages are dropped so the kept window never begins with an
/// orphaned tool result. Assistant tool calls and their results that lie
/// wholly inside the kept window are preserved in order. At or below the cap
/// this is a no-op (the seed is returned unchanged, including any leading
/// tool message an explicit test supplied).
///
/// This bounds prompt growth, not persisted database rows.
pub fn bound_agent_history_seed(mut seed: Vec<Message>) -> Vec<Message> {
    if seed.len() <= MAX_AGENT_HISTORY_MESSAGES {
        return seed;
    }
    seed.drain(..seed.len() - MAX_AGENT_HISTORY_MESSAGES);
    let leading_tool_messages =
        seed.iter().take_while(|message| message.role == Role::Tool).count();
    if leading_tool_messages > 0 {
        seed.drain(..leading_tool_messages);
    }
    seed
}

impl AgentHistory {
    /// Build history with restored prior turns as prompt context, bounded to
    /// [`MAX_AGENT_HISTORY_MESSAGES`].
    pub fn with_seed(seed: Vec<Message>) -> Self {
        Self::with_seed_bounded(seed)
    }

    /// Build history with a restored seed bounded to
    /// [`MAX_AGENT_HISTORY_MESSAGES`] messages.
    ///
    /// See [`bound_agent_history_seed`] for the trimming rules. The bound is
    /// prompt-only; persisted agent history continues to accumulate.
    pub fn with_seed_bounded(seed: Vec<Message>) -> Self {
        Self {
            seed: bound_agent_history_seed(seed),
            produced: Arc::new(Mutex::new(Vec::new())),
            usage: Arc::new(Mutex::new(AgentRunUsage::default())),
        }
    }

    /// Restored prior turns, in stream order.
    pub fn seeded(&self) -> &[Message] {
        &self.seed
    }

    /// Append `messages[recorded_len..]` to the produced turns and advance
    /// `recorded_len` to `messages.len()`.
    ///
    /// `recorded_len` is an index into the same `messages` vector, so callers
    /// start it after any restored seed to avoid re-recording those turns.
    /// Lock poisoning is tolerated: a panic elsewhere must not lose an
    /// already-completed turn or abort the run.
    pub fn record_from(&self, messages: &[Message], recorded_len: &mut usize) {
        let start = (*recorded_len).min(messages.len());
        if start < messages.len() {
            let delta = &messages[start..];
            match self.produced.lock() {
                Ok(mut produced) => produced.extend_from_slice(delta),
                Err(poisoned) => poisoned.into_inner().extend_from_slice(delta),
            }
        }
        *recorded_len = messages.len();
    }

    /// Clone of the completed turns produced by this run (never the seed).
    pub fn produced(&self) -> Vec<Message> {
        match self.produced.lock() {
            Ok(produced) => produced.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Record one completed provider request's measured/estimated usage and
    /// its provider-priced cost. Called as each turn completes so a later
    /// provider error cannot refund tokens already consumed.
    pub fn record_usage(&self, tokens_in: u64, tokens_out: u64, cost_usd: f64) {
        let update = |usage: &mut AgentRunUsage| {
            usage.tokens_in = usage.tokens_in.saturating_add(tokens_in);
            usage.tokens_out = usage.tokens_out.saturating_add(tokens_out);
            usage.cost_usd += cost_usd;
            usage.measured_requests = usage.measured_requests.saturating_add(1);
        };
        match self.usage.lock() {
            Ok(mut usage) => update(&mut usage),
            Err(poisoned) => update(&mut poisoned.into_inner()),
        }
    }

    /// Usage accumulated by completed provider requests in this run. A clone
    /// shares the underlying accumulator with the agent's context.
    pub fn usage(&self) -> AgentRunUsage {
        match self.usage.lock() {
            Ok(usage) => *usage,
            Err(poisoned) => *poisoned.into_inner(),
        }
    }
}

/// Context passed to an expert agent when it runs.
#[derive(Debug, Clone)]
pub struct AgentContext {
    pub session: SessionContext,
    pub parent_task: Option<AgentTask>,
    pub working_memory: crate::memory::WorkingMemorySnapshot,
    /// Evidence-bearing recalled chunks for the multi-agent prompt path.
    ///
    /// H11/H13: the single-agent path recalls evidence-bearing items
    /// (`MemoryStore::retrieve_with_evidence` → `EvidentChunk`: source,
    /// status, why) and so does this field — the coordinator population site
    /// calls the same evidence-bearing recall, so multi-agent prompts carry
    /// the same source/status attribution as the single-agent path (rendered
    /// through `format_evident_memory`).
    pub retrieved_chunks: Vec<crate::memory::EvidentChunk>,
    pub previous_results: Vec<AgentRunResult>,
    pub budget_remaining_usd: Option<f64>,
    /// Files that the plan expects to exist after this agent completes.
    /// The agent runner checks these after execution and rejects premature
    /// completion if required artifacts are missing.
    pub expected_artifacts: Vec<Utf8PathBuf>,
    /// ADR-64 §6: task-specific workspace capsule preloaded into agent
    /// prompts so agents never re-read files merely to confirm existence.
    /// `None` when the timeline projection is unavailable or the feature is
    /// disabled; `Some` at dispatch time when the coordinator builds it.
    pub workspace_capsule: Option<WorkspaceCapsule>,
    /// ADR-65 §2: the pre-planning workspace snapshot digest (generation id,
    /// totals, top-level tree). `None` when the readiness barrier produced no
    /// snapshot (e.g. readability or fail-soft); `Some` at dispatch time so
    /// every agent starts grounded in the deterministic inventory.
    pub workspace_snapshot_digest: Option<String>,
    /// ADR-82 §2: the cached per-run environment-manifest summary ("what can
    /// this run do" — backend, sandbox, tool set, persistence, restore
    /// ceilings). `None` when no manifest was collected for the run; `Some`
    /// at dispatch time beside the snapshot digest. Descriptive only — agents
    /// read it as context, and no gate ever consults it.
    pub environment_manifest_digest: Option<String>,
    /// ADR-65 §3: the content-addressed workspace `generation` (see
    /// `WorkspaceSnapshotRecord::generation`) at dispatch time, attached by the
    /// coordinator so tool-executed evidence facts record the generation the
    /// tool ran against. `None` when no snapshot barrier produced one.
    pub workspace_generation: Option<String>,
    /// ADR-65 §3: the multi-agent run identifier (`CheckpointScope::run_id`)
    /// the current dispatch belongs to, attached by the coordinator so facts
    /// are attributable to a run — **never inferred**: `None` when the caller
    /// has no run concept (single-agent loop).
    pub run_id: Option<String>,
    /// H39b: specialist conversation history for this dispatch.
    ///
    /// Restored prior turns are prompt context only; new completed turns are
    /// recorded here for the caller to persist to the agent-scoped stream.
    /// Neither direction touches the root conversation history.
    pub agent_history: AgentHistory,
}

impl AgentContext {
    pub fn new(session: SessionContext) -> Self {
        let session_id = session.session_id;
        Self {
            session,
            parent_task: None,
            working_memory: crate::memory::WorkingMemorySnapshot {
                id: Ulid::new(),
                session_id,
                decisions: Vec::new(),
                task_tree: Vec::new(),
                created_at: OffsetDateTime::now_utc(),
            },
            retrieved_chunks: Vec::new(),
            previous_results: Vec::new(),
            budget_remaining_usd: None,
            expected_artifacts: Vec::new(),
            workspace_capsule: None,
            workspace_snapshot_digest: None,
            environment_manifest_digest: None,
            workspace_generation: None,
            run_id: None,
            agent_history: AgentHistory::default(),
        }
    }
}

// ---- Phase 5: WorkspaceCapsule (ADR-64 §6) ----------------------------------

/// A file known to the workspace — either written via the write gate (timeline
/// `WroteFile` / `WroteFilesFromPath`) or modified by a completed dependency.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapsuleFileEntry {
    /// Absolute or workspace-relative path.
    pub path: String,
    /// blake3 content hex from the timeline or pre-image cache.
    pub content_hash: String,
    /// Whiteboard gate sequence at which this file was last observed.
    pub last_modified_gate_seq: u64,
}

/// A pending (not-yet-completed) task in the execution graph.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapsulePendingTask {
    /// The task's stable identifier.
    pub task_id: String,
    /// Human-readable description of the work.
    pub description: String,
    /// Task IDs this task depends on.
    pub dependencies: Vec<String>,
}

/// A task-specific workspace capsule: the bounded, typed context packet that
/// preloads file metadata from the timeline so agents never re-read files
/// merely to confirm existence.
///
/// Built by the orchestrator's [`capsule::build_capsule`] and serialized
/// into agent prompts by [`capsule::format_capsule`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceCapsule {
    /// Files known to exist (from timeline `WroteFile` + `WroteFilesFromPath`
    /// events).
    pub known_files: Vec<CapsuleFileEntry>,
    /// Files modified earlier in this run by completed dependency tasks.
    pub modified_files: Vec<CapsuleFileEntry>,
    /// Pending work not yet done (from the task graph).
    pub pending_work: Vec<CapsulePendingTask>,
    /// Expected outputs for this specific task.
    pub expected_outputs: Vec<String>,
}

impl WorkspaceCapsule {
    /// True when the capsule carries no information beyond the expected outputs.
    pub fn is_empty(&self) -> bool {
        self.known_files.is_empty()
            && self.modified_files.is_empty()
            && self.pending_work.is_empty()
            && self.expected_outputs.is_empty()
    }
}

// ---- Phase 5: RoutingProfile ------------------------------------------------

/// Compatibility and cost profile for a configured provider/model pair.
///
/// Model-level metadata used for per-agent routing decisions. Extended in Phase
/// 1 with context window, tool-calling support, and local/remote distinction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutingProfile {
    /// Stable ID of the provider configuration that owns this model.
    #[serde(default)]
    pub provider_config_id: String,
    pub provider: String,
    pub model: String,
    pub cost_per_1k_tokens: f64,
    pub avg_latency_ms: u64,
    /// Maximum context window size in tokens.
    #[serde(default)]
    pub context_window: u32,
    /// Whether the model supports tool/function calling.
    #[serde(default)]
    pub supports_tool_calling: bool,
    /// Optional custom API base URL (e.g. for self-hosted endpoints).
    #[serde(default)]
    pub base_url: Option<String>,
    /// Optional human-readable description.
    #[serde(default)]
    pub description: Option<String>,
}

impl RoutingProfile {
    /// Returns `true` if this profile points to a local model
    /// (Ollama or custom base URL).
    pub fn is_local(&self) -> bool {
        self.provider == "ollama" || self.base_url.is_some()
    }
}

// ---- Phase 8: Cost attribution -----------------------------------------------

/// Cost information for a single LLM provider call, attached to traces
/// and observable via the OTEL/Langfuse exporters.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostInfo {
    pub total_usd: f64,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub provider: String,
    pub model: String,
}

// ---- Phase 8: Eval types -----------------------------------------------------

/// A single benchmark task — a project snapshot with expected outcomes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalTask {
    pub id: Ulid,
    pub description: String,
    pub project_snapshot_path: Utf8PathBuf,
    pub expected_outcomes: Vec<EvalOutcome>,
}

/// Expected outcomes for an eval task.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalOutcome {
    pub files_changed: Vec<Utf8PathBuf>,
    pub tests_pass: bool,
    pub min_patterns: Vec<String>,
    pub max_patterns: Vec<String>,
}

/// Result of running a single benchmark task.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkResult {
    /// Legacy subtotal fields below are incomplete when telemetry says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<crate::provider_call::ProviderCallSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Ulid>,
    pub task_id: Ulid,
    pub task_description: String,
    pub completed: bool,
    pub interventions: u32,
    pub total_tokens: u64,
    pub total_cost_usd: f64,
    pub time_to_complete_ms: u64,
    pub tests_passing_after: bool,
    pub files_correctly_modified: f32,
    pub agent_outcome: String,
}

/// Metrics tracked for regression detection during benchmarks.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum BenchmarkMetric {
    PassRate,
    AvgLatencyMs,
    AvgCostUsd,
    AvgTokens,
    AvgInterventions,
}

impl BenchmarkMetric {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PassRate => "pass_rate",
            Self::AvgLatencyMs => "avg_latency_ms",
            Self::AvgCostUsd => "avg_cost_usd",
            Self::AvgTokens => "avg_tokens",
            Self::AvgInterventions => "avg_interventions",
        }
    }
}

/// Aggregate report from running a benchmark suite.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<serde_json::Value>,
    pub task_count: usize,
    pub pass_rate: f64,
    pub avg_latency_ms: u64,
    pub avg_cost_usd: f64,
    pub avg_tokens: u64,
    pub avg_interventions: f32,
    pub individual_results: Vec<BenchmarkResult>,
}

// ---- ModelInfo ---------------------------------------------------------------

/// Information about an LLM model returned by a provider's model listing API.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    /// Unique model identifier (e.g. "gpt-4o", "claude-3-opus-20240229").
    pub id: String,
    /// Human-readable display name, if available.
    pub name: Option<String>,
    /// Entity that owns/publishes the model, if available.
    pub owned_by: Option<String>,
    /// Tool-calling capability **as advertised by the provider's listing
    /// API** (ADR-66 §3 precedence level 2 / ADR-75), when the provider
    /// publishes such metadata (e.g. Ollama's `capabilities` array containing
    /// `"tools"`). `None` when the provider does not advertise capability
    /// flags; resolution then falls through the last-resort name heuristic to
    /// the optimistic provider default (see `concerto-providers::capability`).
    /// Advertised metadata is always believed over a model-name guess.
    #[serde(default)]
    pub supports_tool_calling: Option<bool>,
}

impl ModelInfo {
    /// A bare model entry carrying only its id — no display metadata and no
    /// advertised capability. Useful where a caller has an id but no listing
    /// metadata; capability resolution then falls through to the last-resort
    /// heuristic and the optimistic provider default.
    pub fn from_id(id: impl Into<String>) -> Self {
        Self { id: id.into(), name: None, owned_by: None, supports_tool_calling: None }
    }
}

impl From<&str> for ModelInfo {
    fn from(id: &str) -> Self {
        Self::from_id(id)
    }
}

impl From<String> for ModelInfo {
    fn from(id: String) -> Self {
        Self::from_id(id)
    }
}

// ---- Phase 8: SandboxProfile --------------------------------------------------

/// Sandbox isolation level for tool execution.
///
/// [`SandboxProfile::Containerized`] is enforced (ADR-72): it is admitted only
/// when a container runtime (docker/podman) is detected, the action carries a
/// container-routable plan, **and** its command facts assert
/// [`CommandRouting::Containerized`]; it is refused otherwise (fail-closed).
/// [`SandboxProfile::ReadOnlyFs`] and [`SandboxProfile::NetworkIsolated`] remain
/// stubs and are rejected by the policy engine until implemented.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum SandboxProfile {
    /// No sandboxing — tools run as the invoking user.
    None,
    /// Filesystem writes are denied (reads allowed). **Not implemented.**
    ReadOnlyFs,
    /// Network operations are denied (shell/http tools blocked). **Not implemented.**
    NetworkIsolated,
    /// OS-level container isolation (ADR-72). Admitted only when a runtime is
    /// detected and the action has a container-routable plan.
    Containerized,
}

impl SandboxProfile {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ReadOnlyFs => "read_only_fs",
            Self::NetworkIsolated => "network_isolated",
            Self::Containerized => "containerized",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_budget_new_sets_available() {
        let budget = TokenBudget::new(1000, 200);
        assert_eq!(budget.capacity, 1000);
        assert_eq!(budget.reserved_for_response, 200);
        assert_eq!(budget.available, 800);
    }

    #[test]
    fn completion_chunk_keepalive_is_non_terminal_liveness_marker() {
        // ADR-53 §4: the keepalive must be a no-op, non-terminal chunk so
        // downstream collectors treat it as a liveness marker, not a delta.
        let chunk = CompletionChunk::keepalive();
        assert!(chunk.delta.is_empty(), "keepalive carries no delta");
        assert!(!chunk.is_final, "keepalive must not terminate the stream");
        assert!(chunk.reasoning.is_none());
        assert!(chunk.tool_call.is_none());
        assert!(chunk.usage.is_none());
    }

    #[test]
    fn token_budget_reserve_reduces_available() {
        let mut budget = TokenBudget::new(1000, 200);
        budget.reserve(300).unwrap();
        assert_eq!(budget.available, 500);
    }

    #[test]
    fn token_budget_reserve_overflow_returns_error() {
        let mut budget = TokenBudget::new(100, 50);
        let result = budget.reserve(100);
        assert!(matches!(result, Err(ProviderError::ContextOverflow { .. })));
    }

    #[test]
    fn agent_stage_serde_normalizes_lowercase_and_round_trips() {
        // Mixed-case input is normalized to the canonical lowercase form.
        let stage: AgentStage = serde_json::from_str(r#""Review""#).unwrap();
        assert!(stage.is_review());
        assert_eq!(stage.as_str(), AgentStage::REVIEW);
        assert_eq!(stage.to_string(), "review");

        // Unknown stages stay freeform strings (ADR-35 open stage tags).
        let freeform: AgentStage = serde_json::from_str(r#""documentation""#).unwrap();
        assert!(!freeform.is_known());
        assert_eq!(freeform.as_str(), "documentation");

        // Serialization round-trip preserves the canonical form.
        let encoded = serde_json::to_string(&stage).unwrap();
        assert_eq!(encoded, r#""review""#);
        let decoded: AgentStage = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, stage);
    }

    #[test]
    fn capability_set_filesystem() {
        let caps = CapabilitySet::filesystem(vec!["**".into()], true);
        assert!(caps.requirements[0].contains("filesystem"));
        assert!(caps.requirements[0].contains("write=true"));
    }

    #[test]
    fn capability_set_shell() {
        let caps = CapabilitySet::shell(vec!["echo.*".into()], "/tmp".into());
        assert!(caps.requirements[0].contains("shell"));
        assert!(caps.requirements[0].contains("cwd=/tmp"));
    }

    #[test]
    fn capability_set_subset_and_superset() {
        let a = CapabilitySet::default().with_requirement("x").with_requirement("y");
        let b = CapabilitySet::default().with_requirement("x");
        assert!(b.is_subset(&a));
        assert!(a.is_superset(&b));
        assert!(!a.is_subset(&b));
    }

    #[test]
    fn filesystem_scope_classify() {
        let project = Path::new("/home/user/project");
        assert_eq!(FilesystemScope::classify_for(None, project), FilesystemScope::Unknown);
        assert_eq!(
            FilesystemScope::classify_for(Some(project), project),
            FilesystemScope::ProjectOnly
        );
        assert_eq!(
            FilesystemScope::classify_for(Some(Path::new("/outside")), project),
            FilesystemScope::Anywhere
        );
    }

    #[test]
    fn destructive_classify_commands() {
        assert_eq!(DestructiveClass::classify_command("rm -rf /"), DestructiveClass::Destructive);
        assert_eq!(
            DestructiveClass::classify_command("dd if=/dev/zero of=/dev/sda"),
            DestructiveClass::Destructive
        );
        assert_eq!(
            DestructiveClass::classify_command("mv file1 file2"),
            DestructiveClass::Modifying
        );
        assert_eq!(
            DestructiveClass::classify_command("echo hello"),
            DestructiveClass::NonDestructive
        );
    }

    #[test]
    fn code_category_classify_paths() {
        assert_eq!(CodeCategory::classify("src/tests/test_auth.rs"), CodeCategory::Test);
        assert_eq!(CodeCategory::classify("src/auth/login.rs"), CodeCategory::Auth);
        assert_eq!(CodeCategory::classify("db/migrations/001_init.sql"), CodeCategory::Migration);
        assert_eq!(CodeCategory::classify("config/app.toml"), CodeCategory::Config);
        assert_eq!(CodeCategory::classify("src/main.rs"), CodeCategory::Other);
    }

    #[test]
    fn system_prompt_for_execute_is_build() {
        assert_eq!(
            system_prompt_for(crate::intent::RequestedOutcome::Execute),
            SYSTEM_PROMPT_BUILD
        );
    }

    /// The build prompt must teach weak models the exact tool-call wire
    /// format: JSON function calls with the real advertised field names
    /// (`filesystem.operation/path/content`, `shell.command/cwd`) and a
    /// concrete example per operation family. A wrong field name here would
    /// teach models to hallucinate exactly the keys the tool-call guard has
    /// to repair (see `crates/providers/src/adapters/schema_loose.rs`).
    #[test]
    fn system_prompt_build_documents_tool_call_format() {
        let prompt = SYSTEM_PROMPT_BUILD;

        // Format statement + the never-empty rule.
        assert!(prompt.contains("JSON function call"), "{prompt}");
        assert!(
            prompt.contains("never call a tool with empty or missing arguments"),
            "prompt must forbid empty/missing arguments: {prompt}"
        );

        // Concrete examples with the real field names.
        assert!(prompt.contains(r#"{"operation": "read", "path": "src/main.rs"}"#), "{prompt}");
        assert!(prompt.contains(r#"{"operation": "list", "path": "src"}"#), "{prompt}");
        assert!(
            prompt.contains(r#"{"operation": "write", "path": "src/main.rs", "content":"#),
            "a write example with content must be shown: {prompt}"
        );
        assert!(prompt.contains(r#"{"command": "cargo test"}"#), "{prompt}");

        // Real schema vocabulary: the operation enum, and `cwd` — never a
        // made-up `workdir` key.
        assert!(prompt.contains("read, write, delete, exists, list, move, copy"), "{prompt}");
        assert!(prompt.contains("cwd"), "{prompt}");
        assert!(!prompt.contains("workdir"), "shell has no workdir field: {prompt}");
    }

    #[test]
    fn system_prompt_for_plan_is_plan() {
        assert_eq!(system_prompt_for(crate::intent::RequestedOutcome::Plan), SYSTEM_PROMPT_PLAN);
    }

    /// Every run prompt must ask for the working-memory block. `PromptBuilder`
    /// delivers it by substituting `{working_memory}`; a template without the
    /// placeholder silently drops the block, so the active-state +
    /// retrieved-chunks payload never reaches the model on the default
    /// (non `cache_stable_prefix`) assembly path.
    #[test]
    fn system_prompts_carry_the_working_memory_placeholder() {
        for prompt in [SYSTEM_PROMPT_BUILD, SYSTEM_PROMPT_CHAT, SYSTEM_PROMPT_PLAN] {
            assert_eq!(
                prompt.matches("{working_memory}").count(),
                1,
                "exactly one placeholder (zero drops the block, many duplicate it): {prompt}"
            );
            assert!(
                prompt.ends_with("{working_memory}"),
                "placeholder at the tail: an empty block degrades to the bare prompt: {prompt}"
            );
        }
    }

    #[test]
    fn system_prompt_for_conversational_outcomes_is_chat() {
        for outcome in [
            crate::intent::RequestedOutcome::Answer,
            crate::intent::RequestedOutcome::Diagnose,
            crate::intent::RequestedOutcome::Review,
            crate::intent::RequestedOutcome::Verify,
        ] {
            assert_eq!(system_prompt_for(outcome), SYSTEM_PROMPT_CHAT, "{outcome:?}");
        }
    }

    #[test]
    fn agent_task_new_creates_answer_only() {
        let session_id = Ulid::new();
        let task = AgentTask::new(session_id, "do something");
        assert_eq!(task.session_id, session_id);
        assert_eq!(task.execution_mode, TaskExecutionMode::AnswerOnly);
    }

    #[test]
    fn agent_task_new_action_required() {
        let session_id = Ulid::new();
        let task = AgentTask::new_action_required(session_id, "write code");
        assert!(matches!(task.execution_mode, TaskExecutionMode::ActionRequired { .. }));
        assert!(task.is_scoped());
    }

    #[test]
    fn agent_task_new_coordinator_decides() {
        let session_id = Ulid::new();
        let task = AgentTask::new_coordinator_decides(session_id, "hi there");
        assert_eq!(task.execution_mode, TaskExecutionMode::CoordinatorDecides);
    }

    #[test]
    fn execution_mode_guard_predicates() {
        // Only ActionRequired is strict; both CoordinatorDecides and
        // ActionRequired may delegate; AnswerOnly may not.
        assert!(TaskExecutionMode::ACTION_REQUIRED.is_action_required());
        assert!(!TaskExecutionMode::CoordinatorDecides.is_action_required());
        assert!(!TaskExecutionMode::AnswerOnly.is_action_required());

        assert!(TaskExecutionMode::ACTION_REQUIRED.permits_delegation());
        assert!(TaskExecutionMode::CoordinatorDecides.permits_delegation());
        assert!(!TaskExecutionMode::AnswerOnly.permits_delegation());
    }

    #[test]
    fn agent_task_not_scoped_when_long() {
        let session_id = Ulid::new();
        let long_desc = "do this and that and the other thing and more stuff and extra words";
        let task = AgentTask::new(session_id, long_desc);
        assert!(!task.is_scoped());
    }

    #[test]
    fn task_id_display() {
        let tid = TaskId::new();
        let s = tid.to_string();
        assert!(!s.is_empty());
    }

    #[test]
    fn subtask_status_roundtrip() {
        for (name, status) in [
            ("declared", SubTaskStatus::Declared),
            ("pending", SubTaskStatus::Pending),
            ("blocked", SubTaskStatus::Blocked),
            ("running", SubTaskStatus::Running),
            ("awaiting_review", SubTaskStatus::AwaitingReview),
            ("needs_revision", SubTaskStatus::NeedsRevision),
            ("completed", SubTaskStatus::Completed),
            ("failed", SubTaskStatus::Failed),
        ] {
            assert_eq!(status.as_str(), name);
            assert_eq!(SubTaskStatus::from_name(name), status);
        }
        assert_eq!(SubTaskStatus::from_name("unknown"), SubTaskStatus::Pending);
    }

    /// Minimal `tracing::Subscriber` capturing WARN events while a closure
    /// runs under `tracing::subscriber::with_default`, so `from_name`'s
    /// warning can be asserted without a dev-dependency (workspace
    /// precedent: `concerto-config` `schema::tests::WarnSink`,
    /// `concerto-providers` `openai::tests::WarnSink`).
    #[derive(Clone, Default)]
    struct WarnSink {
        warns: std::sync::Arc<std::sync::Mutex<Vec<CapturedWarn>>>,
    }

    /// One captured WARN event: its message plus the structured fields.
    #[derive(Clone, Debug, Default)]
    struct CapturedWarn {
        message: String,
        fields: Vec<(String, String)>,
    }

    impl CapturedWarn {
        fn field(&self, name: &str) -> Option<&str> {
            self.fields.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
        }

        fn push(&mut self, name: &str, rendered: String) {
            if name == "message" {
                self.message = rendered;
            } else {
                self.fields.push((name.to_string(), rendered));
            }
        }
    }

    impl WarnSink {
        fn warns(&self) -> Vec<CapturedWarn> {
            self.warns.lock().unwrap_or_else(|error| error.into_inner()).clone()
        }
    }

    impl tracing::Subscriber for WarnSink {
        fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _attributes: &tracing::span::Attributes<'_>) -> tracing::Id {
            static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            tracing::Id::from_u64(NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
        }

        fn record(&self, _span: &tracing::Id, _values: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _span: &tracing::Id, _follows: &tracing::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            if event.metadata().level() != &tracing::Level::WARN {
                return;
            }
            let mut captured = CapturedWarn::default();
            event.record(&mut captured);
            self.warns.lock().unwrap_or_else(|error| error.into_inner()).push(captured);
        }

        fn enter(&self, _span: &tracing::Id) {}

        fn exit(&self, _span: &tracing::Id) {}
    }

    impl tracing::field::Visit for CapturedWarn {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            // `fmt::Arguments` renders verbatim; a `&str`-backed debug value
            // arrives quoted, so strip the quotes to keep assertions stable.
            let rendered = format!("{value:?}").trim_matches('"').to_string();
            self.push(field.name(), rendered);
        }

        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            self.push(field.name(), value.to_string());
        }
    }

    /// W9: an unknown status name still resolves to `Pending` (fail toward
    /// the armed guards) but is logged at WARN carrying the unknown string —
    /// a fabricated status is never silent.
    #[test]
    fn unknown_subtask_status_name_warns_and_defaults_to_pending() {
        let sink = WarnSink::default();
        let handle = sink.clone();
        let status = tracing::subscriber::with_default(sink, || SubTaskStatus::from_name("paused"));

        assert_eq!(status, SubTaskStatus::Pending, "an unknown name fails toward Pending");
        let warns = handle.warns();
        assert_eq!(warns.len(), 1, "the unknown name must be logged, not silent: {warns:?}");
        assert_eq!(
            warns[0].field("status"),
            Some("paused"),
            "the warning carries the unknown string verbatim"
        );
        assert!(
            warns[0].message.contains("unknown SubTaskStatus name"),
            "the warning explains the default: {}",
            warns[0].message
        );
    }

    /// Negative (one per excluded class): every recognized name parses
    /// without a warning — including `"pending"`, which the fallback used to
    /// swallow, and would otherwise be logged as unknown on every read.
    #[test]
    fn known_subtask_status_names_do_not_warn() {
        for name in [
            "declared",
            "pending",
            "blocked",
            "running",
            "awaiting_review",
            "needs_revision",
            "completed",
            "failed",
        ] {
            let sink = WarnSink::default();
            let handle = sink.clone();
            let parsed = tracing::subscriber::with_default(sink, || SubTaskStatus::from_name(name));

            assert_eq!(parsed.as_str(), name, "{name:?} still round-trips");
            assert!(handle.warns().is_empty(), "known name {name:?} must not warn");
        }
    }

    #[test]
    fn routing_profile_is_local() {
        let local = RoutingProfile {
            provider_config_id: String::new(),
            provider: "ollama".into(),
            model: "llama3".into(),
            cost_per_1k_tokens: 0.0,
            avg_latency_ms: 0,
            context_window: 0,
            supports_tool_calling: false,
            base_url: None,
            description: None,
        };
        assert!(local.is_local());
        let remote = RoutingProfile {
            provider_config_id: String::new(),
            provider: "openai".into(),
            model: "gpt-4o".into(),
            cost_per_1k_tokens: 0.0,
            avg_latency_ms: 0,
            context_window: 0,
            supports_tool_calling: false,
            base_url: None,
            description: None,
        };
        assert!(!remote.is_local());
    }

    #[test]
    fn sandbox_profile_as_str() {
        assert_eq!(SandboxProfile::None.as_str(), "none");
        assert_eq!(SandboxProfile::ReadOnlyFs.as_str(), "read_only_fs");
        assert_eq!(SandboxProfile::NetworkIsolated.as_str(), "network_isolated");
        assert_eq!(SandboxProfile::Containerized.as_str(), "containerized");
    }

    #[test]
    fn coverage_tool_display() {
        assert_eq!(CoverageTool::LlvmCov.to_string(), "llvm-cov");
        assert_eq!(CoverageTool::Tarpaulin.to_string(), "tarpaulin");
        assert_eq!(CoverageTool::Other("custom".into()).to_string(), "custom");
    }

    #[test]
    fn test_runner_display() {
        assert_eq!(TestRunner::Cargo.to_string(), "cargo");
        assert_eq!(TestRunner::Npm.to_string(), "npm");
        assert_eq!(TestRunner::Pytest.to_string(), "pytest");
        assert_eq!(TestRunner::Make.to_string(), "make");
        assert_eq!(TestRunner::Unknown("custom".into()).to_string(), "custom");
    }

    #[test]
    fn benchmark_metric_as_str() {
        assert_eq!(BenchmarkMetric::PassRate.as_str(), "pass_rate");
        assert_eq!(BenchmarkMetric::AvgLatencyMs.as_str(), "avg_latency_ms");
        assert_eq!(BenchmarkMetric::AvgCostUsd.as_str(), "avg_cost_usd");
        assert_eq!(BenchmarkMetric::AvgTokens.as_str(), "avg_tokens");
        assert_eq!(BenchmarkMetric::AvgInterventions.as_str(), "avg_interventions");
    }

    #[test]
    fn agent_output_summary_no_execution() {
        let output = AgentOutput {
            task_id: TaskId::new(),
            session_id: Ulid::new(),
            final_message: "hello".into(),
            files_modified: vec![],
            tool_call_count: 0,
            eval_result: None,
            tool_events: vec![],
            verification: vec![],
            project_root: None,
            completion_status: AgentCompletionStatus::Completed,
            provider_metrics: vec![],
            checkpoint_json: None,
            provider_error_class: None,
            recording_integrity: None,
        };
        assert_eq!(output.summary(), "hello");
    }

    #[test]
    fn agent_output_summary_with_files() {
        let output = AgentOutput {
            task_id: TaskId::new(),
            session_id: Ulid::new(),
            final_message: "done".into(),
            files_modified: vec![Utf8PathBuf::from("src/main.rs")],
            tool_call_count: 1,
            eval_result: None,
            tool_events: vec![],
            verification: vec![],
            project_root: Some(Utf8PathBuf::from("/project")),
            completion_status: AgentCompletionStatus::Completed,
            provider_metrics: vec![],
            checkpoint_json: None,
            provider_error_class: None,
            recording_integrity: None,
        };
        let s = output.summary();
        assert!(s.contains("Completed"));
        assert!(s.contains("src/main.rs"));
        assert!(s.contains("/project"));
    }

    #[test]
    fn role_serialization() {
        let system = serde_json::to_value(Role::System).unwrap();
        assert_eq!(system, serde_json::json!("System"));
        let user = serde_json::to_value(Role::User).unwrap();
        assert_eq!(user, serde_json::json!("User"));
    }

    #[test]
    fn tool_call_roundtrip() {
        let tc = ToolCall {
            id: "call_1".into(),
            name: "test_tool".into(),
            arguments: serde_json::json!({"input": "hello"}),

            ..Default::default()
        };
        let json = serde_json::to_value(&tc).unwrap();
        let back: ToolCall = serde_json::from_value(json).unwrap();
        assert_eq!(back.id, "call_1");
        assert_eq!(back.name, "test_tool");
    }

    /// Legacy persisted `ToolCall` JSON (from before the `thought_signature`
    /// field existed) still deserializes: `#[serde(default)]` fills `None`.
    #[test]
    fn tool_call_legacy_json_deserializes() {
        let json = r#"{"id":"call_1","name":"test_tool","arguments":{"input":"hello"}}"#;
        let tc: ToolCall = serde_json::from_str(json).unwrap();
        assert_eq!(tc.id, "call_1");
        assert_eq!(tc.name, "test_tool");
        assert_eq!(tc.thought_signature, None);
    }

    /// `thought_signature` round-trips when present and is omitted from the
    /// serialized value when `None` (`skip_serializing_if` keeps the wire
    /// shape of signature-less calls identical to legacy output).
    #[test]
    fn tool_call_thought_signature_roundtrip_and_omit() {
        let tc = ToolCall {
            id: "call_1".into(),
            name: "test_tool".into(),
            arguments: serde_json::json!({"input": "hello"}),
            thought_signature: Some("sig-9f2a".into()),
        };
        let json = serde_json::to_value(&tc).unwrap();
        assert_eq!(json["thought_signature"], "sig-9f2a");
        let back: ToolCall = serde_json::from_value(json).unwrap();
        assert_eq!(back.thought_signature.as_deref(), Some("sig-9f2a"));

        let none = ToolCall {
            id: "call_1".into(),
            name: "test_tool".into(),
            arguments: serde_json::json!({"input": "hello"}),
            ..Default::default()
        };
        assert!(
            serde_json::to_value(&none).unwrap().get("thought_signature").is_none(),
            "None must serialize without the thought_signature key"
        );
    }

    #[test]
    fn tool_definition_defaults() {
        let td = ToolDefinition {
            name: "my_tool".into(),
            description: "My tool".into(),
            parameters: serde_json::json!({"type": "object"}),
        };
        assert_eq!(td.name, "my_tool");
        assert_eq!(td.description, "My tool");
    }

    #[test]
    fn session_context_new() {
        let sid = Ulid::new();
        let dir = std::env::current_dir().unwrap();
        let ctx = SessionContext::new(sid, dir.clone());
        assert_eq!(ctx.session_id, sid);
        assert_eq!(ctx.project_dir, dir);
    }

    #[test]
    fn agent_run_exit_variants() {
        let output = AgentOutput {
            task_id: TaskId::new(),
            session_id: Ulid::new(),
            final_message: String::new(),
            files_modified: vec![],
            tool_call_count: 0,
            eval_result: None,
            tool_events: vec![],
            verification: vec![],
            project_root: None,
            completion_status: AgentCompletionStatus::Completed,
            provider_metrics: vec![],
            checkpoint_json: None,
            provider_error_class: None,
            recording_integrity: None,
        };
        match AgentRunExit::Done(output) {
            AgentRunExit::Done(_) => {}
            _ => panic!("expected Done"),
        }
    }

    #[test]
    fn message_default_fields() {
        let msg = Message {
            gemini_replay: None,
            role: Role::User,
            content: "hello".into(),
            tool_calls: None,
            tool_results: None,
            reasoning_content: None,
            tokens_in: None,
            tokens_out: None,
        };
        assert_eq!(msg.role, Role::User);
        assert_eq!(msg.content, "hello");
        assert!(msg.tool_calls.is_none());
        assert!(msg.tool_results.is_none());
        assert!(msg.reasoning_content.is_none());
    }

    #[test]
    fn message_serde_round_trip_with_and_without_reasoning() {
        // Without reasoning (legacy path): field serializes as null.
        let plain = Message {
            gemini_replay: None,
            role: Role::Assistant,
            content: "ok".into(),
            tool_calls: None,
            tool_results: None,
            reasoning_content: None,
            tokens_in: None,
            tokens_out: None,
        };
        let json = serde_json::to_string(&plain).unwrap();
        let back: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(back.reasoning_content, None);
        assert_eq!(back.content, "ok");

        // With reasoning: field round-trips.
        let thinking = Message {
            gemini_replay: None,
            role: Role::Assistant,
            content: "answer".into(),
            tool_calls: None,
            tool_results: None,
            reasoning_content: Some("reason".into()),
            tokens_in: None,
            tokens_out: None,
        };
        let json = serde_json::to_string(&thinking).unwrap();
        assert!(json.contains("\"reasoning_content\":\"reason\""));
        let back: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(back.reasoning_content.as_deref(), Some("reason"));
    }

    #[test]
    fn legacy_json_without_reasoning_field_still_deserializes() {
        // Old stored JSON has no reasoning_content key; `#[serde(default)]`
        // yields None instead of a hard error.
        let legacy = r#"{"role":"Assistant","content":"hi","tool_calls":null,"tool_results":null}"#;
        let msg: Message = serde_json::from_str(legacy).unwrap();
        assert_eq!(msg.content, "hi");
        assert!(msg.reasoning_content.is_none());
    }

    #[test]
    fn message_token_counters_serde_round_trip() {
        // Measured usage persists and round-trips (ADR-48 §4).
        let with_usage = Message {
            gemini_replay: None,
            role: Role::Assistant,
            content: "measured".into(),
            tool_calls: None,
            tool_results: None,
            reasoning_content: None,
            tokens_in: Some(1_234),
            tokens_out: Some(56),
        };
        let json = serde_json::to_string(&with_usage).unwrap();
        let back: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(back.tokens_in, Some(1_234));
        assert_eq!(back.tokens_out, Some(56));

        // `None` must not mean `0`: unknown usage stays distinctly unknown.
        let unknown = Message {
            gemini_replay: None,
            role: Role::User,
            content: "unknown".into(),
            tool_calls: None,
            tool_results: None,
            reasoning_content: None,
            tokens_in: None,
            tokens_out: None,
        };
        let json = serde_json::to_string(&unknown).unwrap();
        let back: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(back.tokens_in, None);
        assert_eq!(back.tokens_out, None);

        // Legacy JSON without the fields deserializes as `None` (serde default),
        // so estimators can still apply the byte heuristic.
        let legacy = r#"{"role":"User","content":"legacy","tool_calls":null,"tool_results":null,"reasoning_content":null}"#;
        let msg: Message = serde_json::from_str(legacy).unwrap();
        assert_eq!(msg.tokens_in, None);
        assert_eq!(msg.tokens_out, None);
    }

    #[test]
    fn completion_usage_serde_round_trip() {
        let usage = CompletionUsage {
            prompt_tokens: Some(10),
            completion_tokens: Some(5),
            ..CompletionUsage::default()
        };
        let json = serde_json::to_string(&usage).unwrap();
        let back: CompletionUsage = serde_json::from_str(&json).unwrap();
        assert_eq!(back, usage);

        // Partial reports (one side absent) stay partial.
        let partial = serde_json::from_str::<CompletionUsage>(
            r#"{"prompt_tokens":7,"completion_tokens":null}"#,
        )
        .unwrap();
        assert_eq!(partial.prompt_tokens, Some(7));
        assert_eq!(partial.completion_tokens, None);
    }

    // ---- Path-shaped structured facts -------------------------------------

    #[test]
    fn strip_url_secrets_removes_userinfo_query_and_fragment() {
        let url = "https://user:sup3rsecret@example.com/a/b?token=abcdef#frag";
        let stripped = strip_url_secrets(url);
        assert_eq!(stripped, "https://example.com/a/b");
        assert!(!stripped.contains("sup3rsecret"), "userinfo must be stripped");
        assert!(!stripped.contains("abcdef"), "query must be stripped");
        assert!(!stripped.contains("frag"), "fragment must be stripped");
    }

    #[test]
    fn strip_url_secrets_leaves_a_plain_path_unchanged() {
        // A filesystem path with no scheme must never be mangled.
        assert_eq!(strip_url_secrets("/proj/src/main.rs"), "/proj/src/main.rs");
        assert_eq!(strip_url_secrets("src/../lib.rs"), "src/../lib.rs");
    }

    #[test]
    fn for_url_records_only_scheme_host_path() {
        let facts = PathPolicyFacts::for_url("request", "https://h/a?secret=xyz#tok");
        assert_eq!(facts.operation, "request");
        assert_eq!(facts.attempted_path.as_deref(), Some("https://h/a"));
        assert!(facts.has_target(), "the URL is the target");
        assert!(facts.resolved_path.is_none(), "a URL is not workspace-resolved");
    }

    // ---- ADR-82 §3 verification outcomes ------------------------------------

    /// Every constructor routes through the single construction path: the new
    /// record always carries `Some(outcome)`, derives
    /// `passed == (outcome == Passed)`, stamps `checked_at`, sets the current
    /// schema version, and records no inconsistency.
    #[test]
    fn verification_constructors_enforce_the_some_outcome_invariant() {
        let cases = [
            (
                VerificationSummary::passed("a.py", "py_compile", "ok"),
                VerificationOutcome::Passed,
                true,
            ),
            (
                VerificationSummary::failed("a.py", "py_compile", "err"),
                VerificationOutcome::Failed,
                false,
            ),
            (
                VerificationSummary::skipped("a.js", "npm test", "skip"),
                VerificationOutcome::Skipped,
                false,
            ),
            (
                VerificationSummary::unavailable("a.rs", "cargo check", "no manifest"),
                VerificationOutcome::Unavailable,
                false,
            ),
            (
                VerificationSummary::error("a.py", "py_compile", "spawn"),
                VerificationOutcome::Error,
                false,
            ),
            (
                VerificationSummary::cancelled("a.py", "py_compile", "cancel"),
                VerificationOutcome::Cancelled,
                false,
            ),
        ];
        for (record, outcome, passed) in cases {
            assert_eq!(record.outcome, Some(outcome), "outcome must be Some from constructors");
            assert_eq!(record.passed, passed, "passed must derive from the outcome");
            assert!(record.checked_at.is_some(), "constructed records stamp checked_at");
            assert_eq!(record.schema_version, VERIFICATION_SCHEMA_VERSION);
            assert!(!record.inconsistent, "constructed raw values agree by construction");
            assert!(!record.computed_inconsistent());
            assert_eq!(record.effective_outcome(), outcome, "outcome is authoritative");
        }
    }

    /// Legacy rows (no `outcome` key) decode with `None` and resolve through
    /// the stored `passed` flag for display — but never count as evidence, not
    /// even a legacy `passed: true` (which historically marked skipped checks).
    #[test]
    fn legacy_verification_record_decodes_display_only_never_evidence() {
        let legacy_passed: VerificationSummary = serde_json::from_str(
            r#"{"path":"a.js","command":"npm test","passed":true,"output":"skipped (no test script in package.json)"}"#,
        )
        .expect("legacy rows without outcome must still decode");
        assert_eq!(legacy_passed.outcome, None);
        assert_eq!(legacy_passed.checked_at, None);
        assert_eq!(legacy_passed.schema_version, VERIFICATION_SCHEMA_VERSION);
        assert!(legacy_passed.evidence_ids.is_empty());
        // Display resolution preserves the old rendering ...
        assert_eq!(legacy_passed.effective_outcome(), VerificationOutcome::Passed);
        assert_eq!(legacy_passed.outcome_label(), "passed");
        // ... while evidence status refuses the row: a legacy `passed: true`
        // on a skipped check must NOT become trusted evidence by deserializing.
        assert!(!legacy_passed.is_passing_evidence());

        let legacy_failed: VerificationSummary = serde_json::from_str(
            r#"{"path":"a.py","command":"py_compile","passed":false,"output":"SyntaxError"}"#,
        )
        .expect("legacy failed rows must still decode");
        assert_eq!(legacy_failed.effective_outcome(), VerificationOutcome::Failed);
        assert_eq!(legacy_failed.outcome_label(), "failed");
        assert!(!legacy_failed.is_passing_evidence());
    }

    /// Inconsistent combinations retain both raw values and flag the mismatch
    /// instead of silently normalizing: `outcome` still wins the resolution.
    #[test]
    fn inconsistent_outcome_and_passed_combination_is_flagged_not_normalized() {
        let raw = serde_json::json!({
            "path": "a.py",
            "command": "py_compile",
            "passed": true,
            "output": "SyntaxError",
            "outcome": "failed",
        });
        let record: VerificationSummary =
            serde_json::from_value(raw.clone()).expect("inconsistent rows must decode");
        assert_eq!(record.outcome, Some(VerificationOutcome::Failed));
        assert!(record.passed, "the raw legacy boolean is retained verbatim");
        assert!(record.computed_inconsistent(), "the disagreement must be detectable");
        assert_eq!(
            record.effective_outcome(),
            VerificationOutcome::Failed,
            "outcome is authoritative over passed"
        );
        assert!(!record.is_passing_evidence(), "disagreement can never be evidence");
        // Both raw values survive a round-trip for auditors.
        let round_tripped: VerificationSummary =
            serde_json::from_str(&serde_json::to_string(&record).expect("serialize"))
                .expect("round-trip");
        assert_eq!(round_tripped.outcome, Some(VerificationOutcome::Failed));
        assert!(round_tripped.passed);
    }

    /// Current-version records round-trip, including the harness `detail`
    /// payload with its provenance.
    #[test]
    fn current_verification_record_round_trips_with_detail() {
        let detail = EvalResult {
            runner: TestRunner::Cargo,
            exit_code: 0,
            passed: true,
            duration_ms: 12,
            output_tail: "ok".into(),
            coverage: None,
            incomplete: false,
            provenance: EvalProvenance::Fallback,
        };
        let record = VerificationSummary::passed("src/lib.rs", "eval", "eval harness passed")
            .with_verifier("eval-harness")
            .with_scope("src/lib.rs")
            .with_content_fingerprint("abc123")
            .with_generation("gen-1")
            .with_duration_ms(12)
            .with_exit_code(0)
            .with_evidence_ids(vec!["evt-1".to_string()])
            .with_detail(detail);
        let decoded: VerificationSummary =
            serde_json::from_str(&serde_json::to_string(&record).expect("serialize"))
                .expect("current rows must round-trip");
        assert_eq!(decoded, record);
        assert_eq!(
            decoded.detail.as_ref().map(|detail| detail.provenance),
            Some(EvalProvenance::Fallback),
            "harness|fallback provenance survives the round-trip"
        );
    }

    /// `AgentOutput::summary` renders the effective outcome (display only):
    /// legacy rows keep their old `passed`/`failed` words, new outcomes get
    /// their own labels. Rendering never feeds a completion decision.
    #[test]
    fn agent_output_summary_renders_effective_outcomes() {
        let output = AgentOutput {
            task_id: TaskId::new(),
            session_id: Ulid::new(),
            final_message: String::new(),
            files_modified: vec!["a.py".into()],
            tool_call_count: 0,
            eval_result: None,
            tool_events: vec![],
            verification: vec![
                VerificationSummary::passed("a.py", "py_compile", "ok"),
                VerificationSummary::skipped("b.js", "npm test", "no script"),
                VerificationSummary::unavailable("c.rs", "cargo check", "no manifest"),
            ],
            project_root: None,
            completion_status: AgentCompletionStatus::Completed,
            provider_metrics: vec![],
            checkpoint_json: None,
            provider_error_class: None,
            recording_integrity: None,
        };
        let summary = output.summary();
        assert!(summary.contains("py_compile passed"), "{summary}");
        assert!(summary.contains("npm test skipped"), "{summary}");
        assert!(summary.contains("cargo check unavailable"), "{summary}");

        // Legacy rows render exactly as before (display compatibility).
        let legacy: VerificationSummary = serde_json::from_str(
            r#"{"path":"a.js","command":"npm test","passed":true,"output":"skipped"}"#,
        )
        .expect("legacy decodes");
        let legacy_output = AgentOutput { verification: vec![legacy], ..output };
        assert!(legacy_output.summary().contains("npm test passed"));
    }

    /// The freshness predicate is one bounded check over the R2 field set: a
    /// fully-stamped passing record counts, and each missing axis degrades it
    /// to display-grade.
    #[test]
    fn passing_evidence_requires_the_full_freshness_basis() {
        let fresh = VerificationSummary::passed("a.py", "py_compile", "ok")
            .with_verifier("concerto-verify-sweep")
            .with_scope("a.py")
            .with_content_fingerprint("fp")
            .with_generation("gen-1")
            .with_evidence_ids(vec!["evt-1".to_string()]);
        assert!(fresh.is_passing_evidence(), "the full R2 set counts as evidence");

        // Each missing axis degrades the record.
        assert!(!VerificationSummary::passed("a.py", "py_compile", "ok").is_passing_evidence());
        let no_verifier = VerificationSummary { verifier: String::new(), ..fresh.clone() };
        assert!(!no_verifier.is_passing_evidence());
        let no_evidence = VerificationSummary { evidence_ids: Vec::new(), ..fresh.clone() };
        assert!(!no_evidence.is_passing_evidence());
        let no_checked_at = VerificationSummary { checked_at: None, ..fresh.clone() };
        assert!(!no_checked_at.is_passing_evidence());
        // A non-passing outcome is never evidence, however fresh.
        let fresh_failure = VerificationSummary::failed("a.py", "py_compile", "err")
            .with_verifier("concerto-verify-sweep")
            .with_scope("a.py")
            .with_content_fingerprint("fp")
            .with_generation("gen-1")
            .with_evidence_ids(vec!["evt-1".to_string()]);
        assert!(!fresh_failure.is_passing_evidence());
    }

    /// The plan's explicit zero target, at the taxonomy level: enumerate every
    /// non-`Passed` verification outcome and prove that none — not even when
    /// stamped with the complete R2 freshness basis — is ever passing evidence
    /// or reports as a pass. This is the "skipped/unavailable-as-success"
    /// property; the historically dangerous cases (`Skipped`, `Unavailable`)
    /// are asserted directly, and a required-check absence can therefore never
    /// map to verified completion.
    #[test]
    fn no_non_passing_outcome_is_ever_passing_evidence() {
        let non_passing = [
            VerificationOutcome::Failed,
            VerificationOutcome::Skipped,
            VerificationOutcome::Unavailable,
            VerificationOutcome::Error,
            VerificationOutcome::Cancelled,
        ];
        for outcome in non_passing {
            let record = VerificationSummary::new("a.py", "py_compile", outcome, "detail")
                .with_verifier("concerto-verify-sweep")
                .with_scope("a.py")
                .with_content_fingerprint("fp")
                .with_generation("gen-1")
                .with_evidence_ids(vec!["evt-1".to_string()]);
            assert_eq!(record.outcome, Some(outcome));
            assert!(!record.passed, "`{}` must never set the legacy pass flag", outcome.as_str());
            assert!(
                !record.is_passing_evidence(),
                "`{}` must never count as passing evidence, however fresh",
                outcome.as_str()
            );
            assert!(!record.effective_outcome().is_pass(), "`{}` is not a pass", outcome.as_str());
        }

        // The single passing outcome, with the same full stamp, is the only
        // one that counts — the enumeration above is not vacuous.
        let passing = VerificationSummary::passed("a.py", "py_compile", "ok")
            .with_verifier("concerto-verify-sweep")
            .with_scope("a.py")
            .with_content_fingerprint("fp")
            .with_generation("gen-1")
            .with_evidence_ids(vec!["evt-1".to_string()]);
        assert!(passing.is_passing_evidence(), "a full-stamped pass remains evidence");
    }

    // ---- AgentHistory (H39b) ------------------------------------------------

    fn history_message(role: Role, content: &str) -> Message {
        Message {
            gemini_replay: None,
            role,
            content: content.to_string(),
            tool_calls: None,
            tool_results: None,
            reasoning_content: None,
            tokens_in: None,
            tokens_out: None,
        }
    }

    fn produced_contents(history: &AgentHistory) -> Vec<String> {
        history.produced().into_iter().map(|message| message.content).collect()
    }

    #[test]
    fn agent_history_seeded_turns_are_visible_but_not_produced() {
        let seed = vec![
            history_message(Role::User, "prior question"),
            history_message(Role::Assistant, "prior answer"),
        ];
        let history = AgentHistory::with_seed(seed.clone());

        let seeded = history.seeded();
        assert_eq!(seeded.len(), seed.len());
        assert_eq!(seeded[0].content, "prior question");
        assert_eq!(seeded[1].content, "prior answer");
        assert!(history.produced().is_empty(), "restored turns are seed, not produced");
    }

    #[test]
    fn agent_history_record_from_appends_only_the_unrecorded_delta() {
        let history = AgentHistory::default();
        let messages =
            vec![history_message(Role::User, "first"), history_message(Role::Assistant, "second")];
        let mut recorded = 0;

        history.record_from(&messages, &mut recorded);
        assert_eq!(recorded, 2);
        assert_eq!(produced_contents(&history), vec!["first", "second"]);

        // A second call over the same slice must not re-record anything.
        history.record_from(&messages, &mut recorded);
        assert_eq!(recorded, 2);
        assert_eq!(produced_contents(&history), vec!["first", "second"]);
    }

    #[test]
    fn agent_history_record_from_empty_delta_is_a_noop() {
        let history = AgentHistory::default();
        let messages = vec![history_message(Role::User, "only")];
        let mut recorded = messages.len();

        history.record_from(&messages, &mut recorded);

        assert_eq!(recorded, messages.len());
        assert!(history.produced().is_empty(), "nothing new to record");
    }

    #[test]
    fn agent_history_record_from_accumulates_two_shots_without_duplicates() {
        let history = AgentHistory::default();
        let first = vec![history_message(Role::User, "first")];
        let mut recorded = 0;
        history.record_from(&first, &mut recorded);

        let second =
            vec![history_message(Role::User, "first"), history_message(Role::Assistant, "second")];
        history.record_from(&second, &mut recorded);

        assert_eq!(recorded, 2);
        assert_eq!(produced_contents(&history), vec!["first", "second"]);
    }

    #[test]
    fn agent_history_record_from_starts_after_restored_seed() {
        let history = AgentHistory::with_seed(vec![history_message(Role::User, "restored")]);
        let mut messages = history.seeded().to_vec();
        let mut recorded = messages.len();
        messages.push(history_message(Role::User, "new prompt"));

        history.record_from(&messages, &mut recorded);

        assert_eq!(produced_contents(&history), vec!["new prompt"]);
    }

    fn history_tool_call_message(content: &str) -> Message {
        let mut message = history_message(Role::Assistant, content);
        message.tool_calls = Some(vec![ToolCall {
            id: "call-1".into(),
            name: "read".into(),
            arguments: serde_json::json!({ "path": "a.rs" }),
            thought_signature: None,
        }]);
        message
    }

    fn history_tool_result_message(content: &str) -> Message {
        let mut message = history_message(Role::Tool, content);
        message.tool_results = Some(vec![ToolResult {
            id: "call-1".into(),
            name: "read".into(),
            content: serde_json::json!({ "ok": true }),
        }]);
        message
    }

    #[test]
    fn agent_history_bounded_seed_keeps_the_last_cap_and_ordering() {
        let seed: Vec<Message> = (0..600)
            .map(|index| history_message(Role::User, &format!("message {index}")))
            .collect();

        let history = AgentHistory::with_seed_bounded(seed);

        let bounded = history.seeded();
        assert_eq!(bounded.len(), MAX_AGENT_HISTORY_MESSAGES);
        assert_eq!(bounded[0].content, "message 88", "oldest messages are dropped first");
        assert_eq!(bounded[511].content, "message 599");
        for (offset, message) in bounded.iter().enumerate() {
            assert_eq!(
                message.content,
                format!("message {}", 88 + offset),
                "ordering is unchanged"
            );
        }
    }

    #[test]
    fn agent_history_bounded_seed_drops_leading_tool_results() {
        let mut seed = vec![
            history_message(Role::User, "old 1"),
            history_message(Role::User, "old 2"),
            history_message(Role::User, "old 3"),
            history_tool_result_message("orphaned result 1"),
            history_tool_result_message("orphaned result 2"),
            history_tool_result_message("orphaned result 3"),
            history_tool_call_message("read a.rs"),
            history_tool_result_message("ok a.rs"),
        ];
        seed.extend((0..507).map(|index| history_message(Role::User, &format!("tail {index}"))));
        assert_eq!(seed.len(), 515);
        assert_eq!(
            seed.len() - MAX_AGENT_HISTORY_MESSAGES,
            3,
            "the three oldest turns are trimmed"
        );

        let bounded = bound_agent_history_seed(seed);

        assert_eq!(bounded.len(), MAX_AGENT_HISTORY_MESSAGES - 3);
        assert_eq!(
            bounded[0].role,
            Role::Assistant,
            "window does not start with an orphaned tool result"
        );
        assert!(bounded[0].tool_calls.is_some(), "in-window assistant tool call survives");
        assert_eq!(bounded[1].role, Role::Tool);
        assert!(bounded[1].tool_results.is_some(), "its tool result survives");
        assert_eq!(bounded[2].content, "tail 0");
        assert_eq!(bounded[508].content, "tail 506");
    }

    #[test]
    fn agent_history_bounded_seed_is_a_noop_at_or_below_the_cap() {
        let mut at_cap: Vec<Message> = (0..MAX_AGENT_HISTORY_MESSAGES)
            .map(|index| history_message(Role::User, &format!("m{index}")))
            .collect();
        at_cap[0] = history_tool_result_message("leading tool result");

        let bounded = bound_agent_history_seed(at_cap.clone());
        assert_eq!(bounded.len(), MAX_AGENT_HISTORY_MESSAGES);
        assert_eq!(bounded[0].role, Role::Tool, "at the cap the seed is untouched");
        assert_eq!(bounded[0].content, "leading tool result");
        for (bounded_message, original) in bounded.iter().zip(at_cap.iter()) {
            assert_eq!(bounded_message.role, original.role);
            assert_eq!(bounded_message.content, original.content);
        }

        let below_cap = vec![history_message(Role::User, "only")];
        let bounded_below = bound_agent_history_seed(below_cap);
        assert_eq!(bounded_below.len(), 1);
        assert_eq!(bounded_below[0].role, Role::User);
        assert_eq!(bounded_below[0].content, "only");
    }
}
