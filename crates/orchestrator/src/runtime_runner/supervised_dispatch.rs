//! One child per admitted execution assignment. The coordinator retains
//! ownership of scheduling, handoffs, retries, validation and settlement.
use super::*;
use crate::agents::{execution_state::ExecutionState, task_contract};
use crate::supervised_history::{self, AssignmentResult};
use concerto_core::types::{AgentRunResult, CapabilitySet, OutputMode, SubTask};
use concerto_providers::model::ModelProfile;

pub(crate) struct Assignment<'a> {
    backend: &'a SupervisedRun,
    role: AgentId,
    provider: concerto_config::ProviderConfig,
    instructions: String,
    allowed: Vec<String>,
    peers: Arc<Vec<String>>,
}

fn failure(message: impl std::fmt::Display) -> OrchestratorError {
    OrchestratorError::Unrecoverable { message: format!("supervised assignment: {message}") }
}

impl SupervisedRun {
    pub(crate) fn assignment<'a>(
        &'a self,
        registry: &AgentRegistry,
        role: &AgentId,
        profile: &ModelProfile,
        capabilities: &CapabilitySet,
        facade: Option<&concerto_config::BlueprintFacade>,
    ) -> Option<Assignment<'a>> {
        let config = registry.config(role)?;
        let stage = config.stage.as_ref()?;
        let execution = facade
            .and_then(|f| f.stage_kind(stage.as_str()))
            .map_or_else(|| stage.is_implement(), |kind| kind == StageKind::Execution);
        if !execution || config.output_mode != OutputMode::Freeform {
            return None;
        }
        let Some(mut provider) = self
            .providers
            .iter()
            .find(|provider| {
                ProviderFactory::config_id(provider) == profile.profile.provider_config_id
            })
            .cloned()
        else {
            tracing::warn!(%role, "selected provider cannot be reconstructed in child, using registered specialist");
            return None;
        };
        provider.model = profile.model_name().to_owned();
        let allowed = self
            .executor
            .tool_definitions_for(capabilities)
            .into_iter()
            .map(|tool| tool.name)
            .collect();
        Some(Assignment {
            backend: self,
            role: role.clone(),
            provider,
            allowed,
            peers: registry.peers.clone(),
            instructions: serde_json::to_string(&config.prompt_sections).ok()?,
        })
    }
}

