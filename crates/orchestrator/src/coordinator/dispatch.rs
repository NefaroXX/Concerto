//! Run-local ownership. The graph and artifact declarations survive restart.
//! Reservations only exist while a worker can still act. The write gate
//! continues to authorize actual effects, including undeclared writes.
use super::*;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use tokio::task::{Id, JoinSet};

type Outcome = Result<AgentRunResult, OrchestratorError>;

#[derive(Default)]
pub(super) struct Workers {
    jobs: JoinSet<(String, Outcome)>,
    active: HashMap<Id, (ReadyTask, Claim)>,
}

pub(super) struct Claim {
    owner: AgentId,
    // None is read-only. An empty write set reserves the whole workspace.
    writes: Option<Vec<PathBuf>>,
}

fn resource(root: &Path, path: &Path) -> Option<PathBuf> {
    let relative = if path.is_absolute() { path.strip_prefix(root).ok()? } else { path };
    let mut key = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::CurDir => (),
            Component::Normal(part) => {
                key.push(part);
                // A symlink can alias another reservation, including through
                // an ancestor of a file that does not yet exist.
                match root.join(&key).symlink_metadata() {
                    Ok(meta) if meta.is_symlink() => return None,
                    Err(err) if err.kind() != std::io::ErrorKind::NotFound => return None,
                    _ => (),
                }
            }
            _ => return None,
        }
    }
    // Conservatively coalesce case variants on case-insensitive volumes.
    Some(PathBuf::from(key.to_str()?.to_lowercase()))
}

impl Claim {
    pub(super) fn new(
        owner: AgentId,
        writer: bool,
        root: &Path,
        paths: &[camino::Utf8PathBuf],
    ) -> Self {
        let writes = writer.then(|| {
            paths
                .iter()
                .map(|path| resource(root, path.as_std_path()))
                .collect::<Option<Vec<_>>>()
                .unwrap_or_default()
        });
        Self { owner, writes }
    }

    fn conflicts(&self, other: &Self) -> bool {
        // One canonical history stream per specialist.
        if self.owner == other.owner
            || self.owner.as_str() == "coordinator"
            || other.owner.as_str() == "coordinator"
        {
            return true;
        }
        match (&self.writes, &other.writes) {
            (Some(a), Some(b)) => {
                a.is_empty()
                    || b.is_empty()
                    || a.iter().any(|x| b.iter().any(|y| x.starts_with(y) || y.starts_with(x)))
            }
            _ => false,
        }
    }
}

impl Workers {
    pub(super) fn len(&self) -> usize {
        self.active.len()
    }
    pub(super) fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    pub(super) fn available(&self, claim: &Claim) -> bool {
        self.active.values().all(|(_, other)| !claim.conflicts(other))
    }

    pub(super) fn start(
        &mut self,
        ready: ReadyTask,
        claim: Claim,
        job: impl Future<Output = (String, Outcome)> + Send + 'static,
    ) {
        let id = self.jobs.spawn(job).id();
        self.active.insert(id, (ready, claim));
    }

    pub(super) async fn settle(
        &mut self,
    ) -> Result<(ReadyTask, String, Outcome), OrchestratorError> {
        let (id, (model, result)) = match self.jobs.join_next_with_id().await {
            Some(Ok(done)) => done,
            Some(Err(error)) => (
                error.id(),
                (
                    String::new(),
                    Err(OrchestratorError::Unrecoverable {
                        message: format!("specialist worker stopped unexpectedly: {error}"),
                    }),
                ),
            ),
            None => {
                return Err(OrchestratorError::InvalidTaskGraph {
                    reason: "no active specialist".into(),
                })
            }
        };
        let (ready, _) =
            self.active.remove(&id).ok_or_else(|| OrchestratorError::InvalidTaskGraph {
                reason: "specialist settled without a task owner".into(),
            })?;
        Ok((ready, model, result))
    }
}

impl CoordinatorAgent {
    pub(super) fn may_write(&self, role: &AgentId) -> bool {
        let Some(cfg) = self.registry.config(role) else {
            return self.role_in_kind_stage(role, StageKind::Execution, AgentStage::is_implement);
        };
        let caps = self
            .blueprint_facade
            .as_ref()
            .map(|f| f.effective_capabilities_for(cfg, role))
            .unwrap_or_else(|| cfg.capabilities.effective());
        caps.fs_write || caps.shell || caps.git
    }

    pub(super) async fn start_worker(
        &self,
        workers: &mut Workers,
        ready: ReadyTask,
        claim: Claim,
        mut context: AgentContext,
        cancel: CancellationToken,
    ) {
        let task = ready.subtask.clone();
        let role = ready.role.clone();
        let profile = match self.model_selector.select_for_session(
            &role,
            None,
            task.id,
            Some(task.session_id),
        ) {
            Ok(profile) => profile,
            Err(error) => {
                return workers.start(ready, claim, async move { (String::new(), Err(error)) })
            }
        };
        let model = profile.model_name().to_owned();
        let project_id = context.session.project_id.clone();
        let query = MemoryQuery {
            text: task.description.clone(),
            project_id: project_id.clone(),
            namespace: MemoryNamespace::Project(project_id),
            top_k: 3,
            filters: vec![],
        };
        let memory = self.memory_store.clone();
        let prepare = async move |cancel: CancellationToken| {
            if let Ok(chunks) = memory.retrieve_with_evidence(&query, cancel).await {
                if !chunks.is_empty() {
                    context.retrieved_chunks = chunks;
                }
            }
            context
        };
        if role.as_str() == "coordinator" {
            let result = self
                .run_coordinator_self(&task, prepare(cancel.clone()).await, &profile, cancel)
                .await;
            workers.start(ready, claim, async move { (model, result) });
        } else {
            let runner = self.runner.clone();
            workers.start(ready, claim, async move {
                let context = prepare(cancel.clone()).await;
                (model, runner.run(role, &task, context, &profile, cancel).await)
            });
        }
    }
}

