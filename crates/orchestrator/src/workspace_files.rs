//! Bounded, revision-checked operator file operations through the shared executor.
use concerto_core::executor::SearchPattern;
use concerto_core::{CancellationToken, ToolError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::harness_service::{HarnessService, HarnessServiceError};

pub const MAX_DOCUMENT_BYTES: usize = concerto_core::executor::MAX_EDIT_BYTES;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceDocument {
    pub path: String,
    pub content: String,
    pub revision: String,
}

/// Matching options shared by explicit-file and recursive searches.
/// Only directory searches accept a glob or match paths.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WorkspaceSearchOptions {
    pub paths_only: bool,
    pub regex: bool,
    pub ignore_case: bool,
    pub glob: Option<String>,
    pub max_results: Option<usize>,
}

fn refused(message: impl Into<String>) -> HarnessServiceError {
    ToolError::ExecutionFailed { message: message.into() }.into()
}

impl HarnessService {
    /// Directory entries retain the filesystem tool's explicit truncation flag.
    pub async fn workspace_list(
        &self,
        path: &str,
        cancel: CancellationToken,
    ) -> Result<Value, HarnessServiceError> {
        Ok(self
            .invoke_executor("filesystem", json!({"operation": "list", "path": path}), cancel)
            .await?
            .data)
    }

    /// Read complete UTF-8 text or fail; never return a truncated editable buffer.
    pub async fn workspace_read(
        &self,
        path: &str,
        cancel: CancellationToken,
    ) -> Result<WorkspaceDocument, HarnessServiceError> {
        let result = self
            .invoke_executor(
                "filesystem",
                json!({
                    "operation": "read", "path": path, "max_bytes": MAX_DOCUMENT_BYTES,
                }),
                cancel,
            )
            .await?;
        let content = result.data["content"]
            .as_str()
            .ok_or_else(|| refused("filesystem returned no text"))?
            .to_owned();
        let revision = blake3::hash(content.as_bytes()).to_hex().to_string();
        if content.as_bytes().contains(&0) || result.data["content_hash"] != revision {
            return Err(refused("document is not plain UTF-8 text"));
        }
        Ok(WorkspaceDocument { path: path.into(), content, revision })
    }

