//! Write gate — ADR-60 D4 vertical slice (S2): the single
//! policy-enforcement and durability chokepoint for agent tool writes.
//!
//! ## Ordering invariant (WAL-before-execute)
//!
//! Every [`WriteGate::submit`] request is evaluated once, durably recorded on
//! the whiteboard, and only then executed:
//!
//! 1. **Replay check** — a `call_id` that already has a terminal decision
//!    (`write-applied` or `write-rejected`) never re-evaluates or re-executes
//!    (set-once semantics, ADR-60 D4 "dedup by `event_id`"). A
//!    `write-applied` replay returns the stored outcome with
//!    `replayed: true`.
//! 2. **Policy** — `Allow` proceeds. An approval-required verdict
//!    (`RequireApproval` / `RequireApprovalWithTimeout`) first consults the
//!    run's approval sink, before any permit, lock, pre-image, or WAL work: an
//!    approve proceeds exactly as `Allow`, while deny / no-sink / sink-error /
//!    cancellation fall through fail-closed. Any remaining non-`Allow` verdict
//!    appends `write-rejected` (event_id = `call_id`) and returns
//!    [`GateError::Denied`].
//! 3. **Pre-image** — for `filesystem` write/delete/move/copy requests the
//!    target's current bytes are hashed (blake3) before any terminal decision,
//!    so both `write-applied` and `write-rejected` events carry the pre-image
//!    when computable, letting later attribution prove which bytes the agent
//!    changed (ADR-60 D5).
//! 4. **WAL append** — `write-applied` is committed **before** the tool runs;
//!    a crash after this point replays as `replayed: true`, never re-executed.
//! 5. **Execute** — results return; execution errors log a `failure` event
//!    (causation = `call_id`) and propagate, unless the attempt was cancelled
//!    (cancellation leaves no `failure` row — the `write-applied` WAL entry is
//!    not a stray event, it is the durability contract).
//!
//! ## One policy engine
//!
//! The gate shares the *same* [`PolicyEngine`] instance the [`ToolExecutor`]
//! executes under. It is not a second, parallel policy decision — there is
//! exactly one enforcement point, so the audit trail and the gate's verdict
//! cannot diverge.
//!
//! ## Concurrency
//!
//! - **Replay-race claim**: an in-process per-`call_id` claim set
//!   (`Mutex<HashMap<call_id, Arc<Mutex<()>>>>`) serializes concurrent
//!   retries of the same id. The first touch inserts the claim lock and
//!   awaits it — a `tokio` mutex, so a waiter can never lose a wakeup, and
//!   cancellation is race-free via `select!`. The winner holds the lock for
//!   the whole gated op through an RAII guard whose `Drop` removes the map
//!   entry identity-checked (`Arc::ptr_eq`), so a re-inserted claim for the
//!   same id is never clobbered. Losers wake to re-check the durable log
//!   and replay instead of re-executing.
//! - **Per-agent limiter**: every agent has its own FIFO [`Semaphore`]
//!   (default cap 1, configurable via [`WriteGate::new`]), acquired after
//!   the claim — and, since approval surfacing, after policy evaluation and
//!   any approval consultation, so a parked approval never holds a permit.
//!   Agents do not block one another.
//! - **Cancellation** is honored at every await point (claim lock, limiter,
//!   policy evaluation), surfacing as [`GateError::Cancelled`] without
//!   appending a `failure` row.
//!
//! ## Shared-file conflicts (ADR-60 D5)
//!
//! - **Optimistic `base_version` checks**: a request declaring the hash of a
//!   versioned target's state is refused with [`GateError::Conflict`] — no
//!   whiteboard row — when the target's current pre-image hash differs.
//! - **Hunk-aware staging**: when the declared base diverged but this write
//!   touches *different lines* than the sibling's intervening change, the
//!   write's hunks are spliced onto the current content
//!   ([`crate::hunk::stage_three_way`]) instead of refusing, so disjoint
//!   concurrent edits both survive. Same-hunk collisions surface loudly for
//!   manual resolution; anything undiffable (CRLF/binary/unobserved base)
//!   falls back to the file-level check — never to silent loss.
//! - **Explicit lock tokens** reserve hot shared files for exclusive write:
//!   [`WriteGate::acquire_lock`] / [`WriteGate::release_lock`] manage an
//!   in-memory TTL table, checked inside [`WriteGate::submit`] before the
//!   conflict logic — a foreign-held lock is a loud [`GateError::Conflict`]
//!   carrying holder info, never a silent race or drop.
//!
//! ## Artifact ownership (issue #61)
//!
//! Every gated write's versioned targets participate in artifact ownership
//! (`crate::ownership::OwnershipTable`, ADR-style rules in the module docs):
//!
//! - **Acquire is atomic with the write decision**: after all conflict
//!   checks pass, just before the WAL append, unowned targets are inserted
//!   (acquiring event = `call_id`) and the applied payload records them as
//!   `ownership_acquired`; a failed append rolls the batch back.
//! - **Enforcement**: a write by a non-owner to an owned target is rejected
//!   fail-closed (`GateError::OwnershipConflict`, naming the owner and its
//!   owning event) BEFORE any WAL append — a policy grant never overrides
//!   it (ownership is orthogonal to policy).
//! - **Release/transfer/stale** are explicit lifecycle operations on the
//!   gate ([`WriteGate::release_agent`], [`WriteGate::transfer_ownership`],
//!   [`WriteGate::mark_artifact_stale`]), each appending an
//!   `ownership-event` audit record. Transfers only move from the actual
//!   current owner with a coordinator decision id; never a steal.
//! - **Reads never consult ownership.**
//!
//! ## Fairness across agents (ADR-60 D4 — resolved)
//!
//! D4's fairness requirement is "no chatty-agent starvation"; the gate
//! satisfies it *structurally*, not with a cross-agent scheduler:
//!
//! - **Scheduling model.** Every agent owns a private FIFO in-flight limiter
//!   ([`Semaphore`], cap = [`WriteGate::new`]'s `max_in_flight_per_agent`,
//!   default 1). Demand beyond the cap parks on the agent's *own* semaphore
//!   in arrival order; agents never contend for one another's permits, and
//!   tool execution runs concurrently across agents. There is no cross-agent
//!   queue inside the gate, so one agent's backlog can neither delay nor
//!   reorder a sibling's write: the sibling proceeds as soon as its own
//!   permit is free, and its WAL append is sequenced ahead of the parked
//!   backlog (pinned by
//!   `per_agent_limiter_bounds_concurrency_but_agents_are_independent`).
//! - **Backpressure.** In-flight gated ops are bounded per agent (total
//!   bound: roster size × cap), and no other queue exists to grow. The wired
//!   callers add no buffering: the supervised child is a strictly sequential
//!   one-request-at-a-time client (`gate_proxy.rs`) and the in-process loop
//!   awaits each tool call, so each agent holds at most one write in flight
//!   in practice and backpressure propagates to the agent loop instead of
//!   accumulating at the gate.
//! - **The one cross-agent serialization point** is the whiteboard WAL
//!   append (`gate_seq` assignment under SQLite's write lock). Appends are
//!   single short transactions; contention is bounded by the pool's
//!   `busy_timeout` and surfaces as [`GateError::Whiteboard`] — never as
//!   silent deferral or reordering.
//! - **Why not weighted round-robin.** WRR presupposes a serialized gate
//!   queue it can fairly interleave. This gate is deliberately
//!   non-serialized (per-agent isolation + concurrent cross-agent
//!   execution), so there is no queue to schedule: adding one (a global
//!   execution cap) would slow every agent down to ration a resource nobody
//!   contends for. The WRR mechanism is superseded by per-agent isolation;
//!   the requirement it served holds (see ADR-60 D4 implementation notes).
//!
//! ## Approval surfacing (ADR-60 — closed)
//!
//! The gate consults the run's approval sink for approval-required verdicts
//! (deny / no-sink / sink-error / cancellation all fail closed). The consult
//! runs after the eager verdict — so a hard `Deny` never prompts — and before
//! the per-agent limiter, any ownership or version lock, pre-image capture, or
//! WAL work, so a parked desktop approval holds **no permit, no ownership/lock
//! table entry, and no pre-image or WAL resource**. It does hold the
//! per-`call_id` claim mutex taken in [`WriteGate::submit_dedup`] — that claim
//! is exactly what serializes concurrent retries of the same `call_id`, is
//! scoped to that one call, and is released on completion or cancellation. See
//! [`WriteGate::run_gated`].
//!
//! An approval covers the action as the sink saw it: when three-way hunk
//! staging (ADR-60 D5) splices the approved write's hunks onto the current
//! base before execution, only content covered by that approval is carried
//! into the executed bytes.
//!
//! (The other two former "S4" entries are closed: supervisor wiring exists —
//! `supervisor.rs::handle_execute_tool` and `in_process_gate.rs` both route
//! every agent write through [`WriteGate::submit`] — and fairness is
//! resolved above.)

mod read_versions;

use crate::hunk::{stage_three_way, HunkStaging};
use crate::ownership::{OwnershipRecord, OwnershipState, OwnershipTable, OwnershipVerdict};
use concerto_core::checkpoint::versioned_fs_targets;
use concerto_core::error::{PolicyError, ToolError};
use concerto_core::executor::ToolExecutor;
use concerto_core::ids::{new_id, Ulid};
use concerto_core::traits::approval::ApprovalDecision;
use concerto_core::traits::policy::PolicyEngine;
use concerto_core::types::{
    CapabilitySet, PolicyAction, PolicyVerdict, SessionContext, ToolDefinition,
};
use concerto_core::CancellationToken;
use concerto_sessions::file_checkpoints::FileCheckpointStore;
use concerto_sessions::whiteboard::{
    append_whiteboard_event, latest_gate_seq, load_whiteboard_events_up_to, write_applied_payload,
    NewWhiteboardEvent, WhiteboardKind,
};
use concerto_sessions::SessionError;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use thiserror::Error;
use tokio::sync::Semaphore;

/// Per-agent pre-image source for write attribution (ADR-60 D5).
///
/// The gate calls [`PreImageReader::read`] for the target path of a
/// `filesystem` write/delete/move/copy *before* the `write-applied` event is
/// appended, and persists the blake3 hash of the returned bytes on the event.
#[async_trait::async_trait]
pub trait PreImageReader: Send + Sync {
    /// Return the raw bytes of `relative_path` under the project root, or
    /// `None` when the file does not exist.
    async fn read(&self, relative_path: &Path) -> std::io::Result<Option<Vec<u8>>>;
}

/// Default [`PreImageReader`] that reads files under a project root via
/// `tokio::fs`.
pub struct FilePreImageReader {
    project_root: PathBuf,
}

impl FilePreImageReader {
    pub fn new(project_root: impl Into<PathBuf>) -> Self {
        Self { project_root: project_root.into() }
    }
}

#[async_trait::async_trait]
impl PreImageReader for FilePreImageReader {
    async fn read(&self, relative_path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        let absolute = self.project_root.join(relative_path);
        match tokio::fs::read(&absolute).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// One write request submitted to the gate by an agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateRequest {
    /// Caller-generated idempotency key (uuid v4 per ADR-60 D3); re-submitting
    /// an existing `call_id` replays the stored decision without re-executing.
    pub call_id: String,
    /// Agent producing the write (whiteboard attribution).
    pub agent_id: String,
    /// Tool name to execute, e.g. `filesystem`.
    ///
    /// ADR-82 slice 1: on the accounting path this carries the **canonical
    /// policy-view** name after [`WriteGate::canonicalize_request`] rewrites an
    /// alias request (a `write` alias resolves to `filesystem`); the registered
    /// name is preserved in [`Self::registered_as`] and is what actually
    /// executes. Non-alias requests are unchanged.
    pub tool: String,
    /// Tool input (policy-evaluated and passed through to the tool).
    ///
    /// ADR-82 slice 1: canonicalization replaces an alias's raw input with the
    /// policy-view input (`operation` forced) so the gate's versioned targets,
    /// pre-image capture and conflict check key on the canonical operation.
    pub input: serde_json::Value,
    /// ADR-82 slice 1: the **registered** tool name the caller invoked, present
    /// only when [`WriteGate::canonicalize_request`] rewrote [`Self::tool`] to a
    /// different canonical name (i.e. the request was an alias). It is the name
    /// the gate executes and the identity echoed onto the `WriteApplied`
    /// payload's `registered_as` key. Absent for non-alias requests and for
    /// every client that predates the field (`#[serde(default)]`); never sent
    /// supervisor-bound, where canonicalization happens (skip-if-none keeps the
    /// wire unchanged).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registered_as: Option<String>,
    /// Owning session, when known.
    pub session_id: Option<String>,
    /// Subscription/topic filter.
    pub scope: String,
    /// Structured-state key for future #152 reads (ADR-60 D7); not a FK.
    pub plan_id: Option<String>,
    /// Trigger `event_id` / HLC that caused this write (optional).
    pub causation: Option<String>,
    /// ADR-60 D5 optimistic concurrency: per-relative-target blake3 hex hashes
    /// the caller believes it is editing (its "base versions"), keyed by the
    /// same relative paths [`versioned_targets`] produces. When a versioned
    /// (mutated) target carries a declared claim here, the gate refuses with
    /// [`GateError::Conflict`] — and appends nothing to the whiteboard — if
    /// the target's current pre-image hash differs, so a sibling agent's
    /// intervening write to that target is never silently overwritten. An
    /// absent target can carry the reserved `<absent>` claim after an absence
    /// observation. Unobserved fresh creates retain the no-claim behavior;
    /// a target without any claim is not conflict-checked. Missing claims are
    /// filled from read observations before the arrival-time fallback. Claims on read-only
    /// targets (the `copy` source, see [`versioned_targets`]) are ignored.
    /// Empty on the wire for clients that predate the field (deserializes to
    /// an empty map via `#[serde(default)]`).
    #[serde(default)]
    pub base_versions: BTreeMap<String, String>,
    /// Orchestrator-authority marker carried onto the [`PolicyAction`] the gate
    /// builds for this request (see [`WriteGate::run_gated`]).
    ///
    /// TRUST BOUNDARY: only the in-process orchestrator path
    /// ([`crate::in_process_gate::InProcessGateBackend`]) may set this `true`;
    /// [`WriteGate::submit`] itself treats it as an ordinary request field. The
    /// supervisor's `handle_execute_tool` unconditionally forces it to `false`
    /// before evaluating any child-supplied request, so a supervised agent
    /// process can never acquire orchestrator authority by smuggling `true`
    /// over the wire — the child is untrusted by design. Defaults to `false`,
    /// including for every client that predates the field (`#[serde(default)]`).
    #[serde(default)]
    pub orchestrator_authority: bool,
}

/// Outcome of a gated write.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateOutcome {
    /// The `call_id` (== whiteboard `event_id` for the applied event).
    pub event_id: String,
    /// Global total order assigned by the whiteboard log.
    pub gate_seq: u64,
    /// `true` when the request was a replay of an already-applied write
    /// (dedup by `event_id`); the tool was NOT re-executed.
    pub replayed: bool,
    /// Tool output payload for fresh executions; a `{ "replayed": true }`
    /// marker for replays.
    pub result: serde_json::Value,
}

impl GateOutcome {
    /// A durable decision is recorded before execution. A replay proves
    /// neither that execution finished nor that any result is still current.
    pub(crate) fn into_tool_output(self) -> Result<concerto_core::types::ToolOutput, ToolError> {
        if self.replayed {
            return Err(ToolError::ExecutionFailed {
                message: "Write already recorded. No action was repeated. Inspect the current state before deciding whether to make another change.".into(),
            });
        }
        serde_json::from_value(self.result).map_err(|error| ToolError::ExecutionFailed {
            message: format!("gate outcome did not carry a ToolOutput: {error}"),
        })
    }
}

/// Errors from the write gate.
#[derive(Debug, Clone, Error)]
#[non_exhaustive]
pub enum GateError {
    /// Policy produced a non-`Allow` verdict (deny or approval required). A
    /// `write-rejected` event for the `call_id` was committed first.
    #[error("write {event_id} denied by policy: {reason}")]
    Denied {
        /// The rejected `call_id`.
        event_id: String,
        /// Human-readable verdict/reason for the rejection.
        reason: String,
    },
    /// ADR-60 D5 optimistic concurrency violation: the request declared a
    /// `base_versions` claim for a versioned (mutated) target and the
    /// target's current pre-image hash does not match (a sibling agent
    /// changed the file first, or the target no longer exists). Nothing is
    /// appended to the whiteboard — the write is surfaced loudly to the
    /// caller/supervisor for a manual-resolution path, never silently
    /// dropped.
    #[error("optimistic conflict on {event_id}: {reason}")]
    Conflict {
        /// The rejected `call_id`.
        event_id: String,
        /// Human-readable mismatch detail.
        reason: String,
    },
    /// Issue #61 ownership conflict: the request's versioned target is
    /// owned by another agent (recorded by that agent's first write, or a
    /// later coordinator-mediated transfer). Nothing is appended — the write
    /// is refused fail-closed BEFORE the WAL append. Ownership is
    /// orthogonal to policy: an allowed (policy-granted) write from a
    /// non-owner is still refused here; the conflict must be resolved by an
    /// explicit coordinator-mediated transfer
    /// ([`WriteGate::transfer_ownership`], a validated
    /// `DecisionKind::TransferOwnership` decision), never by a steal.
    #[error(
        "ownership conflict on {event_id}: artifact {path} is owned by agent '{owner}' \
         (acquired by event {acquiring_event}); obtain a coordinator-mediated transfer"
    )]
    OwnershipConflict {
        /// The rejected `call_id`.
        event_id: String,
        /// The contested artifact (canonical project-relative path).
        path: String,
        /// The owning agent.
        owner: String,
        /// The event id that recorded the owner's acquisition (its winning
        /// write, or the transfer decision that granted it).
        acquiring_event: String,
    },
    /// ADR-60 D5 explicit lock tokens: an acquire/release attempt on a path
    /// whose exclusive-write reservation belongs to a different agent or
    /// token. Only the lock-management API returns this; a *write* submitted
    /// against a foreign-held lock surfaces as [`GateError::Conflict`] with
    /// holder info instead.
    #[error("path {path} is locked for exclusive write by agent '{holder}'")]
    Locked {
        /// The contended relative target path.
        path: String,
        /// The agent currently holding (or owning) the reservation.
        holder: String,
    },
    /// Policy evaluation itself failed.
    #[error("policy evaluation failed: {0}")]
    Policy(String),
    /// Whiteboard write/read failed.
    #[error("whiteboard log error: {0}")]
    Whiteboard(String),
    /// Tool execution failed (after the WAL append committed); a `failure`
    /// event was logged with causation = `call_id`.
    #[error("tool execution failed: {0}")]
    Execution(String),
    /// Pre-image read for ADR-60 D5 attribution failed.
    #[error("pre-image capture failed: {0}")]
    PreImage(String),
    /// The request was cancelled before completion. If the `write-applied`
    /// WAL event had already committed, it remains (replay-safe); no
    /// `failure` event is logged for a cancellation.
    #[error("gate cancelled")]
    Cancelled,
    /// The request carried an invalid field.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
}

impl From<PolicyError> for GateError {
    fn from(error: PolicyError) -> Self {
        GateError::Policy(error.to_string())
    }
}

impl From<ToolError> for GateError {
    fn from(error: ToolError) -> Self {
        GateError::Execution(error.to_string())
    }
}

impl From<SessionError> for GateError {
    fn from(error: SessionError) -> Self {
        GateError::Whiteboard(error.to_string())
    }
}

/// Per-`call_id` in-flight claim lock. `tokio`'s mutex so waiting is
/// cancellation-safe via `select!` and a waiting locker can never lose a
/// wakeup (unlike a `Notify` handshake, which has a register-vs-notify race).
type ClaimLock = tokio::sync::Mutex<()>;

/// The in-process replay-race claim set: `call_id` → claim lock.
type ClaimSet = HashMap<String, Arc<ClaimLock>>;

/// RAII release for a claimed `call_id`: keeps the claim lock held for the
/// whole gated op, then — on drop, success and error alike — removes the map
/// entry and releases the lock, letting the next queued submitter of the
/// same `call_id` re-check the durable log and replay. The entry is removed
/// identity-checked so a re-inserted claim for the same id (which can only
/// appear after this guard's entry was already gone) is never clobbered.
struct InFlightClaim {
    call_id: String,
    claim: Arc<ClaimLock>,
    /// The owned claim lock; released when this struct drops (after the map
    /// entry removal in [`Drop::drop`]).
    _lock: tokio::sync::OwnedMutexGuard<()>,
    in_flight: Arc<Mutex<ClaimSet>>,
}

impl Drop for InFlightClaim {
    fn drop(&mut self) {
        if let Ok(mut map) = self.in_flight.lock() {
            if map.get(&self.call_id).is_some_and(|current| Arc::ptr_eq(current, &self.claim)) {
                map.remove(&self.call_id);
            }
        }
    }
}

/// A terminal whiteboard decision for a `call_id`.
enum StoredDecision {
    /// `write-applied` — replay returns the recorded outcome.
    Applied(u64),
    /// `write-rejected` — the request was denied earlier. Carries the row's
    /// `created_at` so the caller can tell this run's rejection (set-once)
    /// from an earlier run's stale one.
    Rejected {
        /// Unix epoch millis the rejection row was written.
        created_at: i64,
    },
}

/// Handle for an exclusive-write reservation on one path (ADR-60 D5 explicit
/// lock tokens, v1: hot shared files). Returned by
/// [`WriteGate::acquire_lock`]; pass it to [`WriteGate::release_lock`] to
/// free the path early. Reservations lapse lazily at `expires_at_ms`
/// (purged on the next acquire/submit/release touching the table) — there is
/// no background sweeper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockToken {
    /// Unguessable id proving ownership; a release with a stale or forged id
    /// is refused.
    pub token_id: String,
    /// The reserved relative target path (the [`versioned_targets`] form).
    pub path: String,
    /// The reserving agent; re-acquisition by the same agent refreshes.
    pub agent_id: String,
    /// Unix epoch millis after which the reservation lapses.
    pub expires_at_ms: i64,
}

/// The live reservation behind a [`LockToken`] (private mirror).
struct ActiveLock {
    token_id: String,
    agent_id: String,
    expires_at_ms: i64,
}

/// Exclusive-write reservations keyed by relative target path (ADR-60 D5).
/// In-memory by design for v1 — locks are advisory coordination between the
/// 3–6 agents of one supervised run sharing this gate process, not crash
/// state; the whiteboard remains the durable authority.
type LockTable = HashMap<String, ActiveLock>;

/// Upper bounds of the pre-image text cache (see [`PreImageTextCache`]).
const PRE_IMAGE_CACHE_MAX_FILES: usize = 64;
const PRE_IMAGE_CACHE_MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;
const PRE_IMAGE_CACHE_MAX_ENTRY_BYTES: usize = 4 * 1024 * 1024;

/// Bounded in-memory store of observed pre-image bytes, keyed by their blake3
/// hex — the recovery mechanism hunk-aware staging needs.
///
/// Every gated submit already reads each attributed path's bytes for the
/// pre-image hash (ADR-60 D5 attribution); caching them here lets the gate
/// later reconstruct "the base text an agent declared" from its hash alone,
/// without widening the wire format (`base_versions` carries hashes only).
/// A claimed base the gate never observed (e.g. a file that predates this
/// gate process and was never written through it) is simply absent, and
/// staging falls back to the file-level conflict check.
///
/// Content-addressed and FIFO-evicted under three caps (file count, total
/// bytes, single-entry bytes); oversized files are never cached, so writes to
/// them degrade gracefully to file-level checks.
#[derive(Default)]
struct PreImageTextCache {
    entries: HashMap<String, Arc<Vec<u8>>>,
    order: VecDeque<String>,
    total_bytes: usize,
}

impl PreImageTextCache {
    fn insert(&mut self, hash: String, bytes: Arc<Vec<u8>>) {
        if bytes.len() > PRE_IMAGE_CACHE_MAX_ENTRY_BYTES || self.entries.contains_key(&hash) {
            return;
        }
        self.total_bytes += bytes.len();
        self.order.push_back(hash.clone());
        self.entries.insert(hash, bytes);
        while self.total_bytes > PRE_IMAGE_CACHE_MAX_TOTAL_BYTES
            || self.entries.len() > PRE_IMAGE_CACHE_MAX_FILES
        {
            let Some(oldest) = self.order.pop_front() else { break };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.len());
            }
        }
    }

    fn get(&self, hash: &str) -> Option<Arc<Vec<u8>>> {
        self.entries.get(hash).cloned()
    }
}

/// The built-in verification service waits for governed shell calls through
/// this same gate. Holding the only execution permit while waiting for those
/// calls would deadlock. Keep verification requests bounded independently.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PermitKind {
    Execution,
    Verification,
}

impl PermitKind {
    fn for_request(req: &GateRequest) -> Self {
        if req.tool == crate::verify::VERIFY_RUN_TOOL_NAME && req.registered_as.is_none() {
            Self::Verification
        } else {
            Self::Execution
        }
    }
}

