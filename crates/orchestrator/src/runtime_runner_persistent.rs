//! Persistent-context wrapper around the shared runtime runner.
//!
//! Resolve the project and its session once, before any history is read or
//! tools are started. The runner owns post-run checkpoint maintenance on
//! each settlement path, before it closes the session recorders.

use std::sync::Arc;

use camino::Utf8Path;
use concerto_core::types::AgentOutput;
use concerto_core::OrchestratorError;

use crate::context_engine::ContextEngine;
use crate::session_manager::{
    ProjectSessionManager, SessionManagerConfig, SessionSelection, SessionStart,
};

pub use crate::attachments::{AttachmentInfo, FileSelection, MAX_FILES};
use crate::run_progress::RunObserver;
pub use crate::run_progress::{RunEvidence, RunProgress, VerificationCheck};
pub use crate::runtime_runner_impl::{
    init_memory_system, memory_enabled, ActiveMemoryServices, AgentRunRequest, InspectionMode,
    SharedServices,
};

pub async fn run_shared_agent(
    request: AgentRunRequest,
    services: SharedServices,
) -> Result<AgentOutput, OrchestratorError> {
    let selection =
        request.session_id.map_or(SessionSelection::ProjectDefault, SessionSelection::Resume);
    run_shared_agent_with_session(request, services, selection).await
}

/// Run with an explicit session policy. An input already carrying history
/// cannot be redirected to a different session by the caller.
pub async fn run_shared_agent_with_session(
    request: AgentRunRequest,
    services: SharedServices,
    selection: SessionSelection,
) -> Result<AgentOutput, OrchestratorError> {
    run_with_session(request, services, selection, None, None).await
}

/// Inspect project files and answer or propose a plan. This reads the
/// selected conversation but never resumes an execution checkpoint.
pub async fn inspect_with_session(
    request: AgentRunRequest,
    services: SharedServices,
    selection: SessionSelection,
    mode: InspectionMode,
) -> Result<AgentOutput, OrchestratorError> {
    run_with_session(request, services, selection, Some(mode), None).await
}

/// Also retain this run's evidence when an error or caller deadline prevents
/// returning a normal output. The observer is scoped to this invocation.
pub async fn run_with_progress(
    request: AgentRunRequest,
    services: SharedServices,
    selection: SessionSelection,
    inspection: Option<InspectionMode>,
    progress: &mut RunProgress,
) -> Result<AgentOutput, OrchestratorError> {
    run_with_session(request, services, selection, inspection, Some(progress.begin())).await
}

async fn run_with_session(
    mut request: AgentRunRequest,
    mut services: SharedServices,
    selection: SessionSelection,
    inspection: Option<InspectionMode>,
    observer: Option<RunObserver>,
) -> Result<AgentOutput, OrchestratorError> {
    if inspection.is_some()
        && (!request.force_single_agent || request.resume_checkpoint_json.is_some())
    {
        return Err(OrchestratorError::AgentLoopError(
            "inspection cannot dispatch a coordinator or execute a checkpoint".into(),
        ));
    }
    if request.cancel_token.is_cancelled() {
        return Err(OrchestratorError::Cancelled);
    }
    concerto_config::project_trust::verify_for_run(&services.config, &request.project_dir)
        .map_err(|error| OrchestratorError::AgentLoopError(error.to_string()))?;
    if request.session_id.is_some_and(|id| selection != SessionSelection::Resume(id))
        || (request.session_id.is_none()
            && !request.conversation_history.is_empty()
            && selection != SessionSelection::ProjectDefault)
    {
        return Err(OrchestratorError::AgentLoopError("conflicting session selection".into()));
    }
    let project = Utf8Path::from_path(&request.project_dir).ok_or_else(|| {
        OrchestratorError::AgentLoopError("project path is not valid UTF-8".into())
    })?;
    let session_config = SessionManagerConfig {
        git_auto_init: inspection.is_none()
            && services.config.tool_settings.as_ref().is_none_or(|settings| settings.git_auto_init),
    };
    let manager = match services.session_manager.clone() {
        // A frontend's manager can outlive a change of project or settings.
        // A disabled setting on either the manager or the turn wins.
        Some(manager) if !session_config.git_auto_init => {
            Arc::new(ProjectSessionManager::new(manager.store(), session_config))
        }
        Some(manager) => manager,
        None => Arc::new(
            ProjectSessionManager::connect_with_config(session_config).await.map_err(|error| {
                OrchestratorError::AgentLoopError(format!("session store unavailable: {error}"))
            })?,
        ),
    };
    let start = manager.prepare(project, selection, request.cancel_token.clone()).await.map_err(
        |error| OrchestratorError::AgentLoopError(format!("session selection failed: {error}")),
    )?;

    if let SessionStart::Existing(session) = &start {
        request.session_id = Some(session.id);
        let multi_agent = inspection.is_none() && !request.force_single_agent;
        if let Some(cap) = services.config.session_spend_limit(multi_agent) {
            if let Err(error) = crate::provider_budget::check_balance(session.total_cost_usd, cap) {
                if let Some(progress) = &observer {
                    progress.started(session.id);
                }
                return Err(error);
            }
        }
        request.conversation_history = ContextEngine::from_config(services.config.context.as_ref())
            .assemble(
                manager.store(),
                session.id,
                &request.conversation_history,
                request.cancel_token.clone(),
                Some(&services.bus),
            )
            .await
            .map_err(|error| {
                OrchestratorError::AgentLoopError(format!(
                    "could not restore history for session {}: {error}",
                    session.id
                ))
            })?;
    }
    if request.cancel_token.is_cancelled() {
        return Err(OrchestratorError::Cancelled);
    }
    services.session_manager = Some(manager);
    // Keep the runner's large state machine out of every enclosing session
    // and conversation future. Both branches contribute to its size even
    // though only one runs. Poll inline to preserve cancellation on drop.
    match inspection {
        Some(mode) => {
            Box::pin(crate::runtime_runner_impl::run_inspection(
                request, services, start, mode, observer,
            ))
            .await
        }
        None => {
            Box::pin(crate::runtime_runner_impl::run_shared_agent(
                request, services, start, observer,
            ))
            .await
        }
    }
}
