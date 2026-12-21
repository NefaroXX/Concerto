//! Publish a version-bound text edit and update the shared overlay only
//! after publication succeeds. A missing file cannot turn into a create.

use super::{
    check_cancel, CancellationToken, ToolError, ToolOutput, Utf8Path, VirtualFs, VirtualFsEntry,
};
use concerto_core::executor::MAX_EDIT_BYTES;
use std::fs;
use std::io::Write;
use tempfile::NamedTempFile;

fn conflict(path: &Utf8Path) -> ToolError {
    ToolError::VirtualFsConflict {
        path: path.to_owned(),
        reason: "file changed during the edit. Read it again before retrying.".into(),
    }
}

fn check_overlay(vfs: &VirtualFs, path: &Utf8Path, expected: &str) -> Result<(), ToolError> {
    match vfs.get(path) {
        // Observations can be refreshed from disk. A pending change
        // instead has to agree with the authorized revision itself.
        None | Some(VirtualFsEntry::Original { .. }) => Ok(()),
        Some(entry)
            if entry.current_content().is_some_and(|text| {
                text.len() <= MAX_EDIT_BYTES
                    && blake3::hash(text.as_bytes()).to_hex().as_str() == expected
            }) =>
        {
            Ok(())
        }
        Some(_) => Err(conflict(path)),
    }
}

fn verify_disk(path: &Utf8Path, expected: &str) -> Result<String, ToolError> {
    let original = VirtualFs::read_disk_text_bounded(path, MAX_EDIT_BYTES)?;
    if original.as_bytes().contains(&0)
        || blake3::hash(original.as_bytes()).to_hex().as_str() != expected
    {
        return Err(conflict(path));
    }
    Ok(original)
}

fn remember_original(vfs: &mut VirtualFs, path: &Utf8Path, original: String) {
    if matches!(vfs.get(path), None | Some(VirtualFsEntry::Original { .. })) {
        vfs.insert(VirtualFsEntry::Original { path: path.to_owned(), content: original });
    }
}

pub(super) fn write(
    path: &Utf8Path,
    requested: &str,
    vfs: &mut VirtualFs,
    expected: &str,
    content: String,
    cancel: &CancellationToken,
) -> Result<ToolOutput, ToolError> {
    if content.len() > MAX_EDIT_BYTES || content.as_bytes().contains(&0) {
        return Err(ToolError::ExecutionFailed {
            message: "a revision-bound write requires UTF-8 text of at most 1 MiB".into(),
        });
    }
    check_overlay(vfs, path, expected)?;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.permissions().readonly() {
        return Err(ToolError::ExecutionFailed {
            message: "exact edits require a writable regular file".into(),
        });
    }
    let parent = path.parent().ok_or_else(|| conflict(path))?;
    let mut next = NamedTempFile::new_in(parent)?;
    next.write_all(content.as_bytes())?;
    next.as_file().sync_all()?;
    // Re-read the actual disk, independently of staged state, immediately
    // before replacement. The caller holds the shared VFS lock throughout.
    let original = verify_disk(path, expected)?;
    check_cancel(cancel)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = metadata.permissions().mode() & 0o777;
        next.as_file().set_permissions(fs::Permissions::from_mode(mode))?;
    }
    next.persist(path).map_err(|error| ToolError::Io(error.error))?;
    remember_original(vfs, path, original);
    record_write(path, requested, vfs, content, "Edited")
}

