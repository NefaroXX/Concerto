use super::{CancellationToken, FilesystemTool, ToolError, VirtualFs};
use crate::testing::AllowAllPolicy;
use concerto_core::error::PolicyError;
use concerto_core::traits::policy::AuditLog;
use concerto_core::traits::PolicyEngine;
use concerto_core::types::{PolicyAction, PolicyVerdict, SessionContext, ToolRegistry};
use concerto_core::ToolExecutor;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

#[derive(Default)]
struct SearchPolicy {
    calls: Mutex<Vec<(String, String)>>,
    deny: Option<&'static str>,
    cancel_on: Option<&'static str>,
    timeout_on: Option<&'static str>,
}

#[async_trait::async_trait]
impl PolicyEngine for SearchPolicy {
    async fn evaluate(
        &self,
        action: &PolicyAction<'_>,
        cancel: CancellationToken,
    ) -> Result<PolicyVerdict, PolicyError> {
        assert_eq!(action.tool_name, "filesystem");
        let operation = action.input["operation"].as_str().unwrap();
        let path = action.input["path"].as_str().unwrap();
        assert!(matches!(operation, "search" | "read" | "list"));
        assert!(action.path_facts.is_some());
        self.calls.lock().unwrap().push((operation.into(), path.into()));
        if self.timeout_on == Some(path) {
            return Err(PolicyError::ApprovalTimeout);
        }
        if self.cancel_on == Some(path) {
            cancel.cancel();
        }
        Ok(if self.deny == Some(path) { PolicyVerdict::Deny } else { PolicyVerdict::Allow })
    }

    fn audit_log(&self) -> &dyn AuditLog {
        AllowAllPolicy.audit_log()
    }
}

struct Fixture {
    dir: TempDir,
    session: SessionContext,
    executor: ToolExecutor,
    policy: Arc<SearchPolicy>,
    overlay: Arc<Mutex<VirtualFs>>,
}

impl Fixture {
    fn new(policy: SearchPolicy) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let session = SessionContext::new(concerto_core::ids::new_id(), dir.path().into());
        let root = camino::Utf8PathBuf::from_path_buf(dir.path().into()).unwrap();
        let tool = FilesystemTool::read_only(root);
        let overlay = tool.vfs().clone();
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(tool));
        let policy = Arc::new(policy);
        let executor = ToolExecutor::new(Arc::new(registry), policy.clone());
        Self { dir, session, executor, policy, overlay }
    }

    fn put(&self, path: &str, content: impl AsRef<[u8]>) {
        let file = self.dir.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }

    async fn search(&self, options: Value) -> Result<Value, ToolError> {
        let mut input = json!({"operation":"search","path":".","query":"needle"});
        input.as_object_mut().unwrap().extend(options.as_object().unwrap().clone());
        self.executor
            .execute("filesystem", input, &self.session, CancellationToken::new())
            .await
            .map(|o| o.data)
    }
}

#[tokio::test]
async fn recursive_search_honors_nested_ignores_and_narrow_path_scope() {
    let f = Fixture::new(SearchPolicy::default());
    f.put(".gitignore", "*.tmp\nignored/\n");
    f.put("src/.gitignore", "!keep.tmp\n/hidden.txt\n");
    for file in
        ["src/skip.tmp", "src/.env", "src/hidden.txt", "src/target/a", "outside.txt", "ignored/a"]
    {
        f.put(file, "needle secret");
    }
    f.put("src/keep.tmp", "π needle\r\nx needle needle\n");
    f.put("src/more/hidden.txt", "needle");
    let data = f.search(json!({"path":"./src/"})).await.unwrap();
    assert_eq!(data["complete"], true, "{data}");
    assert_eq!(data["files_scanned"], 2);
    let hits = data["matches"].as_array().unwrap();
    assert_eq!(hits.len(), 3);
    assert_eq!(hits[0]["path"], "src/keep.tmp");
    assert_eq!(hits[0]["column"], 3);
    assert_eq!(hits[0]["text"], "π needle");
    assert_eq!(hits[2]["path"], "src/more/hidden.txt");
    assert!(!data.to_string().contains("secret"));
    let calls = f.policy.calls.lock().unwrap().clone();
    assert_eq!(calls[0], ("search".into(), "./src/".into()));
    let read: Vec<_> =
        calls.iter().filter(|(op, _)| op == "read").map(|(_, path)| path.as_str()).collect();
    assert_eq!(read, [".gitignore", "src/.gitignore", "src/keep.tmp", "src/more/hidden.txt"]);
}

