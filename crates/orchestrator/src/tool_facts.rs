//! ADR-65 §3 — tool-level evidence facts.
//!
//! This module is the **only** place the orchestrator records completed tool
//! commands as `ToolExecuted` whiteboard events with real agent attribution.
//! Every writer is wired behind [`ToolFactContext`], a tiny (pool + identity)
//! token that callers attach explicitly — a `None` pool makes every operation a
//! fail-soft no-op so evidence can never break a tool call.
//!
//! Contract with the derived store (`concerto-sessions::ResourceFacts`):
//! - **read-only success** → `apply_observed` (clean rows, safe to serve from
//!   cache);
//! - **file-affecting** (write/delete/edit, success *or* failure) →
//!   `invalidate_on_write` (dirty rows; a failed write still mutates state
//!   unpredictably);
//! - **failed read-only** → event only, no derived-store sync.
//!
//! Attribution is never inferred: the caller passes its own `agent_id`,
//! `task_id`, `run_id` and `generation` per call.
//!
//! Adr-65 F5 key agreement: every path this module records against the derived
//! store (observations, pre-image lookups, write-invalidation) is reduced to the
//! **canonical project-relative key** ([`canonical_project_path`]) scoped under
//! the project root's blake3 hash ([`project_root_hash`]) — the same key space
//! the `WorkspaceSnapshot` inventory uses, so rows are per-root, deduplicated,
//! and dirtying/invalidation always lands on the shared key.

use std::collections::HashMap;
use std::path::Path;

use concerto_core::ids::Ulid;
use concerto_core::CancellationToken;
use concerto_sessions::resource_facts::CACHE_LIMIT_BYTES;
use concerto_sessions::whiteboard::append_whiteboard_event;
use concerto_sessions::whiteboard::ToolOutcome;
use concerto_sessions::{
    NewWhiteboardEvent, ObservedPath, ResourceFacts, ToolExecutedPayload, WhiteboardKind,
};
use tracing::warn;

/// Canonical argument JSON up to this size is stored verbatim; larger blobs are
/// replaced by a content fingerprint (`{ "hash": ..., "len": ... }`) so facts
/// stay bounded (ADR-65 §3).
pub const MAX_CANONICAL_ARGS_BYTES: usize = 4096;

/// Files at or below this size get a fresh content hash after tool execution —
/// the **single shared cache bound**: aliased from `concerto-sessions`
/// (`resource_facts::CACHE_LIMIT_BYTES`), so the orchestrator and the derived
/// store always agree on the hashing budget and there is exactly one constant
/// to tune (ADR-65 F2b).
pub const MAX_HASH_BYTES: u64 = CACHE_LIMIT_BYTES as u64;

/// Identity tag for the single-agent loop's facts (no run/task ownership of a
/// multi-agent run; ADR-65 §3 attribution is still explicit).
pub const SINGLE_AGENT_FACT_ID: &str = "single-agent";

/// A per-agent evidence writer token. Cheap to clone and thread through
/// constructors; disabled entirely when the pool is `None`.
#[derive(Clone, Debug)]
pub struct ToolFactContext {
    pool: Option<sqlx::SqlitePool>,
    agent_id: String,
}

impl ToolFactContext {
    /// Wrap a session pool (or `None` for a disabled writer) under `agent_id`.
    pub fn new(pool: Option<sqlx::SqlitePool>, agent_id: impl Into<String>) -> Self {
        Self { pool, agent_id: agent_id.into() }
    }

    /// Re-tag this context for a different agent (used by registry builders
    /// stamping one shared pool onto each specialist).
    pub fn with_agent_id(mut self, agent_id: impl Into<String>) -> Self {
        self.agent_id = agent_id.into();
        self
    }

    /// The backing pool, so sibling modules (e.g. the read-dedupe cache in
    /// [`crate::read_cache`]) can query the same `resource_facts` store the
    /// writer keeps in sync. `None` when the writer is disabled.
    pub(crate) fn pool(&self) -> Option<&sqlx::SqlitePool> {
        self.pool.as_ref()
    }

    /// Read the pre-write `content_hash` for every path the tool is about to
    /// touch, straight from `resource_facts` (no filesystem access). Missing
    /// rows and lookup errors yield `None`; this is advisory — a `None` merely
    /// means "no clean cached hash to record".
    ///
    /// Keys are the **canonical project-relative** forms scoped under `root`
    /// (ADR-65 F5c/F5d) so each returned key matches the row the observation
    /// and the write-invalidation actually use; tool-reported spellings that
    /// escape the project root are skipped (they have no row in this project's
    /// fact set).
    pub async fn pre_image_hashes(
        &self,
        project_root: &Path,
        paths: &[String],
        cancel: &CancellationToken,
    ) -> HashMap<String, Option<String>> {
        let Some(pool) = &self.pool else {
            return HashMap::new();
        };
        let root_hash = project_root_hash(project_root);
        let facts = ResourceFacts::new(pool.clone());
        let mut out = HashMap::with_capacity(paths.len());
        for raw in paths {
            let Some(path) = canonical_project_path(project_root, raw) else {
                continue;
            };
            match facts.lookup(&root_hash, &path, cancel).await {
                Ok(Some(row)) => {
                    out.insert(path, row.content_hash);
                }
                Ok(None) => {
                    out.insert(path, None);
                }
                Err(err) => {
                    warn!(%path, %err, agent_id = %self.agent_id, "tool fact: pre-image lookup failed");
                    out.insert(path, None);
                }
            }
        }
        out
    }