/// Policy-gated, whiteboard-logged tool execution (ADR-60 D4).
pub struct WriteGate {
    policy: Arc<dyn PolicyEngine>,
    executor: Arc<ToolExecutor>,
    log_pool: sqlx::SqlitePool,
    pre_image: Arc<dyn PreImageReader>,
    /// Session project dir handed to the executor (ADR-60 D4 session context).
    project_root: PathBuf,
    /// Concurrent write cap per agent (ADR-60 D4 limiter); default 1.
    max_in_flight_per_agent: usize,
    /// At most two FIFO semaphores per agent. All actual commands and
    /// mutations still share one execution limit, including verifier spawns.
    limits: Mutex<HashMap<(String, PermitKind), Arc<Semaphore>>>,
    /// In-process replay-race claim set: `call_id` → claim lock.
    in_flight: Arc<Mutex<ClaimSet>>,
    /// Exclusive-write reservations for hot shared files (ADR-60 D5 lock
    /// tokens); lazily purged of expired entries.
    locks: Arc<Mutex<LockTable>>,
    /// Issue #61: artifact ownership over versioned targets — first writer
    /// auto-acquires with the write decision, non-owner writes are refused,
    /// and the lifecycle (release/transfer/stale) is explicit and evented.
    ownership: Arc<Mutex<OwnershipTable>>,
    /// Observed pre-image bytes keyed by blake3 hex — lets hunk staging
    /// recover a claimed base text without a wire format change.
    text_cache: Mutex<PreImageTextCache>,
    /// Ephemeral claims for requests with no session identity. Identified
    /// sessions use the bounded durable read ledger instead.
    read_versions: Mutex<read_versions::ReadVersions>,
    /// ADR-82 slice 5 (a): checkpoint sidecar backfill target. When set, every
    /// gated write banks its pre-image bytes (already in hand for hashing)
    /// for active checkpoints covering the path — beside the `WriteApplied`
    /// append, never before the decision. `None` disables the seam.
    checkpoint_store: Option<FileCheckpointStore>,
    /// Run-start wall clock (Unix epoch millis, UTC) captured at construction.
    ///
    /// The gate is constructed once per run (the in-process single-agent path
    /// builds it inside `run_shared_agent`, and the supervisor builds its gate
    /// with its services), so this is the run's start marker for rejection
    /// scoping: a `write-rejected` row whose `created_at` is *older* than this
    /// belongs to an earlier run and must not stickily deny this run, while a
    /// row at or after it is this run's set-once decision. `applied` rows are
    /// never scoped by run — an applied write always replays (crash safety).
    ///
    /// Chosen over comparing `GateRequest::causation`: production callers
    /// (in-process and supervised alike) leave `causation` `None`, so a
    /// `None == None` comparison cannot prove a new run, and repurposing the
    /// field would corrupt its "trigger event" meaning. `created_at` is always
    /// populated and the per-run gate gives an exact local run boundary; the
    /// only residual edge is two runs starting within the same millisecond.
    run_started_at_ms: i64,
    provider_session: Option<Ulid>,
}

/// ADR-60 D5: the relative paths a request mutates, in a canonical order, or
/// empty when the request does not target a file under the project root
/// (non-`filesystem` tool, non-write operation, or missing path field).
///
/// This is the SINGLE source of truth for "what a filesystem op mutates":
/// pre-image capture, the base_version conflict check, and the supervisor's
/// always-on stamp all key off it, so they can never drift.
///
/// The grammar itself lives in core
/// ([`versioned_fs_targets`](concerto_core::checkpoint::versioned_fs_targets) —
/// shared with the executor's pre-execution capture seam, ADR-82 slice 5);
/// this wrapper keeps the gate's call sites unchanged.
///
/// READ-ONLY vs MUTATED distinction: every entry here is mutated and fully
/// versioned — attributed (pre-image captured for the WAL row) AND
/// conflict-checked AND claim-stamped. The one exception is the `copy`
/// SOURCE (the `path` field): a copy *reads* the source to produce the
/// destination, so a concurrent write to the source cannot be lost by the
/// copy (the copy reads whatever is there). The copy source is therefore NOT
/// a versioned target: it is attributed (its pre-image is recorded for the
/// audit trail) but never conflict-checked and never claim-stamped. A
/// `move`'s source IS mutated (the file is removed), so it is a versioned
/// target on equal footing with the destination.
fn versioned_targets(req: &GateRequest) -> Vec<String> {
    versioned_fs_targets(&req.tool, &req.input)
}

/// INTERNAL/legacy: the PRIMARY versioned target of a request — the path
/// whose pre-image the whiteboard `pre_image_hash` column records.
///
/// Retained only to keep the single-target-era `pre_image_hash` column
/// semantics stable. `versioned_targets` orders write/delete as `[path]`,
/// move as `[source, destination]`, and copy as `[destination]`, so the last
/// entry is exactly the primary target of the single-target era (write/delete
/// → `path`, move/copy → `destination`). New code must use
/// [`versioned_targets`] — the multi-target source of truth — never this
/// legacy projection. `None` for non-versioned requests.
fn versioned_target(req: &GateRequest) -> Option<&str> {
    // `versioned_targets` is owned now (the grammar lives in core); the
    // legacy projection borrows from a temporary — so recompute the primary
    // directly from the canonical input instead of indexing the owned vec.
    let input = &req.input;
    if req.tool != "filesystem" {
        return None;
    }
    let operation = input.get("operation").and_then(serde_json::Value::as_str)?;
    match operation {
        "write" | "delete" => input.get("path").and_then(serde_json::Value::as_str),
        "move" | "copy" => input.get("destination").and_then(serde_json::Value::as_str),
        _ => None,
    }
}

/// True when a request is a read-only `filesystem` operation that must never
/// enter the write gate.
///
/// `read`, `list`, and `exists` mutate nothing and produce no versioned target;
/// routing them through the write path is what let a write-oriented policy
/// (`Deny` / `RequireApproval`) reject a plain read and then durably record a
/// `write-rejected` decision that replayed forever for the same `call_id`.
///
/// Classification is by the explicit `operation` field ONLY — never inferred
/// from a `content` field — so it can never promote a read to a write (or
/// vice versa); `copy`/`move`/`delete`/`write` stay fully gated. This mirrors
/// the Observe tier of `classify_tier` (core authorization) but is deliberately
/// independent: the gate must decide before invoking policy at all.
fn is_read_only_request(req: &GateRequest) -> bool {
    if req.tool != "filesystem" {
        return false;
    }
    req.input.get("operation").and_then(serde_json::Value::as_str).map(str::trim).is_some_and(
        |operation| {
            operation.eq_ignore_ascii_case("read")
                || operation.eq_ignore_ascii_case("list")
                || operation.eq_ignore_ascii_case("exists")
        },
    )
}

/// Every path whose pre-image must be captured and persisted for attribution:
/// each [`versioned_targets`] entry plus the read-only `copy` source (the
/// copy reads the source to produce the destination; its pre-image is
/// recorded on the WAL row for the audit trail even though it is not a
/// versioned/conflict-checked target). Paths that do not exist simply carry
/// no hash in the capture map.
fn attributed_paths(req: &GateRequest) -> Vec<String> {
    // Owned: the versioned-target grammar lives in core (single source of
    // truth); the read-only `copy` source is appended here for attribution.
    let mut paths = versioned_targets(req);
    if req.tool == "filesystem"
        && req.input.get("operation").and_then(serde_json::Value::as_str) == Some("copy")
    {
        if let Some(source) = req.input.get("path").and_then(serde_json::Value::as_str) {
            if !paths.iter().any(|p| p == source) {
                paths.push(source.to_owned());
            }
        }
    }
    paths
}

/// Result of one hunk-staging attempt inside [`WriteGate::run_gated`].
enum HunkAttempt {
    /// The write's hunks did not overlap the sibling's: execute this merged
    /// content (the sibling's state plus this write's hunks) instead of the
    /// request's original, claiming `onto_hash` as the truthful base.
    Staged(StagedWrite),
    /// Same-hunk collision — a loud conflict with resolution detail.
    Collision(String),
    /// Staging was impossible or unsafe — fall back to the file-level
    /// `base_version` check. Carries the reason (debug-logged).
    NotAttempted(String),
}

/// A successfully staged write: what to execute and how to attribute it.
struct StagedWrite {
    /// The sibling's current content with this write's hunks spliced in.
    merged: String,
    /// The hash of the state this write is now built on (the pre-image).
    onto_hash: String,
    /// Observability note riding the WAL payload (`hunk_staging`).
    note: serde_json::Value,
}

impl WriteGate {
    /// Create a gate over the *shared* policy/executor pair, the whiteboard
    /// log, a pre-image reader rooted at the project, and a per-agent
    /// in-flight write cap (min 1).
    pub fn new(
        policy: Arc<dyn PolicyEngine>,
        executor: Arc<ToolExecutor>,
        log_pool: sqlx::SqlitePool,
        pre_image: Arc<dyn PreImageReader>,
        project_root: PathBuf,
        max_in_flight_per_agent: usize,
    ) -> Self {
        Self {
            policy,
            executor,
            log_pool,
            pre_image,
            project_root,
            max_in_flight_per_agent: max_in_flight_per_agent.max(1),
            limits: Mutex::new(HashMap::new()),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            locks: Arc::new(Mutex::new(HashMap::new())),
            ownership: Arc::new(Mutex::new(OwnershipTable::new())),
            text_cache: Mutex::new(PreImageTextCache::default()),
            read_versions: Mutex::new(read_versions::ReadVersions::default()),
            checkpoint_store: None,
            run_started_at_ms: now_millis(),
            provider_session: None,
        }
    }

    /// Provider call IDs can restart at the first model turn after Continue.
    /// Only runtime gates opt in. Direct gate callers supply durable IDs.
    pub(crate) fn with_provider_session(mut self, session: Ulid) -> Self {
        self.provider_session = Some(session);
        self
    }