#[tokio::test]
async fn recursive_search_applies_child_policy_and_stops_on_cancellation() {
    for deny in ["dir", "dir/b.txt", "dir/.gitignore"] {
        let f = Fixture::new(SearchPolicy { deny: Some(deny), ..Default::default() });
        f.put("a.txt", "needle");
        f.put("dir/b.txt", "needle");
        f.put("dir/.gitignore", "skip");
        assert!(matches!(f.search(json!({})).await, Err(ToolError::PolicyDenied { .. })), "{deny}");
    }
    let f = Fixture::new(SearchPolicy { cancel_on: Some("a"), ..Default::default() });
    f.put("a", "needle");
    f.put("b", "needle");
    assert!(matches!(f.search(json!({})).await, Err(ToolError::Cancelled)));
    assert!(!f.policy.calls.lock().unwrap().iter().any(|(_, path)| path == "b"));
}

#[tokio::test]
async fn recursive_search_propagates_child_approval_timeouts() {
    let f = Fixture::new(SearchPolicy { timeout_on: Some("b"), ..Default::default() });
    for path in ["a", "b", "c"] {
        f.put(path, "needle");
    }
    let err = f.search(json!({})).await.unwrap_err();
    assert!(err.to_string().contains("approval timed out"));
    assert!(!f.policy.calls.lock().unwrap().iter().any(|(_, path)| path == "c"));
}

#[tokio::test]
async fn recursive_search_never_scans_a_partial_directory() {
    let f = Fixture::new(SearchPolicy::default());
    for n in 0..500 {
        f.put(&format!("file-{n}"), "needle");
    }
    f.put(".gitignore", "file-*\n");
    let data = f.search(json!({})).await.unwrap();
    assert_eq!(data["truncated"], true);
    assert_eq!(data["complete"], false);
    assert_eq!(data["matches"], json!([]));
    assert!(f.policy.calls.lock().unwrap().iter().all(|(op, _)| op != "read"));
}

// Linux permits both raw bytes and the literal replacement character in
// the same directory. Neither entry can be opened by the ambiguous name.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn recursive_search_never_aliases_invalid_bytes_to_a_different_file() {
    use std::os::unix::ffi::OsStrExt;

    let f = Fixture::new(SearchPolicy::default());
    let raw = f.dir.path().join(std::ffi::OsStr::from_bytes(b"a\xff"));
    std::fs::write(raw, "needle hidden").unwrap();
    f.put("a\u{fffd}", "needle other");
    let data = f.search(json!({})).await.unwrap();
    assert_eq!(data["complete"], false);
    assert_eq!(data["skipped"], 2);
    assert_eq!(data["matches"], json!([]));
    assert!(f.policy.calls.lock().unwrap().iter().all(|(op, _)| op != "read"));
}

#[cfg(unix)]
#[tokio::test]
async fn recursive_search_counts_names_that_cannot_be_addressed() {
    use std::os::unix::ffi::OsStrExt;
    let f = Fixture::new(SearchPolicy::default());
    // Some Unix filesystems reject invalid bytes at creation. Exercise
    // the lossy directory-listing spelling there as well, without needing
    // the disk to support a non-UTF-8 name.
    let lossy = std::ffi::OsStr::from_bytes(b"a\xff").to_string_lossy();
    assert_eq!(lossy, "a\u{fffd}");
    f.put(&lossy, "needle");
    f.put("weird\\name", "needle");
    f.put("ordinary", "needle");
    let data = f.search(json!({})).await.unwrap();
    assert_eq!(data["complete"], false);
    assert_eq!(data["skipped"], 2);
    assert_eq!(data["matches"].as_array().unwrap().len(), 1);
    assert_eq!(data["matches"][0]["path"], "ordinary");
}

#[tokio::test]
async fn recursive_search_reports_partial_results_and_does_not_open_path_matches() {
    let f = Fixture::new(SearchPolicy::default());
    f.put("a.txt", "needle\nneedle\n");
    f.put("b.txt", [0xff]);
    f.put("c.txt", vec![b'x'; 512 * 1024 + 1]);
    let limited = f.search(json!({"max_results":1})).await.unwrap();
    assert_eq!(limited["matches"].as_array().unwrap().len(), 1);
    assert_eq!(limited["truncated"], true);
    assert_eq!(limited["complete"], false);
    let partial = f.search(json!({"query":"absent"})).await.unwrap();
    assert_eq!(partial["matches"], json!([]));
    assert_eq!(partial["skipped"], 2);
    assert_eq!(partial["complete"], false);
    f.policy.calls.lock().unwrap().clear();
    let paths = f.search(json!({"query":".txt","search_in":"paths"})).await.unwrap();
    assert_eq!(paths["matches"].as_array().unwrap().len(), 3);
    assert_eq!(paths["complete"], true);
    assert!(f.policy.calls.lock().unwrap().iter().all(|(op, _)| op != "read"));
}

