//! Undo manager for git‑stash based session rollback.
//!
//! Starting a turn only probes for Git history. Explicit checkpoints create
//! a named stash without clearing the working tree or index. Restoration
//! addresses the exact Git object, even if another client reordered the list.

use std::future::Future;
use std::path::PathBuf;
use std::process::Command;
use time::OffsetDateTime;

use concerto_core::ids::Ulid;
use concerto_core::{CancellationToken, TaskId, ToolError, UndoError};

/// Entry tracking a single stash created for a session/task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoEntry {
    pub session_id: Ulid,
    pub task_id: TaskId,
    pub stash_message: String,
    /// The immutable object returned by Git when capturing this snapshot.
    pub stash_id: String,
    pub timestamp: OffsetDateTime,
}

/// Manager that records stashes and can roll them back.
#[derive(Debug)]
pub struct UndoManager {
    project_dir: PathBuf,
    stack: Vec<UndoEntry>,
}

impl UndoManager {
    /// Create a new manager for the given project directory.
    pub fn new(project_dir: impl Into<PathBuf>) -> Self {
        Self { project_dir: project_dir.into(), stack: Vec::new() }
    }

    fn git(&self) -> Command {
        let mut command = Command::new("git");
        command
            .current_dir(&self.project_dir)
            .stdin(std::process::Stdio::null())
            .env_remove("GIT_DIR")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES");
        command
    }