    /// Bind a provider ID to one logical mutation across process restarts.
    /// Exclude arrival-time version stamps, which can change after a write.
    /// Sort a copy to leave the actual tool arguments untouched.
    async fn scope_provider_write(
        &self,
        req: &mut GateRequest,
        cancel: &CancellationToken,
    ) -> Result<(), GateError> {
        // Older builds journaled bare provider IDs. A previous decision in
        // this session must not turn into a fresh write during an upgrade.
        let legacy = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM whiteboard_events
             WHERE event_id = ? AND (session_id IS NULL OR session_id = ?)
               AND (kind = ? OR (kind = ? AND created_at >= ?)))",
        )
        .bind(&req.call_id)
        .bind(&req.session_id)
        .bind(WhiteboardKind::WriteApplied.as_str())
        .bind(WhiteboardKind::WriteRejected.as_str())
        .bind(self.run_started_at_ms)
        .fetch_one(&self.log_pool);
        let recorded = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(GateError::Cancelled),
            result = legacy => result.map_err(SessionError::from)?,
        };
        if recorded {
            return Err(GateError::Conflict {
                event_id: req.call_id.clone(),
                reason: "A legacy write decision already uses this call ID. Inspect the workspace before issuing a new call.".into(),
            });
        }
        let mut input = req.input.clone();
        input.sort_all_objects();
        let identity = serde_json::to_vec(&(
            &req.session_id,
            &req.agent_id,
            &req.call_id,
            &req.tool,
            &req.registered_as,
            input,
        ))
        .map_err(|e| GateError::InvalidRequest(e.to_string()))?;
        req.call_id = format!("provider-v1-{}", blake3::hash(&identity).to_hex());
        Ok(())
    }

    /// Attach the ADR-82 slice 5 (a) checkpoint sidecar: gated writes bank
    /// their pre-image bytes for active checkpoints covering the path, beside
    /// the `WriteApplied` append. Zero extra disk reads (the bytes are already
    /// in hand for hashing); fail-soft (a backfill failure is debug-logged,
    /// never fails the write).
    pub fn with_checkpoint_store(mut self, store: FileCheckpointStore) -> Self {
        self.checkpoint_store = Some(store);
        self
    }

    /// The tool registry the gate executes under — the single source of
    /// truth the supervisor publishes to agents via `list-tools` (ADR-60 S5).
    pub fn tool_definitions(&self) -> Vec<ToolDefinition> {
        self.executor.tool_definitions()
    }

    /// Reserve `path` for exclusive write by `agent_id` for `ttl` (ADR-60 D5
    /// explicit lock tokens — v1 coordination for hot shared files).
    ///
    /// Server-side by design for v1: the table lives on this gate process,
    /// and every supervised/in-process write funnels through
    /// [`WriteGate::submit`], which enforces reservations ahead of its
    /// conflict logic — no IPC surface needed yet. Re-acquiring a path this
    /// agent already holds refreshes the reservation (latest token wins);
    /// acquiring a path another agent holds fails loudly with holder info
    /// ([`GateError::Locked`]). Expired reservations lapse lazily.
    pub fn acquire_lock(
        &self,
        path: impl Into<String>,
        agent_id: &str,
        ttl: Duration,
    ) -> Result<LockToken, GateError> {
        let path = path.into();
        let mut locks = self.locks.lock().map_err(|error| {
            GateError::Policy(format!("write-gate lock table poisoned: {error}"))
        })?;
        purge_expired_locks(&mut locks, now_millis());
        if let Some(active) = locks.get(path.as_str()) {
            if active.agent_id != agent_id {
                return Err(GateError::Locked {
                    path: path.clone(),
                    holder: active.agent_id.clone(),
                });
            }
        }
        let expires_at_ms =
            now_millis().saturating_add(i64::try_from(ttl.as_millis()).unwrap_or(i64::MAX));
        let token = LockToken {
            token_id: new_id().to_string(),
            path: path.clone(),
            agent_id: agent_id.to_owned(),
            expires_at_ms,
        };
        locks.insert(
            path,
            ActiveLock {
                token_id: token.token_id.clone(),
                agent_id: token.agent_id.clone(),
                expires_at_ms,
            },
        );
        Ok(token)
    }

    /// Release a reservation granted by [`WriteGate::acquire_lock`].
    ///
    /// The genuine token always succeeds; an expired reservation has already
    /// lapsed (also success — the desired state is reached); a stale or
    /// forged token on a live reservation held by someone else is refused
    /// loudly with holder info.
    pub fn release_lock(&self, token: &LockToken) -> Result<(), GateError> {
        let mut locks = self.locks.lock().map_err(|error| {
            GateError::Policy(format!("write-gate lock table poisoned: {error}"))
        })?;
        purge_expired_locks(&mut locks, now_millis());
        match locks.get(token.path.as_str()) {
            Some(active) if active.token_id == token.token_id => {
                locks.remove(token.path.as_str());
                Ok(())
            }
            Some(active) => {
                Err(GateError::Locked { path: token.path.clone(), holder: active.agent_id.clone() })
            }
            None => Ok(()),
        }
    }

    // ------------------------------------------------------------------
    // Issue #61: artifact-ownership lifecycle
    // ------------------------------------------------------------------

    /// Append one `ownership-event` audit record for a lifecycle mutation.
    async fn append_ownership_event(
        &self,
        agent_id: &str,
        action: crate::ownership::OwnershipAction,
        payload: serde_json::Value,
    ) -> Result<(), GateError> {
        let mut payload = payload;
        payload["action"] = serde_json::to_value(action)
            .map_err(|error| GateError::Whiteboard(format!("action serialization: {error}")))?;
        append_whiteboard_event(
            &self.log_pool,
            &NewWhiteboardEvent {
                event_id: new_id().to_string(),
                agent_id: agent_id.to_owned(),
                kind: WhiteboardKind::OwnershipEvent,
                scope: String::new(),
                session_id: None,
                plan_id: None,
                causation: None,
                payload,
                pre_image_hash: None,
                created_at: now_millis(),
            },
        )
        .await?;
        Ok(())
    }

    /// Coordinator-mediated transfer of one owned artifact: `from_owner` →
    /// `to_agent`, re-stamping the record's acquiring event with
    /// `decision_event_id` (the validated `DecisionKind::TransferOwnership`
    /// decision). Never a steal: only the actual current owner can move a
    /// record, an unowned path is refused, and the transfer is audited with
    /// an `ownership-event` row (action `transfer`).
    pub async fn transfer_ownership(
        &self,
        artifact: &str,
        from_owner: &str,
        to_agent: &str,
        decision_event_id: &str,
    ) -> Result<OwnershipRecord, GateError> {
        let record = {
            let mut ownership = self.ownership.lock().map_err(|error| {
                GateError::Policy(format!("write-gate ownership table poisoned: {error}"))
            })?;
            ownership
                .transfer(artifact, from_owner, to_agent, decision_event_id, now_millis())
                .map_err(|error| {
                    GateError::InvalidRequest(format!("ownership transfer refused: {error:?}"))
                })?
        };
        self.append_ownership_event(
            to_agent,
            crate::ownership::OwnershipAction::Transfer,
            serde_json::json!({
                "artifact": artifact,
                "from_owner": from_owner,
                "to_agent": to_agent,
                "decision_event_id": decision_event_id,
                "acquiring_event_id": record.acquiring_event_id,
            }),
        )
        .await?;
        Ok(record)
    }

    /// Release every artifact `agent_id` owns (subtask settle: completed /
    /// failed / cancelled, or supervisor crash detection — the lease is tied
    /// to the live agent lifecycle). Appends one `ownership-event` row
    /// (action `release`) when anything was released; a no-op returns `Ok(0)`
    /// without an event.
    pub async fn release_agent(&self, agent_id: &str, reason: &str) -> Result<usize, GateError> {
        let released = {
            let mut ownership = self.ownership.lock().map_err(|error| {
                GateError::Policy(format!("write-gate ownership table poisoned: {error}"))
            })?;
            ownership.release_agent(agent_id)
        };
        if released.is_empty() {
            return Ok(0);
        }
        self.append_ownership_event(
            agent_id,
            crate::ownership::OwnershipAction::Release,
            serde_json::json!({ "agent_id": agent_id, "reason": reason, "artifacts": released }),
        )
        .await?;
        Ok(released.len())
    }

    /// An external write outside the gate flips an owned record to
    /// [`OwnershipStatus::Stale`] — never a silent overwrite: subsequent
    /// non-owner writes still conflict, and the stale mark is audited
    /// (action `stale`). `observed_by` names who observed the out-of-gate
    /// write (e.g. `snapshot` / `resume`); `Ok(None)` when nothing was
    /// held.
    pub async fn mark_artifact_stale(
        &self,
        artifact: &str,
        observed_by: &str,
    ) -> Result<Option<String>, GateError> {
        let flipped = {
            let mut ownership = self.ownership.lock().map_err(|error| {
                GateError::Policy(format!("write-gate ownership table poisoned: {error}"))
            })?;
            ownership.mark_stale(artifact)
        };
        if flipped.is_none() {
            return Ok(None);
        }
        self.append_ownership_event(
            observed_by,
            crate::ownership::OwnershipAction::Stale,
            serde_json::json!({
                "artifact": artifact,
                "observed_by": observed_by,
                "detail": "a write outside the gate changed an owned artifact; \
                           ownership marked stale (owner reconciles via the conflict channel)",
            }),
        )
        .await?;
        Ok(flipped)
    }

    /// The current owner of `artifact`, if owned (mediation read view —
    /// never consulted on ANY read path of the workspace itself).
    #[must_use]
    pub fn ownership_owner(&self, artifact: &str) -> Option<String> {
        self.ownership.lock().ok().and_then(|ownership| ownership.current_owner(artifact))
    }

    /// Deterministic snapshot of the ownership table (checkpoint persistence
    /// — additive; the state is re-derivable from the log's applied writes
    /// and ownership events when absent).
    #[must_use]
    pub fn ownership_records(&self) -> Vec<OwnershipRecord> {
        self.ownership.lock().map(|ownership| ownership.records()).unwrap_or_default()
    }

    /// Restore the ownership table from a checkpoint projection (resume).
    /// Replaces the whole in-memory state — no events are appended for the
    /// restore itself.
    pub fn restore_ownership_state(&self, state: &OwnershipState) {
        if let Ok(mut ownership) = self.ownership.lock() {
            ownership.restore(state);
        }
    }

    /// Attempt hunk-aware staging for one mismatched versioned target (see
    /// [`crate::hunk`] and the module docs).
    ///
    /// Only whole-content `filesystem` `write` operations are stageable —
    /// delete/move/copy mutate the file as a unit, so they always take the
    /// file-level check. Staging further requires the claimed base text AND
    /// the current text to be recoverable from the observed-pre-image cache
    /// and decodable as UTF-8 without carriage returns; anything else degrades
    /// to [`HunkAttempt::NotAttempted`] and the caller falls back to the
    /// file-level conflict — never to silent last-writer-wins.
    fn try_stage_hunks(
        &self,
        req: &GateRequest,
        target: &str,
        expected: &str,
        actual: Option<String>,
    ) -> HunkAttempt {
        if req.tool != "filesystem"
            || req.input.get("operation").and_then(serde_json::Value::as_str) != Some("write")
            || req.input.get("path").and_then(serde_json::Value::as_str) != Some(target)
        {
            return HunkAttempt::NotAttempted("not a whole-content filesystem write".to_owned());
        }
        let Some(proposed) = req.input.get("content").and_then(serde_json::Value::as_str) else {
            return HunkAttempt::NotAttempted("no string `content` field".to_owned());
        };
        let Some(actual_hash) = actual else {
            return HunkAttempt::NotAttempted("target no longer exists".to_owned());
        };
        let (base_bytes, current_bytes) = match self.text_cache.lock() {
            Ok(cache) => (cache.get(expected), cache.get(actual_hash.as_str())),
            Err(error) => {
                return HunkAttempt::NotAttempted(format!("pre-image text cache poisoned: {error}"))
            }
        };
        let (Some(base_bytes), Some(current_bytes)) = (base_bytes, current_bytes) else {
            return HunkAttempt::NotAttempted(
                "claimed base or current text not observed by this gate".to_owned(),
            );
        };
        let (Some(base), Some(current)) =
            (std::str::from_utf8(&base_bytes).ok(), std::str::from_utf8(&current_bytes).ok())
        else {
            return HunkAttempt::NotAttempted(
                "binary (non-UTF-8) content cannot be hunk-diffed".to_owned(),
            );
        };
        match stage_three_way(base, current, proposed) {
            HunkStaging::Merged(merged) => {
                let note = serde_json::json!({
                    "target": target,
                    "declared_base_hash": expected,
                    "staged_onto_hash": actual_hash,
                });
                HunkAttempt::Staged(StagedWrite { merged, onto_hash: actual_hash, note })
            }
            HunkStaging::Collision(detail) => HunkAttempt::Collision(detail),
            HunkStaging::NotApplicable(reason) => HunkAttempt::NotAttempted(reason),
        }
    }

    /// ADR-82 slice 1: resolve the canonical policy-view effect of a proposed
    /// call from this gate's executor (the single grammar producer). A thin
    /// delegate so request-assembly call sites (supervisor and in-process
    /// backend) never re-implement the resolution.
    ///
    /// `None` when the tool is not registered. Accounting only — the caller
    /// still executes the registered implementation.
    pub fn canonical_effect(
        &self,
        tool_name: &str,
        input: &serde_json::Value,
    ) -> Option<concerto_core::executor::CanonicalEffect> {
        self.executor.canonical_effect(tool_name, input)
    }

    /// ADR-82 slice 1: rewrite `request`'s **accounting identity** to the
    /// canonical policy-view effect, preserving the registered name in
    /// [`GateRequest::registered_as`].
    ///
    /// Called at request assembly, **before** [`stamp_base_versions`], on both
    /// execution paths, so the stamped targets, the pre-image capture, the
    /// conflict check, the policy action, the `WriteApplied` row and the
    /// executor's audit row all key on the canonical operation.
    ///
    /// **Not a reroute**: only [`GateRequest::tool`]/[`GateRequest::input`]
    /// (the accounting identity) are rewritten; the registered name stays in
    /// `registered_as` and is what [`WriteGate::run_gated`] executes. A
    /// request for an unknown tool, or one whose policy view already names the
    /// registered tool, is left untouched (the input is adopted only when the
    /// canonical view actually differs).
    pub(crate) fn canonicalize_request(&self, request: &mut GateRequest) {
        let Some(canonical) = self.canonical_effect(&request.tool, &request.input) else {
            return;
        };
        if canonical.policy_name != request.tool {
            request.registered_as =
                Some(std::mem::replace(&mut request.tool, canonical.policy_name));
        }
        if canonical.policy_input != request.input {
            request.input = canonical.policy_input;
        }
    }

    /// Submit a write request for policy evaluation and gated execution.
    ///
    /// Ordering (WAL-before-execute, see module docs): replay check → claim →
    /// authoritative durable re-check → policy → approval consult → per-agent
    /// limiter → pre-image → `write-applied` append → execute. Concurrent
    /// retries of the same `call_id` serialize behind one in-flight claim, and
    /// per-agent concurrency is bounded by the limiter (acquired only after the
    /// approval consult, so a parked approval holds no permit).
    pub async fn submit(
        &self,
        mut req: GateRequest,
        cancel: CancellationToken,
    ) -> Result<GateOutcome, GateError> {
        if cancel.is_cancelled() {
            return Err(GateError::Cancelled);
        }
        if let Some(session) = self.provider_session {
            if req.session_id.is_none() || self.session_ulid(&req.session_id)? != session {
                return Err(GateError::InvalidRequest("provider session mismatch".into()));
            }
            req.session_id = Some(session.to_string());
        }
        // Read-only operations bypass the write gate entirely (see
        // [`Self::run_read_only`]): classify by operation BEFORE any gating so
        // a read is never denied, never appended as `write-applied`, and never
        // durably `write-rejected` (which would replay for the same `call_id`).
        if is_read_only_request(&req) {
            return self.run_read_only(req, cancel).await;
        }
        if self.provider_session.is_some() {
            self.scope_provider_write(&mut req, &cancel).await?;
        }
        self.submit_dedup(req, cancel).await
    }

    /// Dedup + serialization around [`Self::run_gated`].
    ///
    /// Order: durable replay fast-path → in-flight claim → authoritative replay
    /// check under the claim → [`Self::run_gated`] (policy → approval consult →
    /// per-agent limiter → pre-image → WAL → execute). The per-agent permit is
    /// acquired *inside* `run_gated`, after the approval consultation, so a
    /// parked approval holds no permit, lock, pre-image, or WAL resource. The
    /// per-`call_id` claim mutex (taken here) **is** held while parked — it is
    /// what serializes concurrent retries of the same `call_id`.
    async fn submit_dedup(
        &self,
        req: GateRequest,
        cancel: CancellationToken,
    ) -> Result<GateOutcome, GateError> {
        // Durable replay dedup first (fast path): a terminal decision for
        // `call_id` short-circuits without touching the claim set.
        match self.stored_decision(&req.call_id).await? {
            Some(StoredDecision::Applied(gate_seq)) => {
                return Ok(GateOutcome {
                    event_id: req.call_id,
                    gate_seq,
                    replayed: true,
                    result: serde_json::json!({ "replayed": true }),
                });
            }
            Some(StoredDecision::Rejected { created_at })
                if created_at >= self.run_started_at_ms =>
            {
                return Err(GateError::Denied {
                    event_id: req.call_id.clone(),
                    reason: "previously rejected (write decisions are set-once per call_id)"
                        .to_string(),
                });
            }
            // A rejection from an earlier run is not terminal for this run:
            // fall through to the claim-guarded re-check, which drops the stale
            // row and re-evaluates. (Applied rows never reach here.)
            _ => {}
        }

        // In-process replay-race claim (ADR-60 D4 "dedup by event_id"):
        // claim on first touch, then await the claim lock — concurrent
        // retries of the same `call_id` serialize here, and exactly one
        // submit proceeds to execute. The RAII guard pins the map entry for
        // every path below (including cancellation while queued on the
        // limiter) and removes it on drop.
        let claim = {
            let mut map = self.in_flight.lock().map_err(|error| {
                GateError::Policy(format!("write-gate claim lock poisoned: {error}"))
            })?;
            map.entry(req.call_id.clone()).or_insert_with(|| Arc::new(ClaimLock::new(()))).clone()
        };
        let guard = tokio::select! {
            guard = claim.clone().lock_owned() => guard,
            _ = cancel.cancelled() => return Err(GateError::Cancelled),
        };
        let _claim_guard = InFlightClaim {
            call_id: req.call_id.clone(),
            claim,
            _lock: guard,
            in_flight: self.in_flight.clone(),
        };
        if cancel.is_cancelled() {
            return Err(GateError::Cancelled);
        }

        // Re-check the durable log while still holding the claim: the winner
        // may have committed a terminal decision while this submit waited on
        // the claim lock — replay it instead of re-executing (set-once
        // semantics). This precedes policy evaluation (and the per-agent
        // limiter, now inside `run_gated`) so no audit decision row is written
        // for a call that already terminated.
        match self.stored_decision(&req.call_id).await? {
            Some(StoredDecision::Applied(gate_seq)) => {
                return Ok(GateOutcome {
                    event_id: req.call_id,
                    gate_seq,
                    replayed: true,
                    result: serde_json::json!({ "replayed": true }),
                });
            }
            Some(StoredDecision::Rejected { created_at }) => {
                if created_at >= self.run_started_at_ms {
                    return Err(GateError::Denied {
                        event_id: req.call_id.clone(),
                        reason: "previously rejected (write decisions are set-once per call_id)"
                            .to_string(),
                    });
                }
                // Stale rejection from an earlier run: drop it so this run's
                // fresh decision can be recorded under the same `call_id`,
                // then re-evaluate below. Deletion happens under the claim, so
                // same-`call_id` submits still serialize.
                self.delete_stale_rejection(&req.call_id).await?;
            }
            None => {}
        }

        self.run_gated(req, cancel).await
    }

    /// Read-only fast path: consult policy advisorily, then execute directly.
    ///
    /// Reads (`filesystem` `read`/`list`/`exists`) are not writes: they append
    /// no `write-applied` row, acquire no ownership/lock, and must never be
    /// denied by a write-oriented policy. Policy is still consulted through
    /// [`PolicyEngine::evaluate_advisory`] for observability, but its verdict
    /// is advisory only — a `Deny`/`RequireApproval` here does not change the
    /// outcome and is never persisted. Cancellation still propagates.
    ///
    /// Session-id shaping and advisory-policy errors retain their read-only
    /// fallback. Identified-session file observations are different: the hash
    /// of returned bytes (or observed absence) must commit before a successful
    /// response. Persistence failure cannot silently discard resume protection.
    /// This writes provenance rows, never a whiteboard write decision.
    async fn run_read_only(
        &self,
        req: GateRequest,
        cancel: CancellationToken,
    ) -> Result<GateOutcome, GateError> {
        if cancel.is_cancelled() {
            return Err(GateError::Cancelled);
        }

        // Session id shaping is infrastructure, not a policy decision: a bad
        // or absent id must not stop a read (fail open, mint a fresh id).
        let session_id = match self.session_ulid(&req.session_id) {
            Ok(session_id) => session_id,
            Err(error) => {
                tracing::warn!(
                    call_id = %req.call_id,
                    %error,
                    "read-only gate fast path: invalid session id; executing read directly"
                );
                new_id()
            }
        };

        // Advisory-only policy consult. Never gates, never persists a decision
        // row, never consumes quota. The action is scoped so its borrow of
        // `req.input` ends before the input is moved into the executor.
        {
            let action = PolicyAction {
                tool_name: &req.tool,
                input: &req.input,
                session_id,
                correlation_id: new_id(),
                capability_requirements: CapabilitySet::default(),
                sandbox_profile: None,
                estimated_cost_usd: None,
                command_facts: None,
                // Advisory only — a read is never gated — but the action stays
                // truthful about the caller's authority so its audit row
                // reflects who issued it.
                orchestrator_authority: req.orchestrator_authority,
                path_facts: None,
            };
            match self.policy.evaluate_advisory(&action, cancel.clone()).await {
                Ok(verdict) => tracing::debug!(
                    call_id = %req.call_id,
                    tool = %req.tool,
                    ?verdict,
                    "read-only gate fast path: advisory verdict (non-binding)"
                ),
                Err(PolicyError::Cancelled) => return Err(GateError::Cancelled),
                Err(error) => tracing::warn!(
                    call_id = %req.call_id,
                    %error,
                    "read-only gate fast path: advisory policy evaluation failed; executing read directly"
                ),
            }
        }

        // Direct execute: no policy decision, no WAL row, no ownership/lock.
        // ADR-82 slice 1: the advisory action above used the canonical policy
        // name; execution still runs the registered implementation.
        let exec_tool = req.registered_as.as_deref().unwrap_or(&req.tool);
        let session_ctx = self.session(session_id);
        let output = self
            .executor
            .execute_read_only(exec_tool, req.input.clone(), &session_ctx, cancel.clone())
            .await
            .map_err(GateError::from)?;
        // Publish returned bytes only after their version is durable. A failed
        // persistence operation cannot silently discard resume protection.
        self.record_read_version(&req, &output.data, &cancel).await?;
        let result = serde_json::to_value(&output)
            .map_err(|error| GateError::Execution(format!("output serialization: {error}")))?;

        // `gate_seq` 0 is truthful: no whiteboard row was appended, so the
        // supervisor's wake coordinate (`mark_append`) is a no-op.
        Ok(GateOutcome { event_id: req.call_id, gate_seq: 0, replayed: false, result })
    }

    /// The gated write itself: policy → pre-image → WAL append → execute.
    async fn run_gated(
        &self,
        mut req: GateRequest,
        cancel: CancellationToken,
    ) -> Result<GateOutcome, GateError> {
        if cancel.is_cancelled() {
            return Err(GateError::Cancelled);
        }

        let session_id = self.session_ulid(&req.session_id)?;
        if req.tool == "filesystem" {
            // Prepare the exact proposed bytes before asking for permission.
            // The read has its own policy decision, and the prepared write
            // still passes through this gate exactly once.
            self.executor
                .prepare_text_edit(&mut req.input, &self.session(session_id), cancel.clone())
                .await
                .map_err(|error| match error {
                    ToolError::Cancelled => GateError::Cancelled,
                    _ => GateError::InvalidRequest(error.to_string()),
                })?;
        }
        let action = PolicyAction {
            tool_name: &req.tool,
            input: &req.input,
            session_id,
            correlation_id: new_id(),
            capability_requirements: CapabilitySet::default(),
            sandbox_profile: None,
            estimated_cost_usd: None,
            command_facts: None,
            // Authority rides the request; the in-process backend may set it
            // `true`, and the supervisor boundary always forces it `false` for
            // child-supplied requests (see `GateRequest::orchestrator_authority`).
            orchestrator_authority: req.orchestrator_authority,
            path_facts: None,
        };

        // Only `Allow` executes (after the approval consultation below). Every
        // remaining verdict is a durable `write-rejected` decision (event_id =
        // `call_id`) and surfaces as a `Denied` error. A cancelled evaluation
        // surfaces as `Cancelled` with no row appended (the policy engine
        // honors the token itself).
        let mut verdict = match self.policy.evaluate(&action, cancel.clone()).await {
            Ok(verdict) => verdict,
            Err(PolicyError::Cancelled) => return Err(GateError::Cancelled),
            Err(error) => return Err(GateError::from(error)),
        };

        // Approval surfacing (ADR-60): an approval-required verdict consults
        // the run's approval sink NOW — before the per-agent limiter (below),
        // any lock, pre-image capture, or WAL work — so a parked interactive
        // approval holds no gate resource. An approve proceeds exactly as
        // `Allow`; deny, a missing sink, a sink error, or any unknown future
        // decision keeps the original verdict, which falls through to the
        // fail-closed `write-rejected` path below. Cancellation while parked
        // returns `Cancelled` (the sink contract records its own `Denied` audit
        // row; no row is appended here).
        if matches!(
            &verdict,
            PolicyVerdict::RequireApproval { .. }
                | PolicyVerdict::RequireApprovalWithTimeout { .. }
        ) {
            match self.executor.request_approval(&action, cancel.clone()).await {
                Ok(ApprovalDecision::Approve | ApprovalDecision::ApproveAllForSession) => {
                    verdict = PolicyVerdict::Allow;
                }
                // Deny (or a future decision variant): fail closed, keep the
                // original verdict so the rejection row records it.
                Ok(_) => {}
                Err(ToolError::Cancelled) => return Err(GateError::Cancelled),
                Err(error) => {
                    tracing::warn!(
                        call_id = %req.call_id,
                        %error,
                        "write-gate: approval consultation unavailable; denying fail-closed"
                    );
                }
            }
        }

        // Per-agent in-flight limiter (ADR-60 D4), acquired after policy and
        // the approval consultation so a parked approval holds no permit, and
        // after the claim (in `submit_dedup`) so the claim set — not the
        // semaphore — serializes same-`call_id` retries. tokio's semaphore
        // grants permits in FIFO waiter order. Each agent has its own limits
        // created on first use (left in place, bounded by roster size), so
        // agents never block one another. The permit is held for the whole
        // gated op and released on drop.
        let semaphore = {
            let mut limits = self.limits.lock().map_err(|error| {
                GateError::Policy(format!("write-gate limiter poisoned: {error}"))
            })?;
            limits
                .entry((req.agent_id.clone(), PermitKind::for_request(&req)))
                .or_insert_with(|| Arc::new(Semaphore::new(self.max_in_flight_per_agent)))
                .clone()
        };
        let _permit = tokio::select! {
            permit = semaphore.acquire_owned() => permit.map_err(|error| {
                GateError::Policy(format!("write-gate limiter closed: {error}"))
            })?,
            _ = cancel.cancelled() => return Err(GateError::Cancelled),
        };

        // ADR-60 D5: capture the current bytes of every attributed path
        // (each versioned/mutated target plus the read-only `copy` source)
        // before ANY terminal decision is committed, so both the
        // `write-applied` and `write-rejected` WAL rows carry the pre-images
        // when computable and the conflict check below compares against the
        // same capture.
        let pre_images = self.pre_image_hashes(&req).await?;
        // ADR-82 slice 5 (a): bank the captured bytes for active checkpoints
        // covering the attributed paths, beside the WAL append below. The
        // bytes are already in hand (hashed above) — zero extra disk reads —
        // and the backfill is fail-soft: it never fails the write.
        self.backfill_checkpoint_pre_images(&req, &pre_images, cancel.clone()).await;
        // The whiteboard `pre_image_hash` column keeps the PRIMARY target's
        // hash (the single-target-era semantics, so the column is stable).
        let primary_pre_image =
            versioned_target(&req).and_then(|target| pre_images.get(target).cloned());

        if !matches!(verdict, PolicyVerdict::Allow) {
            self.append_rejected(&req, &verdict, primary_pre_image, &pre_images).await?;
            return Err(GateError::Denied {
                event_id: req.call_id.clone(),
                reason: format!("{verdict:?}"),
            });
        }

        // ADR-60 D5 explicit lock tokens: a versioned target reserved for
        // exclusive write by ANOTHER agent refuses loudly here — before any
        // WAL append — with holder info in the reason. The reserving owner
        // proceeds through its own lock, and an expired reservation has
        // already lapsed (lazy purge).
        let versioned = versioned_targets(&req);
        {
            let mut locks = self.locks.lock().map_err(|error| {
                GateError::Policy(format!("write-gate lock table poisoned: {error}"))
            })?;
            purge_expired_locks(&mut locks, now_millis());
            for target in &versioned {
                if let Some(active) = locks.get(target.as_str()) {
                    if active.agent_id != req.agent_id {
                        return Err(GateError::Conflict {
                            event_id: req.call_id.clone(),
                            reason: format!(
                                "target {target} is locked for exclusive write by agent '{}' \
                                 (explicit lock token, ADR-60 D5)",
                                active.agent_id,
                            ),
                        });
                    }
                }
            }
        }

        // Issue #61 ownership: a write by a non-owner to an owned artifact is
        // refused fail-closed here — before any WAL append — with the owner
        // and its acquiring event named in the structured error. Ownership is
        // orthogonal to policy: a policy-ALLOWED write from a non-owner is
        // still rejected (the verdict was already `Allow`). Same-agent
        // rewrites pass; unowned targets fall through to acquire below.
        for target in &versioned {
            let held = {
                let ownership = self.ownership.lock().map_err(|error| {
                    GateError::Policy(format!("write-gate ownership table poisoned: {error}"))
                })?;
                ownership.verdict(&req.agent_id, target)
            };
            if let OwnershipVerdict::HeldBy { owner, acquiring_event_id } = held {
                return Err(GateError::OwnershipConflict {
                    event_id: req.call_id.clone(),
                    path: target.clone(),
                    owner,
                    acquiring_event: acquiring_event_id,
                });
            }
        }

        // ADR-60 D5: optimistic base_version conflict detection over every
        // mutated (versioned) target, refined by hunk-aware staging. When the
        // caller declared the hash of a target's state it believes it is
        // editing, that target's pre-image must match right now. A mismatch —
        // including a target that does not exist — means a sibling agent
        // already changed the file. If both edits touch different lines of
        // the shared base, the write's hunks are STAGED onto the current
        // content (disjoint concurrent edits both survive); otherwise the
        // collision surfaces loudly with NO whiteboard row (nothing was
        // applied, so nothing is logged) for the manual-resolution path.
        // Targets without a claim are not checked (unobserved fresh creates
        // retain the legacy no-claim behavior), and declared claims
        // on read-only targets (the `copy` source, absent from
        // [`versioned_targets`]) are ignored.
        let mut staging_notes = Vec::new();
        for target in &versioned {
            // Never merge different bytes into an explicit version-bound
            // approval, even when a sibling made a disjoint change.
            if req.tool == "filesystem" {
                let expected = req.input["expected_content_hash"].as_str();
                let observed = req.base_versions.get(target).map(String::as_str);
                let current = pre_images.get(target).map(String::as_str);
                let changed = if req.input["create_only"] == true {
                    current.is_some() || observed.is_some_and(|base| base != read_versions::ABSENT)
                } else {
                    expected.is_some_and(|revision| {
                        current != Some(revision) || observed.is_some_and(|base| base != revision)
                    })
                };
                if changed {
                    return Err(GateError::Conflict {
                        event_id: req.call_id.clone(),
                        reason: format!(
                            "file changed before editing {target}. Read the file again."
                        ),
                    });
                }
            }
            let Some(expected) = req.base_versions.get(target).cloned() else {
                continue;
            };
            if expected == read_versions::REREAD {
                return Err(GateError::Conflict {
                    event_id: req.call_id.clone(),
                    reason: format!("read version unavailable for {target}; reread the file before editing. If the run's observation limit was reached, start a new session"),
                });
            }
            let actual = pre_images.get(target);
            if actual.map(String::as_str) == Some(expected.as_str())
                || (expected == read_versions::ABSENT && actual.is_none())
            {
                continue;
            }
            match self.try_stage_hunks(&req, target, &expected, actual.cloned()) {
                HunkAttempt::Staged(staged) => {
                    tracing::info!(
                        target_path = %target,
                        call_id = %req.call_id,
                        "hunk-aware staging merged disjoint sibling edits"
                    );
                    staging_notes.push(staged.note);
                    // The truthful claim going forward is the state this
                    // write is now built on (the sibling's current bytes).
                    req.base_versions.insert(target.clone(), staged.onto_hash);
                    req.input["content"] = serde_json::Value::String(staged.merged);
                    continue;
                }
                HunkAttempt::Collision(reason) => {
                    return Err(GateError::Conflict {
                        event_id: req.call_id.clone(),
                        reason: format!("hunk-aware staging refused on {target}: {reason}"),
                    });
                }
                HunkAttempt::NotAttempted(reason) => {
                    tracing::debug!(
                        target_path = %target,
                        %reason,
                        "hunk staging unavailable; falling back to the file-level base_version check"
                    );
                }
            }
            // File-level fallback (the pre-staging contract, unchanged):
            // undiffable or unstageable mismatches refuse wholesale.
            let current = actual.map(String::as_str).unwrap_or("<absent>");
            let absent = if actual.is_none() { " (target does not exist)" } else { "" };
            return Err(GateError::Conflict {
                event_id: req.call_id.clone(),
                reason: format!(
                    "base_version mismatch on {target}: expected {expected}, current {current}{absent}",
                ),
            });
        }

        // Issue #61: atomic-with-the-write-decision acquire — every unowned
        // versioned target is inserted NOW (after all conflict checks), with
        // the applied write itself as the acquiring event. If the WAL append
        // fails, the batch rolls back below so an acquire never outlives a
        // write that did not commit.
        let acquired_now = {
            let mut ownership = self.ownership.lock().map_err(|error| {
                GateError::Policy(format!("write-gate ownership table poisoned: {error}"))
            })?;
            ownership.acquire_missing(&req.agent_id, &versioned, &req.call_id, now_millis())
        };

        // WAL-before-execute: the applied event is durable before the tool
        // runs; a crash after this point replays as `replayed: true`.
        // The base shape is the shared builder next to the whiteboard events
        // (issue #136): the world model reads `input.path` back through the
        // accessor paired with this builder, so writer and reader cannot
        // drift apart silently. Gate-specific additions below.
        // ADR-82 slice 1: `req.tool` is the canonical policy-view name when the
        // request was canonicalized; the `WriteApplied` row records that
        // canonical accounting identity as `tool` and echoes the registered
        // name it was invoked under as `registered_as` (absent for non-alias
        // requests, whose two names agree).
        let mut payload =
            write_applied_payload(&req.tool, &req.input, &pre_images, req.registered_as.as_deref());
        if !acquired_now.is_empty() {
            payload["ownership_acquired"] = serde_json::Value::Array(
                acquired_now.clone().into_iter().map(serde_json::Value::String).collect(),
            );
        }
        let content_was_staged = !staging_notes.is_empty();
        if content_was_staged {
            // Observability for the manual-resolution trail: records exactly
            // what was staged onto whose state (ADR-60 D5 attribution).
            payload["hunk_staging"] = serde_json::Value::Array(staging_notes);
        }
        let stored = match append_whiteboard_event(
            &self.log_pool,
            &NewWhiteboardEvent {
                event_id: req.call_id.clone(),
                agent_id: req.agent_id.clone(),
                kind: WhiteboardKind::WriteApplied,
                scope: req.scope.clone(),
                session_id: req.session_id.clone(),
                plan_id: req.plan_id.clone(),
                causation: req.causation.clone(),
                payload,
                pre_image_hash: primary_pre_image,
                created_at: now_millis(),
            },
        )
        .await
        {
            Ok(stored) => stored,
            Err(error) => {
                // The write did not commit — do not leave the rolled acquire
                // behind (atomic with the write decision, both directions).
                if let Ok(mut ownership) = self.ownership.lock() {
                    ownership.rollback_acquires(&acquired_now);
                }
                return Err(error.into());
            }
        };

        // Execute AFTER the WAL append commits. Cancellation propagates as-is
        // (no `failure` event — the attempt was abandoned, not failed); other
        // errors log a `failure` event causally linked to the applied write.
        //
        // The gate already evaluated this action (its one policy decision) and,
        // when the verdict was approval-required, obtained the user's decision.
        // It therefore executes through the **pre-approved** entry:
        // `execute` / `execute_with_authority` would re-evaluate the policy,
        // write a SECOND decision row, and consult the sink a SECOND time. A
        // second prompt answered deny/cancel would arrive AFTER this
        // `write-applied` row committed, and a replay of the `call_id` would
        // report a write that never happened (breaking "applied ⇒ executed or
        // crash-replay"). The pre-approved entry treats the action as
        // authorized and cannot return an approval denial for a verdict the
        // gate already resolved.
        let session_ctx = self.session(session_id);
        let input = req.input.clone(); // keep `req` intact for failure logging below
                                       // ADR-82 slice 1: execute the REGISTERED implementation the caller
                                       // invoked, never the canonical name that only accounts for the call.
                                       // For a non-alias request the two are the same name.
        let exec_tool = req.registered_as.as_deref().unwrap_or(&req.tool);
        let output = self
            .executor
            .execute_pre_approved(exec_tool, input, &session_ctx, cancel.clone())
            .await;
        let output = match output {
            Ok(output) => output,
            Err(ToolError::Cancelled) => return Err(GateError::Cancelled),
            Err(error) => {
                self.append_failure(&req, &error).await?;
                return Err(GateError::from(error));
            }
        };

        if let Err(error) = self.record_write_versions(&req, content_was_staged, &cancel).await {
            tracing::warn!(call_id = %req.call_id, %error,
                "write executed but its updated read version could not be persisted");
            return Err(match error {
                GateError::Cancelled => GateError::Cancelled,
                error => GateError::Execution(format!(
                    "write executed, but its read version was not persisted: {error}; reread before editing again"
                )),
            });
        }

        // The full `ToolOutput` (summary + data) rides the wire so the agent
        // side can rebuild the shape the loop consumes (ADR-60 S5).
        let result = serde_json::to_value(&output)
            .map_err(|error| GateError::Execution(format!("output serialization: {error}")))?;

        Ok(GateOutcome {
            event_id: stored.event_id,
            gate_seq: stored.gate_seq,
            replayed: false,
            result,
        })
    }

    /// Append the `write-rejected` decision for a non-`Allow` verdict. The
    /// row is keyed by the rejected `call_id` (event_id = `call_id`) and
    /// carries the ADR-60 D5 pre-image hashes when computable.
    async fn append_rejected(
        &self,
        req: &GateRequest,
        verdict: &PolicyVerdict,
        pre_image_hash: Option<String>,
        pre_images: &BTreeMap<String, String>,
    ) -> Result<(), GateError> {
        append_whiteboard_event(
            &self.log_pool,
            &NewWhiteboardEvent {
                event_id: req.call_id.clone(),
                agent_id: req.agent_id.clone(),
                kind: WhiteboardKind::WriteRejected,
                scope: req.scope.clone(),
                session_id: req.session_id.clone(),
                plan_id: req.plan_id.clone(),
                causation: req.causation.clone(),
                payload: serde_json::json!({
                    // ADR-82 slice 1: attribution keeps the registered name the
                    // caller invoked (unchanged from before canonicalization);
                    // the canonical identity is the gate's accounting key.
                    "tool": req.registered_as.as_deref().unwrap_or(&req.tool),
                    "input": &req.input,
                    "reason": format!("{verdict:?}"),
                    "pre_images": pre_images,
                }),
                pre_image_hash,
                created_at: now_millis(),
            },
        )
        .await?;
        Ok(())
    }

    /// Append a `failure` event for an execution error. Uses a fresh
    /// `event_id` (the `call_id` is taken by the `write-applied` WAL row) and
    /// links back to it via `causation`.
    async fn append_failure(&self, req: &GateRequest, error: &ToolError) -> Result<(), GateError> {
        append_whiteboard_event(
            &self.log_pool,
            &NewWhiteboardEvent {
                event_id: new_id().to_string(),
                agent_id: req.agent_id.clone(),
                kind: WhiteboardKind::Failure,
                scope: req.scope.clone(),
                session_id: req.session_id.clone(),
                plan_id: req.plan_id.clone(),
                causation: Some(req.call_id.clone()),
                payload: serde_json::json!({
                    // ADR-82 slice 1: attribution keeps the registered name
                    // (see `append_rejected`).
                    "tool": req.registered_as.as_deref().unwrap_or(&req.tool),
                    "error": error.to_string(),
                }),
                pre_image_hash: None,
                created_at: now_millis(),
            },
        )
        .await?;
        Ok(())
    }

    /// Compute the ADR-60 D5 pre-image hashes for a request, keyed by each
    /// attributed path (every [`versioned_targets`] entry plus the read-only
    /// `copy` source). Paths with no current file are absent from the map (a
    /// fresh create has no pre-image); a read failure for any path is a
    /// [`GateError::PreImage`], matching the single-target-era contract.
    async fn pre_image_hashes(
        &self,
        req: &GateRequest,
    ) -> Result<BTreeMap<String, String>, GateError> {
        let mut hashes = BTreeMap::new();
        for relative_path in attributed_paths(req) {
            let bytes =
                self.pre_image.read(Path::new(relative_path.as_str())).await.map_err(|error| {
                    GateError::PreImage(format!("read pre-image for {relative_path:?}: {error}"))
                })?;
            if let Some(bytes) = bytes {
                let hash = blake3::hash(&bytes).to_hex().to_string();
                // Cache the observed bytes (content-addressed by hash) so
                // hunk-aware staging can later reconstruct this exact content
                // from its hash alone. A poisoned cache only degrades staging
                // to file-level checks, never correctness.
                match self.text_cache.lock() {
                    Ok(mut cache) => cache.insert(hash.clone(), Arc::new(bytes)),
                    Err(error) => tracing::debug!(
                        target_path = %relative_path,
                        %error,
                        "pre-image text cache poisoned; hunk staging may fall back to file-level checks"
                    ),
                }
                hashes.insert(relative_path.to_owned(), hash);
            }
        }
        Ok(hashes)
    }

    /// ADR-82 slice 5 (a) + chunked completion: bank this write's pre-image
    /// bytes for every active checkpoint covering an attributed path, beside
    /// the `WriteApplied` append. The bytes come from the in-memory
    /// pre-image cache (populated by [`Self::pre_image_hashes`] just above —
    /// raw bytes, binary included) — no second disk read. First bytes win at
    /// path granularity in the store, so a checkpoint-creation snapshot stays
    /// authoritative; over-total-budget captures are skipped at the store
    /// boundary. Fail-soft: every failure path debug-logs and returns, never
    /// failing the write (capture failure downgrades the resource, per the
    /// slice).
    async fn backfill_checkpoint_pre_images(
        &self,
        req: &GateRequest,
        pre_images: &BTreeMap<String, String>,
        cancel: CancellationToken,
    ) {
        let Some(store) = self.checkpoint_store.as_ref() else {
            return;
        };
        if pre_images.is_empty() || cancel.is_cancelled() {
            return;
        }
        let captures: Vec<(String, String, Vec<u8>)> = match self.text_cache.lock() {
            Ok(cache) => pre_images
                .iter()
                .filter_map(|(path, hash)| {
                    cache.get(hash).map(|bytes| (path.clone(), hash.clone(), bytes.to_vec()))
                })
                .collect(),
            Err(error) => {
                tracing::debug!(
                    %error,
                    "checkpoint backfill skipped: pre-image text cache poisoned (fail-soft)"
                );
                return;
            }
        };
        if captures.is_empty() {
            return;
        }
        if let Err(error) =
            store.backfill_pre_images(&captures, req.session_id.as_deref(), &cancel).await
        {
            tracing::debug!(
                %error,
                "checkpoint sidecar backfill failed beside the WriteApplied append (fail-soft)"
            );
        }
    }

    /// Parse a caller session id, or mint one when absent (policy/eval need a
    /// `Ulid`; the whiteboard keeps the original `Option<String>`).
    fn session_ulid(&self, session_id: &Option<String>) -> Result<Ulid, GateError> {
        match session_id {
            Some(id) => Ulid::from_string(id)
                .map_err(|_| GateError::InvalidRequest(format!("invalid session_id: {id}"))),
            None => Ok(new_id()),
        }
    }

    /// Build the `SessionContext` handed to `ToolExecutor::execute`, rooted at
    /// the gate's project dir (the supervisor's session context, ADR-60 D4).
    fn session(&self, session_id: Ulid) -> SessionContext {
        SessionContext::new(session_id, self.project_root.clone())
    }

    /// Terminal whiteboard decision for `call_id`, if any.
    async fn stored_decision(&self, call_id: &str) -> Result<Option<StoredDecision>, GateError> {
        let row: Option<(i64, String, i64)> = sqlx::query_as(
            "SELECT gate_seq, kind, created_at FROM whiteboard_events WHERE event_id = ?",
        )
        .bind(call_id)
        .fetch_optional(&self.log_pool)
        .await
        .map_err(SessionError::from)?;
        match row {
            Some((seq, kind, created_at)) => {
                if kind == WhiteboardKind::WriteApplied.as_str() {
                    let seq = u64::try_from(seq)
                        .map_err(|_| GateError::Whiteboard("negative gate_seq".to_string()))?;
                    Ok(Some(StoredDecision::Applied(seq)))
                } else if kind == WhiteboardKind::WriteRejected.as_str() {
                    Ok(Some(StoredDecision::Rejected { created_at }))
                } else {
                    // A row whose kind is neither a `write-applied` nor a
                    // `write-rejected` decision is not a terminal write
                    // decision for this `call_id`; never misread it as a
                    // rejection (that misreading made replays sticky).
                    Ok(None)
                }
            }
            None => Ok(None),
        }
    }

    /// Delete an earlier run's `write-rejected` row for `call_id`, so this
    /// run's fresh decision can be recorded under the same key. Guarded by
    /// `kind`, so a `write-applied` row can never be removed (its cross-run
    /// replay is the WAL-before-execute crash-replay guarantee).
    ///
    /// The task allows this narrowly-scoped delete in place of a schema
    /// migration: the whiteboard log has no run-id column, and the stale
    /// rejection is the only row that would otherwise shadow this run's
    /// decision. Everything else in the log stays append-only.
    async fn delete_stale_rejection(&self, call_id: &str) -> Result<(), GateError> {
        sqlx::query("DELETE FROM whiteboard_events WHERE event_id = ? AND kind = ?")
            .bind(call_id)
            .bind(WhiteboardKind::WriteRejected.as_str())
            .execute(&self.log_pool)
            .await
            .map_err(SessionError::from)?;
        Ok(())
    }

    /// ADR-60 D5 (i): materialize the gate-boundary checkpoint at
    /// `gate_seq` — the projected file state of every applied filesystem
    /// write with `gate_seq <= gate_seq` (the consistent cut "everything ≤
    /// seq S"), restricted to `session_id` when given.
    ///
    /// Durability rides the log, not a second store: every folded event was
    /// committed WAL-first by this gate before its tool executed (the module's
    /// ordering invariant), so the cut is reconstructible after any crash. The
    /// checkpoint is a projection — the raw log is never truncated or
    /// rewritten. Restoring forward (and per-agent revert, D5 (ii)) replays
    /// the tail over the snapshot via
    /// [`crate::checkpoint::GateBoundaryCheckpoint::replay_tail_excluding`].
    ///
    /// Reachable wherever the gate is attached —
    /// [`crate::supervisor::SupervisorServices::gate`] on the supervised path
    /// (opt-in `[orchestration] supervisor_enabled`) and the in-process loop's
    /// gate alike — for revert/restore flows built on top.
    pub async fn create_checkpoint_at(
        &self,
        gate_seq: u64,
        session_id: Option<&str>,
    ) -> Result<crate::checkpoint::GateBoundaryCheckpoint, GateError> {
        let events = load_whiteboard_events_up_to(&self.log_pool, gate_seq, session_id).await?;
        Ok(crate::checkpoint::GateBoundaryCheckpoint::at_cut(
            &events,
            gate_seq,
            session_id.map(str::to_owned),
        ))
    }

    /// Convenience form of [`WriteGate::create_checkpoint_at`] pinned to the
    /// current head of the log: "checkpoint now".
    pub async fn create_checkpoint(
        &self,
        session_id: Option<&str>,
    ) -> Result<crate::checkpoint::GateBoundaryCheckpoint, GateError> {
        let head = latest_gate_seq(&self.log_pool).await.map_err(GateError::from)?;
        self.create_checkpoint_at(head, session_id).await
    }
}