    /// `expected = None` means create-only. Otherwise require the displayed
    /// revision before approval and again immediately before publication.
    /// Uncoordinated external writers can still race the final filesystem call.
    pub async fn workspace_write(
        &self,
        path: &str,
        content: &str,
        expected: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<Value, HarnessServiceError> {
        if content.len() > MAX_DOCUMENT_BYTES {
            return Err(refused("document exceeds 1 MiB limit"));
        }
        match expected {
            Some(revision) => self.workspace_check_revision(path, revision, cancel.clone()).await?,
            None => {
                let result = self
                    .invoke_executor(
                        "filesystem",
                        json!({"operation": "exists", "path": path}),
                        cancel.clone(),
                    )
                    .await?;
                if result.data["exists"] != false {
                    return Err(refused("create refused: path already exists"));
                }
            }
        }
        let mut request = json!({"operation":"write","path":path,"content":content});
        match expected {
            Some(revision) => request["expected_content_hash"] = json!(revision),
            None => request["create_only"] = json!(true),
        }
        Ok(self.invoke_executor("filesystem", request, cancel).await?.data)
    }

    pub async fn workspace_delete(
        &self,
        path: &str,
        expected: &str,
        cancel: CancellationToken,
    ) -> Result<Value, HarnessServiceError> {
        self.workspace_check_revision(path, expected, cancel.clone()).await?;
        Ok(self
            .invoke_executor(
                "filesystem",
                json!({"operation": "delete", "path": path, "expected_content_hash": expected}),
                cancel,
            )
            .await?
            .data)
    }

    async fn workspace_check_revision(
        &self,
        path: &str,
        expected: &str,
        cancel: CancellationToken,
    ) -> Result<(), HarnessServiceError> {
        let current = self.workspace_read(path, cancel).await?;
        if current.revision != expected {
            return Err(refused("file changed since it was read; reload and review before saving"));
        }
        Ok(())
    }

    /// A text excerpt carries its full-file hash and line metadata. Keep it
    /// separate from editable documents to prevent accidental partial saves.
    pub async fn workspace_lines(
        &self,
        path: &str,
        first: usize,
        last: usize,
        cancel: CancellationToken,
    ) -> Result<Value, HarnessServiceError> {
        let input = json!({
            "operation": "read", "path": path, "start_line": first, "end_line": last,
        });
        Ok(self.invoke_executor("filesystem", input, cancel).await?.data)
    }

    /// Search a project-relative directory using the same governed reads
    /// and bounded results that the agent sees.
    pub async fn workspace_search_tree(
        &self,
        path: &str,
        query: &str,
        paths_only: bool,
        cancel: CancellationToken,
    ) -> Result<Value, HarnessServiceError> {
        let options = WorkspaceSearchOptions { paths_only, ..Default::default() };
        self.workspace_search_tree_with_options(path, query, &options, cancel).await
    }

    pub async fn workspace_search_tree_with_options(
        &self,
        path: &str,
        query: &str,
        options: &WorkspaceSearchOptions,
        cancel: CancellationToken,
    ) -> Result<Value, HarnessServiceError> {
        let mut input = json!({
            "operation": "search", "path": path, "query": query,
            "search_in": if options.paths_only { "paths" } else { "content" },
        });
        if options.regex {
            input["regex"] = json!(true);
        }
        if options.ignore_case {
            input["ignore_case"] = json!(true);
        }
        if let Some(glob) = &options.glob {
            input["glob"] = json!(glob);
        }
        if let Some(limit) = options.max_results {
            input["max_results"] = json!(limit);
        }
        Ok(self.invoke_executor("filesystem", input, cancel).await?.data)
    }

    /// Literal, case-sensitive search over explicitly selected files. Failed
    /// reads remain errors: an inaccessible file cannot masquerade as no matches.
    pub async fn workspace_search(
        &self,
        paths: &[String],
        query: &str,
        cancel: CancellationToken,
    ) -> Result<Value, HarnessServiceError> {
        self.workspace_search_with_options(paths, query, &WorkspaceSearchOptions::default(), cancel)
            .await
    }

    pub async fn workspace_search_with_options(
        &self,
        paths: &[String],
        query: &str,
        options: &WorkspaceSearchOptions,
        cancel: CancellationToken,
    ) -> Result<Value, HarnessServiceError> {
        if options.paths_only || options.glob.is_some() {
            return Err(refused("path matching and file globs require a directory search"));
        }
        let limit = options.max_results.unwrap_or(1000);
        if !(1..=1000).contains(&limit) {
            return Err(refused("max_results must be between 1 and 1000"));
        }
        if query.is_empty() || paths.is_empty() || paths.len() > 32 {
            return Err(refused("search requires a nonempty query and 1..32 files"));
        }
        let pattern = SearchPattern::new(query, options.regex, options.ignore_case)?;
        let mut matches = Vec::new();
        for path in paths {
            let document = self.workspace_read(path, cancel.clone()).await?;
            for (line, text) in document.content.lines().enumerate() {
                if cancel.is_cancelled() {
                    return Err(ToolError::Cancelled.into());
                }
                if let Some(byte) = pattern.find(text) {
                    if matches.len() == limit {
                        return Ok(json!({"matches": matches, "truncated": true}));
                    }
                    // Unicode scalar column for human display, one-based.
                    matches.push(json!({"path": path, "line": line + 1, "column": text[..byte].chars().count() + 1, "text": text}));
                }
            }
        }
        Ok(json!({"matches": matches, "truncated": false}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use concerto_core::executor::ToolExecutor;
    use concerto_core::policy::SimplePolicyEngine;
    use concerto_core::traits::policy::{AuditEntry, AuditLog};
    use concerto_core::types::{Condition, PolicyRule, SessionContext, ToolRegistry};
    use concerto_tools::filesystem::FilesystemTool;
    use std::sync::Arc;

    struct Audit;
    #[async_trait::async_trait]
    impl AuditLog for Audit {
        async fn record(
            &self,
            _: AuditEntry,
            _: CancellationToken,
        ) -> Result<(), concerto_core::error::PolicyError> {
            Ok(())
        }
    }

    fn service(root: &std::path::Path, deny: bool) -> HarnessService {
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(FilesystemTool::new(
            camino::Utf8PathBuf::from_path_buf(root.to_owned()).unwrap(),
        )));
        let rule = if deny {
            PolicyRule::AutoDeny(Condition::Always)
        } else {
            PolicyRule::AutoApprove(Condition::Always)
        };
        let policy = Arc::new(SimplePolicyEngine::new(vec![rule], Arc::new(Audit)));
        let executor = Arc::new(ToolExecutor::new(Arc::new(registry), policy));
        HarnessService::new(
            executor,
            SessionContext::new(concerto_core::ids::Ulid::new(), root.to_owned()),
        )
    }

    struct ConcurrentEditor(std::path::PathBuf);

    #[async_trait::async_trait]
    impl concerto_core::traits::approval::ApprovalSink for ConcurrentEditor {
        async fn request_approval(
            &self,
            action: &concerto_core::types::PolicyAction<'_>,
            _: CancellationToken,
        ) -> concerto_core::traits::approval::ApprovalDecision {
            if matches!(action.input["operation"].as_str(), Some("write" | "delete")) {
                std::fs::write(&self.0, "concurrent save").unwrap();
            }
            concerto_core::traits::approval::ApprovalDecision::Approve
        }

        async fn approve_all_for_session(&self, _: concerto_core::ids::Ulid, _: CancellationToken) {
        }
        async fn request_ack(
            &self,
            _: concerto_core::ids::Ulid,
            _: &str,
            _: CancellationToken,
        ) -> bool {
            false
        }
    }

    #[tokio::test]
    async fn workspace_mutations_preserve_edits_made_while_approval_is_pending() {
        for operation in ["create", "edit", "delete"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("file.txt");
            let mut registry = ToolRegistry::default();
            let tool = FilesystemTool::new(
                camino::Utf8PathBuf::from_path_buf(dir.path().to_owned()).unwrap(),
            );
            let vfs = tool.vfs().clone();
            registry.register(Box::new(tool));
            let rule = PolicyRule::RequireApproval(Condition::Always);
            let policy = Arc::new(SimplePolicyEngine::new(vec![rule], Arc::new(Audit)));
            let executor = ToolExecutor::new(Arc::new(registry), policy)
                .with_approval_sink(Arc::new(ConcurrentEditor(path.clone())));
            let service = HarnessService::new(
                Arc::new(executor),
                SessionContext::new(concerto_core::ids::Ulid::new(), dir.path().to_owned()),
            );
            let cancel = CancellationToken::new();
            let result = if operation == "create" {
                service.workspace_write("file.txt", "mine", None, cancel).await
            } else {
                std::fs::write(&path, "original").unwrap();
                let read = service.workspace_read("file.txt", cancel.clone()).await.unwrap();
                if operation == "delete" {
                    service.workspace_delete("file.txt", &read.revision, cancel).await
                } else {
                    service.workspace_write("file.txt", "mine", Some(&read.revision), cancel).await
                }
            };
            assert!(result.is_err(), "{operation} unexpectedly applied");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "concurrent save", "{operation}");
            assert!(vfs.lock().unwrap().changed_paths().is_empty());
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[tokio::test]
    async fn edits_preserve_bytes_reject_stale_drafts_and_do_not_bypass_policy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.txt");
        let text = "“Hello” 世界\r\n\tsecond line\r\n";
        service(dir.path(), false)
            .workspace_write("file.txt", text, None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), text.as_bytes());
        let document = service(dir.path(), false)
            .workspace_read("file.txt", CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(document.content, text);
        assert!(service(dir.path(), false)
            .workspace_write("file.txt", "overwrite", None, CancellationToken::new())
            .await
            .is_err());
        assert!(service(dir.path(), true)
            .workspace_write(
                "file.txt",
                "denied",
                Some(&document.revision),
                CancellationToken::new()
            )
            .await
            .is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        std::fs::write(&path, "external edit").unwrap();
        assert!(service(dir.path(), false)
            .workspace_write(
                "file.txt",
                "stale",
                Some(&document.revision),
                CancellationToken::new()
            )
            .await
            .is_err());
        assert!(service(dir.path(), false)
            .workspace_delete("file.txt", &document.revision, CancellationToken::new())
            .await
            .is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "external edit");
        let document = service(dir.path(), false)
            .workspace_read("file.txt", CancellationToken::new())
            .await
            .unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(service(dir.path(), false)
            .workspace_delete("file.txt", &document.revision, cancel)
            .await
            .is_err());
        assert!(path.exists());
        service(dir.path(), false)
            .workspace_delete("file.txt", &document.revision, CancellationToken::new())
            .await
            .unwrap();
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn workspace_guarded_edit_round_trips_and_binary_documents_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("edit.txt");
        std::fs::write(&file, "original").unwrap();
        let service = service(dir.path(), false);
        let cancel = CancellationToken::new();
        let document = service.workspace_read("edit.txt", cancel.clone()).await.unwrap();
        let updated = "“save” 🌍\r\n";
        service
            .workspace_write("edit.txt", updated, Some(&document.revision), cancel.clone())
            .await
            .unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), updated.as_bytes());
        let revision = service.workspace_read("edit.txt", cancel.clone()).await.unwrap().revision;
        service.workspace_delete("edit.txt", &revision, cancel.clone()).await.unwrap();
        assert!(!file.exists());
        std::fs::write(dir.path().join("binary"), b"before\0after").unwrap();
        assert!(service.workspace_read("binary", cancel).await.is_err());
    }

    #[tokio::test]
    async fn reads_are_complete_bounded_and_search_reports_real_locations() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), "before\n界 match\nlast").unwrap();
        let harness = service(dir.path(), false);
        let result = harness
            .workspace_search(&["a".into()], "match", CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result["matches"][0]["line"], 2);
        assert_eq!(result["matches"][0]["column"], 3);
        assert_eq!(result["truncated"], false);
        std::fs::write(dir.path().join("large"), vec![b'x'; MAX_DOCUMENT_BYTES + 1]).unwrap();
        assert!(harness.workspace_read("large", CancellationToken::new()).await.is_err());
        std::fs::write(dir.path().join("binary"), [0xff, 0xfe]).unwrap();
        assert!(harness.workspace_read("binary", CancellationToken::new()).await.is_err());
        assert!(harness.workspace_read("../outside", CancellationToken::new()).await.is_err());
        assert!(harness
            .workspace_search(&["missing".into()], "match", CancellationToken::new())
            .await
            .is_err());
    }
}
