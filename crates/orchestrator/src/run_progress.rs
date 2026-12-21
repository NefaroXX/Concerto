//! Per-invocation evidence for a caller that can lose the final AgentOutput.
//! Capture facts at their source. Polling the project's active session would
//! mix concurrent callers, and an event subscriber can drop records.

use std::sync::{Arc, Mutex, MutexGuard};

use camino::Utf8PathBuf;
use concerto_core::ids::Ulid;
use concerto_core::recording::RecordingIntegrity;
use concerto_core::types::{
    AgentOutput, ProviderMetrics, ToolExecutionSummary, VerificationOutcome, VerificationSummary,
};

/// Public check metadata. Do not serialize verifier output, captured test
/// logs, absolute project roots or raw harness arguments in automation JSON.
#[derive(Clone, Debug, serde::Serialize)]
pub struct VerificationCheck {
    pub verifier: String,
    pub command: String,
    pub path: Option<Utf8PathBuf>,
    pub outcome: Option<VerificationOutcome>,
    pub inconsistent: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<u64>,
    pub incomplete: Option<bool>,
}

impl From<&VerificationSummary> for VerificationCheck {
    fn from(check: &VerificationSummary) -> Self {
        Self {
            verifier: check.verifier.clone(),
            command: check.command.clone(),
            path: check.path.is_relative().then(|| check.path.clone()),
            // A legacy display flag cannot establish a typed pass.
            outcome: check.outcome,
            inconsistent: check.computed_inconsistent(),
            exit_code: check.exit_code,
            duration_ms: check.duration_ms,
            incomplete: check.detail.as_ref().map(|result| result.incomplete),
        }
    }
}

/// Facts observed for this invocation only. A missing session means startup
/// never returned one. Cancellation can leave an in-flight effect unknown.
#[derive(Clone, Debug, Default)]
pub struct RunEvidence {
    pub session_id: Option<Ulid>,
    pub attachments: Vec<crate::attachments::AttachmentInfo>,
    pub files_modified: Vec<Utf8PathBuf>,
    pub tool_call_count: u32,
    pub tool_events: Vec<ToolExecutionSummary>,
    /// None until a verification snapshot is available. An empty snapshot
    /// means the returned output contained no checks.
    pub verification: Option<Vec<VerificationCheck>>,
    pub provider_metrics: Vec<ProviderMetrics>,
    pub recording_integrity: Option<RecordingIntegrity>,
}

impl From<AgentOutput> for RunEvidence {
    fn from(output: AgentOutput) -> Self {
        Self {
            session_id: Some(output.session_id),
            attachments: Vec::new(),
            files_modified: output.files_modified,
            tool_call_count: output.tool_call_count,
            tool_events: output.tool_events,
            verification: Some(output.verification.iter().map(VerificationCheck::from).collect()),
            provider_metrics: output.provider_metrics,
            recording_integrity: output.recording_integrity,
        }
    }
}

/// Owned by one caller. Each invocation replaces the backing state before
/// validation, so an early rejection cannot inherit an earlier run's ID.
#[derive(Default)]
pub struct RunProgress(Arc<Mutex<RunEvidence>>);

impl RunProgress {
    pub(crate) fn begin(&mut self) -> RunObserver {
        *self = Self::default();
        RunObserver(self.0.clone())
    }

    /// Metadata for every selection admitted to the current request.
    pub fn attachments(&self) -> Vec<crate::attachments::AttachmentInfo> {
        self.0.lock().unwrap_or_else(|error| error.into_inner()).attachments.clone()
    }

    /// Read after the invocation returns or its future has been dropped.
    pub fn into_evidence(self) -> RunEvidence {
        let mut evidence = self.0.lock().unwrap_or_else(|error| error.into_inner());
        std::mem::take(&mut *evidence)
    }
}

#[derive(Clone)]
pub(crate) struct RunObserver(Arc<Mutex<RunEvidence>>);

impl RunObserver {
    fn state(&self) -> MutexGuard<'_, RunEvidence> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(crate) fn started(&self, session_id: Ulid) {
        self.state().session_id = Some(session_id);
    }

    pub(crate) fn attachments(&self, files: Vec<crate::attachments::AttachmentInfo>) {
        self.state().attachments = files;
    }

    pub(crate) fn usage(&self, metrics: &[ProviderMetrics]) {
        // Metrics contain the cumulative settled usage. Replacing them
        // avoids double counting at settlement or across continuation rounds.
        self.state().provider_metrics = metrics.to_vec();
    }

    pub(crate) fn verification(&self, checks: &[VerificationSummary]) {
        let checks = checks.iter().map(VerificationCheck::from).collect();
        self.state().verification = Some(checks);
    }

    pub(crate) fn recording(&self, health: RecordingIntegrity) {
        self.state().recording_integrity = Some(health);
    }

    pub(crate) fn tools(&self, count: u32, events: &[ToolExecutionSummary], paths: &[Utf8PathBuf]) {
        let mut state = self.state();
        state.tool_call_count = state.tool_call_count.saturating_add(count);
        state.tool_events.extend_from_slice(events);
        for path in paths {
            if !state.files_modified.contains(path) {
                state.files_modified.push(path.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verification_snapshot_drops_output_and_preserves_unknown_outcomes() {
        let mut progress = RunProgress::default();
        let run = progress.begin();
        assert!(run.state().verification.is_none());
        let mut check = VerificationSummary::passed(
            std::env::current_dir().unwrap().to_string_lossy().as_ref(),
            "eval",
            "private result",
        );
        check.outcome = None;
        run.verification(&[check]);
        let saved = serde_json::to_value(progress.into_evidence().verification).unwrap();
        assert_eq!(saved.as_array().unwrap().len(), 1);
        assert!(saved[0]["outcome"].is_null());
        assert!(saved[0]["path"].is_null());
        assert!(!saved.to_string().contains("private"));
    }

    #[test]
    fn progress_carries_only_the_current_invocation_across_rounds() {
        let mut progress = RunProgress::default();
        let previous = progress.begin();
        previous.started(Ulid::new());
        let run = progress.begin();
        assert!(run.state().session_id.is_none());
        let id = Ulid::new();
        run.started(id);
        previous.started(Ulid::new());
        previous.tools(3, &[], &["other".into()]);
        run.tools(1, &[], &["first".into()]);
        run.tools(2, &[], &["first".into(), "second".into()]);
        let facts = progress.into_evidence();
        assert_eq!(facts.session_id, Some(id));
        assert_eq!(facts.tool_call_count, 3);
        assert_eq!(facts.files_modified, ["first", "second"]);
        assert!(facts.recording_integrity.is_none());
    }
}
