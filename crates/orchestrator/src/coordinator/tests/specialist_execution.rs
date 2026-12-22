//! Settlement, checkpoint and same-task continuation regressions.

use super::*;
use crate::agents::execution_state::{continuation, ExecutionState};

#[tokio::test]
async fn strict_verification_refusal_keeps_a_settled_node_actionable_on_continue(
) -> Result<(), Box<dyn std::error::Error>> {
    let (coordinator, mut task, context, mut graph, _ledger, _scope, workspace) =
        obligation_harness(vec![MockExpertAgent::always_succeed(AgentId::new("coder"), "done")]);
    let mut coordinator = coordinator.with_strict_verification_gate(true);
    task.execution_mode = TaskExecutionMode::ACTION_REQUIRED;
    std::fs::write(workspace.path().join("index.html"), "<html><body>produced</body></html>")?;
    let mut node = SubTask::new(task.session_id, AgentId::new("coder"), "Produce index.html");
    node.status = SubTaskStatus::Completed;
    node.completed_at = Some(time::OffsetDateTime::now_utc());
    let id = node.id;
    graph.add_root(node);
    let result = AgentRunResult {
        verification: Vec::new(),
        task_id: id,
        role: AgentId::new("coder"),
        outcome: AgentOutcome::Success,
        summary: "Produced index.html without a check".into(),
        files_modified: vec![camino::Utf8PathBuf::from("index.html")],
        tool_call_count: 1,
        cost_usd: 0.0,
        latency_ms: 0,
        provider: "fixture".into(),
        model: "mock".into(),
        tokens_in: 0,
        tokens_out: 0,
    };
    let objective = task.description.clone();
    let objective_hash = blake3::hash(objective.as_bytes()).to_hex().to_string();
    let (output, _) = coordinator
        .execute_graph(
            task,
            context,
            CancellationToken::new(),
            graph,
            HashMap::from([(id, result)]),
            0.0,
            1,
            vec![camino::Utf8PathBuf::from("index.html")],
            Vec::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            objective,
            objective_hash,
            Vec::new(),
            None,
            None,
            None,
        )
        .await?;
    assert_eq!(output.completion_status, concerto_core::types::AgentCompletionStatus::Partial);
    assert!(output.final_message.contains("Canonical verification gate"));
    let json =
        output.checkpoint_json.ok_or_else(|| std::io::Error::other("missing repair checkpoint"))?;
    let checkpoint = checkpoint::GraphCheckpoint::from_json(&json)?;
    let graph = checkpoint::restore_graph(&checkpoint)?;
    assert_eq!(graph.get(&id).map(|node| node.status), Some(SubTaskStatus::NeedsRevision));
    let held = checkpoint
        .completed_results
        .get(&id)
        .ok_or_else(|| std::io::Error::other("missing held result"))?;
    assert!(crate::agents::execution_state::unfinished(&held.outcome));
    assert_eq!(held.files_modified, vec![camino::Utf8PathBuf::from("index.html")]);
    Ok(())
}

#[derive(Default)]
struct ContinuingAgent {
    dispatches: std::sync::Mutex<Vec<(SubTask, AgentContext)>>,
}

#[async_trait::async_trait]
impl ExpertAgent for ContinuingAgent {
    fn id(&self) -> AgentId {
        AgentId::new("coder")
    }

    fn stage(&self) -> Option<AgentStage> {
        Some(AgentStage::new("implement"))
    }

    fn capabilities(&self) -> concerto_core::types::CapabilitySet {
        concerto_core::types::CapabilitySet::default()
    }