    /// Record a completed tool execution as a `ToolExecuted` whiteboard event
    /// and sync the derived `resource_facts` store. **Never fails the caller**:
    /// every persistence error degrades to a warning.
    ///
    /// Returns the appended whiteboard `event_id` when the event landed, so
    /// run-scoped consumers (ADR-82 H04 freshness stamping) can cite the
    /// existing event id as backing evidence; `None` when the writer is
    /// disabled or the append failed. Ignoring the return is source-compatible
    /// for existing callers.
    pub async fn record_tool_executed(
        &self,
        fact: &ToolExecutedFact<'_>,
        cancel: &CancellationToken,
    ) -> Option<String> {
        let Some(pool) = &self.pool else {
            return None;
        };

        // Fresh post-execution observation of the affected paths, so the event
        // carries what the workspace looked like after the tool ran.
        let observed = observe_paths(fact.project_root, fact.paths).await;
        let event_id = Ulid::new().to_string();
        let created_at = unix_ms();
        // ADR-65 F5c: the event pinpoints its project root so the derived rows
        // land in the right per-root scope.
        let root_hash = project_root_hash(fact.project_root);

        let event = NewWhiteboardEvent {
            event_id: event_id.clone(),
            agent_id: self.agent_id.clone(),
            kind: WhiteboardKind::ToolExecuted,
            scope: String::new(),
            session_id: Some(fact.session_id.to_owned()),
            plan_id: None,
            causation: None,
            // ADR-65 §3: attribution and evidence live in the typed payload;
            // `pre_image_hash` carries the pre-write hash of a single-path
            // file-affecting write (None for multi-path or read-only tools).
            payload: serde_json::json!({
                "agent_id": fact.task_attribution().map_or_else(
                    || self.agent_id.clone(),
                    |agent_id| agent_id.to_owned()
                ),
                "task_id": fact.task_id,
                "run_id": fact.run_id,
                "tool": fact.tool,
                "args": canonical_args(fact.args),
                "success": fact.success,
                "outcome": fact.outcome.as_str(),
                "exit_code": fact.exit_code,
                "generation": fact.generation,
                "project_root_hash": root_hash,
                "paths": serde_json::to_value(&observed).unwrap_or_else(|_| serde_json::json!([])),
                // ADR-82 slice 1: the canonical policy-view identity rides the
                // event payload so downstream evidence (world model, design-doc
                // verifier, coordinator) keys on it instead of the registered
                // name. Absent/None for legacy producers and the supervised
                // child, whose consumers fall back to the name grammar.
                "canonical_tool": fact.canonical_tool,
                "canonical_operation": fact.canonical_operation,
                // ADR-82 slice 2: the typed failure envelope (`None` for
                // successes). Serializes as null when absent.
                "failure": fact.failure,
            }),
            pre_image_hash: single_path_pre_image(fact),
            created_at,
        };

        if let Err(err) = append_whiteboard_event(pool, &event).await {
            warn!(
                tool = fact.tool,
                agent_id = %self.agent_id,
                %err,
                "tool fact: whiteboard append failed; fact dropped"
            );
            return None;
        }

        // Derive the store from the log entry (log remains the source of truth).
        let facts = ResourceFacts::new(pool.clone());
        if fact.file_affecting {
            if let Err(err) = facts
                .invalidate_on_write(
                    &root_hash,
                    &canonical_project_paths(fact.project_root, fact.paths),
                    cancel,
                )
                .await
            {
                warn!(
                    tool = fact.tool,
                    agent_id = %self.agent_id,
                    %err,
                    "tool fact: invalidate_on_write failed"
                );
            }
        } else if fact.success {
            let payload = ToolExecutedPayload {
                agent_id: Some(self.agent_id.clone()),
                task_id: fact.task_id.map(str::to_owned),
                run_id: fact.run_id.map(str::to_owned),
                tool: fact.tool.to_owned(),
                args: canonical_args(fact.args),
                success: fact.success,
                exit_code: fact.exit_code,
                generation: fact.generation.to_owned(),
                project_root_hash: root_hash,
                paths: observed,
                // ADR-65 §4: an ordinary executed tool call is never a cache
                // serve — served reads are recorded via `record_served_read`.
                served_from: None,
                canonical_tool: fact.canonical_tool.map(str::to_owned),
                canonical_operation: fact.canonical_operation.map(str::to_owned),
                failure: fact.failure.cloned(),
            };
            if let Err(err) =
                facts.apply_observed(&event_id, &self.agent_id, created_at, &payload, cancel).await
            {
                warn!(
                    tool = fact.tool,
                    agent_id = %self.agent_id,
                    %err,
                    "tool fact: apply_observed failed"
                );
            }
        }
        Some(event_id)
    }

    /// ADR-65 §4: record that a read was **served from cache** rather than
    /// executed. The `served_from` fact is a `ToolExecuted` whiteboard event
    /// with `served_from` set to the verified clean row's `last_event_id` and
    /// **empty `paths`** — reconstructing paths from `list_observations` could
    /// fold a possibly-empty `generation` and clobber the clean row's
    /// generation, so the served fact deliberately does NOT re-sync the
    /// derived store. Fail-soft: never fails the caller.
    pub async fn record_served_read(
        &self,
        fact: &ToolExecutedFact<'_>,
        served_from: &str,
        cancel: &CancellationToken,
    ) {
        // Cancellation is intentionally not consulted: appending the served
        // fact is a single bounded write straight after an already-completed
        // tool result; the caller's cancel token was already honored when the
        // serve decision was made.
        let _ = cancel;
        let Some(pool) = &self.pool else {
            return;
        };
        let event_id = Ulid::new().to_string();
        // ADR-65 F5c: the served fact stays inside its project root's scope so
        // rebuild/attribution can tell which root (if any) it belongs to.
        let root_hash = project_root_hash(fact.project_root);
        let event = NewWhiteboardEvent {
            event_id: event_id.clone(),
            agent_id: self.agent_id.clone(),
            kind: WhiteboardKind::ToolExecuted,
            scope: String::new(),
            session_id: Some(fact.session_id.to_owned()),
            plan_id: None,
            causation: None,
            payload: serde_json::json!({
                "agent_id": fact.task_attribution().map_or_else(
                    || self.agent_id.clone(),
                    |agent_id| agent_id.to_owned()
                ),
                "task_id": fact.task_id,
                "run_id": fact.run_id,
                "tool": fact.tool,
                "args": canonical_args(fact.args),
                "success": true,
                "outcome": fact.outcome.as_str(),
                "exit_code": serde_json::Value::Null,
                "generation": fact.generation,
                "project_root_hash": root_hash,
                "paths": serde_json::json!([]),
                "served_from": served_from,
                // ADR-82 slice 1: canonical identity, as in `record_tool_executed`.
                "canonical_tool": fact.canonical_tool,
                "canonical_operation": fact.canonical_operation,
                // ADR-82 slice 2: the typed failure envelope for a failed
                // execution (`None` for successes). Serializes as null when
                // absent, like the canonical pair above.
                "failure": fact.failure,
            }),
            pre_image_hash: None,
            created_at: unix_ms(),
        };
        if let Err(err) = append_whiteboard_event(pool, &event).await {
            warn!(
                tool = fact.tool,
                agent_id = %self.agent_id,
                %err,
                "tool fact: served read append failed; fact dropped"
            );
        }
    }

    /// ADR-65 §4: cache the exact bytes of a successful plain filesystem read
    /// into `resource_facts` content cache, so an identical later read can be
    /// served without re-reading the disk. Runs AFTER `record_tool_executed`
    /// has applied the observation (the row must already exist — this method
    /// only ever attaches content to an existing clean row). Fail-soft and
    /// bounded: no row, NUL bytes, or over-limit content all no-op silently.
    ///
    /// The key is the canonical project-relative path scoped under `root`
    /// (ADR-65 F5c/F5d); a path that escapes the project root is skipped.
    pub async fn cache_read_content(
        &self,
        project_root: &Path,
        path: &str,
        content: &str,
        cancel: &CancellationToken,
    ) {
        let Some(pool) = &self.pool else {
            return;
        };
        let Some(path) = canonical_project_path(project_root, path) else {
            return;
        };
        let facts = ResourceFacts::new(pool.clone());
        if let Err(err) =
            facts.store_read_content(&project_root_hash(project_root), &path, content, cancel).await
        {
            warn!(
                path,
                agent_id = %self.agent_id,
                %err,
                "tool fact: read content cache write failed; cache skipped"
            );
        }
    }
}