/// Fill missing claims from this session/agent's observed read versions first.
/// Explicit claims retain precedence. Only targets with no observation use the
/// legacy arrival-time pre-image stamp; that fallback does not protect edits
/// based on context acquired outside the gate. Both backends canonicalize the
/// request before calling this helper.
///
/// Identified sessions recover claims from durable, project-scoped provenance.
/// Successful filesystem reads retain the hash of the returned content, never
/// a later disk reread. Missing paths observed through `exists` use an explicit
/// absence claim. Unknown legacy provenance, storage errors and capacity
/// exhaustion require a fresh read instead of arrival-time stamping.
/// Fresh creates without an absence observation retain the legacy no-claim
/// behavior. A failed fallback pre-image read is debug-logged and unstamped.
pub(crate) async fn stamp_base_versions(
    gate: &WriteGate,
    request: &mut GateRequest,
    cancel: &CancellationToken,
) {
    let targets: Vec<String> = versioned_targets(request);
    if targets.is_empty() {
        return;
    }
    for target in targets {
        if request.base_versions.contains_key(&target) {
            // A caller-declared claim wins per target — never clobber it,
            // even when it is stale (the gate surfaces the conflict then).
            continue;
        }
        let observed = gate.observed_version(request, &target, cancel).await;
        if let Some(version) = observed {
            request.base_versions.insert(target, version);
            continue;
        }
        let current = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                request.base_versions.insert(target, read_versions::REREAD.into());
                continue;
            }
            result = gate.pre_image.read(Path::new(&target)) => result,
        };
        let bytes = match current {
            Ok(Some(bytes)) => bytes,
            Ok(None) => continue, // fresh create: no prior version to claim
            Err(error) => {
                tracing::debug!(
                    target: "concerto_orchestrator::supervisor",
                    target_path = %target,
                    %error,
                    "supervisor: base_version stamp skipped for target (pre-image read failed)"
                );
                continue;
            }
        };
        request.base_versions.insert(target, blake3::hash(&bytes).to_hex().to_string());
    }
}

/// Drop lock reservations past their TTL (ADR-60 D5 lazy expiry: no
/// background sweeper — the next acquire/release/submit touching the table
/// observes the lapses).
fn purge_expired_locks(locks: &mut LockTable, now_ms: i64) {
    locks.retain(|_, active| active.expires_at_ms > now_ms);
}