impl CoordinatorAgent {
    /// Graph admission has the same policy identity as immediate delegation.
    /// This includes validation and recovery after checkpoint restore.
    pub(super) async fn permit_graph_dispatch(
        &self,
        task: &SubTask,
        paths: &[camino::Utf8PathBuf],
        cancel: &CancellationToken,
    ) -> bool {
        let Some(policy) = &self.policy else { return false };
        let input = serde_json::json!({"agent_id": task.role.as_str(), "task": task.description,
            "task_id": task.id.to_string(), "expected_artifacts": paths});
        let action = PolicyAction {
            tool_name: CALL_SPECIALIST_TOOL,
            input: &input,
            session_id: task.session_id,
            correlation_id: task.id.0,
            capability_requirements: Default::default(),
            sandbox_profile: None,
            estimated_cost_usd: None,
            command_facts: None,
            orchestrator_authority: true,
            path_facts: None,
        };
        matches!(policy.evaluate(&action, cancel.clone()).await, Ok(PolicyVerdict::Allow))
    }

    fn compatible_owner(&self, owner: &AgentId, candidate: &AgentId) -> bool {
        let contract = |id: &AgentId| {
            self.registry.config(id).map(|cfg| {
                let caps = self
                    .blueprint_facade
                    .as_ref()
                    .map(|f| f.effective_capabilities_for(cfg, id))
                    .unwrap_or_else(|| cfg.capabilities.effective());
                (cfg.output_mode, caps)
            })
        };
        contract(owner) == contract(candidate)
            && self.may_write(owner) == self.may_write(candidate)
            && self.role_in_kind_stage(owner, StageKind::Acceptance, AgentStage::is_validate)
                == self.role_in_kind_stage(
                    candidate,
                    StageKind::Acceptance,
                    AgentStage::is_validate,
                )
    }

    /// Only a coordinator-declared flexible assignment may move. Peers need
    /// configured coverage, equivalent tools and the same output contract.
    pub(super) fn assign_obligations(
        &self,
        graph: &TaskGraph,
        items: &mut [DeclareObligationItem],
        paths: &[Vec<String>],
    ) -> Result<(), serde_json::Value> {
        let mut busy = HashSet::new();
        let mut seen = HashSet::new();
        let mut remember = |owner: &AgentId, text: &str, mut artifacts: Vec<String>| {
            artifacts.sort();
            // Independent opinions from different readers remain distinct.
            let actor = (!self.may_write(owner)).then(|| owner.clone());
            seen.insert((actor, text.trim().to_string(), artifacts))
        };
        let existing = self.expected_artifacts_snapshot();
        for task in graph.all_tasks().into_iter().filter(|t| {
            matches!(
                t.status,
                SubTaskStatus::Declared
                    | SubTaskStatus::Pending
                    | SubTaskStatus::Running
                    | SubTaskStatus::NeedsRevision
            )
        }) {
            busy.insert(task.role.clone());
            remember(
                &task.role,
                &task.description,
                existing.get(&task.id).into_iter().flatten().map(ToString::to_string).collect(),
            );
        }
        for (index, item) in items.iter_mut().enumerate() {
            let owner = AgentId::new(&item.agent_id);
            if !remember(&owner, &item.task, paths[index].clone()) {
                return Err(serde_json::json!({"error":"duplicate_obligation","index":index,
                    "message":"An equivalent open assignment already exists. Update or continue it instead."}));
            }
            if item.flexible_owner && busy.contains(&owner) {
                if let Some(peer) = self.stage_of(&owner).and_then(|stage| {
                    self.registry
                        .takeover_candidates(&stage, &owner)
                        .into_iter()
                        .find(|peer| !busy.contains(peer) && self.compatible_owner(&owner, peer))
                }) {
                    item.agent_id = peer.to_string();
                }
            }
            busy.insert(AgentId::new(&item.agent_id));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservations_cover_owner_ancestors_and_uncertain_paths() {
        let root = std::env::current_dir().unwrap();
        let claim =
            |id: &str, path: &str| Claim::new(AgentId::new(id), true, &root, &[path.into()]);
        let first = claim("one", "./src/lib.rs");
        assert!(first.conflicts(&claim("one", "other")));
        assert!(first.conflicts(&claim("two", "src")));
        assert!(first.conflicts(&claim("two", "src/./lib.rs")));
        assert!(first.conflicts(&claim("two", root.join("src/lib.rs").to_str().unwrap())));
        assert!(first.conflicts(&claim("two", "other/../src/lib.rs")));
        assert!(first.conflicts(&Claim::new(AgentId::new("two"), true, &root, &[])));
        assert!(!first.conflicts(&claim("two", "src/lib.rs.bak")));
        assert!(!first.conflicts(&Claim::new(AgentId::new("reader"), false, &root, &[])));
    }
}