/// One completed tool execution, captured at the call site where identity,
/// arguments and outcome are all known (ADR-65 §3 "never inferred").
#[derive(Debug)]
pub struct ToolExecutedFact<'a> {
    /// The owning session (whiteboard partition key).
    pub session_id: &'a str,
    /// Explicit task/run attribution; `None` when the caller has no such
    /// concept (single-agent loop) rather than inventing one.
    pub task_id: Option<&'a str>,
    pub run_id: Option<&'a str>,
    /// Workspace `generation` (content-addressed id, ADR-65) at execution time;
    /// empty when the caller has no snapshot barrier.
    pub generation: &'a str,
    /// Project root used to resolve relative paths before stat/hash.
    pub project_root: &'a Path,
    /// The tool's registered name.
    pub tool: &'a str,
    /// The exact arguments passed to the tool.
    pub args: &'a serde_json::Value,
    /// Whether execution completed successfully (policy denial is `false`).
    pub success: bool,
    /// How the call ended (W1): the writer stamps this on the payload's
    /// `outcome` key while `success` stays exactly as passed (compatible).
    pub outcome: ToolOutcome,
    /// Exit code when available (shell/git); `None` otherwise.
    pub exit_code: Option<i32>,
    /// Paths this execution affected/observed, in the tool's own naming.
    pub paths: &'a [String],
    /// True for write/delete/edit tools: derived state becomes dirty even on
    /// failure.
    pub file_affecting: bool,
    /// Pre-write content hashes captured before execution
    /// ([`ToolFactContext::pre_image_hashes`]).
    pub pre_image_hashes: HashMap<String, Option<String>>,
    /// ADR-82 slice 1: the canonical policy-view tool name of the call
    /// (`filesystem` for a `write` alias; equal to `tool` for non-alias tools),
    /// when the producer could resolve it. `None` for backends with no local
    /// registry (the supervised child) and for producers that predate the
    /// field — consumers then fall back to the registered-name grammar.
    pub canonical_tool: Option<&'a str>,
    /// The canonical operation from the policy-view input (`Some("write")` for
    /// an alias write whose raw args named no `operation`). Populated alongside
    /// [`Self::canonical_tool`].
    pub canonical_operation: Option<&'a str>,
    /// ADR-82 slice 2: the typed failure envelope for a failed execution
    /// (`None` for successes). Rides the event payload and the derived-store
    /// payload alongside the canonical pair.
    pub failure: Option<&'a concerto_core::tool_failure::ToolFailure>,
}

impl ToolExecutedFact<'_> {
    /// The writer records the tool's task attribution when present; the event's
    /// `agent_id` column always carries the producing agent (never inferred).
    fn task_attribution(&self) -> Option<&str> {
        self.task_id
    }
}

/// Classify a tool error for the `ToolExecuted` payload's `outcome` key
/// (W1) — the single grammar every call site shares, so refused,
/// interrupted and failed calls can never disagree on their outcome:
///
/// - `denied`: a policy/approval/capability refusal that never executed;
/// - `interrupted`: the call was cancelled or timed out;
/// - `failed`: the tool ran and reported failure.
#[must_use]
pub fn tool_outcome_for_error(error: &concerto_core::ToolError) -> ToolOutcome {
    match error {
        concerto_core::ToolError::PolicyDenied { .. }
        | concerto_core::ToolError::PausedAwaitingApproval { .. } => ToolOutcome::Denied,
        concerto_core::ToolError::Cancelled | concerto_core::ToolError::Timeout { .. } => {
            ToolOutcome::Interrupted
        }
        _ => ToolOutcome::Failed,
    }
}

/// Serialize arguments compactly; replace oversized blobs with a content
/// fingerprint so facts stay bounded.
fn canonical_args(args: &serde_json::Value) -> serde_json::Value {
    match serde_json::to_string(args) {
        Ok(compact) if compact.len() <= MAX_CANONICAL_ARGS_BYTES => args.clone(),
        Ok(compact) => serde_json::json!({
            "hash": blake3::hash(compact.as_bytes()).to_hex().to_string(),
            "len": compact.len(),
        }),
        Err(_) => serde_json::json!({}),
    }
}

/// The event column `pre_image_hash` — the pre-write hash of a single-path
/// file-affecting write; `None` for multi-path or read-only tools.
///
/// A tool often reports its own naming of the target (the key the pre-image
/// map uses) plus the resolved absolute path echoed in its output — both
/// spellings of the SAME file. The pre-image map is keyed by canonical
/// project-relative paths (ADR-65 F5d), so every reported spelling is reduced
/// to its canonical key before matching; distinct canonical keys that carry a
/// recorded pre-image distinguish the one-target case from a genuine
/// multi-target write (which records several), so the event column stays
/// hash-less unless exactly one target was written.
fn single_path_pre_image(fact: &ToolExecutedFact<'_>) -> Option<String> {
    if !fact.file_affecting {
        return None;
    }
    let mut recorded: Vec<String> = Vec::new();
    for raw in fact.paths {
        let Some(key) = canonical_project_path(fact.project_root, raw) else {
            continue;
        };
        if fact.pre_image_hashes.get(&key).map(|hash| hash.is_some()).unwrap_or(false)
            && !recorded.iter().any(|seen| seen == &key)
        {
            recorded.push(key);
        }
    }
    match recorded.as_slice() {
        [key] => fact.pre_image_hashes.get(key).and_then(|hash| hash.clone()),
        _ => None,
    }
}

/// Post-execution observations of the affected paths: size + mtime always,
/// content hash for files ≤ [`MAX_HASH_BYTES`]. Paths that can no longer be
/// resolved (deleted by the tool) are omitted from the observation.
///
/// Every observation key is the **canonical project-relative** path (ADR-65
/// F5c/F5d); tool-reported spellings that escape the project root are skipped
/// — they are never part of this project's fact set and would otherwise pollute
/// the per-root row scope.
async fn observe_paths(project_root: &Path, paths: &[String]) -> Vec<ObservedPath> {
    let mut out = Vec::with_capacity(paths.len());
    for raw in paths {
        let Some(path) = canonical_project_path(project_root, raw) else {
            continue;
        };
        let resolved = resolve_path(project_root, &path);
        let Ok(meta) = std::fs::metadata(&resolved) else {
            continue;
        };
        let content_hash = if meta.len() <= MAX_HASH_BYTES {
            std::fs::read(&resolved).ok().map(|bytes| blake3::hash(&bytes).to_hex().to_string())
        } else {
            None
        };
        out.push(ObservedPath {
            path,
            size_bytes: Some(meta.len()),
            mtime_ms: mtime_ms(&meta),
            content_hash,
        });
    }
    out
}

/// Resolve a tool-reported path against the project root when relative.
pub(crate) fn resolve_path(project_root: &Path, raw: &str) -> std::path::PathBuf {
    let candidate = Path::new(raw);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        project_root.join(candidate)
    }
}

/// Lexically normalized, forward-slash absolute spelling of `root` — the
/// project's canonical identity. Deliberately **no** `canonicalize()` (no
/// symlink resolution, no filesystem access): the key must be stable regardless
/// of mount state, so it is a pure function of the caller-supplied root path.
pub(crate) fn canonical_project_root(root: &Path) -> String {
    root.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_owned()
}

/// The blake3 project-root identity used to scope every `resource_facts` row
/// (ADR-65 F5c): a stable hash of the canonical root spelling.
pub fn project_root_hash(root: &Path) -> String {
    blake3::hash(canonical_project_root(root).as_bytes()).to_hex().to_string()
}