    /// Prepare a read-only, bounded probe. The returned future owns the
    /// command so the caller need not hold the manager lock across an await.
    pub fn history_available(
        &self,
        cancel: CancellationToken,
    ) -> impl Future<Output = bool> + Send + 'static {
        let mut command = tokio::process::Command::from(self.git());
        command.kill_on_drop(true).args([
            "--no-optional-locks",
            "rev-parse",
            "--is-inside-work-tree",
            "--verify",
            "HEAD",
        ]);
        async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => false,
                result = tokio::time::timeout(std::time::Duration::from_secs(5), command.output()) => {
                    matches!(result, Ok(Ok(output)) if output.status.success()
                        && String::from_utf8_lossy(&output.stdout).lines().next() == Some("true"))
                }
            }
        }
    }

    fn run_git(&self, args: &[&str]) -> Result<Vec<u8>, ToolError> {
        let output = self.git().args(args).output().map_err(|error| {
            ToolError::Io(std::io::Error::new(
                error.kind(),
                format!("git {} failed: {error}", args[0]),
            ))
        })?;
        if !output.status.success() {
            return Err(ToolError::ExecutionFailed {
                message: String::from_utf8_lossy(&output.stderr).into_owned(),
            });
        }
        Ok(output.stdout)
    }

    /// Stash operations affect the entire worktree. A nested project cannot
    /// authorize snapshots or restoration of files outside that project.
    fn require_worktree_root(&self) -> Result<(), ToolError> {
        let output = self.run_git(&["rev-parse", "--is-inside-work-tree", "--show-prefix"])?;
        if output != b"true\n\n" && output != b"true\r\n\r\n" {
            return Err(ToolError::ExecutionFailed {
                message: "a Git stash checkpoint requires the project to be the worktree root"
                    .into(),
            });
        }
        Ok(())
    }

    /// Explicitly capture tracked changes without modifying the working tree.
    pub fn commit(&mut self, session_id: Ulid, task_id: TaskId) -> Result<(), ToolError> {
        self.require_worktree_root()?;
        if self.stack.iter().any(|e| e.session_id == session_id && e.task_id == task_id) {
            return Err(ToolError::ExecutionFailed {
                message: "a stash checkpoint already exists for this task".into(),
            });
        }
        let stash_message = format!("concerto-{session_id}-{task_id}");
        let output = self.run_git(&["stash", "create", &stash_message])?;
        let stash_id = String::from_utf8_lossy(&output).trim().to_string();
        if stash_id.is_empty() {
            return Err(ToolError::ExecutionFailed {
                message: "no tracked changes to checkpoint".into(),
            });
        }
        if !matches!(stash_id.len(), 40 | 64) || !stash_id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ToolError::ExecutionFailed {
                message: "invalid Git stash object ID".into(),
            });
        }
        self.run_git(&["stash", "store", "-m", &stash_message, &stash_id])?;
        self.stack.push(UndoEntry {
            session_id,
            task_id,
            stash_message,
            stash_id,
            timestamp: OffsetDateTime::now_utc(),
        });
        Ok(())
    }

    /// Apply this exact snapshot, including the staged state. Leave the Git
    /// stash intact for recovery. Dropping a positional reference after a
    /// concurrent push could remove an unrelated user stash.
    pub fn rollback(&mut self, task_id: TaskId, session_id: Ulid) -> Result<(), UndoError> {
        let idx = self
            .stack
            .iter()
            .position(|e| e.session_id == session_id && e.task_id == task_id)
            .ok_or(UndoError::StashNotFound { session_id })?;
        let stash_id = &self.stack[idx].stash_id;
        self.require_worktree_root()
            .and_then(|()| self.run_git(&["stash", "apply", "--index", stash_id]))
            .map_err(|error| UndoError::StashPopFailed { reason: error.to_string() })?;
        self.stack.remove(idx);
        Ok(())
    }

    /// Return a slice of all recorded entries.
    pub fn list(&self) -> &[UndoEntry] {
        &self.stack
    }

    /// Remove all entries belonging to the given session.
    pub fn clear_session(&mut self, session_id: Ulid) {
        self.stack.retain(|e| e.session_id != session_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use std::path::Path;
    use std::process::Command;
    use tempfile::TempDir;

    /// Create a minimal git repo at `dir` with an initial commit.
    fn init_git_repo(dir: &Path) {
        Command::new("git").args(["init"]).current_dir(dir).output().expect("git init failed");
        // Configure user to avoid commit warnings.
        Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(dir)
            .output()
            .expect("git config email failed");
        Command::new("git")
            .args(["config", "user.name", "Test User"])
            .current_dir(dir)
            .output()
            .expect("git config name failed");

        // Create an initial commit so git stash push works.
        let readme = dir.join("README.md");
        std::fs::write(&readme, "# test\n").expect("write readme");
        Command::new("git").args(["add", "."]).current_dir(dir).output().expect("git add failed");
        Command::new("git")
            .args(["commit", "-m", "initial"])
            .current_dir(dir)
            .output()
            .expect("git commit failed");
    }

    #[test]
    fn construction_and_list() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());
        let mgr = UndoManager::new(tmp.path());
        assert!(mgr.list().is_empty());
    }

    /// H02 construction-site typing: a `git` spawn failure (here: the
    /// project directory does not exist, so the child fails before exec)
    /// surfaces as the structural `ToolError::Io` — classified by
    /// `ErrorKind`, never by message markers — with the pre-typing
    /// "git rev-parse failed" verb riding the io payload. Context presence
    /// never flips classification: the same kind with only the bare OS text
    /// yields the identical ledger + envelope disposition.
    #[test]
    fn commit_spawn_failure_yields_typed_io_with_context() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = TempDir::new()?;
        let missing = dir.path().join("missing-project");
        let native_error = match Command::new("git")
            .args(["rev-parse", "--git-dir"])
            .current_dir(&missing)
            .output()
        {
            Err(error) => error,
            Ok(_) => panic!("spawn in a missing project dir must fail"),
        };
        let mut mgr = UndoManager::new(missing);
        let error = match mgr.commit(Ulid::new(), TaskId::new()) {
            Err(error) => error,
            Ok(_) => panic!("missing project dir must fail"),
        };
        let kind = match &error {
            ToolError::Io(io) => io.kind(),
            other => panic!("expected typed ToolError::Io, got {other:?}"),
        };
        // Windows reports NotADirectory here; Unix reports NotFound.
        assert_eq!(kind, native_error.kind(), "the OS verdict is preserved");
        let display = error.to_string();
        assert!(display.contains("git rev-parse failed"), "missing spawn verb: {display}");
        assert!(error.is_deterministic_failure(), "the kind classifies structurally");
        let failure = concerto_core::tool_failure::ToolFailure::from_error(
            &error,
            concerto_core::tool_failure::ToolFailureContext::builtin(),
        );
        assert_eq!(failure.code, "exec.io_error", "the envelope is typed");
        assert_eq!(
            failure.disposition,
            concerto_core::tool_failure::ToolDisposition::DoNotReIssue,
            "the disposition derives from the kind"
        );
        let bare =
            ToolError::Io(std::io::Error::new(kind, "No such file or directory (os error 2)"));
        assert_eq!(
            error.is_deterministic_failure(),
            bare.is_deterministic_failure(),
            "classification is kind-for-kind, context text is inert"
        );
        let bare_failure = concerto_core::tool_failure::ToolFailure::from_error(
            &bare,
            concerto_core::tool_failure::ToolFailureContext::builtin(),
        );
        assert_eq!(failure.code, bare_failure.code, "same envelope code");
        assert_eq!(
            failure.disposition, bare_failure.disposition,
            "same disposition with and without context text"
        );
        Ok(())
    }

    #[test]
    fn clear_session_removes_entries() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());
        // Modify a tracked file to create a dirty state for git stash.
        let file_path = tmp.path().join("README.md");
        let mut f = File::create(&file_path).unwrap();
        writeln!(f, "change").unwrap();
        let mut mgr = UndoManager::new(tmp.path());
        let session = Ulid::new();
        let task = TaskId::new();
        mgr.commit(session, task).unwrap();
        assert_eq!(mgr.list().len(), 1);
        mgr.clear_session(session);
        assert!(mgr.list().is_empty());
    }

    #[test]
    fn snapshot_preserves_changes_and_restores_the_exact_index_despite_newer_stashes() {
        let dir = TempDir::new().unwrap();
        init_git_repo(dir.path());
        let mut manager = UndoManager::new(dir.path());
        let git = |args: &[&str]| {
            let output = Command::new("git").args(args).current_dir(dir.path()).output().unwrap();
            assert!(
                output.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            output.stdout
        };
        let session = Ulid::new();
        let task = TaskId::new();
        let file = dir.path().join("README.md");
        std::fs::write(&file, "staged").unwrap();
        git(&["add", "README.md"]);
        std::fs::write(&file, "unstaged").unwrap();
        let untracked = dir.path().join("unsaved.txt");
        std::fs::write(&untracked, "keep").unwrap();
        manager.commit(session, task).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"unstaged");
        assert_eq!(git(&["show", ":README.md"]), b"staged");
        assert!(manager.commit(session, task).is_err(), "ambiguous checkpoint identity");
        git(&["restore", "--source=HEAD", "--staged", "--worktree", "--", "README.md"]);
        std::fs::write(&file, "other work").unwrap();
        // A colliding message must never be treated as a checkpoint ID.
        git(&["stash", "push", "-m", &manager.list()[0].stash_message]);
        let before = git(&["stash", "list", "--format=%H"]);
        manager.rollback(task, session).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"unstaged");
        assert_eq!(git(&["show", ":README.md"]), b"staged");
        assert_eq!(std::fs::read(&untracked).unwrap(), b"keep");
        assert_eq!(git(&["stash", "list", "--format=%H"]), before);
        assert!(manager.list().is_empty());
    }

    #[test]
    fn empty_and_nested_projects_cannot_create_stash_checkpoints() {
        let dir = TempDir::new().unwrap();
        init_git_repo(dir.path());
        let mut root = UndoManager::new(dir.path());
        assert!(root.commit(Ulid::new(), TaskId::new()).is_err());
        assert!(root.list().is_empty());
        let nested = dir.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        let tracked = dir.path().join("README.md");
        std::fs::write(&tracked, "outside project").unwrap();
        let mut manager = UndoManager::new(nested);
        assert!(manager.commit(Ulid::new(), TaskId::new()).is_err());
        assert!(manager.list().is_empty());
        assert_eq!(std::fs::read(&tracked).unwrap(), b"outside project");
        assert!(root.run_git(&["stash", "list"]).unwrap().is_empty());
    }

    #[tokio::test]
    async fn history_probe_requires_a_commit_and_respects_cancellation() {
        let dir = TempDir::new().unwrap();
        let manager = UndoManager::new(dir.path());
        let token = CancellationToken::new();
        manager.run_git(&["init", "-q"]).unwrap();
        assert!(!manager.history_available(token.clone()).await);
        init_git_repo(dir.path());
        assert!(manager.history_available(token.clone()).await);
        token.cancel();
        assert!(!manager.history_available(token).await);
    }

    #[test]
    fn rollback_missing_entry_returns_error() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());
        let mut mgr = UndoManager::new(tmp.path());
        let session = Ulid::new();
        let task = TaskId::new();
        let err = mgr.rollback(task, session).unwrap_err();
        match err {
            UndoError::StashNotFound { session_id } => assert_eq!(session_id, session),
            _ => panic!("unexpected error variant"),
        }
    }
}
