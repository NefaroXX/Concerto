#![deny(clippy::all)]
#![deny(unused_imports, unused_variables, dead_code)]
#![allow(missing_docs)]

//! `concerto-orchestrator` — single-agent and dependency-aware multi-agent
//! execution.
//!
//! [`agent_loop::AgentLoop`] drives plan/act/observe cycles with recovery and
//! cancellation. [`coordinator::CoordinatorAgent`] plans and dispatches a DAG
//! of specialist tasks, relationships, review, validation, and partial-result
//! recovery. [`runtime_runner`] builds the shared provider/tool/memory/session
//! runtime used by frontends.

pub mod agent_loop;
pub mod agent_process_config;
pub mod agent_runner;
pub mod agents;
mod bypass_decision;
pub mod capsule;
pub mod checkpoint;
mod completion_evidence;
pub mod conflict;
pub mod consolidation;
mod consultation;
mod context_compaction;
pub mod context_engine;
pub mod conversation;
pub mod coordinator;
pub mod cost;
pub mod cycle;
pub mod decisions;
pub mod declared_artifacts;
pub mod delta;
pub mod design_doc_verifier;
pub mod environment_describe;
pub mod environment_manifest;
pub mod exec_backend;
pub mod experiment;
pub mod external_change;
pub mod failure_diagnosis;
pub mod file_checkpoint;
pub mod fingerprint;
pub mod gate;
pub mod gate_proxy;
pub mod graph;
pub mod harness_checkpoint;
pub mod harness_memory;
pub mod harness_service;
pub mod hash;
pub mod hunk;
pub mod in_process_gate;
pub mod intent_grants;
pub mod ipc;
pub mod managed_process;
pub mod managed_rollback;
pub mod memory_observations;
mod memory_prompt;
pub mod memory_serial;
pub mod obligations;
pub mod ownership;
pub mod plan_approval;
pub mod relationship;
pub mod speculation;
pub use relationship::{
    AgentHandoff, AgentRelationship, CollaborationRule, HandoffDeliverable, RelationshipManager,
    StageRelationship,
};
pub mod planner;
pub mod progress;
pub mod project_context;
pub mod prompts;
mod provider_telemetry;
mod provider_transcript;
mod read_cache;
pub mod registry;
pub mod resolver;
pub mod resolver_integration;
pub mod resume;
pub mod scheduler;
mod shell_repair;
pub mod skills_context;
pub mod state;
pub mod studio_runtime;
pub mod subscriptions;
pub mod suitability;
pub mod supervised_history;
pub mod supervisor;
pub mod task_transform;
pub mod timeline;
pub mod tool_driver;
mod tool_facts;
mod tool_guard;
pub mod verify;
pub mod wait;
mod working_memory;
pub mod workspace_files;
mod workspace_language;
pub mod workspace_snapshot;
pub mod world_model;

mod attachments;
pub mod memory_explorer;
mod provider_budget;
mod run_progress;
#[path = "runtime_runner_persistent.rs"]
pub mod runtime_runner;
#[path = "runtime_runner.rs"]
mod runtime_runner_impl;
pub mod services;
pub mod session_manager;
pub mod testing;

// Issue #55: the coordinator fault-injection and recovery evaluation
// suite. Entirely test-support — gated out of production builds where it
// would be dead code; never wired into any production path.
#[cfg(test)]
mod fault_injection;