/// Unix epoch milliseconds (UTC) — the whiteboard `created_at` contract
/// (ADR-60 D3). `time`'s millis-precision helpers are not enabled in this
/// workspace, so compute from `std::time`.
fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use concerto_core::error::PolicyError;
    use concerto_core::policy::SimplePolicyEngine;
    use concerto_core::traits::policy::AuditLog;
    use concerto_core::traits::tool::Tool;
    use concerto_core::types::{Condition, PolicyAction, PolicyRule, ToolOutput, ToolRegistry};
    use concerto_sessions::whiteboard::{
        load_whiteboard_events, WhiteboardEvent, WhiteboardLoadOpts,
    };
    use concerto_tools::filesystem::FilesystemTool;
    use serde_json::json;
    use sqlx::pool::PoolOptions;
    use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tempfile::TempDir;
    use tokio::sync::mpsc;

    /// No-op audit log for tests (mirrors `agent_loop`'s `TestAudit`).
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

    /// Policy stub that reports cancellation at evaluation time — exercises
    /// the gate's `PolicyError::Cancelled` → `GateError::Cancelled` mapping.
    /// The real `SimplePolicyEngine` returns the same error when its token is
    /// cancelled mid-evaluation (`policy.rs`: `if cancel.is_cancelled()`), so
    /// this stub deterministically reaches the "at policy evaluation" path.
    struct CancellingPolicy {
        audit: Arc<TestAudit>,
    }

    #[async_trait]
    impl PolicyEngine for CancellingPolicy {
        async fn evaluate(
            &self,
            _action: &PolicyAction<'_>,
            _cancel: CancellationToken,
        ) -> Result<PolicyVerdict, PolicyError> {
            Err(PolicyError::Cancelled)
        }
        fn audit_log(&self) -> &dyn AuditLog {
            self.audit.as_ref()
        }
    }

    /// Trivial tool that counts invocations — proves a replay never
    /// re-executes. The brief sleep widens the race window so a broken
    /// replay-race claim actually double-executes under concurrent retries
    /// (the counter, not the sleep, is the assertion).
    struct CountingTool {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for CountingTool {
        fn name(&self) -> &str {
            "gate_test"
        }
        fn description(&self) -> &str {
            "counts invocations"
        }
        fn input_schema(&self) -> serde_json::Value {
            json!({})
        }
        fn capability_requirements(&self) -> CapabilitySet {
            CapabilitySet::default()
        }
        async fn execute(
            &self,
            _input: serde_json::Value,
            _policy: &dyn PolicyEngine,
            _session: &SessionContext,
            _cancel: CancellationToken,
        ) -> Result<ToolOutput, ToolError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(25)).await;
            Ok(ToolOutput {
                summary: "ok".into(),
                data: json!({ "probe": self.calls.load(Ordering::SeqCst) }),
            })
        }
    }

    /// No-op stub for a named tool — lets the gate's WAL+execute path succeed
    /// for, e.g., `filesystem` without touching a real filesystem.
    struct StubTool {
        name: &'static str,
    }

    impl StubTool {
        fn new(name: &'static str) -> Self {
            Self { name }
        }
    }

    #[async_trait]
    impl Tool for StubTool {
        fn name(&self) -> &str {
            self.name
        }
        fn description(&self) -> &str {
            "stub tool"
        }
        fn input_schema(&self) -> serde_json::Value {
            json!({})
        }
        fn capability_requirements(&self) -> CapabilitySet {
            CapabilitySet::default()
        }
        async fn execute(
            &self,
            _input: serde_json::Value,
            _policy: &dyn PolicyEngine,
            _session: &SessionContext,
            _cancel: CancellationToken,
        ) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput { summary: "ok".into(), data: json!({ "ok": true }) })
        }
    }

    /// Tool whose execution always fails — exercises the `failure` event.
    struct FailingTool;

    #[async_trait]
    impl Tool for FailingTool {
        fn name(&self) -> &str {
            "fail"
        }
        fn description(&self) -> &str {
            "always fails"
        }
        fn input_schema(&self) -> serde_json::Value {
            json!({})
        }
        fn capability_requirements(&self) -> CapabilitySet {
            CapabilitySet::default()
        }
        async fn execute(
            &self,
            _input: serde_json::Value,
            _policy: &dyn PolicyEngine,
            _session: &SessionContext,
            _cancel: CancellationToken,
        ) -> Result<ToolOutput, ToolError> {
            Err(ToolError::ExecutionFailed { message: "simulated write failure".to_string() })
        }
    }

    /// Tool that reports cancellation — the executor's mid-path cancellation
    /// signal.
    struct CancellingTool;

    #[async_trait]
    impl Tool for CancellingTool {
        fn name(&self) -> &str {
            "cancel"
        }
        fn description(&self) -> &str {
            "returns ToolError::Cancelled"
        }
        fn input_schema(&self) -> serde_json::Value {
            json!({})
        }
        fn capability_requirements(&self) -> CapabilitySet {
            CapabilitySet::default()
        }
        async fn execute(
            &self,
            _input: serde_json::Value,
            _policy: &dyn PolicyEngine,
            _session: &SessionContext,
            _cancel: CancellationToken,
        ) -> Result<ToolOutput, ToolError> {
            Err(ToolError::Cancelled)
        }
    }

    /// Tool that reports how many of its executions overlap — drives the
    /// per-agent limiter test. Each execution sends on `entered`, then blocks
    /// on `release` (a 0-permit semaphore the test lifts one permit at a time).
    /// `Clone` so a shared instance can live both in the tool registry and the
    /// test — every field is `Arc`/cloneable, so clones observe the same state.
    #[derive(Clone)]
    struct GatedProbeTool {
        entered: mpsc::UnboundedSender<()>,
        release: Arc<Semaphore>,
        active: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for GatedProbeTool {
        fn name(&self) -> &str {
            "gated_probe"
        }
        fn description(&self) -> &str {
            "reports and gates concurrent executions"
        }
        fn input_schema(&self) -> serde_json::Value {
            json!({})
        }
        fn capability_requirements(&self) -> CapabilitySet {
            CapabilitySet::default()
        }
        async fn execute(
            &self,
            _input: serde_json::Value,
            _policy: &dyn PolicyEngine,
            _session: &SessionContext,
            _cancel: CancellationToken,
        ) -> Result<ToolOutput, ToolError> {
            let before = self.active.fetch_add(1, Ordering::SeqCst);
            self.max_active.fetch_max(before + 1, Ordering::SeqCst);
            let _ = self.entered.send(());
            let permit = self.release.clone().acquire_owned().await.map_err(|error| {
                ToolError::ExecutionFailed { message: format!("probe release closed: {error}") }
            })?;
            // Do NOT drop the permit: an `OwnedSemaphorePermit` returns its
            // permit to the semaphore on drop, so a completing execution would
            // hand its "go" signal to the next queued tool and the test's
            // one-permit-at-a-time drain would become self-sustaining. Each
            // `add_permits(1)` from the test must lift exactly one execution.
            std::mem::forget(permit);
            self.active.fetch_sub(1, Ordering::SeqCst);
            Ok(ToolOutput { summary: "ok".into(), data: json!({ "ok": true }) })
        }
    }

    /// File-backed pool with the same PRAGMAs as production connectivity
    /// (WAL, busy_timeout, synchronous=NORMAL) and all sessions migrations
    /// applied (this crate's own migrations live in `../sessions/`).
    async fn test_pool(max_connections: u32) -> (TempDir, sqlx::SqlitePool) {
        let dir = tempfile::tempdir().expect("tempdir created");
        let path = dir.path().join("gate_test.db");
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

    fn engine(rules: Vec<PolicyRule>) -> Arc<SimplePolicyEngine> {
        Arc::new(SimplePolicyEngine::new(rules, Arc::new(TestAudit)))
    }

    fn allow_engine() -> Arc<SimplePolicyEngine> {
        engine(vec![PolicyRule::AutoApprove(Condition::Always)])
    }

    fn deny_engine() -> Arc<SimplePolicyEngine> {
        engine(vec![PolicyRule::AutoDeny(Condition::Always)])
    }

    fn approval_engine() -> Arc<SimplePolicyEngine> {
        engine(vec![PolicyRule::RequireApproval(Condition::Always)])
    }

    fn registry(probe: Option<Arc<GatedProbeTool>>) -> ToolRegistry {
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(StubTool::new("filesystem")));
        registry.register(Box::new(FailingTool));
        registry.register(Box::new(CancellingTool));
        if let Some(probe) = probe {
            registry.register(Box::new((*probe).clone()));
        }
        registry
    }

    /// Build a gate with the default per-agent cap of 1. `root` is both the
    /// session project dir and the pre-image reader root.
    fn gate(
        policy: Arc<SimplePolicyEngine>,
        calls: Arc<AtomicUsize>,
        pool: sqlx::SqlitePool,
        root: PathBuf,
    ) -> Arc<WriteGate> {
        gate_with(policy, calls, pool, root, None, 1)
    }

    /// Build a gate with a custom limiter cap and an optional probe tool.
    fn gate_with(
        policy: Arc<SimplePolicyEngine>,
        calls: Arc<AtomicUsize>,
        pool: sqlx::SqlitePool,
        root: PathBuf,
        probe: Option<Arc<GatedProbeTool>>,
        max_parallel: usize,
    ) -> Arc<WriteGate> {
        let mut registry = registry(probe);
        registry.register(Box::new(CountingTool { calls }));
        let executor = Arc::new(ToolExecutor::new(Arc::new(registry), policy.clone()));
        Arc::new(WriteGate::new(
            policy,
            executor,
            pool,
            Arc::new(FilePreImageReader::new(root.clone())),
            root,
            max_parallel,
        ))
    }

    /// Build a gate with an explicit run-start marker (Unix epoch millis) —
    /// lets rejection-scoping tests place a second gate deterministically
    /// *after* a prior run's rejection row instead of racing the wall clock.
    fn gate_started_at(
        policy: Arc<SimplePolicyEngine>,
        calls: Arc<AtomicUsize>,
        pool: sqlx::SqlitePool,
        root: PathBuf,
        run_started_at_ms: i64,
    ) -> Arc<WriteGate> {
        let mut registry = registry(None);
        registry.register(Box::new(CountingTool { calls }));
        let executor = Arc::new(ToolExecutor::new(Arc::new(registry), policy.clone()));
        let mut gate = WriteGate::new(
            policy,
            executor,
            pool,
            Arc::new(FilePreImageReader::new(root.clone())),
            root,
            1,
        );
        gate.run_started_at_ms = run_started_at_ms;
        Arc::new(gate)
    }

    fn request(call_id: &str) -> GateRequest {
        GateRequest {
            call_id: call_id.to_owned(),
            agent_id: "agent-a".to_owned(),
            tool: "gate_test".to_owned(),
            input: json!({}),
            registered_as: None,
            session_id: None,
            scope: "fs".to_owned(),
            plan_id: None,
            causation: None,
            base_versions: BTreeMap::new(),
            orchestrator_authority: false,
        }
    }

    #[test]
    fn only_the_builtin_verifier_uses_the_verification_permit() {
        let mut req = request("nested");
        req.tool = crate::verify::VERIFY_RUN_TOOL_NAME.into();
        assert_eq!(PermitKind::for_request(&req), PermitKind::Verification);
        req.registered_as = Some("other".into());
        assert_eq!(PermitKind::for_request(&req), PermitKind::Execution);
        req.registered_as = None;
        req.orchestrator_authority = true;
        for tool in ["shell", "filesystem", "verify_run_extra"] {
            req.tool = tool.into();
            assert_eq!(PermitKind::for_request(&req), PermitKind::Execution);
        }
    }

    fn filesystem_request(call_id: &str, operation: &str, path: &str) -> GateRequest {
        GateRequest {
            call_id: call_id.to_owned(),
            agent_id: "agent-a".to_owned(),
            tool: "filesystem".to_owned(),
            input: json!({ "operation": operation, "path": path }),
            registered_as: None,
            session_id: None,
            scope: "fs".to_owned(),
            plan_id: None,
            causation: None,
            base_versions: BTreeMap::new(),
            orchestrator_authority: false,
        }
    }

    /// A `filesystem` move request (the tool's `path` is the source).
    fn fs_move(call_id: &str, source: &str, destination: &str) -> GateRequest {
        let mut request = filesystem_request(call_id, "move", source);
        request.input["destination"] = json!(destination);
        request
    }

    /// A `filesystem` copy request (the tool's `path` is the source).
    fn fs_copy(call_id: &str, source: &str, destination: &str) -> GateRequest {
        let mut request = filesystem_request(call_id, "copy", source);
        request.input["destination"] = json!(destination);
        request
    }

    async fn whiteboard_row_count(pool: &sqlx::SqlitePool) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM whiteboard_events")
            .fetch_one(pool)
            .await
            .expect("row count")
    }

    /// Load a stored whiteboard event by `event_id`.
    async fn applied_row(pool: &sqlx::SqlitePool, event_id: &str) -> WhiteboardEvent {
        let events = load_whiteboard_events(pool, &WhiteboardLoadOpts::default())
            .await
            .expect("load events");
        events
            .into_iter()
            .find(|event| event.event_id == event_id)
            .unwrap_or_else(|| panic!("whiteboard event {event_id} missing"))
    }

    #[tokio::test]
    async fn provider_write_ids_survive_restart_without_confusing_new_edits(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (dir, pool) = test_pool(1).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let make_gate = |session| {
            let mut gate = gate(allow_engine(), calls.clone(), pool.clone(), dir.path().into());
            Arc::get_mut(&mut gate).ok_or("shared test gate")?.provider_session = Some(session);
            Ok::<_, &'static str>(gate)
        };
        let session = Ulid::new();
        let cancel = CancellationToken::new();
        let mut req = request("call_3");
        req.session_id = Some(session.to_string());
        req.input = json!({"path":"src/lib.rs","edit":{"from":"n","to":"n+1"}});
        let original = make_gate(session)?.submit(req.clone(), cancel.clone()).await?;
        assert!(!original.replayed);
        let resumed = make_gate(session)?;
        req.input = json!({"edit":{"to":"n+1","from":"n"},"path":"src/lib.rs"});
        let replay = resumed.submit(req.clone(), cancel.clone()).await?;
        assert_eq!(replay.event_id, original.event_id);
        assert!(replay.replayed);
        assert!(matches!(replay.into_tool_output(), Err(ToolError::ExecutionFailed { message })
            if message.contains("No action was repeated")));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        req.input["edit"] = json!({"from":"n+1","to":"n.saturating_add(1)"});
        let corrected = resumed.submit(req.clone(), cancel.clone()).await?;
        assert_ne!(corrected.event_id, original.event_id);
        assert!(!corrected.replayed);
        req.agent_id = "other".into();
        assert!(!resumed.submit(req.clone(), cancel.clone()).await?.replayed);
        let other = Ulid::new();
        req.session_id = Some(other.to_string());
        assert!(matches!(
            resumed.submit(req.clone(), cancel.clone()).await,
            Err(GateError::InvalidRequest(_))
        ));
        assert!(!make_gate(other)?.submit(req, cancel).await?.replayed);
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        Ok(())
    }

    #[tokio::test]
    async fn legacy_provider_decision_cannot_be_reexecuted_after_upgrade(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (dir, pool) = test_pool(1).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let session = Ulid::new();
        let mut gate = gate(allow_engine(), calls.clone(), pool, dir.path().into());
        let mut req = request("call_1");
        req.session_id = Some(session.to_string());
        gate.submit(req.clone(), CancellationToken::new()).await?;
        Arc::get_mut(&mut gate).ok_or("shared test gate")?.provider_session = Some(session);
        let blocked = gate.submit(req, CancellationToken::new()).await;
        assert!(matches!(blocked, Err(GateError::Conflict { .. })));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn allowed_path_appends_before_execute_and_replay_never_reexecutes() {
        let (_dir, pool) = test_pool(1).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let gate = gate(allow_engine(), calls.clone(), pool.clone(), PathBuf::from("/tmp"));

        // Fresh write: policy Allow → append BEFORE execute → tool runs once.
        let first = gate.submit(request("call-1"), CancellationToken::new()).await.expect("allow");
        assert!(!first.replayed, "fresh write is not a replay");
        assert_eq!(first.event_id, "call-1");
        assert_eq!(first.gate_seq, 1);
        assert_eq!(first.result["data"]["probe"], json!(1), "tool executed once");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(whiteboard_row_count(&pool).await, 1, "one WriteApplied row");
        assert_eq!(
            applied_row(&pool, "call-1").await.kind,
            WhiteboardKind::WriteApplied,
            "the single row is a write-applied event"
        );

        // Replay of the same call_id: dedup by event_id, no re-execution.
        let replay =
            gate.submit(request("call-1"), CancellationToken::new()).await.expect("replay");
        assert!(replay.replayed, "duplicate call_id is a replay");
        assert_eq!(replay.gate_seq, 1, "replay returns the stored gate_seq");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "tool NOT re-executed on replay");
        assert_eq!(whiteboard_row_count(&pool).await, 1, "no new row on replay");
    }

    #[tokio::test]
    async fn denied_path_appends_write_rejected_and_never_executes() {
        let (_dir, pool) = test_pool(1).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let gate = gate(deny_engine(), calls.clone(), pool.clone(), PathBuf::from("/tmp"));

        let result = gate.submit(request("call-2"), CancellationToken::new()).await;
        match result {
            Err(GateError::Denied { event_id, reason }) => {
                assert_eq!(event_id, "call-2");
                assert!(!reason.is_empty(), "reason carries the verdict");
            }
            other => panic!("expected Denied, got {other:?}"),
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0, "tool never reached on deny");
        assert_eq!(whiteboard_row_count(&pool).await, 1, "the reject is durable");
        let rejected = applied_row(&pool, "call-2").await;
        assert_eq!(rejected.kind, WhiteboardKind::WriteRejected);
        assert_eq!(rejected.event_id, "call-2", "reject row keyed by the call_id");
        assert_eq!(rejected.payload["tool"], json!("gate_test"));
        assert_eq!(rejected.payload["input"], json!({}), "reject payload carries the input");
        assert!(rejected.payload.get("reason").is_some(), "reject reason recorded");
    }

    /// Within one run, a rejected `call_id` is set-once: re-submitting it under
    /// the SAME gate replays the durable denial (never re-evaluates), appends
    /// no second row, and never executes the tool.
    #[tokio::test]
    async fn rejected_call_id_is_set_once_within_the_run() {
        let (_dir, pool) = test_pool(1).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let denied = gate(deny_engine(), calls.clone(), pool.clone(), PathBuf::from("/tmp"));
        let result = denied.submit(request("call-3"), CancellationToken::new()).await;
        assert!(matches!(result, Err(GateError::Denied { .. })));
        assert_eq!(whiteboard_row_count(&pool).await, 1);

        // Same gate == same run: the terminal decision replays instead of
        // re-evaluating.
        let retry = denied.submit(request("call-3"), CancellationToken::new()).await;
        match retry {
            Err(GateError::Denied { event_id, reason }) => {
                assert_eq!(event_id, "call-3");
                assert!(
                    reason.contains("previously rejected"),
                    "same-run retry replays the stored denial, got: {reason}"
                );
            }
            other => panic!("expected a replayed Denied, got {other:?}"),
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0, "never executed");
        assert_eq!(whiteboard_row_count(&pool).await, 1, "no second row for the rejected id");
    }

    /// Rejection replay is scoped to the run: a *new* run must not inherit an
    /// earlier run's `write-rejected` decision under the same `call_id`. The
    /// stale row is dropped and the request is re-evaluated (here it now
    /// applies under a permissive policy). Same-run set-once is covered by
    /// [`rejected_call_id_is_set_once_within_the_run`].
    #[tokio::test]
    async fn new_run_ignores_a_prior_runs_rejection_for_the_same_call_id() {
        let (_dir, pool) = test_pool(1).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let denied = gate(deny_engine(), calls.clone(), pool.clone(), PathBuf::from("/tmp"));
        let first = denied.submit(request("write-replay-1"), CancellationToken::new()).await;
        assert!(matches!(first, Err(GateError::Denied { .. })), "run 1: write denied");
        assert_eq!(whiteboard_row_count(&pool).await, 1, "one write-rejected row");

        // Run 2 starts strictly after run 1's rejection row was written.
        let rejection = applied_row(&pool, "write-replay-1").await;
        assert_eq!(rejection.kind, WhiteboardKind::WriteRejected);
        let permissive = gate_started_at(
            allow_engine(),
            calls.clone(),
            pool.clone(),
            PathBuf::from("/tmp"),
            rejection.created_at + 1,
        );
        let retry = permissive.submit(request("write-replay-1"), CancellationToken::new()).await;
        let outcome = retry.expect("a new run re-evaluates the stale rejection");
        assert!(!outcome.replayed, "the new run took a fresh decision");
        assert_eq!(outcome.result["data"]["probe"], json!(1), "the tool ran in the new run");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "executed exactly once (new run)");
        assert_eq!(
            whiteboard_row_count(&pool).await,
            1,
            "stale reject replaced by the fresh apply"
        );
        assert_eq!(
            applied_row(&pool, "write-replay-1").await.kind,
            WhiteboardKind::WriteApplied,
            "the fresh decision is a write-applied row"
        );
    }

    /// Applied decisions keep cross-run replay (WAL-before-execute crash
    /// safety): a later run that re-submits an applied `call_id` replays the
    /// recorded outcome and never re-executes, regardless of run boundary.
    #[tokio::test]
    async fn applied_call_id_replays_across_runs_without_reexecuting() {
        let (_dir, pool) = test_pool(1).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let first_gate = gate(allow_engine(), calls.clone(), pool.clone(), PathBuf::from("/tmp"));
        let first = first_gate.submit(request("applied-1"), CancellationToken::new()).await;
        assert!(first.is_ok(), "run 1 applies: {first:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let applied = applied_row(&pool, "applied-1").await;
        assert_eq!(applied.kind, WhiteboardKind::WriteApplied);
        // Run 2 starts after run 1's applied row — still replays.
        let second_gate = gate_started_at(
            allow_engine(),
            calls.clone(),
            pool.clone(),
            PathBuf::from("/tmp"),
            applied.created_at + 1,
        );
        let replay = second_gate
            .submit(request("applied-1"), CancellationToken::new())
            .await
            .expect("replay");
        assert!(replay.replayed, "an applied write replays across runs (crash safety)");
        assert_eq!(replay.gate_seq, applied.gate_seq, "replay returns the stored gate_seq");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the tool is never re-executed");
        assert_eq!(whiteboard_row_count(&pool).await, 1, "no second row");
    }

    /// A read-only operation must NOT enter the write gate: under a
    /// deny-everything policy a `filesystem list` still executes directly and
    /// appends no whiteboard row (no `write-applied`, no `write-rejected`).
    #[tokio::test]
    async fn read_only_list_bypasses_write_gate_under_deny_policy() {
        let (_dir, pool) = test_pool(1).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let gate = gate(deny_engine(), calls.clone(), pool.clone(), PathBuf::from("/tmp"));

        let outcome = gate
            .submit(filesystem_request("ro-list-1", "list", "."), CancellationToken::new())
            .await
            .expect("a list must never be denied by a write-oriented policy");
        assert!(!outcome.replayed, "a read is not a replay");
        assert_eq!(outcome.result["data"]["ok"], json!(true), "the tool executed directly");
        assert_eq!(outcome.gate_seq, 0, "no whiteboard row -> gate_seq 0");
        assert_eq!(whiteboard_row_count(&pool).await, 0, "reads append no whiteboard row");
    }

    /// The same `call_id` re-submitted for a read after the policy flips from
    /// deny to allow must succeed: reads never persist a decision, so there is
    /// nothing sticky to replay.
    #[tokio::test]
    async fn read_only_same_call_id_retry_after_policy_flip_is_not_sticky() {
        let (_dir, pool) = test_pool(1).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let denied = gate(deny_engine(), calls.clone(), pool.clone(), PathBuf::from("/tmp"));
        let first = denied
            .submit(filesystem_request("ro-flip-1", "list", "."), CancellationToken::new())
            .await;
        assert!(first.is_ok(), "list succeeds under deny policy: {first:?}");

        let permissive = gate(allow_engine(), calls.clone(), pool.clone(), PathBuf::from("/tmp"));
        let retry = permissive
            .submit(filesystem_request("ro-flip-1", "list", "."), CancellationToken::new())
            .await;
        assert!(retry.is_ok(), "same-call_id read retry after policy flip: {retry:?}");
        assert_eq!(whiteboard_row_count(&pool).await, 0, "no row for either read");
    }

    /// Guard: read-only classification keys off the explicit `operation`
    /// field only. A stray `content` on a `list` input must never promote it to
    /// a write (and `write`/`copy`/`move`/`delete` stay gated).
    #[test]
    fn read_only_classifier_never_promotes_list_to_write() {
        let list = filesystem_request("ro-guard-1", "list", ".");
        assert!(is_read_only_request(&list));

        // A `content` field (the heuristic that infers a write when operation
        // is absent) must not flip an explicit `list` to a write.
        let mut list_with_content = filesystem_request("ro-guard-2", "list", ".");
        list_with_content.input["content"] = json!("should be ignored");
        assert!(
            is_read_only_request(&list_with_content),
            "an explicit list stays read-only even with a stray content field"
        );

        for op in ["read", "exists"] {
            assert!(is_read_only_request(&filesystem_request("ro-guard", op, "f.txt")));
        }
        for op in ["write", "copy", "move", "delete"] {
            assert!(
                !is_read_only_request(&filesystem_request("ro-guard", op, "f.txt")),
                "filesystem {op} must stay gated"
            );
        }
        // A filesystem request with no operation is NOT read-only (it cannot
        // be proven a read); non-filesystem tools are never read-bypassed here.
        let mut no_op = filesystem_request("ro-guard", "list", ".");
        no_op.input = json!({ "path": "." });
        assert!(!is_read_only_request(&no_op));
        let mut other_tool = filesystem_request("ro-guard", "read", "f.txt");
        other_tool.tool = "gate_test".to_owned();
        assert!(!is_read_only_request(&other_tool));
    }

    #[tokio::test]
    async fn require_approval_appends_write_rejected() {
        let (_dir, pool) = test_pool(1).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let gate = gate(approval_engine(), calls.clone(), pool.clone(), PathBuf::from("/tmp"));

        let result = gate.submit(request("call-4"), CancellationToken::new()).await;
        assert!(matches!(result, Err(GateError::Denied { .. })), "approval-required is denied");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "tool never reached");
        assert_eq!(whiteboard_row_count(&pool).await, 1, "reject recorded");
        assert_eq!(applied_row(&pool, "call-4").await.kind, WhiteboardKind::WriteRejected);
    }

    #[tokio::test]
    async fn execution_error_appends_failure_event_and_propagates() {
        let (_dir, pool) = test_pool(1).await;
        let gate = gate(
            allow_engine(),
            Arc::new(AtomicUsize::new(0)),
            pool.clone(),
            PathBuf::from("/tmp"),
        );

        let mut req = request("fail-call");
        req.tool = "fail".into();
        let result = gate.submit(req, CancellationToken::new()).await;
        assert!(
            matches!(result, Err(GateError::Execution(_))),
            "execution error propagates as GateError::Execution"
        );
        assert_eq!(whiteboard_row_count(&pool).await, 2, "WriteApplied + Failure");

        let applied = applied_row(&pool, "fail-call").await;
        assert_eq!(applied.kind, WhiteboardKind::WriteApplied);
        let events = load_whiteboard_events(&pool, &WhiteboardLoadOpts::default())
            .await
            .expect("load events");
        let failure = events
            .iter()
            .find(|event| event.kind == WhiteboardKind::Failure)
            .unwrap_or_else(|| panic!("failure event missing"));
        assert_eq!(failure.causation.as_deref(), Some("fail-call"), "failure links to the write");
        assert!(failure.gate_seq > applied.gate_seq, "failure sequenced after the applied event");
        assert_eq!(failure.payload["tool"], json!("fail"));
        assert!(failure.payload.get("error").is_some(), "error detail recorded");
        assert_ne!(
            failure.event_id, "fail-call",
            "failure uses a fresh event_id (the call_id row is the applied WAL event)"
        );
    }

    #[tokio::test]
    async fn cancellation_leaves_no_stray_events() {
        let (_dir, pool) = test_pool(1).await;
        let gate = gate(
            allow_engine(),
            Arc::new(AtomicUsize::new(0)),
            pool.clone(),
            PathBuf::from("/tmp"),
        );

        // Cancelled before any work: nothing evaluated, nothing logged.
        let pre_cancelled = CancellationToken::new();
        pre_cancelled.cancel();
        let early = gate.submit(request("cancel-early"), pre_cancelled).await;
        assert!(matches!(early, Err(GateError::Cancelled)));
        assert_eq!(whiteboard_row_count(&pool).await, 0, "no events for a pre-cancelled request");

        // Cancelled mid-path (the executor reports ToolError::Cancelled after
        // the WAL append): the applied event stays (replay-safe WAL), and no
        // failure event is logged — cancellation is not a failed write.
        let mut req = request("cancel-mid");
        req.tool = "cancel".into();
        let mid = gate.submit(req, CancellationToken::new()).await;
        assert!(matches!(mid, Err(GateError::Cancelled)), "mid-path cancellation surfaces");
        assert_eq!(whiteboard_row_count(&pool).await, 1, "only the WAL applied event");
        assert_eq!(
            applied_row(&pool, "cancel-mid").await.kind,
            WhiteboardKind::WriteApplied,
            "the retained event is the applied WAL row"
        );
    }

    #[tokio::test]
    async fn policy_evaluation_cancellation_maps_to_cancelled_and_appends_nothing() {
        let (_dir, pool) = test_pool(1).await;
        // A policy engine that reports `PolicyError::Cancelled` at evaluation
        // time — the same error `SimplePolicyEngine::evaluate` returns when
        // its token is cancelled (verified at `policy.rs` `is_cancelled()`).
        let policy: Arc<dyn PolicyEngine> =
            Arc::new(CancellingPolicy { audit: Arc::new(TestAudit) });
        let mut registry = registry(None);
        registry.register(Box::new(CountingTool { calls: Arc::new(AtomicUsize::new(0)) }));
        let executor = Arc::new(ToolExecutor::new(Arc::new(registry), policy.clone()));
        let gate = Arc::new(WriteGate::new(
            policy,
            executor,
            pool.clone(),
            Arc::new(FilePreImageReader::new(PathBuf::from("/tmp"))),
            PathBuf::from("/tmp"),
            1,
        ));

        let result = gate.submit(request("cancel-policy"), CancellationToken::new()).await;
        assert!(
            matches!(result, Err(GateError::Cancelled)),
            "policy-evaluation cancellation surfaces as GateError::Cancelled, got {result:?}"
        );
        assert_eq!(
            whiteboard_row_count(&pool).await,
            0,
            "no WAL row for a cancelled policy evaluation"
        );
    }

    #[tokio::test]
    async fn pre_image_hash_captured_for_filesystem_writes() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = gate(allow_engine(), Arc::new(AtomicUsize::new(0)), pool.clone(), root.clone());

        std::fs::write(root.join("notes.txt"), "v1").expect("seed file");
        let c1 = gate
            .submit(filesystem_request("pic-1", "write", "notes.txt"), CancellationToken::new())
            .await;
        assert!(c1.is_ok(), "filesystem write allowed: {c1:?}");
        assert_eq!(
            applied_row(&pool, "pic-1").await.pre_image_hash,
            Some(blake3::hash(b"v1").to_hex().to_string()),
            "pre-image captures the pre-write bytes"
        );

        // A modify (new call_id) captures the new pre-image.
        std::fs::write(root.join("notes.txt"), "v2").expect("re-seed file");
        let c2 = gate
            .submit(filesystem_request("pic-2", "write", "notes.txt"), CancellationToken::new())
            .await;
        assert!(c2.is_ok(), "second filesystem write allowed: {c2:?}");
        assert_eq!(
            applied_row(&pool, "pic-2").await.pre_image_hash,
            Some(blake3::hash(b"v2").to_hex().to_string())
        );

        // A delete of a missing file has no pre-image.
        let c3 = gate
            .submit(filesystem_request("pic-3", "delete", "ghost.txt"), CancellationToken::new())
            .await;
        assert!(c3.is_ok(), "delete allowed: {c3:?}");
        assert_eq!(
            applied_row(&pool, "pic-3").await.pre_image_hash,
            None,
            "no file -> no pre-image"
        );

        // Non-filesystem tools never capture a pre-image.
        let c4 = gate.submit(request("pic-4"), CancellationToken::new()).await;
        assert!(c4.is_ok(), "non-filesystem tool allowed: {c4:?}");
        assert_eq!(applied_row(&pool, "pic-4").await.pre_image_hash, None);
    }

    /// A `write` alias stub: presents the `filesystem` policy view like the
    /// real `WriteTool`, but executes as itself with a marker so tests prove
    /// canonicalization never reroutes execution.
    struct AliasWriteStub;

    #[async_trait]
    impl Tool for AliasWriteStub {
        fn name(&self) -> &str {
            "write"
        }
        fn description(&self) -> &str {
            "test alias presenting the filesystem policy view"
        }
        fn input_schema(&self) -> serde_json::Value {
            json!({})
        }
        fn capability_requirements(&self) -> CapabilitySet {
            CapabilitySet::default()
        }
        fn policy_view(&self, input: &serde_json::Value) -> (String, serde_json::Value) {
            let mut canonical = input.clone();
            canonical["operation"] = json!("write");
            ("filesystem".to_owned(), canonical)
        }
        async fn execute(
            &self,
            input: serde_json::Value,
            _policy: &dyn PolicyEngine,
            _session: &SessionContext,
            _cancel: CancellationToken,
        ) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput {
                summary: "alias-executed".into(),
                data: json!({ "executed_by": "write-alias", "input": input }),
            })
        }
    }

    /// ADR-82 slice 1 end-to-end: a `write` alias canonicalized at request
    /// assembly (before the stamp both backends share) closes the accounting
    /// escapes — versioned targets exist, the pre-image is captured, and the
    /// `WriteApplied` row records the canonical tool with the registered
    /// name echoed — while the registered implementation still executes.
    #[tokio::test]
    async fn alias_write_canonicalizes_before_stamp_and_records_both_identities() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        let (_pool_dir, pool) = test_pool(8).await;

        // Gate with the alias registered (mirrors `gate_with` plus the alias).
        let policy = allow_engine();
        let mut registry = registry(None);
        registry.register(Box::new(AliasWriteStub));
        registry.register(Box::new(CountingTool { calls: Arc::new(AtomicUsize::new(0)) }));
        let executor = Arc::new(ToolExecutor::new(Arc::new(registry), policy.clone()));
        let gate = Arc::new(WriteGate::new(
            policy,
            executor,
            pool.clone(),
            Arc::new(FilePreImageReader::new(root.clone())),
            root.clone(),
            1,
        ));

        std::fs::write(root.join("notes.txt"), "v1").expect("seed file");
        let mut req = GateRequest {
            call_id: "alias-1".to_owned(),
            agent_id: "agent-a".to_owned(),
            // Raw alias shape: no `operation` field, registered name only.
            tool: "write".to_owned(),
            input: json!({ "path": "notes.txt", "content": "v2" }),
            registered_as: None,
            session_id: None,
            scope: "fs".to_owned(),
            plan_id: None,
            causation: None,
            base_versions: BTreeMap::new(),
            orchestrator_authority: false,
        };
        // Production assembly ordering (both backends): canonicalize FIRST,
        // then stamp, then submit.
        gate.canonicalize_request(&mut req);
        assert_eq!(req.tool, "filesystem", "accounting identity is canonical");
        assert_eq!(req.registered_as.as_deref(), Some("write"), "requested identity preserved");
        assert_eq!(req.input["operation"], json!("write"), "operation forced by the view");
        stamp_base_versions(&gate, &mut req, &CancellationToken::new()).await;
        assert!(
            !req.base_versions.is_empty(),
            "canonical operation yields versioned targets (the escape left none)"
        );

        let outcome = gate
            .submit(req, CancellationToken::new())
            .await
            .expect("canonicalized alias write allowed");
        assert!(!outcome.replayed, "fresh execution, not a replay");
        assert_eq!(
            outcome
                .result
                .get("data")
                .and_then(|data| data.get("executed_by"))
                .and_then(|v| v.as_str()),
            Some("write-alias"),
            "the registered alias implementation executed (no reroute)"
        );

        let applied = applied_row(&pool, "alias-1").await;
        assert_eq!(applied.kind, WhiteboardKind::WriteApplied);
        assert_eq!(
            applied.pre_image_hash,
            Some(blake3::hash(b"v1").to_hex().to_string()),
            "pre-image captured through the canonical targets"
        );
        assert_eq!(applied.payload["tool"], json!("filesystem"));
        assert_eq!(applied.payload["registered_as"], json!("write"));
    }

    /// Issue #136 contract (real writer path): the write gate's applied-write
    /// record — produced by the gate itself, never hand-assembled — projects
    /// into the world model as a VERIFIED fact naming the written path, with
    /// the artifact Written and owned by the writer. Any payload-shape change
    /// in the gate's applied-write record fails this test.
    #[tokio::test]
    async fn applied_write_record_projects_into_world_model_write_fact() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = gate(allow_engine(), Arc::new(AtomicUsize::new(0)), pool.clone(), root);
        gate.submit(
            filesystem_request("wm-write-1", "write", "notes.md"),
            CancellationToken::new(),
        )
        .await
        .expect("filesystem write allowed");

        let applied = applied_row(&pool, "wm-write-1").await;
        assert_eq!(
            applied.kind,
            WhiteboardKind::WriteApplied,
            "the gate recorded the applied write"
        );
        let events = [applied];
        let model = crate::world_model::WorldModel::build(&crate::world_model::WorldModelInput {
            objective: "issue #136 contract",
            criteria: Vec::new(),
            current_generation: None,
            workspace_changed: false,
            events: &events,
            artifacts: Vec::new(),
            decisions: &[],
            diagnoses: &[],
            roster: Vec::new(),
            models: Vec::new(),
            pending: None,
            pending_stale: false,
            previous_questions: Vec::new(),
            previous_age_memory: Vec::new(),
            external_changes: &[],
            now_ms: 1_000,
        });
        let fact = model
            .facts
            .iter()
            .find(|fact| fact.ref_id == "wm-write-1")
            .unwrap_or_else(|| panic!("the applied write projects a fact: {:?}", model.facts));
        assert_eq!(
            fact.label, "wrote notes.md by agent-a",
            "the written path reads from the gate's applied-write payload"
        );
        assert_eq!(fact.status, crate::world_model::FactStatus::Verified, "F-VERIFY");
        assert_eq!(fact.artifact.as_deref(), Some("notes.md"));
        assert_eq!(
            model.artifact_status("notes.md"),
            Some(crate::world_model::ArtifactStatus::Written),
            "A-WRITTEN attributes the path to the writing agent"
        );
    }

    /// A `filesystem` request with a content payload — used with the real
    /// `FilesystemTool` so the gate's execute path actually materializes files.
    fn real_fs_write(call_id: &str, path: &str, content: &str) -> GateRequest {
        GateRequest {
            call_id: call_id.to_owned(),
            agent_id: "agent-a".to_owned(),
            tool: "filesystem".to_owned(),
            input: json!({ "operation": "write", "path": path, "content": content }),
            registered_as: None,
            session_id: None,
            scope: "fs".to_owned(),
            plan_id: None,
            causation: None,
            base_versions: BTreeMap::new(),
            orchestrator_authority: false,
        }
    }

    #[tokio::test]
    async fn denied_filesystem_write_records_pre_image_hash_when_computable() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = gate(deny_engine(), Arc::new(AtomicUsize::new(0)), pool.clone(), root.clone());

        // Existing file: the rejected WAL row carries the pre-write bytes.
        std::fs::write(root.join("target.txt"), "sensitive").expect("seed file");
        let denied = gate
            .submit(
                filesystem_request("deny-pre-1", "write", "target.txt"),
                CancellationToken::new(),
            )
            .await;
        assert!(matches!(denied, Err(GateError::Denied { .. })), "denied write");
        let rejected = applied_row(&pool, "deny-pre-1").await;
        assert_eq!(rejected.kind, WhiteboardKind::WriteRejected);
        assert_eq!(
            rejected.pre_image_hash,
            Some(blake3::hash(b"sensitive").to_hex().to_string()),
            "rejected event records the pre-write bytes"
        );

        // Absent file: no pre-image on the rejected row.
        let denied = gate
            .submit(
                filesystem_request("deny-pre-2", "write", "ghost.txt"),
                CancellationToken::new(),
            )
            .await;
        assert!(matches!(denied, Err(GateError::Denied { .. })), "denied write");
        assert_eq!(
            applied_row(&pool, "deny-pre-2").await.pre_image_hash,
            None,
            "no file -> no pre-image on the rejected row"
        );
    }

    #[tokio::test]
    async fn real_filesystem_write_pre_image_create_modify_and_non_file() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        let (_pool_dir, pool) = test_pool(8).await;
        let policy = allow_engine();

        // Register the real filesystem tool (overwriting the test stub) so the
        // gate both captures pre-images and actually materializes disk writes.
        let mut registry = registry(None);
        registry.register(Box::new(CountingTool { calls: Arc::new(AtomicUsize::new(0)) }));
        let utf8_root = camino::Utf8PathBuf::from_path_buf(root.clone()).expect("utf8 root");
        registry.register(Box::new(FilesystemTool::new(utf8_root)));
        let executor = Arc::new(ToolExecutor::new(Arc::new(registry), policy.clone()));
        let gate = Arc::new(WriteGate::new(
            policy,
            executor,
            pool.clone(),
            Arc::new(FilePreImageReader::new(root.clone())),
            root.clone(),
            1,
        ));

        // Create: no prior file -> pre_image None, and the write materializes it.
        let created = gate
            .submit(real_fs_write("real-create", "new.txt", "hello"), CancellationToken::new())
            .await;
        assert!(created.is_ok(), "create allowed: {created:?}");
        let applied = applied_row(&pool, "real-create").await;
        assert_eq!(applied.kind, WhiteboardKind::WriteApplied);
        assert_eq!(applied.pre_image_hash, None, "no prior file -> no pre-image");
        assert!(root.join("new.txt").is_file(), "the write materialized the file on disk");
        assert_eq!(std::fs::read_to_string(root.join("new.txt")).expect("read"), "hello");

        // Modify: pre_image = hash of the OLD on-disk bytes, then the write
        // replaces the content.
        std::fs::write(root.join("mod.txt"), "old").expect("seed file");
        let modified = gate
            .submit(real_fs_write("real-modify", "mod.txt", "new"), CancellationToken::new())
            .await;
        assert!(modified.is_ok(), "modify allowed: {modified:?}");
        assert_eq!(
            applied_row(&pool, "real-modify").await.pre_image_hash,
            Some(blake3::hash(b"old").to_hex().to_string()),
            "pre-image captures the pre-write bytes"
        );
        assert_eq!(std::fs::read_to_string(root.join("mod.txt")).expect("read"), "new");

        // Non-file tools never capture a pre-image.
        let other = gate.submit(request("real-other"), CancellationToken::new()).await;
        assert!(other.is_ok(), "non-file tool allowed: {other:?}");
        assert_eq!(applied_row(&pool, "real-other").await.pre_image_hash, None);
    }

    #[tokio::test]
    async fn whiteboard_rows_carry_scope_session_plan_and_causation() {
        let (_dir, pool) = test_pool(1).await;
        let gate = gate(
            allow_engine(),
            Arc::new(AtomicUsize::new(0)),
            pool.clone(),
            PathBuf::from("/tmp"),
        );

        let session = new_id().to_string();
        let mut req = request("attr-call");
        req.scope = "ssh".to_owned();
        req.session_id = Some(session.clone());
        req.plan_id = Some("plan-42".to_owned());
        req.causation = Some("cause-7".to_owned());
        gate.submit(req, CancellationToken::new()).await.expect("allowed");

        let row = applied_row(&pool, "attr-call").await;
        assert_eq!(row.scope, "ssh");
        assert_eq!(row.session_id.as_deref(), Some(session.as_str()));
        assert_eq!(row.plan_id.as_deref(), Some("plan-42"));
        assert_eq!(row.causation.as_deref(), Some("cause-7"));

        // The S1 reader's session/scope filters return the stored row with
        // the caller's fields exactly as submitted.
        let filtered = load_whiteboard_events(
            &pool,
            &WhiteboardLoadOpts {
                session_id: Some(session.clone()),
                scope: Some("ssh".to_owned()),
                ..Default::default()
            },
        )
        .await
        .expect("S1 filtered load");
        assert_eq!(filtered.len(), 1, "session+scope filtered read returns the event");
        let filtered_row = &filtered[0];
        assert_eq!(filtered_row.event_id, "attr-call");
        assert_eq!(filtered_row.kind, WhiteboardKind::WriteApplied);
        assert_eq!(filtered_row.scope, "ssh");
        assert_eq!(filtered_row.session_id.as_deref(), Some(session.as_str()));
        assert_eq!(filtered_row.plan_id.as_deref(), Some("plan-42"));
        assert_eq!(filtered_row.causation.as_deref(), Some("cause-7"));
    }

    #[tokio::test]
    async fn concurrent_same_call_id_serials_exactly_one_execution() {
        let (_dir, pool) = test_pool(8).await;
        let calls = Arc::new(AtomicUsize::new(0));
        // Cap 2 so two submits can pass the limiter at once — the in-flight
        // claim, not the semaphore, is what serializes the tool execution.
        let gate =
            gate_with(allow_engine(), calls.clone(), pool.clone(), PathBuf::from("/tmp"), None, 2);

        const N: usize = 5;
        let mut handles = Vec::new();
        for _ in 0..N {
            let gate = gate.clone();
            handles.push(tokio::spawn(async move {
                gate.submit(request("race-call"), CancellationToken::new()).await
            }));
        }

        let mut fresh = 0;
        let mut replayed = 0;
        for handle in handles {
            let outcome = handle.await.expect("join").expect("submit ok");
            assert_eq!(outcome.event_id, "race-call", "every outcome reports the same event_id");
            if outcome.replayed {
                replayed += 1;
                assert_eq!(outcome.gate_seq, 1, "replay reports the stored gate_seq");
            } else {
                fresh += 1;
                assert_eq!(outcome.gate_seq, 1);
                assert_eq!(outcome.result["data"]["probe"], json!(1), "the sole executor ran once");
            }
        }
        assert_eq!(fresh, 1, "exactly one submit executed the tool");
        assert_eq!(replayed, N - 1, "all other concurrent retries replayed");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "tool executed exactly once");
        assert_eq!(whiteboard_row_count(&pool).await, 1, "one durable row for the call_id");
    }

    #[tokio::test]
    async fn per_agent_limiter_bounds_concurrency_but_agents_are_independent() {
        let (_dir, pool) = test_pool(8).await;
        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel();
        let probe = Arc::new(GatedProbeTool {
            entered: entered_tx,
            release: Arc::new(Semaphore::new(0)),
            active: Arc::new(AtomicUsize::new(0)),
            max_active: Arc::new(AtomicUsize::new(0)),
        });
        let gate = gate_with(
            allow_engine(),
            Arc::new(AtomicUsize::new(0)),
            pool.clone(),
            PathBuf::from("/tmp"),
            Some(probe.clone()),
            1,
        );

        // Agent A: three concurrent write submissions on the gated probe tool.
        let mut a_handles = Vec::new();
        for i in 0..3 {
            let gate = gate.clone();
            a_handles.push(tokio::spawn(async move {
                let mut req = request(&format!("limiter-a-{i}"));
                req.agent_id = "agent-a".to_owned();
                req.tool = "gated_probe".to_owned();
                gate.submit(req, CancellationToken::new()).await
            }));
        }

        // Exactly one agent-a write is in flight; the others wait on their
        // agent's semaphore.
        tokio::time::timeout(Duration::from_secs(10), entered_rx.recv())
            .await
            .expect("A1 enters within timeout")
            .expect("entered channel open");
        assert_eq!(probe.active.load(Ordering::SeqCst), 1, "one agent-a write in flight");

        // Agent B completes independently while agent-a still holds its single
        // permit AND two of its writes are parked behind it — agents do not
        // block one another. This is the ADR-60 D4 fairness contract ("no
        // chatty-agent starvation"): agent-a's backlog lives on agent-a's own
        // semaphore and is invisible to agent-b.
        let mut b_req = request("limiter-b-1");
        b_req.agent_id = "agent-b".to_owned();
        let b_outcome = tokio::time::timeout(
            Duration::from_secs(10),
            gate.submit(b_req, CancellationToken::new()),
        )
        .await
        .expect("agent-b write finishes within timeout")
        .expect("agent-b write allowed");
        assert!(!b_outcome.replayed, "agent-b write is a fresh execution");
        assert_eq!(probe.active.load(Ordering::SeqCst), 1, "agent-a queue unaffected by agent-b");

        // Drain agent-a: releasing one permit lets the next queued write in;
        // concurrency never exceeds the cap.
        let mut entered_count = 1;
        while entered_count < 3 {
            probe.release.add_permits(1);
            tokio::time::timeout(Duration::from_secs(10), entered_rx.recv())
                .await
                .expect("next agent-a op enters within timeout")
                .expect("entered channel open");
            entered_count += 1;
            assert_eq!(probe.active.load(Ordering::SeqCst), 1, "never more than one in flight");
        }
        probe.release.add_permits(1); // let the final agent-a op finish

        let mut a_outcomes = Vec::with_capacity(3);
        for handle in a_handles {
            let outcome = handle.await.expect("join").expect("agent-a write allowed");
            assert!(!outcome.replayed, "agent-a writes are fresh executions");
            a_outcomes.push(outcome.gate_seq);
        }
        a_outcomes.sort_unstable();
        a_outcomes.dedup();
        assert_eq!(a_outcomes.len(), 3, "agent-a writes get distinct gate_seqs");
        // Fairness ordering pin: exactly the write already in flight when
        // agent-b arrived precedes b in the total order; both PARKED backlog
        // writes are sequenced strictly after it. The backlog never displaced
        // the sibling — with a shared gate queue it could have.
        let ahead = a_outcomes.iter().filter(|seq| **seq < b_outcome.gate_seq).count();
        assert_eq!(
            ahead, 1,
            "only the in-flight write precedes agent-b; the parked backlog must not"
        );
        assert_eq!(probe.max_active.load(Ordering::SeqCst), 1, "per-agent cap held throughout");
        assert_eq!(whiteboard_row_count(&pool).await, 4, "three agent-a + one agent-b writes");
    }

    #[tokio::test]
    async fn matching_base_version_applies_the_write_and_records_the_pre_image() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("f.txt"), "base").expect("seed file");
        let base_hash = blake3::hash(b"base").to_hex().to_string();
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = gate(allow_engine(), Arc::new(AtomicUsize::new(0)), pool.clone(), root.clone());

        let mut request = real_fs_write("conf-1", "f.txt", "new");
        request.base_versions.insert("f.txt".to_owned(), base_hash.clone());
        let outcome =
            gate.submit(request, CancellationToken::new()).await.expect("match -> applied");
        assert!(!outcome.replayed, "fresh execution on a matching base");
        let row = applied_row(&pool, "conf-1").await;
        assert_eq!(
            row.pre_image_hash.as_deref(),
            Some(base_hash.as_str()),
            "the applied row records the pre-write bytes the caller claimed"
        );
    }

    #[tokio::test]
    async fn stale_base_version_conflicts_appends_nothing_and_does_not_touch_disk() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("f.txt"), "base").expect("seed file");
        let stale_hash = blake3::hash(b"someone-elese-wrote-it").to_hex().to_string();
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = gate(allow_engine(), Arc::new(AtomicUsize::new(0)), pool.clone(), root.clone());

        let mut request = real_fs_write("conf-2", "f.txt", "hijack");
        request.base_versions.insert("f.txt".to_owned(), stale_hash);
        let error = gate
            .submit(request, CancellationToken::new())
            .await
            .expect_err("stale base_version must refuse");
        match error {
            GateError::Conflict { event_id, reason } => {
                assert_eq!(event_id, "conf-2");
                assert!(
                    reason.contains("base_version mismatch"),
                    "reason explains the race: {reason}"
                );
            }
            other => panic!("expected Conflict, got {other:?}"),
        }
        assert_eq!(
            whiteboard_row_count(&pool).await,
            0,
            "a conflict is never silently dropped — but it is also never logged as applied"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("f.txt")).expect("file still there"),
            "base",
            "the conflicting write never reached disk"
        );
    }

    #[tokio::test]
    async fn base_version_with_an_absent_target_conflicts() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = gate(allow_engine(), Arc::new(AtomicUsize::new(0)), pool.clone(), root.clone());

        let mut request = real_fs_write("conf-3", "ghost.txt", "x");
        request
            .base_versions
            .insert("ghost.txt".to_owned(), blake3::hash(b"whatever").to_hex().to_string());
        let error = gate
            .submit(request, CancellationToken::new())
            .await
            .expect_err("a claimed base on a missing target must refuse");
        assert!(matches!(error, GateError::Conflict { .. }), "{error:?}");
        assert_eq!(whiteboard_row_count(&pool).await, 0, "nothing appended for an absent target");
    }

    #[tokio::test]
    async fn base_version_is_ignored_for_non_versioned_operations() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = gate(allow_engine(), Arc::new(AtomicUsize::new(0)), pool.clone(), root.clone());

        // `list` has no versioned target: the claim map is metadata, not a
        // claim, so it is ignored entirely — and since `list` is read-only it
        // now bypasses the write gate and appends nothing at all.
        let mut request = filesystem_request("conf-4", "list", ".");
        request
            .base_versions
            .insert("stale.txt".to_owned(), blake3::hash(b"stale").to_hex().to_string());
        let outcome =
            gate.submit(request, CancellationToken::new()).await.expect("list is not versioned");
        assert!(!outcome.replayed, "a read is not a replay");
        assert_eq!(whiteboard_row_count(&pool).await, 0, "read-only list appends no WAL row");
    }

    /// A gate whose executor is the REAL `FilesystemTool` rooted at `root` —
    /// the shape the supervisor builds in production, so injected writes both
    /// capture pre-images and materialize on disk.
    fn real_fs_gate(pool: sqlx::SqlitePool, root: PathBuf) -> Arc<WriteGate> {
        let policy = allow_engine();
        let mut registry = registry(None);
        let utf8_root =
            camino::Utf8PathBuf::from_path_buf(root.clone()).expect("tempdir root is utf-8");
        registry.register(Box::new(FilesystemTool::new(utf8_root)));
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

    #[tokio::test]
    async fn guarded_mutations_reject_stale_deletes_and_duplicate_creates_before_wal() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        let file = dir.path().join("f.txt");
        std::fs::write(&file, "current").unwrap();
        let mut create = real_fs_write("create-existing", "f.txt", "new");
        create.input["create_only"] = json!(true);
        let mut delete = filesystem_request("stale-delete", "delete", "f.txt");
        delete.input["expected_content_hash"] = json!(blake3::hash(b"old").to_hex().to_string());
        for request in [create, delete] {
            let result = gate.submit(request, CancellationToken::new()).await;
            assert!(matches!(result, Err(GateError::Conflict { .. })), "{result:?}");
            assert_eq!(std::fs::read(&file).unwrap(), b"current");
            assert_eq!(whiteboard_row_count(&pool).await, 0);
        }
    }

    fn exact_edit_request(id: &str) -> GateRequest {
        let mut request = real_fs_write(id, "f.txt", "");
        request.input = json!({
            "operation":"write", "path":"f.txt", "old_string":"blue", "new_string":"bluebird"
        });
        request
    }

    #[tokio::test]
    async fn exact_edit_replay_never_expands_or_executes_the_same_request_again() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        let file = dir.path().join("f.txt");
        std::fs::write(&file, "blue\n").unwrap();
        let mut request = exact_edit_request("single-replacement");
        stamp_base_versions(&gate, &mut request, &CancellationToken::new()).await;
        let first = gate.submit(request.clone(), CancellationToken::new()).await.unwrap();
        assert!(!first.replayed);
        assert_eq!(std::fs::read(&file).unwrap(), b"bluebird\n");
        let second = gate.submit(request.clone(), CancellationToken::new()).await.unwrap();
        assert!(second.replayed);
        assert_eq!(first.gate_seq, second.gate_seq);
        assert_eq!(std::fs::read(&file).unwrap(), b"bluebird\n");
        std::fs::remove_file(&file).unwrap();
        let restarted = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        assert!(restarted.submit(request, CancellationToken::new()).await.unwrap().replayed);
        assert!(!file.exists());
        assert_eq!(whiteboard_row_count(&pool).await, 1);
    }

    #[tokio::test]
    async fn exact_edit_refuses_a_stale_read_even_when_changed_lines_are_disjoint() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        let file = dir.path().join("f.txt");
        std::fs::write(&file, "blue\nline two\nline three\n").unwrap();
        let read = filesystem_request("read-before-edit", "read", "f.txt");
        gate.submit(read, CancellationToken::new()).await.unwrap();
        let changed = "blue\nline two\nexternal\n";
        std::fs::write(&file, changed).unwrap();
        let mut request = exact_edit_request("stale-replacement");
        stamp_base_versions(&gate, &mut request, &CancellationToken::new()).await;
        let result = gate.submit(request, CancellationToken::new()).await;
        assert!(matches!(result, Err(GateError::Conflict { .. })), "{result:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), changed);
        assert_eq!(whiteboard_row_count(&pool).await, 0);
    }

    #[tokio::test]
    async fn read_bound_version_rejects_edits_after_the_read() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        std::fs::write(dir.path().join("f.txt"), "read base").unwrap();
        let read = filesystem_request("read-base", "read", "f.txt");
        let output = gate.submit(read, CancellationToken::new()).await.unwrap();
        assert_eq!(output.result["data"]["content"], "read base");
        std::fs::write(dir.path().join("f.txt"), "external edit").unwrap();
        let mut write = real_fs_write("stale-write", "f.txt", "agent edit");
        stamp_base_versions(&gate, &mut write, &CancellationToken::new()).await;
        assert_eq!(write.base_versions["f.txt"], blake3::hash(b"read base").to_hex().to_string());
        assert!(matches!(
            gate.submit(write, CancellationToken::new()).await,
            Err(GateError::Conflict { .. })
        ));
        assert_eq!(std::fs::read_to_string(dir.path().join("f.txt")).unwrap(), "external edit");
        assert_eq!(whiteboard_row_count(&pool).await, 0);
    }

    #[tokio::test]
    async fn resumed_gate_keeps_read_claims_after_external_edits() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(8).await;
        let session_id = Ulid::new().to_string();
        let first = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        std::fs::write(dir.path().join("f.txt"), "observed before restart").unwrap();
        let mut read = filesystem_request("before-restart-read", "read", "f.txt");
        read.session_id = Some(session_id.clone());
        let output = first.submit(read, CancellationToken::new()).await.unwrap();
        assert_eq!(output.result["data"]["content"], "observed before restart");
        drop(first);

        std::fs::write(dir.path().join("f.txt"), "external after restart").unwrap();
        let resumed = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        let mut write = real_fs_write("after-restart-write", "f.txt", "stale agent edit");
        write.session_id = Some(session_id);
        stamp_base_versions(&resumed, &mut write, &CancellationToken::new()).await;
        assert_eq!(
            write.base_versions["f.txt"],
            blake3::hash(b"observed before restart").to_hex().to_string(),
            "restoration must use the returned bytes, never the new disk version"
        );
        assert!(matches!(
            resumed.submit(write, CancellationToken::new()).await,
            Err(GateError::Conflict { .. })
        ));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("f.txt")).unwrap(),
            "external after restart"
        );
        assert_eq!(whiteboard_row_count(&pool).await, 0);
    }

    #[tokio::test]
    async fn resumed_gate_keeps_observed_absence_after_external_create() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(8).await;
        let session_id = Ulid::new().to_string();
        let first = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        let mut read = filesystem_request("before-restart-exists", "exists", "new.txt");
        read.session_id = Some(session_id.clone());
        let output = first.submit(read, CancellationToken::new()).await.unwrap();
        assert_eq!(output.result["data"]["exists"], false);
        drop(first);

        std::fs::write(dir.path().join("new.txt"), "external create").unwrap();
        let resumed = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        let mut write = real_fs_write("after-restart-create", "new.txt", "agent create");
        write.session_id = Some(session_id);
        stamp_base_versions(&resumed, &mut write, &CancellationToken::new()).await;
        assert_eq!(write.base_versions["new.txt"], read_versions::ABSENT);
        assert!(matches!(
            resumed.submit(write, CancellationToken::new()).await,
            Err(GateError::Conflict { .. })
        ));
        assert_eq!(std::fs::read_to_string(dir.path().join("new.txt")).unwrap(), "external create");
        assert_eq!(whiteboard_row_count(&pool).await, 0);
    }

    #[tokio::test]
    async fn resumed_gate_preserves_own_write_versions_and_scope_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(8).await;
        let session_id = Ulid::new().to_string();
        let first = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        std::fs::write(dir.path().join("f.txt"), "base").unwrap();
        let mut read = filesystem_request("owned-read", "read", "f.txt");
        read.session_id = Some(session_id.clone());
        first.submit(read.clone(), CancellationToken::new()).await.unwrap();
        let mut write = real_fs_write("owned-write", "f.txt", "own edit");
        write.session_id = Some(session_id.clone());
        stamp_base_versions(&first, &mut write, &CancellationToken::new()).await;
        first.submit(write, CancellationToken::new()).await.unwrap();
        drop(first);
        let resumed = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        let cancel = CancellationToken::new();
        assert_eq!(
            resumed.observed_version(&read, "f.txt", &cancel).await,
            Some(blake3::hash(b"own edit").to_hex().to_string())
        );
        let mut other_agent = read.clone();
        other_agent.agent_id = "other-agent".into();
        assert_eq!(resumed.observed_version(&other_agent, "f.txt", &cancel).await, None);
        let mut other_session = read.clone();
        other_session.session_id = Some(Ulid::new().to_string());
        assert_eq!(resumed.observed_version(&other_session, "f.txt", &cancel).await, None);
        let other_dir = tempfile::tempdir().unwrap();
        let other_root = real_fs_gate(pool, other_dir.path().to_path_buf());
        assert_eq!(other_root.observed_version(&read, "f.txt", &cancel).await, None);
    }

    #[tokio::test]
    async fn legacy_resume_requires_fresh_read_without_guessing_current_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(8).await;
        let session_id = Ulid::new().to_string();
        sqlx::query("INSERT INTO gate_read_legacy_sessions (session_id) VALUES (?)")
            .bind(&session_id)
            .execute(&pool)
            .await
            .unwrap();
        std::fs::write(dir.path().join("f.txt"), "current, not necessarily observed").unwrap();
        let resumed = real_fs_gate(pool, dir.path().to_path_buf());
        let mut write = real_fs_write("legacy-write", "f.txt", "agent edit");
        write.session_id = Some(session_id.clone());
        stamp_base_versions(&resumed, &mut write, &CancellationToken::new()).await;
        assert_eq!(write.base_versions["f.txt"], read_versions::REREAD);
        assert!(matches!(
            resumed.submit(write, CancellationToken::new()).await,
            Err(GateError::Conflict { .. })
        ));
        let mut read = filesystem_request("legacy-reread", "read", "f.txt");
        read.session_id = Some(session_id.clone());
        resumed.submit(read, CancellationToken::new()).await.unwrap();
        let mut fresh = real_fs_write("legacy-fresh-write", "f.txt", "agent edit");
        fresh.session_id = Some(session_id);
        stamp_base_versions(&resumed, &mut fresh, &CancellationToken::new()).await;
        resumed.submit(fresh, CancellationToken::new()).await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("f.txt")).unwrap(), "agent edit");
    }

    #[tokio::test]
    async fn unavailable_read_provenance_never_falls_back_to_disk_stamping() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        std::fs::write(dir.path().join("f.txt"), "protected").unwrap();
        let session_id = Ulid::new().to_string();
        sqlx::query("DROP TABLE gate_read_versions").execute(&pool).await.unwrap();
        let mut write = real_fs_write("no-store-write", "f.txt", "overwrite");
        write.session_id = Some(session_id.clone());
        stamp_base_versions(&gate, &mut write, &CancellationToken::new()).await;
        assert_eq!(write.base_versions["f.txt"], read_versions::REREAD);
        assert!(matches!(
            gate.submit(write, CancellationToken::new()).await,
            Err(GateError::Conflict { .. })
        ));
        let mut read = filesystem_request("no-store-read", "read", "f.txt");
        read.session_id = Some(session_id);
        assert!(matches!(
            gate.submit(read, CancellationToken::new()).await,
            Err(GateError::Execution(_))
        ));
        assert_eq!(std::fs::read_to_string(dir.path().join("f.txt")).unwrap(), "protected");
        assert_eq!(whiteboard_row_count(&pool).await, 0);
    }

    #[tokio::test]
    async fn durable_read_capacity_survives_restart_without_evicting_protection() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(8).await;
        let first = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        let session_id = Ulid::new().to_string();
        std::fs::write(dir.path().join("known"), "base").unwrap();
        let mut read = filesystem_request("capacity-known", "read", "known");
        read.session_id = Some(session_id.clone());
        first.submit(read.clone(), CancellationToken::new()).await.unwrap();
        let root: String =
            sqlx::query_scalar("SELECT project_root FROM gate_read_scopes WHERE session_id = ?")
                .bind(&session_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM gate_read_versions")
            .fetch_one(&pool)
            .await
            .unwrap();
        sqlx::query("WITH RECURSIVE filler(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM filler WHERE i < ?)             INSERT INTO gate_read_versions (project_root, session_id, agent_id, path, version)             SELECT ?, ?, ?, 'capacity-' || i, 'unused' FROM filler")
            .bind(4096 - count).bind(&root).bind(&session_id).bind(&read.agent_id)
            .execute(&pool).await.unwrap();
        std::fs::write(dir.path().join("overflow"), "extra").unwrap();
        let mut overflow = filesystem_request("capacity-extra", "read", "overflow");
        overflow.session_id = Some(session_id.clone());
        first.submit(overflow, CancellationToken::new()).await.unwrap();
        drop(first);
        let resumed = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        let cancel = CancellationToken::new();
        assert_eq!(
            resumed.observed_version(&read, "unknown", &cancel).await,
            Some(read_versions::REREAD.into())
        );
        assert_eq!(
            resumed.observed_version(&read, "known", &cancel).await,
            Some(blake3::hash(b"base").to_hex().to_string())
        );
        std::fs::write(dir.path().join("known"), "fresh").unwrap();
        read.call_id = "capacity-refresh".into();
        resumed.submit(read.clone(), CancellationToken::new()).await.unwrap();
        assert_eq!(
            resumed.observed_version(&read, "known", &cancel).await,
            Some(blake3::hash(b"fresh").to_hex().to_string())
        );
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM gate_read_versions")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 4096);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn resumed_gate_recovers_claims_through_a_project_root_alias() {
        let dir = tempfile::tempdir().unwrap();
        let aliases = tempfile::tempdir().unwrap();
        let alias = aliases.path().join("project");
        std::os::unix::fs::symlink(dir.path(), &alias).unwrap();
        let (_db, pool) = test_pool(8).await;
        let session_id = Ulid::new().to_string();
        let first = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        std::fs::write(dir.path().join("f.txt"), "observed").unwrap();
        let mut read = filesystem_request("alias-read", "read", "f.txt");
        read.session_id = Some(session_id.clone());
        first.submit(read, CancellationToken::new()).await.unwrap();
        drop(first);
        std::fs::write(dir.path().join("f.txt"), "external").unwrap();
        let resumed = real_fs_gate(pool, alias);
        let mut write = real_fs_write("alias-write", "f.txt", "stale edit");
        write.session_id = Some(session_id);
        stamp_base_versions(&resumed, &mut write, &CancellationToken::new()).await;
        assert_eq!(write.base_versions["f.txt"], blake3::hash(b"observed").to_hex().to_string());
        assert!(matches!(
            resumed.submit(write, CancellationToken::new()).await,
            Err(GateError::Conflict { .. })
        ));
        assert_eq!(std::fs::read_to_string(dir.path().join("f.txt")).unwrap(), "external");
    }

    #[tokio::test]
    async fn durable_claim_lookup_cancels_while_waiting_for_database_capacity() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(1).await;
        let gate = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        let held_connection = pool.acquire().await.unwrap();
        let mut write = real_fs_write("cancel-lookup", "f.txt", "edit");
        write.session_id = Some(Ulid::new().to_string());
        let cancel = CancellationToken::new();
        {
            let stamping = stamp_base_versions(&gate, &mut write, &cancel);
            tokio::pin!(stamping);
            tokio::select! {
                biased;
                _ = &mut stamping => panic!("the only database connection is held"),
                _ = tokio::task::yield_now() => {},
            }
            cancel.cancel();
            tokio::time::timeout(std::time::Duration::from_secs(5), &mut stamping)
                .await
                .expect("cancellation must not wait for the connection");
        }
        assert_eq!(write.base_versions["f.txt"], read_versions::REREAD);
        drop(held_connection);
    }

    #[tokio::test]
    async fn read_bound_versions_are_isolated_and_rereading_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool, dir.path().to_path_buf());
        std::fs::write(dir.path().join("f.txt"), "base").unwrap();
        gate.submit(filesystem_request("read-a", "read", "./f.txt"), CancellationToken::new())
            .await
            .unwrap();
        std::fs::write(dir.path().join("f.txt"), "external").unwrap();
        let mut other = filesystem_request("read-b", "read", "f.txt");
        other.agent_id = "agent-b".into();
        gate.submit(other, CancellationToken::new()).await.unwrap();
        let mut stale = real_fs_write("stale-a", "f.txt", "overwrite");
        stamp_base_versions(&gate, &mut stale, &CancellationToken::new()).await;
        assert!(matches!(
            gate.submit(stale, CancellationToken::new()).await,
            Err(GateError::Conflict { .. })
        ));
        gate.submit(filesystem_request("reread-a", "read", "f.txt"), CancellationToken::new())
            .await
            .unwrap();
        let mut fresh = real_fs_write("fresh-a", "f.txt", "new");
        stamp_base_versions(&gate, &mut fresh, &CancellationToken::new()).await;
        gate.submit(fresh, CancellationToken::new()).await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("f.txt")).unwrap(), "new");
    }

    #[tokio::test]
    async fn read_bound_versions_cover_each_mutated_target() {
        for (operation, changed) in
            [("delete", "src"), ("move", "src"), ("move", "dst"), ("copy", "dst")]
        {
            let dir = tempfile::tempdir().unwrap();
            let (_db, pool) = test_pool(8).await;
            let gate = real_fs_gate(pool.clone(), dir.path().to_path_buf());
            for path in ["src", "dst"] {
                std::fs::write(dir.path().join(path), format!("base {path}")).unwrap();
                gate.submit(
                    filesystem_request(&format!("read-{path}"), "read", path),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            }
            std::fs::write(dir.path().join(changed), "external").unwrap();
            let mut request = filesystem_request("mutation", operation, "src");
            request.input["destination"] = json!("dst");
            stamp_base_versions(&gate, &mut request, &CancellationToken::new()).await;
            assert!(
                matches!(
                    gate.submit(request, CancellationToken::new()).await,
                    Err(GateError::Conflict { .. })
                ),
                "{operation} must protect {changed}"
            );
            assert_eq!(std::fs::read_to_string(dir.path().join(changed)).unwrap(), "external");
            assert!(dir.path().join("src").exists());
            assert_eq!(whiteboard_row_count(&pool).await, 0);
        }
    }

    #[tokio::test]
    async fn read_bound_versions_advance_only_to_the_writers_own_text() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool, dir.path().to_path_buf());
        std::fs::write(dir.path().join("f"), "base").unwrap();
        gate.submit(filesystem_request("read", "read", "f"), CancellationToken::new())
            .await
            .unwrap();
        for (id, content) in [("write-1", "first"), ("write-2", "second")] {
            let mut request = real_fs_write(id, "f", content);
            stamp_base_versions(&gate, &mut request, &CancellationToken::new()).await;
            gate.submit(request, CancellationToken::new()).await.unwrap();
        }
        std::fs::write(dir.path().join("f"), "external").unwrap();
        let mut request = real_fs_write("write-3", "f", "third");
        stamp_base_versions(&gate, &mut request, &CancellationToken::new()).await;
        assert_eq!(request.base_versions["f"], blake3::hash(b"second").to_hex().to_string());
        assert!(matches!(
            gate.submit(request, CancellationToken::new()).await,
            Err(GateError::Conflict { .. })
        ));
        assert_eq!(std::fs::read_to_string(dir.path().join("f")).unwrap(), "external");
    }

    #[tokio::test]
    async fn read_bound_absence_protects_creates_and_delete_recreate() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        gate.submit(filesystem_request("missing", "exists", "f"), CancellationToken::new())
            .await
            .unwrap();
        std::fs::write(dir.path().join("f"), "external create").unwrap();
        let mut stale = real_fs_write("stale-create", "f", "clobber");
        stamp_base_versions(&gate, &mut stale, &CancellationToken::new()).await;
        assert!(matches!(
            gate.submit(stale, CancellationToken::new()).await,
            Err(GateError::Conflict { .. })
        ));
        assert_eq!(whiteboard_row_count(&pool).await, 0);
        gate.submit(filesystem_request("read-created", "read", "f"), CancellationToken::new())
            .await
            .unwrap();
        let mut delete = filesystem_request("delete", "delete", "f");
        stamp_base_versions(&gate, &mut delete, &CancellationToken::new()).await;
        gate.submit(delete, CancellationToken::new()).await.unwrap();
        let mut recreate = real_fs_write("recreate", "f", "ours");
        stamp_base_versions(&gate, &mut recreate, &CancellationToken::new()).await;
        gate.submit(recreate, CancellationToken::new()).await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("f")).unwrap(), "ours");
    }

    #[tokio::test]
    async fn read_bound_failed_reads_sessions_and_explicit_claims() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool, dir.path().to_path_buf());
        let session_a = new_id().to_string();
        let session_b = new_id().to_string();
        std::fs::write(dir.path().join("f"), "base").unwrap();
        let mut read = filesystem_request("read-a", "read", "f");
        read.session_id = Some(session_a.clone());
        gate.submit(read, CancellationToken::new()).await.unwrap();
        std::fs::remove_file(dir.path().join("f")).unwrap();
        let mut failed = filesystem_request("failed-read", "read", "f");
        failed.session_id = Some(session_a.clone());
        assert!(gate.submit(failed, CancellationToken::new()).await.is_err());
        std::fs::write(dir.path().join("f"), "changed").unwrap();
        let mut other = filesystem_request("read-b", "read", "f");
        other.session_id = Some(session_b);
        gate.submit(other, CancellationToken::new()).await.unwrap();
        let mut request = real_fs_write("write-a", "f", "edit");
        request.session_id = Some(session_a);
        stamp_base_versions(&gate, &mut request, &CancellationToken::new()).await;
        assert_eq!(request.base_versions["f"], blake3::hash(b"base").to_hex().to_string());
        request.base_versions.insert("f".into(), "explicit-stale".into());
        stamp_base_versions(&gate, &mut request, &CancellationToken::new()).await;
        assert_eq!(request.base_versions["f"], "explicit-stale");
        assert!(matches!(
            gate.submit(request, CancellationToken::new()).await,
            Err(GateError::Conflict { .. })
        ));
    }

    #[tokio::test]
    async fn read_bound_binary_versions_allow_unchanged_delete_and_reject_changed_bytes() {
        for changed in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (_db, pool) = test_pool(8).await;
            let gate = real_fs_gate(pool, dir.path().to_path_buf());
            std::fs::write(dir.path().join("binary"), [0xff, 0x00]).unwrap();
            gate.submit(filesystem_request("read", "read", "binary"), CancellationToken::new())
                .await
                .unwrap();
            if changed {
                std::fs::write(dir.path().join("binary"), [0xfe, 0x00]).unwrap();
            }
            let mut delete = filesystem_request("delete", "delete", "binary");
            stamp_base_versions(&gate, &mut delete, &CancellationToken::new()).await;
            let result = gate.submit(delete, CancellationToken::new()).await;
            if changed {
                assert!(matches!(result, Err(GateError::Conflict { .. })));
                assert_eq!(std::fs::read(dir.path().join("binary")).unwrap(), [0xfe, 0x00]);
            } else {
                result.unwrap();
                assert!(!dir.path().join("binary").exists());
            }
        }
    }

    #[tokio::test]
    async fn read_bound_staging_requires_observing_the_merged_content() {
        let dir = tempfile::tempdir().unwrap();
        let (_db, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), dir.path().to_path_buf());
        let base = numbered_file();
        std::fs::write(dir.path().join("f"), &base).unwrap();
        gate.submit(filesystem_request("read", "read", "f"), CancellationToken::new())
            .await
            .unwrap();
        // An ordinary write banks the base needed by existing hunk staging.
        let mut prime = real_fs_write("prime", "f", &base);
        stamp_base_versions(&gate, &mut prime, &CancellationToken::new()).await;
        gate.submit(prime, CancellationToken::new()).await.unwrap();
        let external = replace_line(&base, 1, "EXTERNAL");
        std::fs::write(dir.path().join("f"), &external).unwrap();
        let mut staged = real_fs_write("staged", "f", &replace_line(&base, 13, "AGENT"));
        stamp_base_versions(&gate, &mut staged, &CancellationToken::new()).await;
        gate.submit(staged, CancellationToken::new()).await.unwrap();
        let merged = replace_line(&external, 13, "AGENT");
        assert_eq!(std::fs::read_to_string(dir.path().join("f")).unwrap(), merged);
        // The model submitted its edit, but was never shown the merged bytes.
        let mut stale = real_fs_write("stale-after-merge", "f", &replace_line(&base, 13, "NEXT"));
        stamp_base_versions(&gate, &mut stale, &CancellationToken::new()).await;
        assert!(matches!(
            gate.submit(stale, CancellationToken::new()).await,
            Err(GateError::Conflict { .. })
        ));
        assert_eq!(std::fs::read_to_string(dir.path().join("f")).unwrap(), merged);
        gate.submit(filesystem_request("read-merge", "read", "f"), CancellationToken::new())
            .await
            .unwrap();
        let next = replace_line(&merged, 13, "NEXT");
        let mut fresh = real_fs_write("fresh-after-merge", "f", &next);
        stamp_base_versions(&gate, &mut fresh, &CancellationToken::new()).await;
        gate.submit(fresh, CancellationToken::new()).await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("f")).unwrap(), next);
        assert_eq!(whiteboard_row_count(&pool).await, 3);
    }

    #[tokio::test]
    async fn stamp_base_versions_fills_each_versioned_target_and_leaves_no_claim_for_absent() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("f.txt"), "base").expect("seed file");
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = gate(allow_engine(), Arc::new(AtomicUsize::new(0)), pool.clone(), root.clone());

        // The supervisor's injection primitive (a reusable gate-level helper):
        // a versioned write stamps the target's current pre-image hash — the
        // same blake3 hex the gate's conflict check compares against.
        let mut write_req = filesystem_request("stamp-1", "write", "f.txt");
        stamp_base_versions(&gate, &mut write_req, &CancellationToken::new()).await;
        assert_eq!(
            write_req.base_versions.get("f.txt").map(String::as_str),
            Some(blake3::hash(b"base").to_hex().to_string().as_str()),
            "injection reads the same bytes the gate's conflict check compares against"
        );

        // A target with no current file carries no claim (fresh creates have
        // no prior version to conflict with -> documented LWW).
        let mut create_req = filesystem_request("stamp-2", "write", "ghost.txt");
        stamp_base_versions(&gate, &mut create_req, &CancellationToken::new()).await;
        assert!(
            write_req.base_versions.contains_key("f.txt")
                && !create_req.base_versions.contains_key("ghost.txt"),
            "no file -> no claim to inject"
        );

        // A move stamps BOTH the source and the destination — both are
        // mutated by the operation.
        std::fs::write(root.join("src.txt"), "move me").expect("seed source");
        let mut move_req = filesystem_request("stamp-3", "move", "src.txt");
        move_req.input["destination"] = json!("dest.txt");
        stamp_base_versions(&gate, &mut move_req, &CancellationToken::new()).await;
        assert_eq!(
            move_req.base_versions.get("src.txt").map(String::as_str),
            Some(blake3::hash(b"move me").to_hex().to_string().as_str()),
            "a move's source is mutated and is stamped"
        );
        assert!(
            !move_req.base_versions.contains_key("dest.txt"),
            "a fresh destination carries no claim to conflict with"
        );

        // A copy stamps only the destination: the source is read-only (its
        // pre-image is still attributed on the WAL row).
        let mut copy_req = filesystem_request("stamp-4", "copy", "src.txt");
        copy_req.input["destination"] = json!("copy.txt");
        stamp_base_versions(&gate, &mut copy_req, &CancellationToken::new()).await;
        assert!(
            !copy_req.base_versions.contains_key("src.txt"),
            "the read-only copy source is never stamped as a claim"
        );
        assert!(
            !copy_req.base_versions.contains_key("copy.txt"),
            "a fresh copy destination carries no claim to conflict with"
        );

        // Non-versioned operations and non-filesystem tools carry no claims.
        let mut listed = filesystem_request("stamp-5", "list", ".");
        stamp_base_versions(&gate, &mut listed, &CancellationToken::new()).await;
        assert!(listed.base_versions.is_empty(), "non-versioned operation -> no claims");
        let mut other = request("stamp-6");
        stamp_base_versions(&gate, &mut other, &CancellationToken::new()).await;
        assert!(other.base_versions.is_empty(), "non-filesystem tool -> no claims");
    }

    #[tokio::test]
    async fn stamp_base_versions_declare_wins_per_target() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("src.txt"), "move me").expect("seed source");
        std::fs::write(root.join("dest.txt"), "old dest").expect("seed destination");
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = gate(allow_engine(), Arc::new(AtomicUsize::new(0)), pool.clone(), root.clone());

        // A caller-declared claim always wins PER TARGET — never clobbered,
        // even when stale (the gate surfaces the conflict, not the stamp).
        let mut request = filesystem_request("stamp-dw-1", "move", "src.txt");
        request.input["destination"] = json!("dest.txt");
        request.base_versions.insert("src.txt".to_owned(), "declared-stale".to_owned());
        stamp_base_versions(&gate, &mut request, &CancellationToken::new()).await;
        assert_eq!(
            request.base_versions.get("src.txt").map(String::as_str),
            Some("declared-stale"),
            "a declared claim is never overwritten by the injection"
        );
        // The undeclared destination is still stamped by the injection.
        assert_eq!(
            request.base_versions.get("dest.txt").map(String::as_str),
            Some(blake3::hash(b"old dest").to_hex().to_string().as_str()),
            "declare-wins is per target: the uninjected destination still gets stamped"
        );
    }

    #[tokio::test]
    async fn auto_injected_matching_base_version_applies_and_materializes() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("f.txt"), "base").expect("seed file");
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), root.clone());

        // What the supervisor does at request arrival: stamp the request with
        // the target's current pre-image hash (same reader + blake3 hex the
        // gate's conflict check compares against).
        let mut request = real_fs_write("auto-1", "f.txt", "new");
        stamp_base_versions(&gate, &mut request, &CancellationToken::new()).await;
        assert_eq!(
            request.base_versions.get("f.txt").map(String::as_str),
            Some(blake3::hash(b"base").to_hex().to_string().as_str()),
            "the request carries the arrival-time claim"
        );
        let outcome =
            gate.submit(request, CancellationToken::new()).await.expect("injected match applies");
        assert!(!outcome.replayed, "fresh execution on a matching injected base");
        assert_eq!(
            applied_row(&pool, "auto-1").await.pre_image_hash.as_deref(),
            Some(blake3::hash(b"base").to_hex().to_string().as_str()),
            "the applied row records the injected pre-write hash"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("f.txt")).expect("read"),
            "new",
            "the injected-base write materializes"
        );
    }

    #[tokio::test]
    async fn stale_auto_injected_base_version_conflicts_when_sibling_write_lands_first() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("f.txt"), "base").expect("seed file");
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), root.clone());

        // Stamp at request arrival...
        let mut request = real_fs_write("auto-2", "f.txt", "mine");
        stamp_base_versions(&gate, &mut request, &CancellationToken::new()).await;
        assert_eq!(
            request.base_versions.get("f.txt").map(String::as_str),
            Some(blake3::hash(b"base").to_hex().to_string().as_str()),
            "the request carries the arrival-time claim"
        );

        // ...then a sibling write lands on the same target before the gate
        // processes the request (the sub-millisecond race D5 exists for).
        std::fs::write(root.join("f.txt"), "sibling-interloper").expect("sibling write");

        let error = gate
            .submit(request, CancellationToken::new())
            .await
            .expect_err("stale injected base must refuse");
        assert!(matches!(error, GateError::Conflict { .. }), "expected Conflict, got {error:?}");
        assert_eq!(
            whiteboard_row_count(&pool).await,
            0,
            "the conflict appends nothing to the whiteboard"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("f.txt")).expect("read"),
            "sibling-interloper",
            "the sibling's write is untouched — no silent overwrite"
        );
    }

    #[tokio::test]
    async fn move_with_matching_claims_applies_and_records_both_pre_images() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("src.txt"), "src-v1").expect("seed source");
        std::fs::write(root.join("dest.txt"), "dest-v0").expect("seed destination");
        let src_hash = blake3::hash(b"src-v1").to_hex().to_string();
        let dest_hash = blake3::hash(b"dest-v0").to_hex().to_string();
        let (_pool_dir, pool) = test_pool(8).await;
        // Stub executor: the WAL contract under test here is the multi-target
        // pre-image attribution, not the tool's disk semantics (the real
        // FilesystemTool refuses an existing destination at the VFS layer, and
        // real move materialization is covered end-to-end by the supervisor
        // move tests).
        let gate = gate(allow_engine(), Arc::new(AtomicUsize::new(0)), pool.clone(), root.clone());

        // A move mutates BOTH the source and the destination; declared claims
        // for both, matching the current pre-images, let the move apply.
        let mut request = fs_move("move-1", "src.txt", "dest.txt");
        request.base_versions.insert("src.txt".to_owned(), src_hash.clone());
        request.base_versions.insert("dest.txt".to_owned(), dest_hash.clone());
        let outcome =
            gate.submit(request, CancellationToken::new()).await.expect("matching move applies");
        assert!(!outcome.replayed, "fresh execution on matching claims");

        // Attribution: the column stays the PRIMARY (destination) pre-image,
        // and the WAL payload carries BOTH the source and destination
        // pre-images — source-side attribution the audit gap demanded.
        let row = applied_row(&pool, "move-1").await;
        assert_eq!(row.pre_image_hash.as_deref(), Some(dest_hash.as_str()));
        assert_eq!(row.payload["pre_images"]["src.txt"], json!(src_hash));
        assert_eq!(row.payload["pre_images"]["dest.txt"], json!(dest_hash));
    }

    #[tokio::test]
    async fn stale_move_source_claim_conflicts_appends_nothing_and_touches_no_disk() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("src.txt"), "src-v1").expect("seed source");
        std::fs::write(root.join("dest.txt"), "dest-v0").expect("seed destination");
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), root.clone());

        // The audit gap: a stale SOURCE claim simulated a concurrent write to
        // the move's source. The source is mutated by the move, so the gate
        // must refuse loudly instead of moving the file away over the write.
        let mut request = fs_move("move-2", "src.txt", "dest.txt");
        request.base_versions.insert(
            "src.txt".to_owned(),
            blake3::hash(b"someone-else-wrote-it").to_hex().to_string(),
        );
        let error = gate
            .submit(request, CancellationToken::new())
            .await
            .expect_err("stale source claim must refuse");
        match error {
            GateError::Conflict { event_id, reason } => {
                assert_eq!(event_id, "move-2");
                assert!(
                    reason.contains("src.txt"),
                    "the message names the conflicting target path: {reason}"
                );
            }
            other => panic!("expected Conflict, got {other:?}"),
        }
        assert_eq!(
            whiteboard_row_count(&pool).await,
            0,
            "a source contradiction appends nothing to the whiteboard"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("src.txt")).expect("read"),
            "src-v1",
            "the source is not moved away over a fresh sibling write"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("dest.txt")).expect("read"),
            "dest-v0",
            "the destination is untouched too"
        );
    }

    #[tokio::test]
    async fn move_absent_source_conflicts_when_declared_but_applies_when_undeclared() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("dest.txt"), "dest-v0").expect("seed destination");
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = gate(allow_engine(), Arc::new(AtomicUsize::new(0)), pool.clone(), root.clone());

        // A declared claim on a source that no longer exists (a sibling moved
        // it first) refuses with a Conflict and no WAL row.
        let mut declared = fs_move("move-3", "ghost-src.txt", "dest.txt");
        declared
            .base_versions
            .insert("ghost-src.txt".to_owned(), blake3::hash(b"gone").to_hex().to_string());
        let error = gate
            .submit(declared, CancellationToken::new())
            .await
            .expect_err("an absent source with a declared claim must refuse");
        assert!(matches!(error, GateError::Conflict { .. }), "{error:?}");
        assert_eq!(whiteboard_row_count(&pool).await, 0, "zero WAL rows for the conflict");

        // An absent source WITHOUT a declared claim carries no claim (fresh-
        // create LWW semantics): the move flows through the gate normally.
        let undecided = fs_move("move-4", "ghost-src.txt", "other.txt");
        let outcome = gate.submit(undecided, CancellationToken::new()).await;
        assert!(outcome.is_ok(), "an undeclared absent source is not a conflict: {outcome:?}");
        assert_eq!(whiteboard_row_count(&pool).await, 1, "the move still appends its WAL row");
        let row = applied_row(&pool, "move-4").await;
        assert_eq!(row.pre_image_hash, None, "no pre-image for absent targets");
    }

    #[tokio::test]
    async fn copy_destination_claim_enforced_but_copy_source_claim_is_ignored() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("orig.txt"), "copy me").expect("seed source");
        let orig_hash = blake3::hash(b"copy me").to_hex().to_string();
        std::fs::write(root.join("out.txt"), "old out").expect("seed destination");
        let (_pool_dir, pool) = test_pool(8).await;
        // Stub executor: the contract under test is the conflict/attribution
        // policy per target, not the VFS's copy disk semantics.
        let gate = gate(allow_engine(), Arc::new(AtomicUsize::new(0)), pool.clone(), root.clone());

        // A stale claim on the DESTINATION refuses: the destination is mutated
        // by the copy (a concurrent write to it would be overwritten).
        let mut bad_dest = fs_copy("copy-1", "orig.txt", "out.txt");
        bad_dest.base_versions.insert(
            "out.txt".to_owned(),
            blake3::hash(b"not-what-is-on-disk").to_hex().to_string(),
        );
        let error = gate
            .submit(bad_dest, CancellationToken::new())
            .await
            .expect_err("a stale destination claim must refuse");
        assert!(matches!(error, GateError::Conflict { .. }), "{error:?}");
        assert_eq!(whiteboard_row_count(&pool).await, 0, "zero WAL rows for the conflict");

        // A stale claim on the SOURCE is ignored for conflict: the copy reads
        // whatever is there (the source is read-only by design, see
        // [`versioned_targets`]), so the copy applies.
        let mut bad_src = fs_copy("copy-2", "orig.txt", "out.txt");
        bad_src.base_versions.insert(
            "orig.txt".to_owned(),
            blake3::hash(b"an-outdated-source-view").to_hex().to_string(),
        );
        let outcome = gate.submit(bad_src, CancellationToken::new()).await;
        assert!(outcome.is_ok(), "a copy source claim is ignored: {outcome:?}");

        // Source-side attribution: the WAL payload carries the copy source's
        // pre-image even though it is not conflict-checked.
        let row = applied_row(&pool, "copy-2").await;
        assert_eq!(
            row.payload["pre_images"]["orig.txt"],
            json!(orig_hash),
            "the read-only copy source is attributed on the WAL row"
        );
        assert_eq!(
            row.payload["pre_images"]["out.txt"],
            json!(blake3::hash(b"old out").to_hex().to_string()),
            "the destination pre-image is attributed too"
        );
    }

    #[tokio::test]
    async fn create_checkpoint_materializes_consistent_cut_for_per_agent_revert() {
        let (_dir, pool) = test_pool(1).await;
        let gate = gate(
            allow_engine(),
            Arc::new(AtomicUsize::new(0)),
            pool.clone(),
            PathBuf::from("/tmp"),
        );

        // Two agents write the same path through the gate (stub executor; the
        // contract under test is the WAL projection, not disk semantics).
        let mut req_a = filesystem_request("cp-a", "write", "shared.txt");
        req_a.input["content"] = json!("from-a");
        gate.submit(req_a, CancellationToken::new()).await.expect("agent-a applies");

        let mut req_b = filesystem_request("cp-b", "write", "shared.txt");
        req_b.agent_id = "agent-b".to_owned();
        req_b.input["content"] = json!("from-b");
        // Issue #61: agent-a's write auto-acquired ownership of shared.txt —
        // agent-b enters by a coordinator-mediated transfer (a validated
        // decision), the only lawful handover.
        gate.transfer_ownership("shared.txt", "agent-a", "agent-b", "transfer-decision-cp")
            .await
            .expect("mediated transfer moves ownership");
        gate.submit(req_b, CancellationToken::new()).await.expect("agent-b applies");

        // Cut at seq 1: only agent-a's write is inside the consistent cut.
        let cut = gate.create_checkpoint_at(1, None).await.expect("checkpoint at 1");
        assert_eq!(cut.gate_seq, 1);
        assert_eq!(cut.files.get("shared.txt").map(String::as_str), Some("from-a"));

        // Head checkpoint ("checkpoint now"): both writes folded, and the
        // log's total order decides the surviving content.
        let head = gate.create_checkpoint(None).await.expect("checkpoint at head");
        assert_eq!(head.gate_seq, 3, "the head is the latest assigned gate_seq (incl. transfer)");
        assert_eq!(head.files.get("shared.txt").map(String::as_str), Some("from-b"));

        // Per-agent revert (D5 ii): restore to the cut, replay the tail
        // without agent-b — shared.txt stays exactly where the cut left it.
        let events =
            load_whiteboard_events(&pool, &WhiteboardLoadOpts::default()).await.expect("load");
        let reverted = cut.replay_tail_excluding(&events, Some("agent-b"));
        assert_eq!(reverted.get("shared.txt").map(String::as_str), Some("from-a"));
    }

    // ---- ADR-60 D5 second half: hunk-aware staging + explicit lock tokens ----

    /// Fifteen distinct lines — neighbors never repeat, so the histogram diff
    /// of a single-line edit is exactly one clean hunk.
    fn numbered_file() -> String {
        let joined = (1..=15).map(|n| format!("line-{n:02}")).collect::<Vec<_>>().join("\n");
        joined + "\n"
    }

    fn replace_line(content: &str, index: usize, with: &str) -> String {
        let mut lines: Vec<String> = content.lines().map(str::to_owned).collect();
        lines[index] = with.to_owned();
        lines.join("\n") + "\n"
    }

    #[tokio::test]
    async fn hunk_aware_staging_applies_disjoint_sibling_edits_without_conflict() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        let seed = numbered_file();
        std::fs::write(root.join("shared.txt"), &seed).expect("seed file");
        let base_hash = blake3::hash(seed.as_bytes()).to_hex().to_string();
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), root.clone());

        // Agent-a rewrites line 2 off the shared base and lands first.
        let a_content = replace_line(&seed, 1, "A-edit");
        let mut req_a = real_fs_write("stage-a", "shared.txt", &a_content);
        req_a.base_versions.insert("shared.txt".to_owned(), base_hash.clone());
        gate.submit(req_a, CancellationToken::new()).await.expect("agent-a applies");

        // Agent-b still holds the ORIGINAL base view (its claim predates a's
        // landing) and rewrites line 14 — a disjoint hunk. Instead of the
        // old wholesale refusal, the write stages onto a's state.
        let b_content = replace_line(&seed, 13, "B-edit");
        let mut req_b = real_fs_write("stage-b", "shared.txt", &b_content);
        req_b.agent_id = "agent-b".to_owned();
        req_b.base_versions.insert("shared.txt".to_owned(), base_hash); // stale on purpose

        // Issue #61: agent-a's landing auto-acquired ownership — agent-b
        // enters by a coordinator-mediated transfer before its staged write.
        gate.transfer_ownership("shared.txt", "agent-a", "agent-b", "transfer-decision-stage")
            .await
            .expect("mediated transfer moves ownership");

        let outcome =
            gate.submit(req_b, CancellationToken::new()).await.expect("disjoint hunks stage");
        assert!(!outcome.replayed, "a staged write is a fresh execution");

        // The executed content keeps BOTH edits — not b's verbatim text,
        // which would have silently reverted a's line.
        let expected_merged = replace_line(&a_content, 13, "B-edit");
        assert_eq!(
            std::fs::read_to_string(root.join("shared.txt")).expect("read"),
            expected_merged,
            "sibling's line-2 edit AND late writer's line-14 edit both survive"
        );

        // Attribution stays honest: the pre-image is what was actually on
        // disk (a's state), and the WAL row records the merged input plus a
        // staging note for the manual-resolution trail.
        let row = applied_row(&pool, "stage-b").await;
        assert_eq!(
            row.pre_image_hash.as_deref(),
            Some(blake3::hash(a_content.as_bytes()).to_hex().to_string().as_str()),
            "the applied row attributes the true pre-write state"
        );
        assert_eq!(row.payload["input"]["content"], json!(expected_merged));
        assert_eq!(row.payload["hunk_staging"][0]["target"], json!("shared.txt"));
        assert_eq!(
            row.payload["hunk_staging"][0]["staged_onto_hash"],
            json!(blake3::hash(a_content.as_bytes()).to_hex().to_string()),
            "the staging note names the exact state the write was built on"
        );
    }

    #[tokio::test]
    async fn same_hunk_collision_conflicts_loudly_for_manual_resolution() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        let seed = numbered_file();
        std::fs::write(root.join("shared.txt"), &seed).expect("seed file");
        let base_hash = blake3::hash(seed.as_bytes()).to_hex().to_string();
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), root.clone());

        // Agent-a rewrites line 2 off the shared base and lands first.
        let a_content = replace_line(&seed, 1, "A-edit");
        let mut req_a = real_fs_write("collide-a", "shared.txt", &a_content);
        req_a.base_versions.insert("shared.txt".to_owned(), base_hash.clone());
        gate.submit(req_a, CancellationToken::new()).await.expect("agent-a applies");

        // Agent-b rewrites THE SAME LINE off the same stale base: the hunks
        // overlap, so the write refuses loudly instead of picking a winner.
        let b_content = replace_line(&seed, 1, "B-edit");
        let mut req_b = real_fs_write("collide-b", "shared.txt", &b_content);
        req_b.agent_id = "agent-b".to_owned();
        req_b.base_versions.insert("shared.txt".to_owned(), base_hash);

        // Issue #61: the same-hunk collision is reached through the lawful
        // path — agent-b first gets a coordinator-mediated transfer; the
        // ownership conflict does not silently pre-empt the collision class.
        gate.transfer_ownership("shared.txt", "agent-a", "agent-b", "transfer-decision-collide")
            .await
            .expect("mediated transfer moves ownership");

        let error = gate
            .submit(req_b, CancellationToken::new())
            .await
            .expect_err("same-hunk collision must refuse loudly");
        match error {
            GateError::Conflict { event_id, reason } => {
                assert_eq!(event_id, "collide-b");
                assert!(
                    reason.contains("same-hunk collision"),
                    "the reason names the collision class: {reason}"
                );
                assert!(
                    reason.contains("manual resolution"),
                    "the reason points at the manual-resolution path: {reason}"
                );
                assert!(reason.contains("shared.txt"), "the reason names the target: {reason}");
            }
            other => panic!("expected Conflict, got {other:?}"),
        }

        assert_eq!(
            whiteboard_row_count(&pool).await,
            // agent-a's applied row + the mediated transfer audit row — the
            // collision itself appends nothing (issue #61 transfer in flight).
            2,
            "only agent-a's applied row among write rows — the collision appends nothing"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("shared.txt")).expect("read"),
            a_content,
            "the colliding write never reached disk"
        );
    }

    #[tokio::test]
    async fn explicit_lock_blocks_foreign_writes_with_holder_info_until_release() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("hot.txt"), "hot-v1").expect("seed file");
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), root.clone());

        // Agent-a reserves the hot shared file for exclusive write.
        let token =
            gate.acquire_lock("hot.txt", "agent-a", Duration::from_secs(60)).expect("lock granted");
        assert_eq!(token.path, "hot.txt");
        assert_eq!(token.agent_id, "agent-a");

        // A foreign write against the locked file is refused LOUDLY with
        // holder info — before any WAL append, before touching disk.
        let mut foreign = real_fs_write("lock-1", "hot.txt", "sneaky-bypass");
        foreign.agent_id = "agent-b".to_owned();
        let error = gate.submit(foreign, CancellationToken::new()).await.expect_err("locked");
        match error {
            GateError::Conflict { event_id, reason } => {
                assert_eq!(event_id, "lock-1");
                assert!(
                    reason.contains("agent-a") && reason.contains("locked for exclusive write"),
                    "the conflict names the lock holder: {reason}"
                );
            }
            other => panic!("expected Conflict with lock info, got {other:?}"),
        }
        assert_eq!(whiteboard_row_count(&pool).await, 0, "the refused write appends nothing");
        assert_eq!(
            std::fs::read_to_string(root.join("hot.txt")).expect("read"),
            "hot-v1",
            "the locked file is untouched"
        );

        // The reserving owner writes through its own lock.
        let mut owned = real_fs_write("lock-2", "hot.txt", "owner-write");
        owned.agent_id = "agent-a".to_owned();
        gate.submit(owned, CancellationToken::new()).await.expect("holder writes through own lock");

        // A stale/forged token cannot release someone's reservation...
        let mut forged = token.clone();
        forged.token_id = "forged-id".to_owned();
        assert!(
            matches!(gate.release_lock(&forged), Err(GateError::Locked { ref holder, .. }) if holder == "agent-a"),
            "release with a wrong token id is refused with holder info"
        );
        // ...and the genuine token frees the path.
        gate.release_lock(&token).expect("genuine release succeeds");

        // Issue #61: releasing the LOCK reservation does not hand over the
        // agent-a ownership agent-a's lock-2 write auto-acquired — ownership
        // moves through coordinator-mediated transfers only.
        gate.transfer_ownership("hot.txt", "agent-a", "agent-b", "transfer-decision-lock")
            .await
            .expect("mediated transfer moves ownership");

        let mut after = real_fs_write("lock-3", "hot.txt", "free-now");
        after.agent_id = "agent-b".to_owned();
        let outcome = gate.submit(after, CancellationToken::new()).await;
        assert!(outcome.is_ok(), "the write flows once the reservation is released: {outcome:?}");
        assert_eq!(
            std::fs::read_to_string(root.join("hot.txt")).expect("read"),
            "free-now",
            "the released write materializes"
        );
    }

    #[tokio::test]
    async fn expired_lock_lapses_and_stops_blocking_writes() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("hot.txt"), "hot-v1").expect("seed file");
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), root.clone());

        // A very short TTL: after it lapses (purged lazily on the next
        // table touch), a foreign agent may write again — no sweeper needed.
        let token =
            gate.acquire_lock("hot.txt", "agent-a", Duration::from_millis(50)).expect("granted");
        tokio::time::sleep(Duration::from_millis(120)).await;

        let mut foreign = real_fs_write("expiry-1", "hot.txt", "post-lapse");
        foreign.agent_id = "agent-b".to_owned();
        let outcome = gate.submit(foreign, CancellationToken::new()).await;
        assert!(outcome.is_ok(), "an expired reservation no longer blocks writes: {outcome:?}");

        // Releasing an already-lapsed reservation is idempotent success: the
        // desired state is already reached.
        gate.release_lock(&token).expect("release after lapse still succeeds");
        assert_eq!(whiteboard_row_count(&pool).await, 1, "only the post-lapse write applied");
    }

    // ------------------------------------------------------------------
    // Issue #61: artifact ownership and conflict control
    // ------------------------------------------------------------------

    /// A filesystem write request for a SPECIFIC agent — ownership is
    /// per-agent, so the tests need the attribution knob.
    fn owned_fs_write(agent: &str, call_id: &str, path: &str, content: &str) -> GateRequest {
        let mut request = real_fs_write(call_id, path, content);
        request.agent_id = agent.to_owned();
        request
    }

    async fn ownership_rows(pool: &sqlx::SqlitePool) -> Vec<WhiteboardEvent> {
        let events = load_whiteboard_events(pool, &WhiteboardLoadOpts::default())
            .await
            .expect("load events");
        events.into_iter().filter(|event| event.kind == WhiteboardKind::OwnershipEvent).collect()
    }

    #[tokio::test]
    async fn non_owner_write_to_owned_artifact_is_rejected_naming_owner_and_acquiring_event() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), root.clone());

        // First writer auto-acquires on the successful write.
        let first = gate
            .submit(
                owned_fs_write("agent-a", "a-snag-1", "shared.txt", "one"),
                CancellationToken::new(),
            )
            .await;
        assert!(first.is_ok(), "first writer proceeds: {first:?}");
        let applied = applied_row(&pool, "a-snag-1").await;
        assert_eq!(
            applied.payload.get("ownership_acquired"),
            Some(&json!(["shared.txt"])),
            "the applied write records its auto-acquire"
        );

        // A non-owner write is refused fail-closed with the owner and its
        // acquiring event named — nothing was appended.
        let foreign = gate
            .submit(
                owned_fs_write("agent-b", "b-snag-1", "shared.txt", "clobber"),
                CancellationToken::new(),
            )
            .await;
        assert_eq!(
            std::fs::read_to_string(root.join("shared.txt"))
                .expect("the acquired file exists — only the refused write may not land"),
            "one",
            "the refused write never landed on disk"
        );
        match foreign {
            Err(GateError::OwnershipConflict { event_id, path, owner, acquiring_event }) => {
                assert_eq!(event_id, "b-snag-1");
                assert_eq!(path, "shared.txt");
                assert_eq!(owner, "agent-a");
                assert_eq!(acquiring_event, "a-snag-1");
            }
            _ => panic!("expected OwnershipConflict, got {foreign:?}"),
        }
    }

    #[tokio::test]
    async fn same_agent_rewrites_pass_and_unowned_first_write_acquires_atomically() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), root.clone());

        // Multi-write task: the owner holds across successive writes.
        for (call, content) in [("multi-1", "one"), ("multi-2", "two"), ("multi-3", "three")] {
            let outcome = gate
                .submit(
                    owned_fs_write("agent-a", call, "task.txt", content),
                    CancellationToken::new(),
                )
                .await;
            assert!(outcome.is_ok(), "owner rewrite {call} passes: {outcome:?}");
        }
        let first = applied_row(&pool, "multi-1").await;
        assert_eq!(first.payload.get("ownership_acquired"), Some(&json!(["task.txt"])));
        for later_call in ["multi-2", "multi-3"] {
            let row = applied_row(&pool, later_call).await;
            assert!(
                row.payload.get("ownership_acquired").is_none(),
                "re-entry does not re-acquire (idempotent)"
            );
        }
    }

    #[tokio::test]
    async fn coordinator_mediated_transfer_grants_the_receiving_agent() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), root.clone());

        gate.submit(
            owned_fs_write("agent-a", "tf-1", "handoff.txt", "v1"),
            CancellationToken::new(),
        )
        .await
        .expect("owner acquires");
        let foreign = gate
            .submit(
                owned_fs_write("agent-b", "tf-2", "handoff.txt", "steal"),
                CancellationToken::new(),
            )
            .await;
        assert!(matches!(foreign, Err(GateError::OwnershipConflict { .. })));

        // Coordinator-mediated transfer (a validated decision id), from the
        // actual owner.
        gate.transfer_ownership("handoff.txt", "agent-a", "agent-b", "transfer-decision-1")
            .await
            .expect("transfer applies");

        // The receiving agent now writes freely; the former owner is now the
        // foreign party.
        let granted = gate
            .submit(
                owned_fs_write("agent-b", "tf-3", "handoff.txt", "granted"),
                CancellationToken::new(),
            )
            .await;
        assert!(granted.is_ok(), "transfer grants the receiving agent: {granted:?}");
        let clawback = gate
            .submit(
                owned_fs_write("agent-a", "tf-4", "handoff.txt", "mine again"),
                CancellationToken::new(),
            )
            .await;
        match clawback {
            Err(GateError::OwnershipConflict { owner, acquiring_event, .. }) => {
                assert_eq!(owner, "agent-b");
                // The transfer decision is the new acquiring event.
                assert_eq!(acquiring_event, "transfer-decision-1");
            }
            _ => panic!("expected the finished-owner to conflict now, got {clawback:?}"),
        }

        // The transfer is audited with an ownership-event row.
        let events = ownership_rows(&pool).await;
        assert_eq!(events.len(), 1, "transfer logged exactly one audit event");
        let event = events.first().expect("transfer event present");
        assert_eq!(event.payload.get("action"), Some(&json!("transfer")));
        assert_eq!(event.payload.get("artifact"), Some(&json!("handoff.txt")));
        assert_eq!(event.payload.get("to_agent"), Some(&json!("agent-b")));
    }

    #[tokio::test]
    async fn release_on_subtask_settle_is_evented_and_frees_the_artifacts() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), root.clone());

        gate.submit(owned_fs_write("agent-a", "rel-1", "done.txt", "v1"), CancellationToken::new())
            .await
            .expect("owner acquires");

        // Release the owner's artifacts (the settle path: completed).
        let released = gate.release_agent("agent-a", "subtask-settled: completed").await;
        assert!(matches!(released, Ok(1)), "the owner's one artifact was released: {released:?}");

        // The freed artifact head is up for grabs by another agent.
        let next = gate
            .submit(owned_fs_write("agent-b", "rel-2", "done.txt", "v2"), CancellationToken::new())
            .await;
        assert!(next.is_ok(), "post-release write proceeds: {next:?}");

        // The release is evented; a later no-op release is not.
        assert_eq!(ownership_rows(&pool).await.len(), 1, "one release event");
        let again = gate.release_agent("agent-a", "second settle burst").await;
        assert!(matches!(again, Ok(0)), "empty release is a quiet no-op: {again:?}");
        assert_eq!(ownership_rows(&pool).await.len(), 1, "no event for the empty release");
    }

    #[tokio::test]
    async fn external_modification_marks_stale_and_the_conflict_channel_stays_shut_for_strangers() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), root.clone());

        gate.submit(
            owned_fs_write("agent-a", "ext-1", "watched.txt", "v1"),
            CancellationToken::new(),
        )
        .await
        .expect("owner acquires");

        // Someone edits the file OUTSIDE the gate.
        std::fs::write(root.join("watched.txt"), "external edit").expect("external modification");
        let flipped = gate.mark_artifact_stale("watched.txt", "resume-reconciliation").await;
        assert!(matches!(flipped, Ok(Some(_))), "an owned record flips stale: {flipped:?}");

        // The stranger is STILL refused — stale is not a silent transfer.
        let foreign = gate
            .submit(
                owned_fs_write("agent-b", "ext-2", "watched.txt", "grab"),
                CancellationToken::new(),
            )
            .await;
        assert!(
            matches!(foreign, Err(GateError::OwnershipConflict { ref owner, .. }) if *owner == "agent-a"),
            "foreign writes stay blocked by a stale record: {foreign:?}"
        );

        // The stale mark is audited.
        let events = ownership_rows(&pool).await;
        assert_eq!(events.len(), 1);
        assert_eq!(events.first().and_then(|row| row.payload.get("action")), Some(&json!("stale")));

        // Marking a second time is quiet (stale is absorbing), and an
        // unowned path never flips.
        assert!(matches!(gate.mark_artifact_stale("watched.txt", "again").await, Ok(None)));
    }

    #[tokio::test]
    async fn ownership_survives_checkpoint_projection_through_the_write_path() {
        let dir = tempfile::tempdir().expect("tempdir created");
        let root = dir.path().to_path_buf();
        let (_pool_dir, pool) = test_pool(8).await;
        let gate = real_fs_gate(pool.clone(), root.clone());

        // The write path produces the record (auto-acquire).
        gate.submit(
            owned_fs_write("agent-a", "ck-1", "persisted.txt", "v1"),
            CancellationToken::new(),
        )
        .await
        .expect("owner acquires");

        // Persist: the additive checkpoint projection.
        let state = crate::ownership::OwnershipState { records: gate.ownership_records() };
        let json = serde_json::to_string(&state).expect("ownership serializes");

        // Resume: a fresh gate restores the projection (post-run round-trip).
        let restored_gate = real_fs_gate(pool, root);
        let restored: crate::ownership::OwnershipState =
            serde_json::from_str(&json).expect("ownership deserializes");
        restored_gate.restore_ownership_state(&restored);
        assert_eq!(restored_gate.ownership_owner("persisted.txt").as_deref(), Some("agent-a"));
        // And the restored state still enforces.
        let foreign = restored_gate
            .submit(
                owned_fs_write("agent-b", "ck-2", "persisted.txt", "clobber"),
                CancellationToken::new(),
            )
            .await;
        assert!(
            matches!(foreign, Err(GateError::OwnershipConflict { .. })),
            "post-restore enforcement holds: {foreign:?}"
        );
    }
}
