#![deny(clippy::all)]
#![deny(unused_imports, unused_variables, dead_code)]
#![allow(missing_docs)]

//! `concerto-core` — the foundational contracts every other crate builds on.
//!
//! Provides the layered error taxonomy, event bus, ULID-based correlation
//! IDs, core trait definitions (provider, tool, agent, policy, memory,
//! approval), and foundational types.

pub mod authorization;
pub mod cache_usage;
pub mod checkpoint;
pub mod environment_manifest;
pub mod error;
pub mod event;
pub mod executor;
pub mod failures;
pub mod file_io;
pub mod helpers;
pub mod ids;
pub mod intent;
pub mod lock;
pub mod memory;
pub mod policy;
pub mod policy_presets;
pub mod provider_call;
pub mod provider_replay;
pub mod recording;
pub mod sandbox;
pub mod sanitizer;
pub mod secret;
pub mod shell_security;
#[cfg(test)]
pub mod testing;
pub mod text;
pub mod tool_failure;
pub mod traits;
pub mod transcript;
pub mod types;

/// Every async operation that does I/O, calls a provider, executes a tool,
/// or touches memory must accept this. Re-exported here so downstream
/// crates depend on `concerto_core::CancellationToken`, not on
/// `tokio_util` directly — keeps the cancellation primitive swappable
/// behind one seam if it ever needs to be.
pub use tokio_util::sync::CancellationToken;

/// Re-export common error types for convenience.
pub use error::{EvalError, MemoryError, OrchestratorError, ToolError, UndoError};
pub use executor::ToolExecutor;
pub use policy::SimplePolicyEngine;
pub use policy::{RpmLimiter, SpendTracker};
pub use policy_presets::{inject_intent_gate_rule, PolicyPresets};
// Zero-on-drop holder for provider keys and credential-store material
// (threat model §6 gap #9); redacts itself under Debug/Display.
pub use secret::SecretString;

pub use types::{
    AgentId, AgentOutput, AgentStage, AgentTask, McpServerState, ModelInfo, PluginState, ProjectId,
    SubTaskStatus, TaskId,
};

// Infra-failure audit vocabulary (MCP/plugin): synthetic verdicts, the shared
// `rule_matched` sentinel, and the session-less entry type written through
// `AuditLog::record_infra`.
pub use traits::policy::{InfraAuditEntry, InfraVerdict, RULE_INFRA_FAILURE};

// Intent-routing vocabulary (ADR-55 §1): types plus the confidence
// threshold the router uses for path selection.
pub use intent::{
    PlanDecision, RequestedOutcome, RouterOutput, RouterRoute, RunStage, TaskScope,
    LOW_CONFIDENCE_THRESHOLD,
};

// ADR-55 §3: intent tiers, the pure classifier, the verdict-source
// authorization seam the policy engine consults under
// `Condition::IntentAuthorized`, and the audit rule-name vocabulary.
pub use authorization::{
    classify_tier, is_project_bounded_shell, IntentAuthorization, IntentTier, IntentVerdict,
    RULE_CONSEQUENTIAL, RULE_COORDINATOR_AUTHORITY, RULE_INTENT_AUTHORIZED,
    RULE_INTENT_AUTHORIZED_DELEGATION, RULE_INTENT_AUTHORIZED_SHELL, RULE_INTENT_READONLY_DENY,
    RULE_OBSERVE, RULE_SHELL_REQUIRES_APPROVAL, RULE_UN_GRANTED,
};

// Re-export Phase 4 memory types from the dedicated module.
pub use memory::{
    ChunkType, Confidence, ConfidenceSource, Decision, DecisionCategory, DecisionId,
    EmbeddingRecord, EvidenceScore, EvidentChunk, FactStatusView, FtsResult, MemoryChunk,
    MemoryEntry, MemoryFilter, MemoryId, MemoryLink, MemoryLinkKind, MemoryNamespace, MemoryQuery,
    PathObservation, PathObservationSource, RecallSource, Relevance, TaskNode, TaskNodeId,
    TaskStatus, VectorResult, WorkingMemorySnapshot, EVIDENCE_SCORE_MAX,
};

// Re-export traits needed by other crates
pub use traits::approval::{ApprovalDecision, ApprovalSink};
pub use traits::context_overflow::{ContextOverflowStrategy, NoOpOverflowStrategy, TruncateOldest};
pub use traits::memory::{project_without_standing, MemoryStore};
pub use traits::provider::LlmProvider;
pub use traits::vector_store::{ChunkProvenance, RowIndexFact, VectorStore};

