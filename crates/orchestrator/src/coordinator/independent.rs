//! Strict multi-agent completion. A run that changed files needs a fresh,
//! attributed review and an independent test run after the writers settle.
use super::*;
use concerto_core::types::{ReviewReport, ReviewVerdict, Severity};

const REVIEW: &str = "independent-review";
const CHECK: &str = "independent-verification";

pub(super) fn is_check(ledger: &[checkpoint::CheckpointAction], id: TaskId) -> bool {
    ledger.iter().any(|a| a.task_id == Some(id) && matches!(a.kind.as_str(), REVIEW | CHECK))
}

pub(super) fn required(strict: bool, task: &AgentTask) -> bool {
    strict
        && matches!(
            task.execution_mode,
            TaskExecutionMode::ActionRequired { require_verification: true, .. }
        )
}

fn approved(result: &AgentRunResult) -> bool {
    serde_json::from_str::<ReviewReport>(&result.summary).is_ok_and(|report| {
        report.verdict == ReviewVerdict::Pass
            && !report
                .issues
                .iter()
                .any(|issue| matches!(issue.severity, Severity::Critical | Severity::Major))
    })
}

async fn generation(context: &AgentContext, cancel: &CancellationToken) -> Option<String> {
    let root = context.session.project_dir.clone();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || crate::verify::capture_base_generation(&root, &cancel))
        .await
        .ok()
        .filter(|value| !value.is_empty())
}

struct Pair {
    reviewer: AgentId,
    validator: AgentId,
}

fn select(coordinator: &CoordinatorAgent, writers: &HashSet<AgentId>) -> Option<Pair> {
    let candidates = |kind, legacy| {
        let tag = kind_stage_tag(coordinator.blueprint_facade.as_ref(), kind, legacy);
        coordinator
            .registry
            .takeover_candidates(&AgentStage::new(tag), &AgentId::new("coordinator"))
            .into_iter()
            .filter(|id| !writers.contains(id) && !coordinator.may_write(id))
    };
    for reviewer in candidates(StageKind::Review, AgentStage::REVIEW) {
        if let Some(validator) =
            candidates(StageKind::Acceptance, AgentStage::VALIDATE).find(|id| *id != reviewer)
        {
            return Some(Pair { reviewer, validator });
        }
    }
    None
}

pub(super) struct Checks {
    generation: Option<String>,
    review: TaskId,
    validation: TaskId,
    pair: Pair,
}

impl Checks {
    pub(super) async fn schedule(
        coordinator: &CoordinatorAgent,
        context: &AgentContext,
        graph: &mut TaskGraph,
        results: &HashMap<TaskId, AgentRunResult>,
        ledger: &mut Vec<checkpoint::CheckpointAction>,
        cancel: &CancellationToken,
    ) -> Option<Self> {
        let mut writers = HashSet::new();
        let mut dependencies = Vec::new();
        for (id, result) in results {
            let Some(node) = graph.get(id) else { continue };
            if !result.files_modified.is_empty() || coordinator.may_write(&node.role) {
                writers.insert(node.role.clone());
                writers.insert(result.role.clone());
                dependencies.push(*id);
            }
        }
        dependencies.sort_by_key(ToString::to_string);
        let pair = select(coordinator, &writers)?;
        let generation = generation(context, cancel).await;
        let mut enqueue = |kind: &str, role: &AgentId, description: &str| {
            let mut node = SubTask::new(context.session.session_id, role.clone(), description);
            node.dependencies.clone_from(&dependencies);
            let id = node.id;
            graph.add_root(node);
            for dependency in &dependencies {
                // Both endpoints are graph nodes at this point.
                graph.add_dependency(id, *dependency, Dependency::MustFinishBefore).ok()?;
            }
            ledger.push(checkpoint::CheckpointAction {
                kind: kind.to_owned(),
                task_id: Some(id),
                timestamp: time::OffsetDateTime::now_utc(),
                evidence: None,
            });
            Some(id)
        };
        let review = enqueue(REVIEW, &pair.reviewer,
            "Independently inspect the final changes against the original objective and prior findings. Read changed files. Submit a structured review verdict. Do not modify files.")?;
        let validation = enqueue(CHECK, &pair.validator,
            "Independently run project tests against the final changes. Report failing or missing checks. Do not edit sources.")?;
        Some(Self { generation, review, validation, pair })
    }

    pub(super) async fn refusal(
        &self,
        coordinator: &CoordinatorAgent,
        context: &AgentContext,
        results: &HashMap<TaskId, AgentRunResult>,
        cancel: &CancellationToken,
    ) -> Option<String> {
        for (id, role) in
            [(self.review, &self.pair.reviewer), (self.validation, &self.pair.validator)]
        {
            let Some(result) = results.get(&id) else {
                return Some(format!("Missing independent result from {role}."));
            };
            if result.role != *role
                || !result.files_modified.is_empty()
                || !matches!(result.outcome, AgentOutcome::Success)
            {
                return Some(format!(
                    "Independent check by {role} did not pass. {}",
                    result.summary.chars().take(1200).collect::<String>()
                ));
            }
            if id == self.review {
                if !approved(result) {
                    return Some("Independent review needs a structured Pass with no major or critical findings.".into());
                }
            } else {
                let tests = result
                    .verification
                    .iter()
                    .filter(|record| {
                        record.verifier == crate::verify::EVAL_HARNESS_VERIFIER
                            && record.detail.as_ref().is_some_and(|detail| detail.passed)
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                let fresh = match coordinator.registry.verifier_service() {
                    Some(service) => service.check_ledger(&tests, cancel).await.fresh,
                    None => 0,
                };
                if fresh == 0
                    || crate::agents::generic::verification::has_failure(&result.verification)
                {
                    return Some(
                        "The independent validator supplied no fresh passing test evidence.".into(),
                    );
                }
            }
        }
        if self.generation.is_none() || self.generation != generation(context, cancel).await {
            return Some(
                "Workspace changed during independent checks or could not be read.".into(),
            );
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_structured_pass_without_material_objections_counts() {
        let mut result =
            failed_attempt_result(TaskId::new(), AgentId::new("review"), "pending".into());
        for (summary, expected) in [
            ("looks good", false),
            (r#"{"verdict":"Fail"}"#, false),
            (
                r#"{"verdict":"Pass","issues":[{"severity":"Major","description":"lost data"}]}"#,
                false,
            ),
            (r#"{"verdict":"Pass"}"#, true),
        ] {
            result.summary = summary.into();
            assert_eq!(approved(&result), expected);
        }
    }
}
