//! Opening an explicit, regular input without following its final path component.
//! Callers own ancestor resolution, policy checks and limits on the bytes read.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;

fn validate(metadata: &fs::Metadata) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("refusing a reparse point"));
        }
    }
    if !metadata.is_file() {
        return Err(io::Error::other("expected a regular file without a symlink"));
    }
    Ok(())
}

/// Refuse links and special files. Check the opened handle as well as the
/// directory entry, so a path substitution cannot turn a bounded settings
/// read into a blocking pipe open or a read through a link.
pub fn open_regular(path: &Path) -> io::Result<File> {
    let before = fs::symlink_metadata(path)?;
    validate(&before)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let after = file.metadata()?;
    validate(&after)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != after.dev() || before.ino() != after.ino() {
            return Err(io::Error::other("file changed during open"));
        }
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regular_input_preserves_missing_files_and_rejects_directories() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("document");
        assert_eq!(open_regular(&file).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(open_regular(dir.path()).is_err());
        fs::write(&file, "valid").unwrap();
        assert_eq!(io::read_to_string(open_regular(&file).unwrap()).unwrap(), "valid");
    }

    #[cfg(unix)]
    #[test]
    fn regular_input_rejects_sockets_and_links_even_if_the_target_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        let file = dir.path().join("real");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert_ne!(open_regular(&link).unwrap_err().kind(), io::ErrorKind::NotFound);
        fs::write(&file, "private").unwrap();
        assert!(open_regular(&link).is_err());
        let socket = dir.path().join("socket");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert!(open_regular(&socket).is_err());
    }
}