/// Canonical project-relative key for a tool-reported path (ADR-65 F5d) — the
/// single key space recorded against `resource_facts`, matching the
/// `WorkspaceSnapshot` inventory's forward-slash relative paths.
///
/// The normalization is **lexical only** (deterministic, no filesystem access):
/// backslashes become forward slashes, `.` components and interior `..`
/// segments collapse, and absolute paths are stripped of the project root's own
/// component prefix. A path that is absolute but *outside* the project root, or
/// whose `..` segments would escape above it, yields `None` — such paths are
/// never part of this project's rows (never observed, served, or hashed).
///
/// Returns `None` for an empty/root-only result.
pub fn canonical_project_path(root: &Path, raw: &str) -> Option<String> {
    let root_norm = canonical_project_root(root);
    let raw_norm = raw.replace('\\', "/");
    let components: Vec<&str> = raw_norm
        .split('/')
        .filter(|component| !component.is_empty() && *component != ".")
        .collect();
    let relative: &[&str] = if raw_norm.starts_with('/') {
        let root_components: Vec<&str> =
            root_norm.split('/').filter(|component| !component.is_empty()).collect();
        if root_norm.starts_with('/')
            && components.len() > root_components.len()
            && components[..root_components.len()] == root_components[..]
        {
            &components[root_components.len()..]
        } else {
            // Absolute, but not a component-prefix strip of the project root
            // (or the root itself): outside the project — not observable.
            return None;
        }
    } else {
        &components
    };
    let mut stack: Vec<&str> = Vec::with_capacity(relative.len());
    for component in relative {
        if *component == ".." {
            stack.pop()?;
        } else {
            stack.push(component);
        }
    }
    if stack.is_empty() {
        return None;
    }
    Some(stack.join("/"))
}

/// Reduce every spelling to its canonical key, dropping paths outside the
/// project root (used by the write-invalidation fan-out).
fn canonical_project_paths(root: &Path, raw_paths: &[String]) -> Vec<String> {
    raw_paths.iter().filter_map(|raw| canonical_project_path(root, raw)).collect()
}

/// mtime as unix-epoch milliseconds (UTC-agnostic epoch time, the store's
/// convention).
pub(crate) fn mtime_ms(meta: &std::fs::Metadata) -> Option<u64> {
    let modified = meta.modified().ok()?;
    modified.duration_since(std::time::UNIX_EPOCH).ok().map(|duration| duration.as_millis() as u64)
}

/// Unix-epoch milliseconds for `created_at` timestamps.
pub(crate) fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

/// Whether a tool command is file-affecting (write/delete/edit), keyed on the
/// **canonical policy-view identity** (ADR-82 slice 1): the canonical tool name
/// and the canonical operation, not the registered name plus raw arguments.
///
/// A `write` alias therefore classifies through its canonical
/// `("filesystem", Some("write"))` identity instead of needing a per-site
/// `"write"` arm. Callers that hold a record written before the canonical
/// fields existed fall back to the registered name and the args' own
/// `operation` field (see the `_legacy` helper); a registered `"write"` with
/// no canonical identity is *not* recovered — that was the alias-write escape,
/// and only a canonical identity closes it.
///
/// Side-effecting shells/git are intentionally out of scope — their writes are
/// surfaced by `WriteApplied` gate events instead.
pub(crate) fn is_file_affecting_tool(
    canonical_tool: &str,
    canonical_operation: Option<&str>,
) -> bool {
    matches!(
        canonical_tool,
        "write_file" | "delete_file" | "edit_file" | "create_file" | "modify_file"
    ) || (canonical_tool == "filesystem"
        && matches!(canonical_operation, Some("write" | "delete" | "move" | "copy")))
}

/// Legacy raw-argument form of [`is_file_affecting_tool`] for records written
/// before the canonical fields existed: the registered name is treated as the
/// canonical tool and the operation is read from the args. New code should
/// pass the canonical identity; this exists only so old evidence does not
/// regress.
pub(crate) fn is_file_affecting_tool_legacy(tool: &str, args: &serde_json::Value) -> bool {
    is_file_affecting_tool(tool, args.get("operation").and_then(serde_json::Value::as_str))
}

/// Extract the paths a tool command touches, using the same defensive grammar
/// as the derived store's `write_applied_paths`: `pre_images` map keys when
/// present, else `path` / `target` / `input.path`. Output data (when the tool
/// returned) additionally contributes `absolute_path` / `path` / `file_path`
/// which are authoritative for e.g. `write_file` full-path results.
pub(crate) fn extract_affected_paths(
    args: &serde_json::Value,
    output_data: Option<&serde_json::Value>,
) -> Vec<String> {
    let mut paths = Vec::new();
    if let Some(pre_images) = args.get("pre_images").and_then(|v| v.as_object()) {
        paths.extend(pre_images.keys().cloned());
    } else {
        if let Some(path) = args.get("path").and_then(|v| v.as_str()) {
            paths.push(path.to_owned());
        } else if let Some(target) = args.get("target").and_then(|v| v.as_str()) {
            paths.push(target.to_owned());
        } else if let Some(input) = args.get("input").and_then(|v| v.as_object()) {
            if let Some(path) = input.get("path").and_then(|v| v.as_str()) {
                paths.push(path.to_owned());
            }
        }
    }
    if let Some(data) = output_data {
        for key in ["absolute_path", "path", "file_path"] {
            if let Some(value) = data.get(key).and_then(|v| v.as_str()) {
                if !paths.iter().any(|existing| existing == value) {
                    paths.push(value.to_owned());
                }
            }
        }
    }
    paths
}