    async fn run(
        &self,
        task: &SubTask,
        context: AgentContext,
        _model: &str,
        _cancel: CancellationToken,
    ) -> Result<AgentRunResult, OrchestratorError> {
        let mut dispatches = self.dispatches.lock().unwrap();
        dispatches.push((task.clone(), context));
        let mut progress = ExecutionState::default();
        progress.begin_turn();
        progress.succeeded("write-a", "write_file", &serde_json::json!({"path": "a.rs"}));
        if dispatches.len() > 1 {
            progress.final_answer();
        }
        Ok(AgentRunResult {
            verification: Vec::new(),
            task_id: task.id,
            role: task.role.clone(),
            outcome: progress.outcome(task, "retained a.rs"),
            summary: "retained a.rs".into(),
            files_modified: vec![camino::Utf8PathBuf::from("a.rs")],
            tool_call_count: 1,
            cost_usd: 0.01,
            latency_ms: 0,
            provider: "mock".into(),
            model: "mock".into(),
            tokens_in: 10,
            tokens_out: 10,
        })
    }
}

fn install_continuing_agent(coordinator: &mut CoordinatorAgent) -> Arc<ContinuingAgent> {
    let agent = Arc::new(ContinuingAgent::default());
    let rebuild = agent.clone();
    let mut registry = AgentRegistry::new();
    registry.register_with_factory(
        AgentId::new("coder"),
        agent.clone(),
        Arc::new(move |_provider| rebuild.clone()),
    );
    coordinator.registry = Arc::new(registry);
    // The runner shares the old registry unless rebuilt with the same roster.
    coordinator.runner = AgentRunner::new(
        coordinator.registry.clone(),
        coordinator.bus.clone(),
        coordinator.spend_tracker.clone(),
    );
    agent
}

#[tokio::test]
async fn unfinished_execution_continues_same_node_and_retains_dependency_position() {
    let (mut coordinator, task, context, mut graph, mut ledger, mut scope, _workspace) =
        obligation_harness(vec![MockExpertAgent::always_succeed(AgentId::new("coder"), "done")]);
    let agent = install_continuing_agent(&mut coordinator);
    let declared = declare_for_test(
        &mut coordinator,
        &task,
        &context,
        &mut graph,
        &mut ledger,
        &mut scope,
        &serde_json::json!({"obligations": [
            {"agent_id": "coder", "task": "repair"},
            {"agent_id": "coder", "task": "dependent", "after": [0]}
        ]}),
    )
    .await;
    let raw = declared["obligations"][0]["task_id"].as_str().unwrap();
    let id = Ulid::from_string(raw).map(TaskId).unwrap();
    let dependent_raw = declared["obligations"][1]["task_id"].as_str().unwrap();
    let dependent_id = Ulid::from_string(dependent_raw).map(TaskId).unwrap();
    let args = serde_json::json!({"agent_id": "coder", "task": "repair", "task_id": raw});
    let mut state = DispatchSessionState::default();
    let held = coordinator
        .handle_call_specialist(
            &mut graph,
            &task,
            &context,
            &CancellationToken::new(),
            &mut scope,
            &mut ledger,
            &mut state,
            None,
            &args,
        )
        .await;
    assert_eq!(held["outcome"], "needs_revision", "{held:?}");
    assert_eq!(held["continuation"]["task_id"], raw);
    assert_eq!(graph.get(&id).unwrap().status, SubTaskStatus::NeedsRevision);
    assert!(graph.get(&id).unwrap().completed_at.is_none());
    assert_eq!(graph.blocked_on(&dependent_id), vec![id]);
    assert!(test_ledger_for(&coordinator, &graph).has_open_implementation());
    let premature = coordinator.handle_call_specialist(
        &mut graph, &task, &context, &CancellationToken::new(), &mut scope,
        &mut ledger, &mut state, None,
        &serde_json::json!({"agent_id": "coder", "task": "dependent", "task_id": dependent_raw}),
    ).await;
    assert_eq!(premature["error"], "decision_not_ready", "{premature:?}");
    assert_eq!(agent.dispatches.lock().unwrap().len(), 1);

    // Existing checkpoint rows preserve the held status and structured result.
    let checkpoint = checkpoint::build_checkpoint(
        &scope,
        checkpoint::CheckpointStage::Executing,
        None,
        &context.working_memory,
        &graph,
        &ledger.completed_results,
        ledger.total_cost,
        ledger.total_tool_calls,
        &ledger.provider_metrics,
        &ledger.all_files,
        &HashMap::new(),
        &ledger.subtask_attempts,
        &HashMap::new(),
        &checkpoint::CheckpointContext::default(),
    );
    let json = serde_json::to_string(&checkpoint).unwrap();
    let loaded = checkpoint::GraphCheckpoint::from_json(&json).unwrap();
    graph = checkpoint::restore_graph(&loaded).unwrap();
    ledger.completed_results = loaded.completed_results;
    assert_eq!(graph.get(&id).unwrap().status, SubTaskStatus::NeedsRevision);
    let AgentOutcome::NeedsRevision { reason } = &ledger.completed_results[&id].outcome else {
        panic!("unfinished result survives checkpoint restoration");
    };
    assert_eq!(continuation(reason).unwrap().successful_calls[0].call_id, "write-a");

    let finished = coordinator
        .handle_call_specialist(
            &mut graph,
            &task,
            &context,
            &CancellationToken::new(),
            &mut scope,
            &mut ledger,
            &mut state,
            None,
            &args,
        )
        .await;
    assert_eq!(finished["outcome"], "success", "{finished:?}");
    assert_eq!(graph.len(), 2, "continuation creates no duplicate node");
    assert_eq!(graph.get(&id).unwrap().status, SubTaskStatus::Completed);
    assert!(graph.blocked_on(&dependent_id).is_empty());
    assert_eq!(ledger.total_tool_calls, 2);
    let dispatches = agent.dispatches.lock().unwrap();
    let (continued_task, continued_context) = &dispatches[1];
    assert_eq!(continued_task.id, id);
    assert!(continued_task.parent_id.is_none());
    assert!(continued_task.dependencies.is_empty(), "no synthetic self-dependency");
    assert_eq!(continued_context.previous_results.len(), 1);
    assert_eq!(continued_context.previous_results[0].task_id, id);
    assert!(matches!(
        continued_context.previous_results[0].outcome,
        AgentOutcome::NeedsRevision { .. }
    ));
}