#[tokio::test]
async fn recursive_search_sees_pending_edits_and_rejects_invalid_requests() {
    let f = Fixture::new(SearchPolicy::default());
    f.put("file", "old bytes");
    let path =
        camino::Utf8PathBuf::from_path_buf(f.dir.path().join("file").canonicalize().unwrap())
            .unwrap();
    f.overlay.lock().unwrap().write(&path, "needle staged".into()).unwrap();
    let data = f.search(json!({})).await.unwrap();
    assert_eq!(data["matches"][0]["text"], "needle staged");
    for options in [
        json!({"query":""}),
        json!({"query":"two\nlines"}),
        json!({"max_results":0}),
        json!({"max_results":101}),
        json!({"path":"../outside"}),
        json!({"path":"/"}),
        json!({"path":"missing"}),
        json!({"search_in":"unknown"}),
    ] {
        assert!(f.search(options.clone()).await.is_err(), "{options}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn recursive_search_never_follows_links_or_reads_an_untrusted_ignore_target() {
    let f = Fixture::new(SearchPolicy::default());
    let other = tempfile::tempdir().unwrap();
    std::fs::write(other.path().join("secret"), "needle outside").unwrap();
    std::os::unix::fs::symlink(other.path(), f.dir.path().join("link")).unwrap();
    let result = f.search(json!({})).await.unwrap();
    assert_eq!(result["matches"], json!([]));
    assert_eq!(result["complete"], false);
    std::os::unix::fs::symlink(other.path().join("secret"), f.dir.path().join(".gitignore"))
        .unwrap();
    assert!(f.search(json!({})).await.is_err());
    assert!(f.policy.calls.lock().unwrap().iter().all(|(op, _)| op != "read"));
}

#[tokio::test]
async fn search_patterns_narrow_visible_files_before_reads_and_preserve_columns() {
    let f = Fixture::new(SearchPolicy { deny: Some("src/other.txt"), ..Default::default() });
    f.put("src/.gitignore", "generated.rs\n");
    f.put("src/generated.rs", "fn private() {}");
    f.put("src/other.txt", "fn prose() {}");
    f.put("src/nested/lib.rs", "π 😀 FN build42() {}\r\nfn helper() {}");
    let data = f
        .search(json!({
            "query":r"\bfn\s+\w+\d+\(", "regex":true, "ignore_case":true, "glob":"src/**/*.rs"
        }))
        .await
        .unwrap();
    assert_eq!(data["complete"], true, "{data}");
    assert_eq!(data["files_scanned"], 1);
    assert_eq!(
        data["matches"],
        json!([{
            "path":"src/nested/lib.rs", "line":1, "column":5, "text":"π 😀 FN build42() {}", "excerpt":false
        }])
    );
    let calls = f.policy.calls.lock().unwrap().clone();
    let reads: Vec<_> =
        calls.iter().filter(|(op, _)| op == "read").map(|(_, path)| path.as_str()).collect();
    assert_eq!(reads, ["src/.gitignore", "src/nested/lib.rs"]);
    let denied = f.search(json!({"query":"fn", "glob":"*.txt"})).await;
    assert!(matches!(denied, Err(ToolError::PolicyDenied { .. })));
}

#[tokio::test]
async fn search_case_folding_keeps_literal_metacharacters_and_path_search_skips_reads() {
    let f = Fixture::new(SearchPolicy::default());
    f.put("one/TEST.RS", "other\nÉ.a\nÉxa");
    f.put("two/main.rs", "x");
    let data = f
        .search(json!({
            "query":r"/test\.rs$", "regex":true, "ignore_case":true, "search_in":"paths"
        }))
        .await
        .unwrap();
    assert_eq!(data["matches"], json!([{"path":"one/TEST.RS"}]));
    assert!(f.policy.calls.lock().unwrap().iter().all(|(op, _)| op != "read"));
    let literal = f.search(json!({"query":"é.a", "ignore_case":true})).await.unwrap();
    assert_eq!(literal["matches"].as_array().unwrap().len(), 1);
    assert_eq!(literal["matches"][0]["text"], "É.a");
    let exact = f.search(json!({"query":"é.a"})).await.unwrap();
    assert_eq!(exact["matches"], json!([]));
}

#[tokio::test]
async fn malformed_or_oversized_patterns_stop_before_traversal() {
    let f = Fixture::new(SearchPolicy::default());
    f.put("file", "needle");
    for options in [
        json!({"regex":true, "query":"["}),
        json!({"regex":true, "query":"a{10000000}"}),
        json!({"regex":"false"}),
        json!({"ignore_case":1}),
        json!({"glob":"["}),
        json!({"glob":"!*.rs"}),
        json!({"glob":"../*.rs"}),
        json!({"glob":"  "}),
        json!({"glob":"a".repeat(257)}),
    ] {
        assert!(f.search(options.clone()).await.is_err(), "{options}");
    }
    assert!(f.policy.calls.lock().unwrap().iter().all(|(op, _)| op == "search"));
}