/// Durable file checkpoints (ADR-82 §4, slice 5): the record envelope, the
/// sidecar byte budget, the capture grammar, and the restore collaborator
/// traits the executor restores through.
pub use checkpoint::{
    file_checkpoint_coverage, plan_capture, preflight_rollback_guarantee, verify_absent_on_disk,
    verify_bytes_on_disk, versioned_fs_targets, CaptureKind, CheckpointByteRef,
    CheckpointExclusion, CheckpointExclusionClass, CheckpointRecord, CheckpointRecordError,
    CheckpointResource, CheckpointResourceKind, CheckpointScope, CheckpointStatus, CheckpointStore,
    CheckpointStoreError, CoverageGap, EffectCoverage, EffectKind, EffectSupport,
    MutationCaptureSink, OwnershipConflictInfo, OwnershipOracle, PlannedCapture, PreImageBytes,
    PreflightVerdict, RestoreAttemptInfo, RestoreAttemptOutcome, RestoreError, RestoreMethod,
    RestoreOutcome, RestoreProgressEntry, RestoreProgressItem, RestoreResourceState,
    RollbackPreflight, StashRestorer, CHECKPOINT_BLOB_LIMIT_BYTES,
    CHECKPOINT_LIMITATIONS_MAX_ENTRIES, CHECKPOINT_LIMITATION_MAX_BYTES,
    CHECKPOINT_METADATA_MAX_ENTRIES, CHECKPOINT_METADATA_MAX_KEY_BYTES,
    CHECKPOINT_METADATA_MAX_VALUE_BYTES, CHECKPOINT_PATH_MAX_BYTES,
    CHECKPOINT_RECORD_SCHEMA_VERSION, PARTIAL_SCOPE_LIMITATION,
};

/// Descriptive per-run environment declaration (ADR-82 §2, slice 6): the
/// cached manifest vocabulary. Descriptive only — never an authorization
/// token, never read by the policy engine, convertible into no policy type.
pub use environment_manifest::{
    EnvironmentManifest, ExecutableObservation, FreshnessStamp, ManifestExecutionBackend,
    ManifestToolEntry, PersistenceClass, PolicyScopeDescription, RestoreCapabilities,
    ENVIRONMENT_MANIFEST_DIGEST_MAX_TOOLS, ENVIRONMENT_MANIFEST_SCHEMA_VERSION,
};
/// Portable sandbox capability interface (H10, ADR-83): the backend-neutral,
/// versioned per-profile × per-platform descriptor (isolation in force,
/// declared resource coverage as H09 offers, explicit tri-state platform
/// availability, named unrestorable resources). Descriptive only — never an
/// admission gate, convertible into no policy type.
pub use sandbox::{
    current_sandbox_capability_table, sandbox_capability_for, sandbox_capability_table,
    sandbox_offers_for, ContainerRuntime, PlatformAvailability, RuntimeAvailability,
    SandboxCapabilityDescriptor, SandboxIsolation, UnrestorableResource, UnrestorableResourceKind,
    CONTAINER_RECREATION_LIMITATION, MOUNTED_HOST_DATA_UNRESTORABLE, NO_SANDBOX_RESTORE_MILESTONE,
    OUTSIDE_WRITABLE_LAYER_UNRESTORABLE, REMOTE_SERVICES_UNRESTORABLE,
    SANDBOX_CAPABILITY_SCHEMA_VERSION, SANDBOX_WINDOWS_DECISION,
};

/// Typed tool-failure envelope (ADR-82 §1, slice 2): the bounded failure
/// vocabulary core owns so no consumer parses `Display` text to classify a
/// native failure.
pub use tool_failure::{
    is_valid_code, ToolDiagnostic, ToolDisposition, ToolFailure, ToolFailureCategory,
    ToolFailureContext, ToolOrigin, ToolResource, ToolSeverity, ToolStatus,
    TOOL_FAILURE_DETAIL_LIMIT_BYTES, TOOL_FAILURE_MESSAGE_LIMIT_BYTES, TOOL_FAILURE_SCHEMA_VERSION,
};

/// Durable typed session transcript model (ADR-36).
pub use transcript::{
    transcript_entry_from_event, transcript_entry_from_event_with_labels, GateLabels,
    TranscriptEntry, TranscriptToolStatus,
};

/// Agent execution interface.
///
/// This trait defines the contract for executing agent tasks, allowing the eval crate
/// to depend on core instead of orchestrator, breaking the circular dependency.
pub mod agent {
    use crate::error::OrchestratorError;
    use crate::types::{AgentOutput, AgentTask};
    use crate::CancellationToken;

    /// Trait for an agent that can execute tasks.
    pub trait AgentRunner {
        fn run_task(
            &mut self,
            task: AgentTask,
            cancel: CancellationToken,
        ) -> impl std::future::Future<Output = Result<AgentOutput, OrchestratorError>> + Send;
    }
}

pub use agent::AgentRunner;
