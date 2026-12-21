//! Run exports can contain private project data. Replace the directory entry
//! with a fresh private file, never truncate through an existing link.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::Value;
use tempfile::NamedTempFile;

fn parent(path: &Path) -> &Path {
    path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

fn destination(path: &Path) -> io::Result<PathBuf> {
    if path
        .as_os_str()
        .as_encoded_bytes()
        .last()
        .is_some_and(|byte| std::path::is_separator(char::from(*byte)))
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "output requires a file name"));
    }
    let name = path.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "output requires a file name")
    })?;
    let directory = parent(path).canonicalize()?;
    Ok(directory.join(name))
}

/// Compare directory entries even before either output has been created.
/// Only the final name may be absent. Distinct hard links are safe because
/// each path will receive a separate, freshly created inode.
pub(super) fn collide(events: Option<&Path>, report: Option<&Path>) -> bool {
    let (Some(events), Some(report)) = (events, report) else { return false };
    if events == report {
        return true;
    }
    match (destination(events), destination(report)) {
        (Ok(events), Ok(report)) => {
            events == report
                || (cfg!(any(windows, target_os = "macos"))
                    && events.as_os_str().eq_ignore_ascii_case(report.as_os_str()))
        }
        _ => false, // The normal open path reports missing directories.
    }
}

/// An attachment can be a symlink. Replacing its target would also change
/// the selected input. Fail closed on a dangling final link before an event
/// stream has the chance to create a file at its destination.
pub(super) fn conflicts_with_input(output: Option<&Path>, input: &Path) -> bool {
    let Some(output) = output else { return false };
    if collide(Some(output), Some(input)) {
        return true;
    }
    match input.canonicalize() {
        Ok(target) => collide(Some(output), Some(&target)),
        Err(_) => input.is_symlink(),
    }
}

fn check_entry(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "output must be a regular file, without a symlink",
        )),
        Ok(metadata) if metadata.permissions().readonly() => {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "output file is read-only"))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Pin the report's directory before the agent starts. Recheck it before
/// publication so a changed directory link cannot redirect the report.
pub(super) struct Report {
    requested: PathBuf,
    resolved: io::Result<PathBuf>,
}

impl Report {
    pub(super) fn prepare(path: &Path) -> Self {
        let resolved = check_entry(path).and_then(|()| destination(path));
        Self { requested: path.into(), resolved }
    }

    pub(super) fn path(&self) -> &Path {
        &self.requested
    }

    pub(super) fn write(&self, value: &Value) -> io::Result<()> {
        let path = self
            .resolved
            .as_ref()
            .map_err(|error| io::Error::new(error.kind(), error.to_string()))?;
        if destination(&self.requested)? != *path || destination(path)? != *path {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "report directory changed during the run",
            ));
        }
        // Serialize the whole report before replacement so an error preserves
        // the previous result, even when the destination already exists.
        publish(path, |file| {
            let mut writer = io::BufWriter::new(&mut *file);
            serde_json::to_writer_pretty(&mut writer, value)?;
            writer.write_all(b"\n")?;
            writer.flush()?;
            drop(writer);
            file.sync_all()
        })?;
        Ok(())
    }
}

fn publish(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<File> {
    check_entry(path)?;
    let mut temporary = NamedTempFile::new_in(parent(path))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary.as_file().set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    write(temporary.as_file_mut())?;
    temporary.persist(path).map_err(|error| error.error)
}

/// Publish immediately so an external caller can follow lines as they arrive.
pub(super) fn open_events(path: &Path) -> io::Result<File> {
    publish(path, |_| Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn recognizes_a_shared_output_before_either_file_exists() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nested");
        fs::create_dir(&nested).unwrap();
        let trace = dir.path().join("events");
        assert!(collide(Some(&trace), Some(&nested.join("../events"))));
        assert!(!collide(Some(&trace), Some(&dir.path().join("report"))));
        assert!(!collide(Some(&trace), None));
        assert!(!trace.exists());
    }

    #[test]
    fn failed_replacement_preserves_the_last_complete_report() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report");
        fs::write(&path, "preserved").unwrap();
        let result = publish(&path, |file| {
            file.write_all(b"partial")?;
            Err(io::Error::other("disk write failure"))
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"preserved");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn directories_are_never_output_files() {
        let dir = tempfile::tempdir().unwrap();
        assert!(open_events(dir.path()).is_err());
        assert!(Report::prepare(dir.path()).write(&json!({})).is_err());
        assert!(dir.path().is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn replacing_a_shared_file_is_private_and_does_not_write_through_links() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original");
        fs::write(&original, "keep").unwrap();
        fs::set_permissions(&original, fs::Permissions::from_mode(0o644)).unwrap();
        let link = dir.path().join("link");
        symlink(&original, &link).unwrap();
        assert!(open_events(&link).is_err());
        assert!(Report::prepare(&link).write(&json!({})).is_err());
        let events = dir.path().join("events");
        let report = dir.path().join("report");
        fs::hard_link(&original, &events).unwrap();
        fs::hard_link(&original, &report).unwrap();
        open_events(&events).unwrap().write_all(b"event row").unwrap();
        Report::prepare(&report).write(&json!({"ok":true})).unwrap();
        for path in [&events, &report] {
            assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(fs::read(&original).unwrap(), b"keep");
        assert_eq!(fs::read(&events).unwrap(), b"event row");
        assert_eq!(fs::metadata(original).unwrap().permissions().mode() & 0o777, 0o644);
    }

    #[cfg(unix)]
    #[test]
    fn redirecting_a_report_parent_during_execution_is_refused() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("selected");
        let other = dir.path().join("other");
        fs::create_dir(&parent).unwrap();
        fs::create_dir(&other).unwrap();
        let report = Report::prepare(&parent.join("result"));
        fs::remove_dir(&parent).unwrap();
        symlink(&other, &parent).unwrap();
        assert!(report.write(&json!({"ok":true})).is_err());
        assert!(!other.join("result").exists());
    }
}