/// Hygiene filter for the run-artifact `files_modified` lists (completion /
/// transcript `Completion` entries): every kept entry must resolve —
/// lexically, like [`canonical_project_path`] — to a real, existing REGULAR
/// file inside the project root.
///
/// The accumulator records the arguments' `path` of audited mutations, which
/// can carry directory spellings (`hexview/`, `.`) or pre-existing non-run
/// files (e.g. the project config the UI auto-seeds) that the tool's write
/// path never materialized. The smoke session's completion therefore listed
/// "directories" among changed files; those carry no run-artifact truth and
/// are dropped here:
///
/// - the entry must map onto a project-relative key ([`canonical_project_path`]
///   drops `.`, escaping `..`, and absolute-out-of-root spellings), and
/// - the resolved path must exist and be a regular file (directories,
///   missing/deleted targets, and special files are dropped).
///
/// Retained entries keep their original spelling (`output.files_modified`
/// stays the accumulator's record; this filter only decides membership).
pub(crate) fn sanitize_files_modified(
    project_root: &std::path::Path,
    files: &[camino::Utf8PathBuf],
) -> Vec<camino::Utf8PathBuf> {
    // Keep the first observed spelling when a continuation carries the
    // same artifact forward or a later step reports it by absolute path.
    let mut seen = std::collections::HashSet::new();
    files
        .iter()
        .filter(|raw| {
            let path = resolve_path(project_root, raw.as_str());
            canonical_project_path(project_root, raw.as_str()).is_some()
                && path.is_file()
                && seen.insert(path)
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use concerto_sessions::whiteboard::{load_whiteboard_events, WhiteboardLoadOpts};
    use concerto_sessions::WhiteboardEvent;

    use super::*;

    async fn test_pool() -> (tempfile::TempDir, sqlx::SqlitePool) {
        let dir = tempfile::tempdir().expect("tempdir created");
        let db_path = dir.path().join("tool_facts_test.db");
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

    fn cancel() -> CancellationToken {
        CancellationToken::new()
    }

    async fn load_tool_events(pool: &sqlx::SqlitePool) -> Vec<WhiteboardEvent> {
        load_whiteboard_events(
            pool,
            &WhiteboardLoadOpts {
                after_gate_seq: 0,
                session_id: Some("session-1".to_owned()),
                scope: None,
                limit: 200,
            },
        )
        .await
        .expect("load whiteboard events")
    }

    // ── files_modified hygiene (smoke follow-up round 2) ─────────────────

    #[test]
    fn sanitize_files_modified_drops_directory_entries() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("hexview")).unwrap();
        std::fs::write(dir.path().join("hexview/src.rs"), "fn main() {}\n").unwrap();
        let files = vec![
            camino::Utf8PathBuf::from("."),
            camino::Utf8PathBuf::from("hexview/"),
            camino::Utf8PathBuf::from("hexview/src.rs"),
        ];
        assert_eq!(
            sanitize_files_modified(dir.path(), &files),
            vec![camino::Utf8PathBuf::from("hexview/src.rs")],
            "root-only and subdirectory spellings are not run artifacts"
        );
    }

    #[test]
    fn sanitize_files_modified_drops_entries_the_run_never_materialized() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("written.rs"), "ok\n").unwrap();
        let files = vec![
            camino::Utf8PathBuf::from("written.rs"),
            // A path the run recorded but a tool never materialized.
            camino::Utf8PathBuf::from("docs/unwritten.md"),
        ];
        assert_eq!(
            sanitize_files_modified(dir.path(), &files),
            vec![camino::Utf8PathBuf::from("written.rs")],
            "only files actually on disk survive the filter"
        );
    }

    #[test]
    fn sanitize_files_modified_drops_out_of_root_paths() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("foreign.rs"), "fn main() {}\n").unwrap();
        let files =
            vec![camino::Utf8PathBuf::from_path_buf(outside.path().join("foreign.rs")).unwrap()];
        assert!(
            sanitize_files_modified(dir.path(), &files).is_empty(),
            "absolute out-of-root spellings are never run artifacts"
        );
    }

    #[test]
    fn repeated_artifacts_keep_the_first_spelling_and_order(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        for name in ["b.rs", "a.rs"] {
            std::fs::write(dir.path().join(name), "ok")?;
        }
        let absolute = camino::Utf8PathBuf::try_from(dir.path().join("b.rs"))?;
        let files = vec!["b.rs".into(), "a.rs".into(), absolute, "./a.rs".into(), "b.rs".into()];
        assert_eq!(sanitize_files_modified(dir.path(), &files), files[..2]);
        Ok(())
    }

    #[test]
    fn sanitize_files_modified_keeps_absolute_in_root_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("main.rs"), "fn main() {}\n").unwrap();
        let files = vec![camino::Utf8PathBuf::from_path_buf(dir.path().join("main.rs")).unwrap()];
        assert_eq!(
            sanitize_files_modified(dir.path(), &files),
            files,
            "absolute in-root file spellings are retained verbatim"
        );
    }

    fn facts_for(pool: &sqlx::SqlitePool) -> (ToolFactContext, ResourceFacts) {
        (ToolFactContext::new(Some(pool.clone()), "writer-agent"), ResourceFacts::new(pool.clone()))
    }

    #[tokio::test]
    async fn records_full_payload_and_clean_observation_for_read_success() {
        let (_dir, pool) = test_pool().await;
        let (ctx, store) = facts_for(&pool);
        let root = tempfile::tempdir().expect("tempdir created");
        std::fs::write(root.path().join("a.md"), b"hello").expect("write fixture");
        let cancel = cancel();

        ctx.record_tool_executed(
            &ToolExecutedFact {
                session_id: "session-1",
                task_id: Some("task-9"),
                run_id: Some("run-2"),
                generation: "gen-abc",
                project_root: root.path(),
                tool: "filesystem",
                args: &serde_json::json!({ "operation": "read", "path": "a.md" }),
                success: true,
                outcome: ToolOutcome::Ok,
                exit_code: None,
                paths: &["a.md".to_owned()],
                file_affecting: false,
                pre_image_hashes: HashMap::new(),
                canonical_tool: None,
                canonical_operation: None,
                failure: None,
            },
            &cancel,
        )
        .await;

        let events = load_tool_events(&pool).await;
        assert_eq!(events.len(), 1, "one ToolExecuted event appended");

        let event = &events[0];
        assert_eq!(event.agent_id, "writer-agent", "agent column carries the producer id");
        assert_eq!(event.session_id.as_deref(), Some("session-1"), "session partition preserved");

        let payload = &event.payload;
        assert_eq!(payload["agent_id"], "task-9", "agent attribution from the task");
        assert_eq!(payload["task_id"], "task-9");
        assert_eq!(payload["run_id"], "run-2");
        assert_eq!(payload["tool"], "filesystem");
        assert_eq!(payload["success"], true);
        assert_eq!(payload["outcome"], "ok", "the call-site outcome is stamped");
        assert_eq!(payload["generation"], "gen-abc");
        assert_eq!(
            payload["project_root_hash"].as_str().map(str::to_owned),
            Some(project_root_hash(root.path())),
            "the event pinpoints its project root scope (ADR-65 F5c)"
        );
        assert_eq!(payload["args"]["operation"], "read");
        let paths = payload["paths"].as_array().expect("paths array");
        assert_eq!(paths.len(), 1, "affected path observed post-execution");
        assert_eq!(paths[0]["path"], "a.md");
        assert_eq!(
            paths[0]["content_hash"].as_str().map(|hash| hash.to_owned()),
            Some(blake3::hash(b"hello").to_hex().to_string()),
            "read file content-hashed"
        );
        assert!(event.pre_image_hash.is_none(), "read-only tool carries no pre-image hash");

        // Read-only success → clean row, safe to serve from cache.
        let root_hash = project_root_hash(root.path());
        let row = store
            .lookup(&root_hash, "a.md", &cancel)
            .await
            .expect("lookup succeeds")
            .expect("row observed");
        assert!(!row.dirty, "read-only success brands the row clean");
        assert_eq!(row.generation, "gen-abc");
        assert_eq!(row.last_agent_id.as_deref(), Some("writer-agent"));
        assert_eq!(row.project_root_hash, root_hash, "row lands in the project root's scope");
    }

    #[tokio::test]
    async fn file_affecting_success_dirties_rows_and_carries_pre_image_hash() {
        let (_dir, pool) = test_pool().await;
        let (ctx, store) = facts_for(&pool);
        let root = tempfile::tempdir().expect("tempdir created");
        let target = root.path().join("b.rs");
        std::fs::write(&target, b"old").expect("write fixture");
        let cancel = cancel();

        // Seed a clean cached fact, then record a successful write.
        let root_hash = project_root_hash(root.path());
        store
            .apply_observed(
                "evt-0",
                "seeder",
                unix_ms(),
                &ToolExecutedPayload {
                    agent_id: Some("seeder".to_owned()),
                    task_id: None,
                    run_id: None,
                    tool: "filesystem".to_owned(),
                    args: serde_json::json!({}),
                    success: true,
                    exit_code: None,
                    generation: "g0".to_owned(),
                    project_root_hash: root_hash.clone(),
                    paths: vec![ObservedPath {
                        path: "b.rs".to_owned(),
                        size_bytes: Some(3),
                        mtime_ms: Some(1),
                        content_hash: Some("pre".to_owned()),
                    }],
                    served_from: None,
                    canonical_tool: None,
                    canonical_operation: None,
                    failure: None,
                },
                &cancel,
            )
            .await
            .expect("seed applies");

        let pre_images = ctx.pre_image_hashes(root.path(), &["b.rs".to_owned()], &cancel).await;
        assert_eq!(
            pre_images.get("b.rs").and_then(|hash| hash.clone()).as_deref(),
            Some("pre"),
            "pre-image hash read from the derived store"
        );

        std::fs::write(&target, b"new content").expect("mutate fixture");

        ctx.record_tool_executed(
            &ToolExecutedFact {
                session_id: "session-1",
                task_id: None,
                run_id: None,
                generation: "g1",
                project_root: root.path(),
                tool: "write_file",
                args: &serde_json::json!({ "path": "b.rs", "content": "new content" }),
                success: true,
                outcome: ToolOutcome::Ok,
                exit_code: None,
                paths: &["b.rs".to_owned()],
                file_affecting: true,
                pre_image_hashes: pre_images,
                canonical_tool: None,
                canonical_operation: None,
                failure: None,
            },
            &cancel,
        )
        .await;

        let events = load_tool_events(&pool).await;
        let event = events
            .iter()
            .find(|event| event.kind == WhiteboardKind::ToolExecuted)
            .expect("ToolExecuted event present");
        assert_eq!(
            event.pre_image_hash.as_deref(),
            Some("pre"),
            "single-path write carries the pre-write hash"
        );

        let row =
            store.lookup(&root_hash, "b.rs", &cancel).await.expect("lookup").expect("row present");
        assert!(row.dirty, "file-affecting success dirties the row");
    }

    #[tokio::test]
    async fn failed_tools_are_recorded_with_success_false() {
        let (_dir, pool) = test_pool().await;
        let (ctx, _store) = facts_for(&pool);
        let root = tempfile::tempdir().expect("tempdir created");
        std::fs::write(root.path().join("c.txt"), b"x").expect("write fixture");
        let cancel = cancel();

        // A failed read-only tool: event recorded (audit trail) but no sync.
        ctx.record_tool_executed(
            &ToolExecutedFact {
                session_id: "session-1",
                task_id: None,
                run_id: Some("run-1"),
                generation: "",
                project_root: root.path(),
                tool: "filesystem",
                args: &serde_json::json!({ "operation": "read", "path": "c.txt" }),
                success: false,
                outcome: ToolOutcome::Failed,
                exit_code: Some(1),
                paths: &["c.txt".to_owned()],
                file_affecting: false,
                pre_image_hashes: HashMap::new(),
                canonical_tool: None,
                canonical_operation: None,
                failure: None,
            },
            &cancel,
        )
        .await;

        let events = load_tool_events(&pool).await;
        assert_eq!(events.len(), 1, "failed execution still recorded");
        assert_eq!(events[0].payload["success"], false);
        assert_eq!(events[0].payload["exit_code"], 1);
        assert_eq!(events[0].payload["outcome"], "failed");
    }

    #[tokio::test]
    async fn disabled_writer_is_a_fail_soft_noop() {
        let ctx = ToolFactContext::new(None, "ghost");
        let cancel = cancel();
        ctx.record_tool_executed(
            &ToolExecutedFact {
                session_id: "session-1",
                task_id: None,
                run_id: None,
                generation: "",
                project_root: Path::new("."),
                tool: "anything",
                args: &serde_json::json!({}),
                success: true,
                outcome: ToolOutcome::Ok,
                exit_code: None,
                paths: &["x".to_owned()],
                file_affecting: true,
                pre_image_hashes: HashMap::new(),
                canonical_tool: None,
                canonical_operation: None,
                failure: None,
            },
            &cancel,
        )
        .await;
        // No panic, nothing persisted (no pool to persist to).
    }

    #[test]
    fn oversized_args_become_a_fingerprint() {
        let big = serde_json::json!({ "content": "x".repeat(MAX_CANONICAL_ARGS_BYTES + 1) });
        let compact = serde_json::to_string(&big).expect("json serializes");
        let canon = canonical_args(&big);
        assert!(canon.get("hash").is_some(), "oversized args fingerprinted");
        assert_eq!(
            canon["len"].as_u64(),
            Some(compact.len() as u64),
            "len reflects the serialized byte size (content plus JSON framing)"
        );

        let small = serde_json::json!({ "a": 1 });
        assert_eq!(canonical_args(&small), small, "small args stored verbatim");
    }

    #[test]
    fn pre_image_column_only_for_single_path_writes() {
        let root = Path::new(".");
        let args = serde_json::json!({});
        fn make<'a>(
            file_affecting: bool,
            paths: &'a [String],
            root: &'a Path,
            args: &'a serde_json::Value,
            pre_images: &'a HashMap<String, Option<String>>,
        ) -> ToolExecutedFact<'a> {
            ToolExecutedFact {
                session_id: "s",
                task_id: None,
                run_id: None,
                generation: "",
                project_root: root,
                tool: "t",
                args,
                success: true,
                outcome: ToolOutcome::Ok,
                exit_code: None,
                paths,
                file_affecting,
                pre_image_hashes: pre_images.clone(),
                canonical_tool: None,
                canonical_operation: None,
                failure: None,
            }
        }
        let single = HashMap::from([("one.md".to_owned(), Some("h".to_owned()))]);
        assert_eq!(
            single_path_pre_image(&make(true, &["one.md".to_owned()], root, &args, &single))
                .as_deref(),
            Some("h"),
            "single-path write carries pre-image"
        );
        // The tool echoes the resolved absolute path of the SAME target in its
        // output; that spelling is reduced to its canonical key (ADR-65 F5d) —
        // and here it does not canonicalize under the `"."` test root, so it is
        // skipped and the single in-root spelling still yields the pre-image.
        let abs = Path::new("/sandbox").join("one.md");
        let abs_str = abs.to_string_lossy().into_owned();
        assert_eq!(
            single_path_pre_image(&make(
                true,
                &["one.md".to_owned(), abs_str],
                root,
                &args,
                &single
            ))
            .as_deref(),
            Some("h"),
            "raw + resolved spelling of one target still yields the pre-image"
        );
        let multi = HashMap::from([
            ("one.md".to_owned(), Some("h".to_owned())),
            ("two.md".to_owned(), Some("h2".to_owned())),
        ]);
        assert_eq!(
            single_path_pre_image(&make(
                true,
                &["one.md".to_owned(), "two.md".to_owned()],
                root,
                &args,
                &multi
            )),
            None,
            "multi-target write has no pre-image hash"
        );
        assert_eq!(
            single_path_pre_image(&make(false, &["one.md".to_owned()], root, &args, &single)),
            None,
            "read-only tool has no pre-image hash"
        );
    }

    #[test]
    fn canonical_project_path_collapses_dots_and_rejects_escapes() {
        let root = Path::new("/work/proj");
        assert_eq!(canonical_project_path(root, "a.md").as_deref(), Some("a.md"));
        assert_eq!(canonical_project_path(root, "./a.md").as_deref(), Some("a.md"));
        assert_eq!(canonical_project_path(root, "src/../a.md").as_deref(), Some("a.md"));
        assert_eq!(
            canonical_project_path(root, "src\\sub\\f.rs").as_deref(),
            Some("src/sub/f.rs"),
            "backslashes normalize to forward slashes"
        );
        assert_eq!(
            canonical_project_path(root, "/work/proj/src/lib.rs").as_deref(),
            Some("src/lib.rs"),
            "absolute in-root paths strip to the canonical relative key"
        );
        assert!(
            canonical_project_path(root, "/work/proj").is_none(),
            "the root itself is not a file key"
        );
        assert!(canonical_project_path(root, "..").is_none(), "an escaping `..` is not observable");
        assert!(
            canonical_project_path(root, "../other/a.md").is_none(),
            "a path above the root is not observable"
        );
        assert!(
            canonical_project_path(root, "/etc/passwd").is_none(),
            "an absolute path outside the root is not observable"
        );
        assert!(canonical_project_path(root, "").is_none(), "an empty path has no key");
    }

    #[test]
    fn project_root_hash_is_stable_and_distinct() {
        let a = Path::new("/work/proj");
        let a_trailing = Path::new("/work/proj/");
        let b = Path::new("/work/proj2");
        assert_eq!(
            project_root_hash(a),
            project_root_hash(a_trailing),
            "a trailing slash is insignificant to the canonical root identity"
        );
        assert_ne!(project_root_hash(a), project_root_hash(b), "different roots hash differently");
    }

    #[test]
    fn single_path_pre_image_matches_canonical_spellings() {
        let root = Path::new("/sandbox");
        let args = serde_json::json!({});
        let single = HashMap::from([("a.md".to_owned(), Some("h".to_owned()))]);

        // "./a.md" and "a.md" canonicalize to the same key → still one target.
        let paths = vec!["a.md".to_owned(), "./a.md".to_owned()];
        let fact = ToolExecutedFact {
            session_id: "s",
            task_id: None,
            run_id: None,
            generation: "",
            project_root: root,
            tool: "t",
            args: &args,
            success: true,
            outcome: ToolOutcome::Ok,
            exit_code: None,
            paths: &paths,
            file_affecting: true,
            pre_image_hashes: single.clone(),
            canonical_tool: None,
            canonical_operation: None,
            failure: None,
        };
        assert_eq!(
            single_path_pre_image(&fact).as_deref(),
            Some("h"),
            "same canonical key from multiple spellings is still one target"
        );

        // The absolute in-root spelling collapses to the same key.
        let paths = vec!["a.md".to_owned(), "/sandbox/a.md".to_owned()];
        let fact = ToolExecutedFact {
            session_id: "s",
            task_id: None,
            run_id: None,
            generation: "",
            project_root: root,
            tool: "t",
            args: &args,
            success: true,
            outcome: ToolOutcome::Ok,
            exit_code: None,
            paths: &paths,
            file_affecting: true,
            pre_image_hashes: single,
            canonical_tool: None,
            canonical_operation: None,
            failure: None,
        };
        assert_eq!(
            single_path_pre_image(&fact).as_deref(),
            Some("h"),
            "raw + resolved spelling of one target still yields the pre-image"
        );
    }

    /// W1 S1: the writer stamps the call-site `outcome` on the payload while
    /// keeping `success` exactly as passed (compatible).
    #[tokio::test]
    async fn writer_records_ok_outcome_for_success() {
        use concerto_sessions::whiteboard::ToolOutcome;

        let (_dir, pool) = test_pool().await;
        let (ctx, _store) = facts_for(&pool);
        let root = tempfile::tempdir().expect("tempdir created");
        std::fs::write(root.path().join("a.md"), b"hello").expect("write fixture");
        let cancel = cancel();

        ctx.record_tool_executed(
            &ToolExecutedFact {
                session_id: "session-1",
                task_id: None,
                run_id: None,
                generation: "",
                project_root: root.path(),
                tool: "filesystem",
                args: &serde_json::json!({ "operation": "read", "path": "a.md" }),
                success: true,
                outcome: ToolOutcome::Ok,
                exit_code: None,
                paths: &["a.md".to_owned()],
                file_affecting: false,
                pre_image_hashes: HashMap::new(),
                canonical_tool: None,
                canonical_operation: None,
                failure: None,
            },
            &cancel,
        )
        .await;

        let events = load_tool_events(&pool).await;
        assert_eq!(events.len(), 1, "one ToolExecuted event appended");
        assert_eq!(events[0].payload["success"], true, "success kept as passed");
        assert_eq!(events[0].payload["outcome"], "ok", "call-site outcome stamped");
    }

    /// W1 S1: a tool that ran and reported failure records `failed` through
    /// the real writer (with the real call-site classification).
    #[tokio::test]
    async fn writer_records_failed_outcome_for_execution_failure() {
        let (_dir, pool) = test_pool().await;
        let (ctx, _store) = facts_for(&pool);
        let root = tempfile::tempdir().expect("tempdir created");
        std::fs::write(root.path().join("c.txt"), b"x").expect("write fixture");
        let cancel = cancel();
        let error = concerto_core::ToolError::ExecutionFailed { message: "boom".into() };

        ctx.record_tool_executed(
            &ToolExecutedFact {
                session_id: "session-1",
                task_id: None,
                run_id: None,
                generation: "",
                project_root: root.path(),
                tool: "filesystem",
                args: &serde_json::json!({ "operation": "read", "path": "c.txt" }),
                success: false,
                outcome: tool_outcome_for_error(&error),
                exit_code: None,
                paths: &["c.txt".to_owned()],
                file_affecting: false,
                pre_image_hashes: HashMap::new(),
                canonical_tool: None,
                canonical_operation: None,
                failure: None,
            },
            &cancel,
        )
        .await;

        let events = load_tool_events(&pool).await;
        assert_eq!(events.len(), 1, "failed execution still recorded");
        assert_eq!(events[0].payload["success"], false, "success kept as passed");
        assert_eq!(events[0].payload["outcome"], "failed", "execution failure is failed");
    }

    /// W1 S1: a policy refusal never executed — `denied` through the real
    /// writer (with the real call-site classification).
    #[tokio::test]
    async fn writer_records_denied_outcome_for_policy_refusal() {
        let (_dir, pool) = test_pool().await;
        let (ctx, store) = facts_for(&pool);
        let root = tempfile::tempdir().expect("tempdir created");
        std::fs::write(root.path().join("d.txt"), b"x").expect("write fixture");
        let cancel = cancel();
        let error = concerto_core::ToolError::PolicyDenied { rule: "deny_all".into() };

        ctx.record_tool_executed(
            &ToolExecutedFact {
                session_id: "session-1",
                task_id: None,
                run_id: None,
                generation: "",
                project_root: root.path(),
                tool: "write_file",
                args: &serde_json::json!({ "path": "d.txt" }),
                success: false,
                outcome: tool_outcome_for_error(&error),
                exit_code: None,
                paths: &["d.txt".to_owned()],
                file_affecting: false,
                pre_image_hashes: HashMap::new(),
                canonical_tool: None,
                canonical_operation: None,
                failure: None,
            },
            &cancel,
        )
        .await;

        let events = load_tool_events(&pool).await;
        assert_eq!(events.len(), 1, "refused attempt still recorded");
        assert_eq!(events[0].payload["success"], false, "success kept as passed");
        assert_eq!(events[0].payload["outcome"], "denied", "policy refusal is denied");
        let root_hash = project_root_hash(root.path());
        assert!(
            store.lookup(&root_hash, "d.txt", &cancel).await.expect("lookup succeeds").is_none(),
            "a denied read syncs no derived row"
        );
    }

    /// W1 S1: a cancelled/timed-out tool records `interrupted` through the
    /// real writer (with the real call-site classification).
    #[tokio::test]
    async fn writer_records_interrupted_outcome_for_cancelled_tool() {
        let (_dir, pool) = test_pool().await;
        let (ctx, _store) = facts_for(&pool);
        let root = tempfile::tempdir().expect("tempdir created");
        std::fs::write(root.path().join("e.txt"), b"x").expect("write fixture");
        let cancel = cancel();
        let error = concerto_core::ToolError::Cancelled;

        ctx.record_tool_executed(
            &ToolExecutedFact {
                session_id: "session-1",
                task_id: None,
                run_id: None,
                generation: "",
                project_root: root.path(),
                tool: "shell",
                args: &serde_json::json!({ "command": "sleep 60" }),
                success: false,
                outcome: tool_outcome_for_error(&error),
                exit_code: None,
                paths: &["e.txt".to_owned()],
                file_affecting: false,
                pre_image_hashes: HashMap::new(),
                canonical_tool: None,
                canonical_operation: None,
                failure: None,
            },
            &cancel,
        )
        .await;

        let events = load_tool_events(&pool).await;
        assert_eq!(events.len(), 1, "interrupted execution still recorded");
        assert_eq!(events[0].payload["success"], false, "success kept as passed");
        assert_eq!(events[0].payload["outcome"], "interrupted", "cancellation is interrupted");
    }

    /// W1 S1: the call-site classification — denied is a policy/approval/
    /// capability refusal that never executed, interrupted is cancellation
    /// or timeout, everything else that ran and reported failure is failed.
    #[test]
    fn tool_error_classification_maps_denied_interrupted_and_failed() {
        use concerto_core::ToolError;
        use concerto_sessions::whiteboard::ToolOutcome;

        assert_eq!(
            tool_outcome_for_error(&ToolError::PolicyDenied { rule: "r".into() }),
            ToolOutcome::Denied,
            "policy denial never executed"
        );
        assert_eq!(
            tool_outcome_for_error(&ToolError::PausedAwaitingApproval {
                tool_name: "shell".into(),
                detail: "d".into(),
                input_hash: "h".into(),
                correlation_id: concerto_core::ids::Ulid::new(),
                timeout_secs: 30,
            }),
            ToolOutcome::Denied,
            "approval pause never executed"
        );
        assert_eq!(
            tool_outcome_for_error(&ToolError::Cancelled),
            ToolOutcome::Interrupted,
            "cancellation is interrupted"
        );
        assert_eq!(
            tool_outcome_for_error(&ToolError::Timeout { timeout_secs: 30 }),
            ToolOutcome::Interrupted,
            "timeout is interrupted"
        );
        for error in [
            ToolError::ExecutionFailed { message: "boom".into() },
            ToolError::NotARepository { message: "no repo".into() },
            ToolError::VirtualFsConflict {
                path: camino::Utf8PathBuf::from("a.md"),
                reason: "conflict".into(),
            },
            ToolError::RollbackNotSupported,
            ToolError::LspError { message: "lsp down".into() },
            ToolError::Io(std::io::Error::other("io")),
        ] {
            assert_eq!(
                tool_outcome_for_error(&error),
                ToolOutcome::Failed,
                "a tool that ran and reported failure is failed: {error}"
            );
        }
    }

    /// ADR-82 slice 2: a failed execution records its typed failure
    /// envelope on the event payload, and the derived-store payload decodes
    /// it back — the additive `failure` key round-trips through the writer.
    #[tokio::test]
    async fn writer_records_typed_failure_envelope_for_failed_tool() {
        use concerto_core::tool_failure::{ToolFailure, ToolFailureContext};

        let (_dir, pool) = test_pool().await;
        let (ctx, _store) = facts_for(&pool);
        let root = tempfile::tempdir().expect("tempdir created");
        std::fs::write(root.path().join("c.txt"), b"x").expect("write fixture");
        let cancel = cancel();
        let error = concerto_core::ToolError::Timeout { timeout_secs: 30 };
        let failure = ToolFailure::from_error(&error, ToolFailureContext::builtin());

        ctx.record_tool_executed(
            &ToolExecutedFact {
                session_id: "session-1",
                task_id: None,
                run_id: None,
                generation: "",
                project_root: root.path(),
                tool: "shell",
                args: &serde_json::json!({ "command": "sleep 60" }),
                success: false,
                outcome: tool_outcome_for_error(&error),
                exit_code: None,
                paths: &["c.txt".to_owned()],
                file_affecting: false,
                pre_image_hashes: HashMap::new(),
                canonical_tool: None,
                canonical_operation: None,
                failure: Some(&failure),
            },
            &cancel,
        )
        .await;

        let events = load_tool_events(&pool).await;
        assert_eq!(events.len(), 1, "failed execution still recorded");
        assert_eq!(
            events[0].payload["failure"]["code"], "exec.timeout",
            "the envelope rides the event payload"
        );
        assert_eq!(events[0].payload["failure"]["disposition"], "bounded-retry-with-backoff");
        let payload: ToolExecutedPayload =
            serde_json::from_value(events[0].payload.clone()).expect("payload decodes");
        assert_eq!(
            payload.failure.as_ref().map(|failure| failure.code.as_str()),
            Some("exec.timeout"),
            "the derived-store payload carries the envelope"
        );
    }

    /// W1 S5: the writer persists no free-text failure — no stderr, no
    /// message/error-text keys on the event payload.
    #[tokio::test]
    async fn writer_payload_carries_no_free_text_failure() {
        use concerto_sessions::whiteboard::ToolOutcome;

        let (_dir, pool) = test_pool().await;
        let (ctx, _store) = facts_for(&pool);
        let root = tempfile::tempdir().expect("tempdir created");
        let cancel = cancel();

        ctx.record_tool_executed(
            &ToolExecutedFact {
                session_id: "session-1",
                task_id: None,
                run_id: None,
                generation: "",
                project_root: root.path(),
                tool: "shell",
                args: &serde_json::json!({ "command": "exit 101" }),
                success: false,
                outcome: ToolOutcome::Failed,
                exit_code: Some(101),
                paths: &[],
                file_affecting: false,
                pre_image_hashes: HashMap::new(),
                canonical_tool: None,
                canonical_operation: None,
                failure: None,
            },
            &cancel,
        )
        .await;

        let events = load_tool_events(&pool).await;
        assert_eq!(events.len(), 1);
        for key in ["stderr", "stderr_tail", "stdout_tail", "message", "error_text", "error"] {
            assert!(
                events[0].payload.get(key).is_none(),
                "no free-text failure key {key:?} on the payload"
            );
        }
        assert_eq!(events[0].payload["exit_code"], 101, "structure (exit code) still recorded");
    }
}