pub(super) fn create(
    path: &Utf8Path,
    requested: &str,
    vfs: &mut VirtualFs,
    content: String,
    cancel: &CancellationToken,
) -> Result<ToolOutput, ToolError> {
    check_cancel(cancel)?;
    if vfs.exists(path) || path.as_std_path().try_exists()? {
        return Err(conflict(path));
    }
    let parent = path.parent().ok_or_else(|| conflict(path))?;
    fs::create_dir_all(parent)?;
    let mut next = NamedTempFile::new_in(parent)?;
    next.write_all(content.as_bytes())?;
    next.as_file().sync_all()?;
    check_cancel(cancel)?;
    // A file may be created by another writer even after the existence
    // check. Never replace a competing directory entry.
    next.persist_noclobber(path).map_err(|error| {
        if error.error.kind() == std::io::ErrorKind::AlreadyExists {
            conflict(path)
        } else {
            ToolError::Io(error.error)
        }
    })?;
    // A stale clean observation of an externally removed file must not
    // turn a new file into a modification of the old contents.
    if matches!(vfs.get(path), Some(VirtualFsEntry::Original { .. })) {
        vfs.unstage(path);
    }
    record_write(path, requested, vfs, content, "Created")
}

pub(super) fn delete(
    path: &Utf8Path,
    requested: &str,
    vfs: &mut VirtualFs,
    expected: &str,
    cancel: &CancellationToken,
) -> Result<ToolOutput, ToolError> {
    check_overlay(vfs, path, expected)?;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.permissions().readonly() {
        return Err(ToolError::ExecutionFailed {
            message: "revision-checked deletes require a writable regular file".into(),
        });
    }
    let original = verify_disk(path, expected)?;
    check_cancel(cancel)?;
    fs::remove_file(path)?;
    remember_original(vfs, path, original);
    vfs.delete(path)?;
    Ok(ToolOutput {
        summary: format!("Deleted {requested}"),
        data: serde_json::json!({
            "path": requested, "absolute_path": path, "materialized": true
        }),
    })
}