#[tokio::test]
async fn unfinished_owner_can_be_retargeted_without_releasing_or_duplicating_work() {
    let (mut coordinator, task, context, mut graph, mut ledger, mut scope, _workspace) =
        obligation_harness(vec![
            MockExpertAgent::always_succeed(AgentId::new("coder"), "done"),
            MockExpertAgent::always_succeed(AgentId::new("validator"), "verified"),
        ]);
    let declared = declare_for_test(
        &mut coordinator,
        &task,
        &context,
        &mut graph,
        &mut ledger,
        &mut scope,
        &serde_json::json!({"obligations": [{"agent_id": "coder", "task": "repair"}]}),
    )
    .await;
    let raw = declared["obligations"][0]["task_id"].as_str().unwrap();
    let id = Ulid::from_string(raw).map(TaskId).unwrap();
    graph.get_mut(&id).unwrap().status = SubTaskStatus::NeedsRevision;
    let updated = coordinator.handle_update_obligations(
        &mut graph, &task, &context, &CancellationToken::new(), &mut scope, &mut ledger,
        &serde_json::json!({"task_id": raw, "agent_id": "validator", "task": "inspect retained work"}),
    ).await;
    assert_eq!(updated["status"], "updated", "{updated:?}");
    assert_eq!(graph.get(&id).unwrap().status, SubTaskStatus::NeedsRevision);
    assert_eq!(graph.get(&id).unwrap().role, AgentId::new("validator"));
    assert_eq!(graph.len(), 1);
}