impl Assignment<'_> {
    pub(crate) async fn execute(
        &self,
        task: &SubTask,
        context: &AgentContext,
        cancel: &CancellationToken,
    ) -> Result<AgentRunResult, OrchestratorError> {
        if cancel.is_cancelled() {
            return Err(OrchestratorError::Cancelled);
        }
        if task.session_id != self.backend.session_id
            || task.session_id != context.session.session_id
        {
            return Err(failure("assignment session mismatch"));
        }
        let mut scope = task.clone();
        scope.role = self.role.clone();
        let tasks =
            [(self.role.to_string(), format!("Execute only the assigned subtask {}.", task.id))];
        let history = prepare_supervised_history(
            None,
            task.session_id,
            &tasks,
            Some(context.agent_history.seeded()),
        )
        .await
        .ok_or_else(|| failure("could not create a private assignment directory"))?;
        let outcome = self.drive(&scope, context, &tasks, &history, cancel).await;
        harvest_supervised_history(
            None,
            task.session_id,
            Some(task.id.0),
            &history.seeds,
            Some(&context.agent_history),
        )
        .await;
        remove_supervised_history_dir(&history.directory).await;
        if cancel.is_cancelled() {
            return Err(OrchestratorError::Cancelled);
        }
        let result = outcome?;
        let mut progress = ExecutionState::default();
        if result.verification_failed {
            progress.verification_failed();
        } else if result.completed {
            progress.final_answer();
        } else {
            progress.interrupted();
        }
        let mut files_modified = crate::agents::execution_state::continued_files(task, context);
        for file in result.files {
            if !files_modified.contains(&file) {
                files_modified.push(file);
            }
        }
        let usage = context.agent_history.usage();
        Ok(AgentRunResult {
            task_id: task.id,
            role: self.role.clone(),
            outcome: progress.outcome(task, &result.summary),
            summary: result.summary,
            files_modified,
            tool_call_count: result.tool_calls,
            verification: Vec::new(),
            latency_ms: 0,
            model: self.provider.model.clone(),
            provider: self.provider.provider.clone(),
            tokens_in: usage.tokens_in,
            tokens_out: usage.tokens_out,
            cost_usd: usage.cost_usd,
        })
    }

    async fn drive(
        &self,
        task: &SubTask,
        context: &AgentContext,
        tasks: &[(String, String)],
        history: &SupervisedHistoryRun,
        cancel: &CancellationToken,
    ) -> Result<AssignmentResult, OrchestratorError> {
        let run = self.backend;
        let seed = history.seeds.first().ok_or_else(|| failure("missing child history"))?;
        let mut scoped_task = task.clone();
        scoped_task.description = format!(
            "You are {}. Follow your specialist instructions {}. Work only on this assignment.\n{}\n{}\n{}\n{}",
            self.role, self.instructions, task.description, task_contract::format_contract(task, context),
            task_contract::format_handoffs(task, context), crate::memory_prompt::format_run_memory(&context.working_memory));
        let mailbox = crate::agents::generic::mail::Mailbox::new(
            &run.services.whiteboard_pool,
            self.peers.clone(),
            &self.role,
            context,
            task,
        );
        if let Some(mail) = &mailbox {
            mail.inject(&mut scoped_task.description, cancel).await;
        }
        let input = history.directory.join("assignment.json");
        let output = history.directory.join("result.json");
        tokio::fs::write(&input, serde_json::to_vec(&scoped_task).map_err(failure)?)
            .await
            .map_err(failure)?;
        let mut commands = build_supervised_commands(
            &run.binary,
            &run.project_root,
            tasks,
            &run.spawn_env,
            run.plan_id.as_deref(),
            Some(history),
        );
        let (agent, mut command) = commands.pop().ok_or_else(|| failure("missing command"))?;
        let config = crate::agent_process_config::single_provider_config(self.provider.clone());
        command
            .env(
                crate::agent_process_config::CONFIG_ENV,
                serde_json::to_string(&config).map_err(failure)?,
            )
            .env(supervised_history::ASSIGNMENT_ENV, input)
            .env(supervised_history::RESULT_ENV, &output)
            .env(supervised_history::SEED_LEN_ENV, seed.initial_seed_len.to_string());
        if cancel.is_cancelled() {
            return Err(OrchestratorError::Cancelled);
        }
        let config = run.config.clone().with_whiteboard_subscription(
            agent.clone(),
            vec![concerto_sessions::whiteboard::WhiteboardKind::Decision],
        );
        let mut supervisor = Supervisor::new(config)
            .with_services(run.services.clone())
            .with_assignment(self.allowed.clone(), mailbox);
        if let Err(error) = supervisor.spawn_agent(&mut command, &agent) {
            crate::bypass_decision::record_decision_row(
                None,
                Some(&run.services.whiteboard_pool),
                task.session_id,
                "supervisor-agent-start-failed",
                &format!("agent-process '{agent}' failed to start: {error}"),
            )
            .await;
            return Err(failure(error));
        }
        let stop = cancel.child_token();
        let summary = {
            let drive = supervisor.run_until(stop.clone(), |s| {
                s.agent(&agent).is_some_and(|meta| {
                    matches!(meta.state, AgentState::Completed | AgentState::Failed)
                })
            });
            tokio::pin!(drive);
            tokio::select! {
                summary = &mut drive => summary,
                _ = tokio::time::sleep(SUPERVISED_RUN_BUDGET) => {
                    stop.cancel();
                    drive.await;
                    return Err(failure("worker timed out, inspect effects before retrying"));
                }
            }
        };
        stop.cancel();
        if summary.degraded
            || summary.checkpoint_error.is_some()
            || !summary
                .agents
                .iter()
                .any(|meta| meta.agent_id == agent && meta.state == AgentState::Completed)
        {
            return Err(failure("worker or continuity failed, inspect effects before retrying"));
        }
        read_result(&output, task.id).await
    }
}

async fn read_result(path: &Path, expected: TaskId) -> Result<AssignmentResult, OrchestratorError> {
    use tokio::io::AsyncReadExt;
    const LIMIT: u64 = 2 * 1024 * 1024;
    let file = tokio::fs::File::open(path).await.map_err(failure)?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).await.map_err(failure)?;
    if bytes.len() as u64 > LIMIT {
        return Err(failure("oversized assignment result"));
    }
    let result: AssignmentResult = serde_json::from_slice(&bytes).map_err(failure)?;
    if result.task_id != expected {
        return Err(failure("mismatched task result"));
    }
    Ok(result)
}

#[cfg(test)]
impl<'a> Assignment<'a> {
    pub(super) fn fixture(backend: &'a SupervisedRun, role: AgentId) -> Self {
        Self {
            backend,
            role,
            instructions: String::new(),
            provider: Default::default(),
            allowed: vec![],
            peers: Arc::default(),
        }
    }
}