fn record_write(
    path: &Utf8Path,
    requested: &str,
    vfs: &mut VirtualFs,
    content: String,
    verb: &str,
) -> Result<ToolOutput, ToolError> {
    let size = content.len();
    let revision = blake3::hash(content.as_bytes()).to_hex().to_string();
    vfs.write(path, content)?;
    Ok(ToolOutput {
        summary: format!("{verb} {requested} ({size} bytes)"),
        data: serde_json::json!({
            "path": requested, "absolute_path": path, "size": size, "materialized": true,
            "content_hash": revision,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem::FilesystemTool;
    use crate::testing::AllowAllPolicy;
    use concerto_core::error::PolicyError;
    use concerto_core::executor::ToolExecutor;
    use concerto_core::traits::policy::AuditLog;
    use concerto_core::traits::PolicyEngine;
    use concerto_core::types::{PolicyAction, PolicyVerdict, SessionContext, ToolRegistry};
    use serde_json::{json, Value};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Policy {
        calls: Mutex<Vec<Value>>,
        refuse: Option<&'static str>,
        change_while_approving: Option<std::path::PathBuf>,
    }

    #[async_trait::async_trait]
    impl PolicyEngine for Policy {
        async fn evaluate(
            &self,
            action: &PolicyAction<'_>,
            _cancel: CancellationToken,
        ) -> Result<PolicyVerdict, PolicyError> {
            assert_eq!(action.tool_name, "filesystem");
            let operation = action.input["operation"].as_str().unwrap();
            self.calls.lock().unwrap().push(action.input.clone());
            if Some(operation) == self.refuse {
                return Ok(PolicyVerdict::Deny);
            }
            if let ("write", Some(path)) = (operation, &self.change_while_approving) {
                fs::write(path, "external revision").unwrap();
            }
            Ok(PolicyVerdict::Allow)
        }

        fn audit_log(&self) -> &dyn AuditLog {
            AllowAllPolicy.audit_log()
        }
    }

    fn executor(
        policy: Arc<Policy>,
        session: &SessionContext,
    ) -> (ToolExecutor, Arc<Mutex<VirtualFs>>) {
        let root = camino::Utf8PathBuf::from_path_buf(session.project_dir.clone()).unwrap();
        let tool = FilesystemTool::new(root);
        let overlay = tool.vfs().clone();
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(tool));
        (ToolExecutor::new(Arc::new(registry), policy), overlay)
    }

    fn change() -> Value {
        json!({"operation":"write", "path":"file", "old_string":"before", "new_string":"after"})
    }

    #[tokio::test]
    async fn exact_edit_presents_complete_text_to_policy_and_keeps_original_in_overlay() {
        let dir = tempfile::tempdir().unwrap();
        let session = SessionContext::new(concerto_core::ids::new_id(), dir.path().into());
        let path = dir.path().join("file");
        fs::write(&path, "π before\r\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
        }
        let policy = Arc::new(Policy::default());
        let (executor, overlay) = executor(policy.clone(), &session);
        executor.execute("filesystem", change(), &session, CancellationToken::new()).await.unwrap();
        assert_eq!(fs::read(&path).unwrap(), "π after\r\n".as_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o750);
        }
        let calls = policy.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["operation"], "read");
        assert_eq!(calls[1]["operation"], "write");
        assert_eq!(calls[1]["content"], "π after\r\n");
        assert_eq!(
            calls[1]["expected_content_hash"],
            blake3::hash("π before\r\n".as_bytes()).to_hex().as_str()
        );
        let key = path.canonicalize().unwrap();
        let vfs = overlay.lock().unwrap();
        let entry = vfs.get(Utf8Path::from_path(&key).unwrap()).unwrap();
        assert_eq!(entry.original_content(), Some("π before\r\n"));
        assert_eq!(entry.current_content(), Some("π after\r\n"));
    }

    #[tokio::test]
    async fn exact_edit_checks_each_permission_and_refuses_changed_disk_content() {
        for refuse in [Some("read"), Some("write"), None] {
            let dir = tempfile::tempdir().unwrap();
            let session = SessionContext::new(concerto_core::ids::new_id(), dir.path().into());
            let path = dir.path().join("file");
            fs::write(&path, "before").unwrap();
            let policy = Arc::new(Policy {
                refuse,
                change_while_approving: refuse.is_none().then(|| path.clone()),
                ..Policy::default()
            });
            let (executor, overlay) = executor(policy.clone(), &session);
            let error = executor
                .execute("filesystem", change(), &session, CancellationToken::new())
                .await
                .unwrap_err();
            if refuse.is_some() {
                assert!(matches!(error, ToolError::PolicyDenied { .. }), "{error:?}");
                assert_eq!(fs::read(&path).unwrap(), b"before");
            } else {
                assert!(matches!(error, ToolError::VirtualFsConflict { .. }), "{error:?}");
                assert_eq!(fs::read(&path).unwrap(), b"external revision");
            }
            assert_eq!(
                policy.calls.lock().unwrap().len(),
                if refuse == Some("read") { 1 } else { 2 }
            );
            assert!(overlay.lock().unwrap().changed_paths().is_empty());
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[tokio::test]
    async fn exact_edit_validates_revisions_and_channels_before_approval() {
        let dir = tempfile::tempdir().unwrap();
        let session = SessionContext::new(concerto_core::ids::new_id(), dir.path().into());
        let policy = Arc::new(Policy::default());
        let (executor, _) = executor(policy.clone(), &session);
        let path = dir.path().join("file");
        fs::write(&path, "before").unwrap();
        let hash = blake3::hash(b"before").to_hex().to_string();
        let pin = json!({"path":"file","operation":"write","content":"edited","expected_content_hash":hash});
        for (key, value) in [
            ("expected_content_hash", json!(42)),
            ("expected_content_hash", json!("invalid")),
            ("content_b64", json!("YQ==")),
            ("content", json!(null)),
            ("operation", json!("delete")),
        ] {
            let mut request = pin.clone();
            request[key] = value;
            assert!(executor
                .execute("filesystem", request, &session, CancellationToken::new())
                .await
                .is_err());
        }
        assert!(policy.calls.lock().unwrap().is_empty());
        let mut edit = change();
        edit["expected_content_hash"] = json!("0".repeat(64));
        assert!(executor
            .execute("filesystem", edit, &session, CancellationToken::new())
            .await
            .is_err());
        assert_eq!(fs::read(&path).unwrap(), b"before");
        assert_eq!(policy.calls.lock().unwrap().len(), 1);
        executor
            .execute("filesystem", pin.clone(), &session, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"edited");
        assert!(executor
            .execute("filesystem", pin, &session, CancellationToken::new())
            .await
            .is_err());
        assert_eq!(fs::read(&path).unwrap(), b"edited");
    }

    #[tokio::test]
    async fn create_only_cannot_overwrite_an_observed_file_or_a_pending_change() {
        let dir = tempfile::tempdir().unwrap();
        let session = SessionContext::new(concerto_core::ids::new_id(), dir.path().into());
        let (executor, vfs) = executor(Arc::new(Policy::default()), &session);
        let file = dir.path().join("nested/file");
        let request =
            json!({"operation":"write","path":"nested/file","content":"first","create_only":true});
        let run = |args| executor.execute("filesystem", args, &session, CancellationToken::new());
        run(request.clone()).await.unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"first");
        let canonical = camino::Utf8PathBuf::from_path_buf(file.canonicalize().unwrap()).unwrap();
        let mut another = request.clone();
        another["content"] = json!("second");
        assert!(run(another.clone()).await.is_err());
        assert_eq!(fs::read(&file).unwrap(), b"first");
        fs::remove_file(&file).unwrap();
        assert!(run(another.clone()).await.is_err());
        assert!(!file.exists());
        vfs.lock()
            .unwrap()
            .insert(VirtualFsEntry::Original { path: canonical.clone(), content: "old".into() });
        run(another).await.unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"second");
        assert!(matches!(
            vfs.lock().unwrap().get(&canonical),
            Some(VirtualFsEntry::Created { .. })
        ));
    }

    #[tokio::test]
    async fn exact_edit_wire_fields_are_normalized_before_authorization() {
        let dir = tempfile::tempdir().unwrap();
        let session = SessionContext::new(concerto_core::ids::new_id(), dir.path().into());
        let policy = Arc::new(Policy::default());
        let (executor, _) = executor(policy.clone(), &session);
        let path = dir.path().join("file");
        fs::write(&path, "before!").unwrap();
        let edit = json!({"filePath":"file","oldString":"before","newString":""});
        for (key, value) in [("path", json!("wrong")), ("replaceAll", json!(true))] {
            let mut bad = edit.clone();
            bad[key] = value;
            assert!(executor
                .execute("edit", bad, &session, CancellationToken::new())
                .await
                .is_err());
        }
        assert!(policy.calls.lock().unwrap().is_empty());
        executor.execute("edit", edit, &session, CancellationToken::new()).await.unwrap();
        let calls = policy.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["path"], "file");
        assert_eq!(calls[1]["content"], "!");
        assert_eq!(fs::read(&path).unwrap(), b"!");
    }

    #[tokio::test]
    async fn exact_edit_rejects_ambiguous_mixed_stale_missing_and_binary_input() {
        let dir = tempfile::tempdir().unwrap();
        let session = SessionContext::new(concerto_core::ids::new_id(), dir.path().into());
        let (executor, overlay) = executor(Arc::new(Policy::default()), &session);
        let path = dir.path().join("file");
        let edit =
            |input| executor.execute("filesystem", input, &session, CancellationToken::new());
        assert!(edit(change()).await.is_err());
        assert!(!path.exists());
        for bytes in [b"before before".as_slice(), b"no match", b"before\0", b"before\xff"] {
            fs::write(&path, bytes).unwrap();
            assert!(edit(change()).await.is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        fs::write(&path, "before").unwrap();
        for key in ["content", "content_b64", "expected_content_hash"] {
            let mut args = change();
            args[key] = json!("other");
            assert!(edit(args).await.is_err());
        }
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            executor.execute("filesystem", change(), &session, cancel).await,
            Err(ToolError::Cancelled)
        ));
        assert_eq!(fs::read(&path).unwrap(), b"before");
        assert!(overlay.lock().unwrap().changed_paths().is_empty());
    }
}