#[tokio::test]
async fn completed_review_recommendation_still_settles_the_review_node() {
    let (mut coordinator, task, context, mut graph, mut ledger, mut scope, _workspace) =
        obligation_harness(vec![MockExpertAgent::always_revise(
            AgentId::new("reviewer"),
            "fix tests",
        )]);
    let result = coordinator
        .handle_call_specialist(
            &mut graph,
            &task,
            &context,
            &CancellationToken::new(),
            &mut scope,
            &mut ledger,
            &mut DispatchSessionState::default(),
            None,
            &serde_json::json!({"agent_id": "reviewer", "task": "Review the changes"}),
        )
        .await;
    assert_eq!(result["outcome"], "needs_revision", "{result:?}");
    assert!(result.get("continuation").is_none());
    assert!(graph.all_completed(), "a completed review recommendation is not unfinished execution");
}

#[tokio::test]
async fn closing_prose_cannot_complete_a_run_with_unfinished_specialist_execution() {
    let bus = EventBus::new(256);
    let mut coordinator = coordinator_with_turns(
        bus,
        Arc::new(AgentRegistry::from_mocks(vec![MockExpertAgent::always_succeed(
            AgentId::new("coder"),
            "done",
        )])),
        vec![
            CoordinatorTurn::Calls(vec![call_specialist("coder", "Repair the fixture")]),
            CoordinatorTurn::Text("The change is done.".into()),
        ],
    );
    let agent = install_continuing_agent(&mut coordinator);
    let session_id = Ulid::new();
    let workspace = tempfile::tempdir().unwrap();
    let context = AgentContext::new(concerto_core::types::SessionContext::new(
        session_id,
        workspace.path().to_path_buf(),
    ));
    let output = coordinator
        .run(
            AgentTask::new_coordinator_decides(session_id, "Repair the fixture"),
            context,
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(output.completion_status, concerto_core::types::AgentCompletionStatus::Partial);
    let checkpoint_json = output.checkpoint_json.as_deref().unwrap();
    let saved = checkpoint::GraphCheckpoint::from_json(checkpoint_json).unwrap();
    let restored = checkpoint::restore_graph(&saved).unwrap();
    assert!(!restored.all_completed());
    assert!(restored.all_tasks().iter().any(|node| node.status == SubTaskStatus::NeedsRevision));

    let held = restored
        .all_tasks()
        .into_iter()
        .find(|node| node.status == SubTaskStatus::NeedsRevision)
        .unwrap();
    let resume_call =
        call_specialist_for("coder", "Continue the fixture repair", &held.id.to_string());
    coordinator.planning_provider = Arc::new(TurnProvider::new(vec![
        CoordinatorTurn::Calls(vec![resume_call]),
        CoordinatorTurn::Text("The remaining work is finished.".into()),
    ]));
    let resumed_context = AgentContext::new(concerto_core::types::SessionContext::new(
        session_id,
        workspace.path().to_path_buf(),
    ));
    let resumed = coordinator
        .run(
            AgentTask::new_coordinator_decides(session_id, "continue"),
            resumed_context,
            CancellationToken::new(),
            output.checkpoint_json,
        )
        .await
        .unwrap();
    assert_eq!(resumed.tool_call_count, 2, "resume adds one dispatch to retained progress");
    let coder_usage = |metrics: &[ProviderMetrics]| {
        metrics
            .iter()
            .filter(|m| m.agent_id.as_deref() == Some("coder"))
            .map(|m| m.tokens_in)
            .sum::<u64>()
    };
    assert_eq!(coder_usage(&saved.provider_metrics), 10, "checkpoint lost first attempt");
    assert_eq!(coder_usage(&resumed.provider_metrics), 10, "only bill the new attempt");
    assert_eq!(
        coder_usage(coordinator.settled_metrics()),
        10,
        "error mirror also excludes prior usage"
    );
    let dispatches = agent.dispatches.lock().unwrap();
    assert_eq!(dispatches.len(), 2, "Continue returns to the Coordinator's decision loop");
    assert_eq!(dispatches[1].0.id, held.id, "resume continues the same task");
    assert_eq!(dispatches[1].1.previous_results[0].task_id, held.id);
    assert!(dispatches[1].0.dependencies.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn collaboration_strict_gate_requires_distinct_review_and_current_test_evidence(
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::verify::{VerifierService, VerifyRequest, VerifySelector};
    use concerto_core::types::AgentCompletionStatus;
    for (verdict, stale, expected) in [
        ("Pass", false, AgentCompletionStatus::Completed),
        ("Fail", false, AgentCompletionStatus::Partial),
        ("Pass", true, AgentCompletionStatus::Partial),
    ] {
        let workspace = tempfile::tempdir()?;
        let root = workspace.path();
        std::fs::write(root.join("Makefile"), "test:\n\t@test -s library.rs\n")?;
        std::fs::write(root.join("library.rs"), "pub fn library() {}")?;
        let service = Arc::new(VerifierService::new(
            root.to_path_buf(),
            concerto_eval::EvalEngine::new(root),
        ));
        let cancel = CancellationToken::new();
        let request =
            VerifyRequest { selector: VerifySelector::ProjectTests, ..VerifyRequest::project() };
        let mut validator = ok_result("validator", "checked")?;
        validator.verification = service
            .verify(&request, &cancel)
            .await
            .map_err(|e| std::io::Error::other(format!("{e:?}")))?;
        for record in &mut validator.verification {
            record.evidence_ids.push("fixture-test-invocation".into());
        }
        assert_eq!(
            service.check_ledger(&validator.verification, &cancel).await.fresh,
            1,
            "{:?}",
            validator.verification
        );
        if stale {
            std::fs::write(root.join("library.rs"), "pub fn library() -> bool { false }")?;
        }
        let reviewer = MockExpertAgent::always_succeed(
            AgentId::new("reviewer"),
            &serde_json::json!({"verdict":verdict}).to_string(),
        );
        let review_runs = reviewer.call_count_handle();
        let validator = MockExpertAgent::sequence(AgentId::new("validator"), vec![Ok(validator)]);
        let test_runs = validator.call_count_handle();
        let registry = AgentRegistry::from_mocks(vec![
            reviewer,
            validator,
            MockExpertAgent::always_fail(AgentId::new("coder"), "do not replay the author"),
        ])
        .with_verifier_service(service);
        let mut coordinator = coordinator_for_ladder_with(
            EventBus::new(256),
            Arc::new(registry),
            Default::default(),
            Arc::new(MockProvider::default()),
            None,
        )
        .with_strict_verification_gate(true);
        let session = Ulid::new();
        let (mut graph, id) = single_pending_graph(session, "coder");
        graph.mark_done(&id);
        let mut result = ok_result("coder", "produced")?;
        result.task_id = id;
        result.files_modified = vec!["library.rs".into()];
        let task = AgentTask::new_coordinator_decides(session, "deliver library.rs");
        let context = AgentContext::new(concerto_core::types::SessionContext::new(
            session,
            root.to_path_buf(),
        ));
        let (output, _) = coordinator
            .execute_graph(
                task,
                context,
                cancel,
                graph,
                HashMap::from([(id, result)]),
                0.0,
                1,
                vec!["library.rs".into()],
                vec![],
                HashMap::new(),
                HashMap::new(),
                HashMap::new(),
                vec![],
                "deliver library.rs".into(),
                "fixture".into(),
                vec![],
                None,
                None,
                None,
            )
            .await?;
        assert_eq!(review_runs.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(test_runs.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(output.completion_status, expected, "{}", output.final_message);
    }
    Ok(())
}

#[tokio::test]
async fn collaboration_explicit_roots_and_compatible_owner_selection_keep_fan_in() {
    let peer = MockExpertAgent::always_succeed(AgentId::new("other"), "ok")
        .with_stage(Some(AgentStage::new("research")));
    let (mut coordinator, task, context, mut graph, mut ledger, mut scope, _workspace) =
        obligation_harness(vec![
            peer,
            MockExpertAgent::always_succeed(AgentId::new("researcher"), "ok"),
            MockExpertAgent::always_succeed(AgentId::new("reviewer"), "ok"),
        ]);
    let declared = declare_for_test(
        &mut coordinator,
        &task,
        &context,
        &mut graph,
        &mut ledger,
        &mut scope,
        &serde_json::json!({"schedule":true,"obligations":[
            {"agent_id":"researcher","task":"inspect api"},
            {"agent_id":"researcher","task":"inspect tests","after":[],"flexible_owner":true},
            {"agent_id":"reviewer","task":"compare findings","after":[0,1]}
        ]}),
    )
    .await;
    assert_eq!(declared["status"], "scheduled", "{declared}");
    assert_eq!(declared["obligations"][1]["agent_id"], "other");
    assert_eq!(graph.ready_tasks().len(), 2);
    let ids: Vec<_> = graph.ready_tasks().iter().map(|node| node.id).collect();
    graph.mark_done(&ids[0]);
    assert_eq!(graph.ready_tasks().len(), 1);
    graph.mark_done(&ids[1]);
    assert_eq!(graph.ready_tasks()[0].role.as_str(), "reviewer");
}

#[tokio::test]
async fn collaboration_invalid_edges_and_repeated_jobs_are_atomic() {
    let (mut coordinator, task, context, mut graph, mut ledger, mut scope, _workspace) =
        obligation_harness(vec![MockExpertAgent::always_succeed(AgentId::new("coder"), "ok")]);
    for edge in [serde_json::json!([-1]), serde_json::json!(true), serde_json::json!(["0"])] {
        let reply = declare_for_test(
            &mut coordinator,
            &task,
            &context,
            &mut graph,
            &mut ledger,
            &mut scope,
            &serde_json::json!({"obligations":[{"agent_id":"coder","task":"fix","after":edge}]}),
        )
        .await;
        assert_eq!(reply["error"], "invalid_arguments");
    }
    let invalid_paths = declare_for_test(
        &mut coordinator,
        &task,
        &context,
        &mut graph,
        &mut ledger,
        &mut scope,
        &serde_json::json!({"schedule":true,"obligations":[
            {"agent_id":"coder","task":"fix","expected_artifacts":["src/lib.rs",false]}
        ]}),
    )
    .await;
    assert_eq!(invalid_paths["error"], "invalid_arguments");
    let reply = declare_for_test(
        &mut coordinator,
        &task,
        &context,
        &mut graph,
        &mut ledger,
        &mut scope,
        &serde_json::json!({"obligations":[
            {"agent_id":"coder","task":"fix","expected_artifacts":["a","b"]},
            {"agent_id":"coder","task":"fix ","expected_artifacts":["b","a"]}
        ]}),
    )
    .await;
    assert_eq!(reply["error"], "duplicate_obligation");
    assert!(graph.is_empty());
    assert!(ledger.action_ledger.is_empty());
}

#[tokio::test]
async fn collaboration_graph_denies_unwired_dispatch_before_specialist_runs() {
    let bus = EventBus::new(128);
    let agent = MockExpertAgent::always_succeed(AgentId::new("researcher"), "must not run");
    let count = agent.call_count_handle();
    let mut coordinator = coordinator_for_ladder(
        bus.clone(),
        vec![agent],
        Default::default(),
        Arc::new(MockProvider::default()),
    );
    coordinator.policy = None;
    let session = Ulid::new();
    let (graph, _) = single_pending_graph(session, "researcher");
    let (output, _) =
        run_graph_for_test(&mut coordinator, bus, graph, session, HashMap::new()).await;
    assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(output.completion_status, concerto_core::types::AgentCompletionStatus::Partial);
    assert!(output.final_message.contains("Policy did not authorize"));
}
