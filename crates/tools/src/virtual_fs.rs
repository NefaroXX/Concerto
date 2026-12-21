//! Virtual filesystem for staging file changes before committing to disk.
//!
//! All writes mutate an in-memory map only. Changes are flushed to the real
//! filesystem only when `commit_to_disk` is called.
//!
//! Commits are deterministic and validated. The entire staged set is checked
//! before anything is applied (preflight), entries are applied in ascending
//! byte order of their paths (never `HashMap` iteration order), and any
//! apply-phase failure returns a structured [`CommitError`] listing exactly
//! which paths were applied and which were not.

use camino::{Utf8Path, Utf8PathBuf};
use concerto_core::ToolError;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::collections::HashSet;

/// Returns the reserved Windows device name ([`crate::containment::WINDOWS_DEVICE_NAMES`])
/// when `path`'s final basename is one, matched case-insensitively. Only the
/// exact basename matches — `nul.txt` and `com10` are ordinary files and
/// return `None`. Windows normally refuses these names, but the `\\?\`
/// extended-length path prefix bypasses that check, so a literal 0-byte file
/// named `nul` can be materialized; the filesystem read/write/delete paths
/// reject such a target up front instead of touching a device or creating a
/// real file.
pub(crate) fn reserved_device_name(path: &Utf8Path) -> Option<&'static str> {
    let name = path.file_name()?;
    crate::containment::WINDOWS_DEVICE_NAMES
        .iter()
        .copied()
        .find(|device| name.eq_ignore_ascii_case(device))
}

/// Human-readable rejection reason for a reserved Windows device name.
pub(crate) fn reserved_device_reason(device: &str) -> String {
    format!("reserved Windows device name '{device}' cannot be used as a file path")
}

/// Rejects a resolved path whose final basename is a Windows reserved device
/// name (e.g. `nul`) with a clear error instead of creating/mutating a real
/// file (or hitting the device). `nul.txt` and `com10` are unaffected.
pub(crate) fn reject_reserved_device_name(path: &Utf8Path) -> Result<(), ToolError> {
    match reserved_device_name(path) {
        Some(device) => Err(ToolError::ExecutionFailed { message: reserved_device_reason(device) }),
        None => Ok(()),
    }
}

/// A single entry in the virtual filesystem.
///
/// Text entries (`Original`/`Modified`/`Deleted`/`Created`) hold UTF-8
/// content staged through [`VirtualFs::write`]; byte entries
/// (`CreatedBytes`/`ModifiedBytes`/`DeletedBytes`) hold arbitrary bytes
/// staged through [`VirtualFs::write_bytes`] (checkpoint byte-restore replays
/// banked bytes verbatim, including non-UTF-8 content the text overlay
/// cannot represent). Byte entries round-trip through commit/materialize
/// exactly; text-oriented views (`read`, diffs, hunks) treat them the way
/// `read_disk` treats binary files on disk — an informative placeholder,
/// never a guess.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum VirtualFsEntry {
    /// Cached disk observation, not a pending edit. Live reads consult disk.
    Original { path: Utf8PathBuf, content: String },
    /// File exists on disk and has been modified in-memory.
    Modified { path: Utf8PathBuf, original: String, current: String },
    /// File existed on disk but has been deleted in-memory.
    Deleted { path: Utf8PathBuf, original: String },
    /// File did not exist on disk and has been created in-memory.
    Created { path: Utf8PathBuf, current: String },
    /// File did not exist on disk and has been created with arbitrary bytes.
    CreatedBytes { path: Utf8PathBuf, current: Vec<u8> },
    /// File exists on disk and has been modified with arbitrary bytes.
    ModifiedBytes { path: Utf8PathBuf, original: Vec<u8>, current: Vec<u8> },
    /// File existed on disk but has been deleted; its staged original bytes.
    DeletedBytes { path: Utf8PathBuf, original: Vec<u8> },
}

impl VirtualFsEntry {
    /// Returns the path associated with this entry.
    pub fn path(&self) -> &Utf8Path {
        match self {
            VirtualFsEntry::Original { path, .. }
            | VirtualFsEntry::Modified { path, .. }
            | VirtualFsEntry::Deleted { path, .. }
            | VirtualFsEntry::Created { path, .. }
            | VirtualFsEntry::CreatedBytes { path, .. }
            | VirtualFsEntry::ModifiedBytes { path, .. }
            | VirtualFsEntry::DeletedBytes { path, .. } => path,
        }
    }

    /// Returns the current content of this entry, if any.
    ///
    /// Byte entries have no text view (`None` — use [`VirtualFs::read_bytes`]
    /// for the bytes); see [`VirtualFs::read`] for the placeholder contract.
    pub fn current_content(&self) -> Option<&str> {
        match self {
            VirtualFsEntry::Original { content, .. } => Some(content),
            VirtualFsEntry::Modified { current, .. } => Some(current),
            VirtualFsEntry::Deleted { .. } => None,
            VirtualFsEntry::Created { current, .. } => Some(current),
            VirtualFsEntry::CreatedBytes { .. }
            | VirtualFsEntry::ModifiedBytes { .. }
            | VirtualFsEntry::DeletedBytes { .. } => None,
        }
    }

    /// Returns the original content of this entry, if it existed on disk.
    ///
    /// Byte entries have no text view (`None`); the staged original bytes
    /// are only observable through byte-oriented operations.
    pub fn original_content(&self) -> Option<&str> {
        match self {
            VirtualFsEntry::Original { content, .. } => Some(content),
            VirtualFsEntry::Modified { original, .. } => Some(original),
            VirtualFsEntry::Deleted { original, .. } => Some(original),
            VirtualFsEntry::Created { .. } => None,
            VirtualFsEntry::CreatedBytes { .. }
            | VirtualFsEntry::ModifiedBytes { .. }
            | VirtualFsEntry::DeletedBytes { .. } => None,
        }
    }
}

/// Lightweight snapshot for checkpoint/restore operations.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VirtualFsSnapshot {
    entries: HashMap<Utf8PathBuf, VirtualFsEntry>,
}

impl VirtualFsSnapshot {
    /// Creates a new empty snapshot.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of entries in the snapshot.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns true if the snapshot contains no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// In-memory virtual filesystem backed by a `HashMap`.
///
/// All operations mutate the internal map only. Changes are not written to
/// the real filesystem until `commit_to_disk` is called.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VirtualFs {
    entries: HashMap<Utf8PathBuf, VirtualFsEntry>,
}

/// Placeholder text for staged byte entries, mirroring [`read_disk_text`]:
/// byte content is never guessed at as text — readers see the byte count.
fn binary_placeholder(byte_len: usize) -> String {
    format!("[binary file: {byte_len} bytes — contents not decoded]")
}

/// Reads a file from disk as text, tolerating binary content.
///
/// Files are read as raw bytes and decoded as UTF-8: valid text comes back
/// verbatim, while non-UTF-8 (binary) content yields a short informative
/// placeholder instead of an error, so reading or staging a binary file can
/// never fail a tool call. The placeholder carries the byte count for
/// transparency and deliberately omits the raw bytes.
fn read_disk_text(path: &std::path::Path) -> Result<String, ToolError> {
    let bytes = std::fs::read(path).map_err(ToolError::Io)?;
    match String::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(decoded) => Ok(binary_placeholder(decoded.into_bytes().len())),
    }
}

impl VirtualFs {
    /// Returns paths with changes relative to their recorded originals.
    /// A full text rejection has no diff, even while its restoration is pending.
    pub fn changed_paths(&self) -> Vec<&Utf8Path> {
        self.entries
            .iter()
            .filter(|(_, entry)| match entry {
                VirtualFsEntry::Original { .. } => false,
                VirtualFsEntry::Modified { original, current, .. } => original != current,
                _ => true,
            })
            .map(|(path, _)| path.as_path())
            .collect()
    }
    /// Creates a new empty virtual filesystem.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads the content of a tracked file at the given path.
    ///
    /// Returns an error if the file does not exist or has been deleted.
    /// Clean `Original` entries read current disk state; pending edits win.
    /// Byte entries read as the binary placeholder (same contract as
    /// [`read_disk_text` for binary files on disk); use [`VirtualFs::read_bytes`]
    /// for the exact bytes.
    pub fn read(&self, path: &Utf8Path) -> Result<String, ToolError> {
        reject_reserved_device_name(path)?;
        let entry = self.entries.get(path).ok_or_else(|| ToolError::ExecutionFailed {
            message: format!("file not found: {path}"),
        })?;

        match entry {
            VirtualFsEntry::Deleted { .. } | VirtualFsEntry::DeletedBytes { .. } => {
                Err(ToolError::ExecutionFailed {
                    message: format!("file has been deleted: {path}"),
                })
            }
            VirtualFsEntry::Original { .. } => read_disk_text(path.as_std_path()),
            VirtualFsEntry::Modified { current, .. } => Ok(current.clone()),
            VirtualFsEntry::Created { current, .. } => Ok(current.clone()),
            VirtualFsEntry::CreatedBytes { current, .. }
            | VirtualFsEntry::ModifiedBytes { current, .. } => {
                Ok(binary_placeholder(current.len()))
            }
        }
    }

    /// Reads the exact staged or on-disk bytes of a file at the given path.
    ///
    /// Staged entries win over disk (text entries contribute their UTF-8
    /// bytes); a clean `Original` or unstaged path reads current raw disk bytes,
    /// binary included. Cached binary placeholders are never returned as bytes.
    /// Returns an error if the file does not exist or has been deleted.
    pub fn read_bytes(&self, path: &Utf8Path) -> Result<Vec<u8>, ToolError> {
        reject_reserved_device_name(path)?;
        match self.entries.get(path) {
            Some(VirtualFsEntry::Deleted { .. } | VirtualFsEntry::DeletedBytes { .. }) => {
                return Err(ToolError::ExecutionFailed {
                    message: format!("file has been deleted: {path}"),
                });
            }
            Some(
                VirtualFsEntry::Modified { current, .. } | VirtualFsEntry::Created { current, .. },
            ) => {
                return Ok(current.as_bytes().to_vec());
            }
            Some(
                VirtualFsEntry::CreatedBytes { current, .. }
                | VirtualFsEntry::ModifiedBytes { current, .. },
            ) => {
                return Ok(current.clone());
            }
            Some(VirtualFsEntry::Original { .. }) | None => {}
        }
        std::fs::read(path.as_std_path()).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                ToolError::ExecutionFailed { message: format!("file not found: {path}") }
            } else {
                ToolError::Io(error)
            }
        })
    }

    fn read_limit_error(max_bytes: usize) -> ToolError {
        let hint = if max_bytes == 1024 * 1024 {
            ". Use a line range (start_line and end_line) to inspect a larger text file"
        } else {
            ""
        };
        ToolError::ExecutionFailed { message: format!("read exceeds {max_bytes} byte limit{hint}") }
    }

    /// Read staged or disk content with an allocation bound before cloning or reading.
    /// Clean originals use current disk bytes and the same bound as uncached files.
    pub fn read_bounded(&self, path: &Utf8Path, max_bytes: usize) -> Result<String, ToolError> {
        reject_reserved_device_name(path)?;
        let fail = || Self::read_limit_error(max_bytes);
        let content = match self.entries.get(path) {
            Some(
                VirtualFsEntry::Modified { current, .. } | VirtualFsEntry::Created { current, .. },
            ) => Some(current),
            Some(
                VirtualFsEntry::CreatedBytes { current, .. }
                | VirtualFsEntry::ModifiedBytes { current, .. },
            ) => {
                if current.len() > max_bytes {
                    return Err(fail());
                }
                return Ok(binary_placeholder(current.len()));
            }
            Some(VirtualFsEntry::Deleted { .. } | VirtualFsEntry::DeletedBytes { .. }) => {
                return Err(ToolError::ExecutionFailed {
                    message: "file is staged for deletion".into(),
                });
            }
            Some(VirtualFsEntry::Original { .. }) | None => None,
        };
        if let Some(content) = content {
            if content.len() > max_bytes {
                return Err(fail());
            }
            return Ok(content.clone());
        }
        Self::read_disk_text_bounded(path, max_bytes)
    }

    /// Read a regular file independently of any staged overlay. Always bound
    /// the actual read, including files that grow after the metadata check.
    pub(crate) fn read_disk_text_bounded(
        path: &Utf8Path,
        max_bytes: usize,
    ) -> Result<String, ToolError> {
        let bytes = Self::read_regular_file(path, max_bytes)?;
        String::from_utf8(bytes).map_err(|_| ToolError::ExecutionFailed {
            message: "bounded read requires UTF-8 text".into(),
        })
    }

    fn read_regular_file(path: &Utf8Path, max_bytes: usize) -> Result<Vec<u8>, ToolError> {
        use std::io::Read;
        reject_reserved_device_name(path)?;
        let metadata = std::fs::metadata(path)?;
        if !metadata.is_file() {
            return Err(ToolError::ExecutionFailed {
                message: "bounded reads require a regular file".into(),
            });
        }
        if metadata.len() > max_bytes as u64 {
            return Err(Self::read_limit_error(max_bytes));
        }
        let file = std::fs::File::open(path)?;
        let mut bytes = Vec::new();
        file.take((max_bytes as u64).saturating_add(1)).read_to_end(&mut bytes)?;
        if bytes.len() > max_bytes {
            return Err(Self::read_limit_error(max_bytes));
        }
        Ok(bytes)
    }

    /// Writes content to a file at the given path.
    ///
    /// If the file exists, it becomes `Modified`. If it does not exist, it
    /// becomes `Created`. UTF-8 content is staged verbatim; use
    /// [`VirtualFs::write_bytes`] for arbitrary bytes.
    pub fn write(&mut self, path: &Utf8Path, content: String) -> Result<(), ToolError> {
        self.stage_text(path, content)
    }

    /// Writes arbitrary bytes to a file at the given path.
    ///
    /// The byte-replay boundary (checkpoint restore replays banked bytes
    /// verbatim). Like [`VirtualFs::write`], staging preserves the supplied
    /// content exactly. UTF-8 bytes stage as text entries (reads,
    /// diffs, and appends keep working); non-UTF-8 bytes stage as byte
    /// entries (reads show the binary placeholder, commits write the exact
    /// bytes). If the file exists, it becomes `Modified`/`ModifiedBytes`;
    /// if it does not exist, it becomes `Created`/`CreatedBytes`.
    pub fn write_bytes(&mut self, path: &Utf8Path, bytes: Vec<u8>) -> Result<(), ToolError> {
        let path_buf = path.to_path_buf();
        match std::str::from_utf8(&bytes) {
            Ok(text) => self.stage_text(&path_buf, text.to_owned()),
            Err(_) => {
                match self.entries.get(&path_buf) {
                    Some(VirtualFsEntry::Original { content, .. }) => {
                        let original = content.as_bytes().to_vec();
                        self.entries.insert(
                            path_buf,
                            VirtualFsEntry::ModifiedBytes {
                                path: path.to_path_buf(),
                                original,
                                current: bytes,
                            },
                        );
                    }
                    Some(VirtualFsEntry::Modified { original, .. }) => {
                        let original = original.as_bytes().to_vec();
                        self.entries.insert(
                            path_buf,
                            VirtualFsEntry::ModifiedBytes {
                                path: path.to_path_buf(),
                                original,
                                current: bytes,
                            },
                        );
                    }
                    Some(VirtualFsEntry::Deleted { original, .. }) => {
                        let original = original.as_bytes().to_vec();
                        self.entries.insert(
                            path_buf,
                            VirtualFsEntry::ModifiedBytes {
                                path: path.to_path_buf(),
                                original,
                                current: bytes,
                            },
                        );
                    }
                    Some(VirtualFsEntry::Created { .. })
                    | Some(VirtualFsEntry::CreatedBytes { .. })
                    | None => {
                        self.entries.insert(
                            path_buf,
                            VirtualFsEntry::CreatedBytes {
                                path: path.to_path_buf(),
                                current: bytes,
                            },
                        );
                    }
                    Some(VirtualFsEntry::ModifiedBytes { original, .. }) => {
                        let original = original.clone();
                        self.entries.insert(
                            path_buf,
                            VirtualFsEntry::ModifiedBytes {
                                path: path.to_path_buf(),
                                original,
                                current: bytes,
                            },
                        );
                    }
                    Some(VirtualFsEntry::DeletedBytes { original, .. }) => {
                        let original = original.clone();
                        self.entries.insert(
                            path_buf,
                            VirtualFsEntry::ModifiedBytes {
                                path: path.to_path_buf(),
                                original,
                                current: bytes,
                            },
                        );
                    }
                }
                Ok(())
            }
        }
    }

    /// Stage text exactly as given, without typographic normalization.
    ///
    /// Shared transitions for [`VirtualFs::write`] and the
    /// [`VirtualFs::write_bytes`] UTF-8 path. Byte predecessors convert
    /// losslessly when their staged bytes are UTF-8, else the binary placeholder
    /// stands in as the original — text hunks can never address raw bytes,
    /// so the placeholder is the honest original there.
    fn stage_text(&mut self, path: &Utf8Path, content: String) -> Result<(), ToolError> {
        let path_buf = path.to_path_buf();
        match self.entries.get(&path_buf) {
            Some(VirtualFsEntry::Original { content: orig_content, .. }) => {
                let original = orig_content.clone();
                self.entries.insert(
                    path_buf,
                    VirtualFsEntry::Modified {
                        path: path.to_path_buf(),
                        original,
                        current: content,
                    },
                );
            }
            Some(VirtualFsEntry::Modified { original, .. }) => {
                let original = original.clone();
                self.entries.insert(
                    path_buf,
                    VirtualFsEntry::Modified {
                        path: path.to_path_buf(),
                        original,
                        current: content,
                    },
                );
            }
            Some(VirtualFsEntry::Deleted { original, .. }) => {
                let original = original.clone();
                self.entries.insert(
                    path_buf,
                    VirtualFsEntry::Modified {
                        path: path.to_path_buf(),
                        original,
                        current: content,
                    },
                );
            }
            Some(VirtualFsEntry::Created { .. }) | None => {
                self.entries.insert(
                    path_buf,
                    VirtualFsEntry::Created { path: path.to_path_buf(), current: content },
                );
            }
            // Byte predecessors holding valid UTF-8 (checked by the caller):
            // creations stay original-less; modifications keep a text
            // original decoded losslessly from the staged bytes.
            Some(VirtualFsEntry::CreatedBytes { .. }) => {
                self.entries.insert(
                    path_buf,
                    VirtualFsEntry::Created { path: path.to_path_buf(), current: content },
                );
            }
            Some(VirtualFsEntry::ModifiedBytes { original, .. }) => {
                let original = String::from_utf8(original.clone())
                    .unwrap_or_else(|_| binary_placeholder(original.len()));
                self.entries.insert(
                    path_buf,
                    VirtualFsEntry::Modified {
                        path: path.to_path_buf(),
                        original,
                        current: content,
                    },
                );
            }
            Some(VirtualFsEntry::DeletedBytes { original, .. }) => {
                let original = String::from_utf8(original.clone())
                    .unwrap_or_else(|_| binary_placeholder(original.len()));
                self.entries.insert(
                    path_buf,
                    VirtualFsEntry::Modified {
                        path: path.to_path_buf(),
                        original,
                        current: content,
                    },
                );
            }
        }
        Ok(())
    }
    /// Appends content to a file at the given path.
    ///
    /// Returns an error if the file does not exist, has been deleted, holds
    /// staged bytes, or its current disk content is not UTF-8. Binary data
    /// must not be replaced with an appended text placeholder.
    pub fn append(&mut self, path: &Utf8Path, content: &str) -> Result<(), ToolError> {
        if matches!(
            self.entries.get(path),
            Some(
                VirtualFsEntry::CreatedBytes { .. }
                    | VirtualFsEntry::ModifiedBytes { .. }
                    | VirtualFsEntry::DeletedBytes { .. }
            )
        ) {
            return Err(ToolError::ExecutionFailed {
                message: format!("cannot append text to binary-staged file: {path}"),
            });
        }
        let existing = if matches!(self.entries.get(path), Some(VirtualFsEntry::Original { .. })) {
            // Append to the current disk bytes, retaining exactly that text
            // as the preimage. A binary replacement must not become placeholder text.
            let content = String::from_utf8(self.read_bytes(path)?).map_err(|_| {
                ToolError::ExecutionFailed {
                    message: format!("cannot append text to binary file: {path}"),
                }
            })?;
            self.entries.insert(
                path.to_path_buf(),
                VirtualFsEntry::Original { path: path.to_path_buf(), content: content.clone() },
            );
            content
        } else {
            self.read(path)?
        };
        self.write(path, format!("{existing}{content}"))
    }

    /// Checks whether a tracked path exists. Clean originals consult disk;
    /// staged edits and deletions retain their overlay meaning. Untracked
    /// paths return false; use [`VirtualFs::exists_on_disk`] for those.
    pub fn exists(&self, path: &Utf8Path) -> bool {
        match self.entries.get(path) {
            Some(VirtualFsEntry::Deleted { .. } | VirtualFsEntry::DeletedBytes { .. }) => false,
            Some(VirtualFsEntry::Original { .. }) => self.exists_on_disk(path),
            Some(_) => true,
            None => false,
        }
    }

    /// Checks if a path exists on the real filesystem.
    pub fn exists_on_disk(&self, path: &Utf8Path) -> bool {
        path.as_std_path().exists()
    }

    /// Deletes a file at the given path.
    pub fn delete(&mut self, path: &Utf8Path) -> Result<(), ToolError> {
        // Check existence first to avoid borrow conflicts.
        if !self.entries.contains_key(path) {
            return Err(ToolError::ExecutionFailed { message: format!("file not found: {path}") });
        }

        let path_buf = path.to_path_buf();

        // Read the entry's original content (if any) then remove it.
        // Text and byte originals stay in their own representation: a
        // byte-staged deletion becomes `DeletedBytes`, never a lossy decode.
        match self.entries.get(path) {
            Some(VirtualFsEntry::Original { content, .. }) => {
                let original = content.clone();
                self.entries.insert(
                    path_buf,
                    VirtualFsEntry::Deleted { path: path.to_path_buf(), original },
                );
            }
            Some(VirtualFsEntry::Modified { original, .. }) => {
                let original = original.clone();
                self.entries.insert(
                    path_buf,
                    VirtualFsEntry::Deleted { path: path.to_path_buf(), original },
                );
            }
            Some(VirtualFsEntry::ModifiedBytes { original, .. }) => {
                let original = original.clone();
                self.entries.insert(
                    path_buf,
                    VirtualFsEntry::DeletedBytes { path: path.to_path_buf(), original },
                );
            }
            Some(VirtualFsEntry::Created { .. }) | Some(VirtualFsEntry::CreatedBytes { .. }) => {
                self.entries.remove(&path_buf);
            }
            Some(VirtualFsEntry::Deleted { .. } | VirtualFsEntry::DeletedBytes { .. }) => {
                return Err(ToolError::ExecutionFailed {
                    message: format!("file already deleted: {path}"),
                });
            }
            None => {
                return Err(ToolError::ExecutionFailed {
                    message: format!("file not found: {path}"),
                });
            }
        };

        Ok(())
    }

    /// Stages deletion of a file. If the file is not already in the VFS, it will be loaded from disk and then deleted.
    pub fn stage_delete(&mut self, path: &Utf8Path) -> Result<(), ToolError> {
        // A reserved device name is never a deletable file: on Windows the
        // bare name addresses the device (and a `\\?\` extended path can
        // address a literal `nul` file), so reject it explicitly.
        reject_reserved_device_name(path)?;
        if self.entries.contains_key(path) {
            return self.delete(path);
        }
        if path.as_std_path().exists() {
            // Load from disk as Original then delete. Binary content is
            // tolerated (placeholder text) so deleting binary files works.
            let content = read_disk_text(path.as_std_path())?;
            self.entries.insert(
                path.to_path_buf(),
                VirtualFsEntry::Original { path: path.to_path_buf(), content: content.clone() },
            );
            return self.delete(path);
        }
        Err(ToolError::ExecutionFailed { message: format!("file not found: {path}") })
    }

    /// Lists the entries in a directory.
    ///
    /// Returns paths that are direct children of the given directory path.
    pub fn list_dir(&self, dir: &Utf8Path) -> Result<Vec<Utf8PathBuf>, ToolError> {
        let mut results = Vec::new();
        let dir_with_sep = format!("{dir}/");

        for path in self.entries.keys() {
            let path_str = path.as_str();
            if path_str.starts_with(&dir_with_sep) {
                let relative = &path_str[dir_with_sep.len()..];
                if !relative.contains('/') {
                    results.push(path.clone());
                }
            }
        }

        results.sort();
        Ok(results)
    }

    /// Creates a directory entry in the virtual filesystem.
    ///
    /// Directories are tracked implicitly by the paths of their children.
    /// This method ensures the directory path is valid but does not create
    /// a separate entry.
    pub fn create_dir(&mut self, path: &Utf8Path) -> Result<(), ToolError> {
        // Directories are implicit in the virtual filesystem.
        // We validate the path is not already a file.
        if let Some(entry) = self.entries.get(path) {
            return match entry {
                VirtualFsEntry::Original { .. }
                | VirtualFsEntry::Modified { .. }
                | VirtualFsEntry::Created { .. }
                | VirtualFsEntry::CreatedBytes { .. }
                | VirtualFsEntry::ModifiedBytes { .. } => Err(ToolError::ExecutionFailed {
                    message: format!("path is a file, not a directory: {path}"),
                }),
                VirtualFsEntry::Deleted { .. } | VirtualFsEntry::DeletedBytes { .. } => {
                    // A deleted file at this path is fine; the directory can be created.
                    Ok(())
                }
            };
        }
        Ok(())
    }

    /// Reads a file from the real filesystem and registers it as an `Original`
    /// entry. Returns the file content.
    ///
    /// Staged changes are never clobbered: staged state wins over disk state.
    /// If the path already holds a staged `Modified`, `Created`, or `Deleted`
    /// entry, that entry is preserved and only the disk content is returned.
    /// Paths with no staged entry — or a clean `Original` entry — are
    /// (re)registered from the current disk state.
    ///
    /// Non-UTF-8 (binary) files do not fail the read: they are returned (and
    /// registered) as an informative `[binary file: N bytes …]` placeholder.
    pub fn read_disk(&mut self, path: &Utf8Path) -> Result<String, ToolError> {
        self.read_disk_versioned(path, usize::MAX).map(|(content, _)| content)
    }

    /// Return display content and the hash of the same raw disk read. Binary
    /// display placeholders must never become optimistic write versions.
    pub(crate) fn read_disk_versioned(
        &mut self,
        path: &Utf8Path,
        max_bytes: usize,
    ) -> Result<(String, String), ToolError> {
        let bytes = Self::read_regular_file(path, max_bytes)?;
        let hash = blake3::hash(&bytes).to_hex().to_string();
        let content = String::from_utf8(bytes)
            .unwrap_or_else(|error| binary_placeholder(error.as_bytes().len()));
        match self.entries.get(path) {
            Some(VirtualFsEntry::Original { .. }) | None => {
                self.entries.insert(
                    path.to_path_buf(),
                    VirtualFsEntry::Original { path: path.to_path_buf(), content: content.clone() },
                );
            }
            Some(VirtualFsEntry::Modified { .. })
            | Some(VirtualFsEntry::Created { .. })
            | Some(VirtualFsEntry::Deleted { .. })
            | Some(VirtualFsEntry::CreatedBytes { .. })
            | Some(VirtualFsEntry::ModifiedBytes { .. })
            | Some(VirtualFsEntry::DeletedBytes { .. }) => {
                // Staged change present: keep it; do not overwrite it.
            }
        }
        Ok((content, hash))
    }

    /// Moves a file from one path to another.
    ///
    /// Returns an error if the source does not exist or the destination
    /// already exists.
    ///
    /// The source is resolved through the overlay onto disk (ADR-62 §4): a
    /// staged entry wins, otherwise an existing on-disk file is loaded and
    /// moved. Only a source absent from both is "file not found". Bytes
    /// transfer byte-exact (never through the text placeholder).
    pub fn move_file(&mut self, from: &Utf8Path, to: &Utf8Path) -> Result<(), ToolError> {
        let source_key = self.resolve_transfer_source(from)?;
        let content = self.read_bytes(&source_key)?;

        if self.entries.contains_key(to) || self.exists_on_disk(to) {
            return Err(ToolError::ExecutionFailed {
                message: format!("destination already exists: {to}"),
            });
        }

        self.delete(&source_key)?;
        self.write_bytes(to, content)?;

        Ok(())
    }

    /// Copies a file from one path to another.
    ///
    /// Returns an error if the source does not exist or the destination
    /// already exists.
    ///
    /// Like [`VirtualFs::move_file`], the source is resolved through the
    /// overlay onto disk so an existing unstaged file can be copied. Bytes
    /// transfer byte-exact (never through the text placeholder).
    pub fn copy_file(&mut self, from: &Utf8Path, to: &Utf8Path) -> Result<(), ToolError> {
        let source_key = self.resolve_transfer_source(from)?;
        let content = self.read_bytes(&source_key)?;

        if self.entries.contains_key(to) || self.exists_on_disk(to) {
            return Err(ToolError::ExecutionFailed {
                message: format!("destination already exists: {to}"),
            });
        }

        self.write_bytes(to, content)?;
        Ok(())
    }

    /// Resolve a move/copy source key, reading through the overlay onto disk.
    ///
    /// Returns the overlay key holding the source (the exact key when staged,
    /// otherwise `path` after loading it from disk as an `Original`). Clean
    /// originals are refreshed so a move retains the current text preimage. A source
    /// that is neither staged nor on disk reports "file not found"; a staged
    /// deletion is returned as-is so it is never resurrected from disk.
    fn resolve_transfer_source(&mut self, path: &Utf8Path) -> Result<Utf8PathBuf, ToolError> {
        let key = self.find_entry_key(path).unwrap_or_else(|| path.to_path_buf());
        if !matches!(self.entries.get(&key), None | Some(VirtualFsEntry::Original { .. })) {
            return Ok(key);
        }
        // Untracked or clean: resolve against the current disk state (ADR-62 §4).
        match self.read_disk(&key) {
            Ok(_) => Ok(key),
            Err(ToolError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(ToolError::ExecutionFailed { message: format!("file not found: {path}") })
            }
            Err(error) => Err(error),
        }
    }

    /// Find the overlay key addressing `path`.
    ///
    /// The exact key is preferred. On Windows, a file may have been staged
    /// under the verbatim (`\\?\C:\...`) or plain (`C:\...`) spelling of the
    /// same path depending on which resolution branch ran (protected Desktop
    /// folders can make `canonicalize()` fail and fall back to lexical
    /// resolution), so a form-normalized fallback lookup is tried. Elsewhere
    /// this is an exact-key lookup.
    fn find_entry_key(&self, path: &Utf8Path) -> Option<Utf8PathBuf> {
        if self.entries.contains_key(path) {
            return Some(path.to_path_buf());
        }
        let host = crate::common::current_host();
        let wanted = crate::common::path_form_key(host, path);
        self.entries.keys().find(|key| crate::common::path_form_key(host, key) == wanted).cloned()
    }

    /// Commits all virtual entries to the real filesystem.
    ///
    /// Writes `Modified` and `Created` entries, removes `Deleted` entries.
    /// Returns a `CommitReport` with counts of created, modified, and deleted
    /// files.
    ///
    /// The commit is all-or-nothing with respect to validation: the entire
    /// staged set is validated first (path legality, staged file/directory
    /// conflicts, parent-directory availability) and if any entry fails
    /// validation, nothing is applied and a [`CommitError`] listing every
    /// offending path is returned.
    ///
    /// Entries are applied in ascending byte order of their paths, so the
    /// result never depends on `HashMap` iteration order. Every write
    /// materializes its parent directory (`create_dir_all`), and byte order
    /// guarantees a parent path is applied before any of its children, so
    /// parent directories always exist before child files are written.
    ///
    /// If the apply phase still fails part-way (e.g. a concurrent I/O error),
    /// the returned [`CommitError`] lists exactly which paths were applied and
    /// which failed, in the deterministic apply order, so callers can skip the
    /// applied paths and re-attempt the failed ones.
    pub fn commit_to_disk(&self) -> Result<CommitReport, CommitError> {
        let rejected = preflight_paths(
            &self.entries,
            &self.entries.keys().cloned().collect::<Vec<Utf8PathBuf>>(),
        );
        if !rejected.is_empty() {
            return Err(CommitError { applied: Vec::new(), rejected, failed: Vec::new() });
        }

        // Deterministic apply order: ascending byte order of paths. Byte order
        // also guarantees parents are applied before their children.
        let mut sorted: Vec<&VirtualFsEntry> = self.entries.values().collect();
        sorted.sort_by(|a, b| a.path().cmp(b.path()));

        let mut created = 0usize;
        let mut modified = 0usize;
        let mut deleted = 0usize;
        let mut applied: Vec<Utf8PathBuf> = Vec::new();
        let mut failed: Vec<CommitFailure> = Vec::new();

        for entry in sorted {
            match entry {
                VirtualFsEntry::Original { .. } => {}
                VirtualFsEntry::Modified { path, current, .. } => {
                    match std::fs::write(path.as_std_path(), current) {
                        Ok(()) => {
                            applied.push(path.clone());
                            modified += 1;
                        }
                        Err(error) => failed
                            .push(CommitFailure { path: path.clone(), reason: error.to_string() }),
                    }
                }
                VirtualFsEntry::ModifiedBytes { path, current, .. } => {
                    match std::fs::write(path.as_std_path(), current.as_slice()) {
                        Ok(()) => {
                            applied.push(path.clone());
                            modified += 1;
                        }
                        Err(error) => failed
                            .push(CommitFailure { path: path.clone(), reason: error.to_string() }),
                    }
                }
                VirtualFsEntry::Deleted { path, .. }
                | VirtualFsEntry::DeletedBytes { path, .. } => {
                    match std::fs::remove_file(path.as_std_path()) {
                        Ok(()) => {
                            applied.push(path.clone());
                            deleted += 1;
                        }
                        Err(error) => failed
                            .push(CommitFailure { path: path.clone(), reason: error.to_string() }),
                    }
                }
                VirtualFsEntry::Created { path, current, .. } => {
                    let parent_result = match path.parent() {
                        Some(parent) if !parent.as_str().is_empty() => {
                            std::fs::create_dir_all(parent.as_std_path())
                        }
                        _ => Ok(()),
                    };
                    if let Err(error) = parent_result {
                        failed
                            .push(CommitFailure { path: path.clone(), reason: error.to_string() });
                        continue;
                    }
                    match std::fs::write(path.as_std_path(), current) {
                        Ok(()) => {
                            applied.push(path.clone());
                            created += 1;
                        }
                        Err(error) => failed
                            .push(CommitFailure { path: path.clone(), reason: error.to_string() }),
                    }
                }
                VirtualFsEntry::CreatedBytes { path, current, .. } => {
                    let parent_result = match path.parent() {
                        Some(parent) if !parent.as_str().is_empty() => {
                            std::fs::create_dir_all(parent.as_std_path())
                        }
                        _ => Ok(()),
                    };
                    if let Err(error) = parent_result {
                        failed
                            .push(CommitFailure { path: path.clone(), reason: error.to_string() });
                        continue;
                    }
                    match std::fs::write(path.as_std_path(), current.as_slice()) {
                        Ok(()) => {
                            applied.push(path.clone());
                            created += 1;
                        }
                        Err(error) => failed
                            .push(CommitFailure { path: path.clone(), reason: error.to_string() }),
                    }
                }
            }
        }

        if failed.is_empty() {
            Ok(CommitReport { created, modified, deleted })
        } else {
            Err(CommitError { applied, rejected: Vec::new(), failed })
        }
    }

    /// Reverts a specific diff hunk for a file.
    ///
    /// `hunk_index` is the zero-based index of the hunk to reject.
    /// Returns an error if the path does not exist or the hunk index is invalid.
    pub fn reject_hunk(&mut self, path: &Utf8Path, hunk_index: usize) -> Result<(), ToolError> {
        self.reject_hunks(path, &[hunk_index])
    }

    /// Re-evaluate all rejected change hunks from the entry's original and
    /// current content in one pass. This avoids hunk indexes shifting after an
    /// earlier rejection. Byte entries are not hunk-diffable (text hunks
    /// cannot address raw bytes) and refuse loudly.
    pub fn reject_hunks(
        &mut self,
        path: &Utf8Path,
        hunk_indices: &[usize],
    ) -> Result<(), ToolError> {
        let entry = self.entries.get(path).ok_or_else(|| ToolError::ExecutionFailed {
            message: format!("file not found: {path}"),
        })?;
        // A disk observation has no proposed changes to reject. Do not turn
        // a no-op review into a staged write that would shadow later disk edits.
        if matches!(entry, VirtualFsEntry::Original { .. }) && hunk_indices.is_empty() {
            return Ok(());
        }

        let original = match entry {
            VirtualFsEntry::Original { content, .. } => content.clone(),
            VirtualFsEntry::Modified { original, .. } => original.clone(),
            VirtualFsEntry::Deleted { original, .. } => original.clone(),
            VirtualFsEntry::Created { .. } => String::new(),
            VirtualFsEntry::CreatedBytes { .. }
            | VirtualFsEntry::ModifiedBytes { .. }
            | VirtualFsEntry::DeletedBytes { .. } => {
                return Err(ToolError::ExecutionFailed {
                    message: format!("binary-staged file is not hunk-diffable: {path}"),
                });
            }
        };

        let current = match entry {
            VirtualFsEntry::Original { content, .. } => content.clone(),
            VirtualFsEntry::Modified { current, .. } => current.clone(),
            VirtualFsEntry::Deleted { .. } => String::new(),
            VirtualFsEntry::Created { current, .. } => current.clone(),
            VirtualFsEntry::CreatedBytes { .. }
            | VirtualFsEntry::ModifiedBytes { .. }
            | VirtualFsEntry::DeletedBytes { .. } => {
                return Err(ToolError::ExecutionFailed {
                    message: format!("binary-staged file is not hunk-diffable: {path}"),
                });
            }
        };
        let rejected = hunk_indices.iter().copied().collect::<HashSet<_>>();
        let new_content = crate::diff::reject_change_hunks(&original, &current, &rejected)?;

        // Update the entry.
        if matches!(entry, VirtualFsEntry::Created { .. }) {
            if new_content.is_empty() {
                self.entries.remove(path);
            } else {
                self.entries.insert(
                    path.to_path_buf(),
                    VirtualFsEntry::Created { path: path.to_path_buf(), current: new_content },
                );
            }
        } else {
            // Even a full rejection is a pending restoration write. Marking
            // it Original would let a subsequent live read replace the user's
            // decision with the still-modified disk contents.
            self.entries.insert(
                path.to_path_buf(),
                VirtualFsEntry::Modified {
                    path: path.to_path_buf(),
                    original,
                    current: new_content,
                },
            );
        }

        Ok(())
    }

    /// Materialize only the reviewed paths. A missing VFS entry means a
    /// rejected created file and is removed from disk.
    ///
    /// Paths are applied in ascending byte order so the outcome does not
    /// depend on `HashMap` iteration order. The whole requested set is
    /// validated before anything is written: if any path is illegal or
    /// conflicts with a staged ancestor, nothing is applied and an error
    /// listing the offending paths is returned.
    pub fn materialize_paths(&self, paths: &[Utf8PathBuf]) -> Result<(), ToolError> {
        let mut sorted = paths.to_vec();
        sorted.sort();

        let rejected = preflight_paths(&self.entries, &sorted);
        if !rejected.is_empty() {
            let mut message = format!("materialize rejected {} path(s):", rejected.len());
            for failure in &rejected {
                use std::fmt::Write;
                write!(&mut message, "\n  {}: {}", failure.path, failure.reason).ok();
            }
            return Err(ToolError::ExecutionFailed { message });
        }

        for path in &sorted {
            match self.entries.get(path) {
                Some(VirtualFsEntry::Original { content, .. }) => {
                    std::fs::write(path.as_std_path(), content).map_err(ToolError::Io)?;
                }
                Some(VirtualFsEntry::Modified { current, .. })
                | Some(VirtualFsEntry::Created { current, .. }) => {
                    if let Some(parent) = path.parent() {
                        if !parent.as_str().is_empty() {
                            std::fs::create_dir_all(parent.as_std_path()).map_err(ToolError::Io)?;
                        }
                    }
                    std::fs::write(path.as_std_path(), current).map_err(ToolError::Io)?;
                }
                Some(VirtualFsEntry::ModifiedBytes { current, .. })
                | Some(VirtualFsEntry::CreatedBytes { current, .. }) => {
                    if let Some(parent) = path.parent() {
                        if !parent.as_str().is_empty() {
                            std::fs::create_dir_all(parent.as_std_path()).map_err(ToolError::Io)?;
                        }
                    }
                    std::fs::write(path.as_std_path(), current.as_slice())
                        .map_err(ToolError::Io)?;
                }
                Some(VirtualFsEntry::Deleted { .. })
                | Some(VirtualFsEntry::DeletedBytes { .. })
                | None => match std::fs::remove_file(path.as_std_path()) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(ToolError::Io(error)),
                },
            }
        }
        Ok(())
    }

    /// Creates a cheap snapshot of the current virtual filesystem state.
    pub fn snapshot(&self) -> VirtualFsSnapshot {
        VirtualFsSnapshot { entries: self.entries.clone() }
    }

    /// Restores the virtual filesystem from a snapshot.
    pub fn restore(&mut self, snapshot: VirtualFsSnapshot) {
        self.entries = snapshot.entries;
    }

    /// Returns the number of entries in the virtual filesystem.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns true if the virtual filesystem contains no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns a reference to an entry by path.
    pub fn get(&self, path: &Utf8Path) -> Option<&VirtualFsEntry> {
        self.entries.get(path)
    }

    /// Inserts an entry into the virtual filesystem.
    pub fn insert(&mut self, entry: VirtualFsEntry) {
        let path = entry.path().to_path_buf();
        self.entries.insert(path, entry);
    }

    /// Removes any staged entry for `path`, making the real filesystem the
    /// authority for it again.
    ///
    /// Unlike `delete` (which stages a `Deleted` entry), this drops the entry
    /// entirely. Use it when an external writer — e.g. the desktop editor's
    /// Save/Delete — has already changed the on-disk file: keeping a stale
    /// staged entry would shadow the newer disk state on the next read.
    ///
    /// No-op when nothing is staged for `path`.
    pub fn unstage(&mut self, path: &Utf8Path) {
        self.entries.remove(path);
    }
}

/// Report of a commit operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitReport {
    pub created: usize,
    pub modified: usize,
    pub deleted: usize,
}

/// A single path that could not be committed to disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitFailure {
    /// The path that could not be committed.
    pub path: Utf8PathBuf,
    /// Human-readable reason for the failure.
    pub reason: String,
}

/// Error returned by [`VirtualFs::commit_to_disk`] when the staged set cannot
/// be applied in full.
///
/// Validation is all-or-nothing: when `rejected` is non-empty, nothing was
/// written to disk and callers may fix the offending entries and retry. When
/// the apply phase fails part-way (`rejected` is empty and `failed` is not),
/// `applied` lists exactly which entries were already written, in the
/// deterministic apply order, so a caller can recover by skipping `applied`
/// paths and re-attempting `failed` paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitError {
    /// Paths successfully applied before the failure (deterministic order).
    pub applied: Vec<Utf8PathBuf>,
    /// Paths rejected by preflight validation; nothing was applied.
    pub rejected: Vec<CommitFailure>,
    /// Paths that failed during the apply phase.
    pub failed: Vec<CommitFailure>,
}

impl std::fmt::Display for CommitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "virtual fs commit failed")?;
        if !self.rejected.is_empty() {
            write!(f, "; preflight rejected {} path(s):", self.rejected.len())?;
            for failure in &self.rejected {
                write!(f, "\n  {}: {}", failure.path, failure.reason)?;
            }
        }
        if !self.applied.is_empty() {
            write!(f, "; applied {} path(s) before failure:", self.applied.len())?;
            for path in &self.applied {
                write!(f, "\n  {path}")?;
            }
        }
        if !self.failed.is_empty() {
            write!(f, "; apply failed for {} path(s):", self.failed.len())?;
            for failure in &self.failed {
                write!(f, "\n  {}: {}", failure.path, failure.reason)?;
            }
        }
        Ok(())
    }
}

impl std::error::Error for CommitError {}

/// Returns a reason when `path` is not safe to commit: it must be absolute
/// with no `.`/`..` components.
///
/// Callers anchor paths to the workspace root with `resolve_path`, which
/// produces canonical absolute paths; this is a second line of defense so a
/// commit can never write relative to the process working directory or escape
/// via parent traversal.
fn path_legality_error(path: &Utf8Path) -> Option<String> {
    if path.as_str().is_empty() {
        return Some("path is empty".into());
    }
    if !path.is_absolute() {
        return Some(
            "path is not absolute; commit requires a path resolved against the workspace root"
                .into(),
        );
    }
    if path
        .components()
        .any(|c| matches!(c, camino::Utf8Component::ParentDir | camino::Utf8Component::CurDir))
    {
        return Some("path contains '.' or '..' components".into());
    }
    None
}

/// Returns the nearest staged ancestor of `path`.
///
/// A staged entry at an ancestor is always a conflict: file entries
/// (`Original`/`Modified`/`Created`) occupy the ancestor path as a file, and a
/// staged deletion removes a file there, so a child cannot be created under
/// it either way.
fn staged_ancestor(
    entries: &HashMap<Utf8PathBuf, VirtualFsEntry>,
    path: &Utf8Path,
) -> Option<Utf8PathBuf> {
    let mut parent = path.parent();
    while let Some(p) = parent {
        if p.as_str().is_empty() {
            break;
        }
        if entries.contains_key(p) {
            return Some(p.to_path_buf());
        }
        parent = p.parent();
    }
    None
}

/// Checks the disk state observable before applying `path`. Returns a reason
/// when an ancestor exists as a file (blocking directory creation) or when the
/// path itself exists as a directory (blocking a file write or deletion).
///
/// This check is best-effort: disk state can change between validation and
/// application, so apply-phase failures are still reported via
/// [`CommitError::failed`].
fn disk_state_failure(path: &Utf8Path, is_deletion: bool) -> Option<String> {
    let mut parent = path.parent();
    while let Some(p) = parent {
        if p.as_str().is_empty() {
            break;
        }
        if p.as_std_path().is_file() {
            return Some(format!("parent directory '{p}' exists as a file"));
        }
        parent = p.parent();
    }
    let on_disk = path.as_std_path();
    if on_disk.is_dir() {
        return Some(if is_deletion {
            "path exists as a directory; only files can be deleted".into()
        } else {
            "path exists as a directory; a file is expected".into()
        });
    }
    None
}

/// Validates a set of paths (the full staged set for a commit, or a
/// caller-selected subset for `materialize_paths`) before anything is applied.
/// Returns the list of offending paths; an empty list means the operation is
/// safe to apply.
fn preflight_paths(
    entries: &HashMap<Utf8PathBuf, VirtualFsEntry>,
    paths: &[Utf8PathBuf],
) -> Vec<CommitFailure> {
    let mut failures = Vec::new();
    for path in paths {
        if let Some(reason) = path_legality_error(path) {
            failures.push(CommitFailure { path: path.clone(), reason });
            continue;
        }
        // A reserved Windows device name must never be materialized as a real
        // file: on Windows the `\\?\` extended-path prefix bypasses the
        // reserved-name check, so writing `nul` would create a literal 0-byte
        // file instead of an error.
        if let Some(device) = reserved_device_name(path) {
            failures
                .push(CommitFailure { path: path.clone(), reason: reserved_device_reason(device) });
            continue;
        }
        if let Some(ancestor) = staged_ancestor(entries, path) {
            failures.push(CommitFailure {
                path: path.clone(),
                reason: format!(
                    "conflicts with staged path '{ancestor}': a staged path cannot contain children"
                ),
            });
            continue;
        }
        let is_deletion = matches!(
            entries.get(path),
            Some(VirtualFsEntry::Deleted { .. } | VirtualFsEntry::DeletedBytes { .. }) | None
        );
        if let Some(reason) = disk_state_failure(path, is_deletion) {
            failures.push(CommitFailure { path: path.clone(), reason });
        }
    }
    failures
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies bounded reads reject oversized disk and staged content before returning a copy.
    #[test]
    fn bounded_read_checks_disk_and_overlay_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("bounded.txt")).unwrap();
        std::fs::write(&path, "12345").unwrap();
        let mut vfs = VirtualFs::default();
        assert!(vfs.read_bounded(&path, 4).is_err());
        assert_eq!(vfs.read_bounded(&path, 5).unwrap(), "12345");
        vfs.write(&path, "ééé".into()).unwrap();
        assert!(vfs.read_bounded(&path, 5).is_err());
        assert_eq!(vfs.read_bounded(&path, 6).unwrap(), "ééé");
        assert!(vfs.read_bounded(&path, 0).is_err());
    }

    #[test]
    fn freshness_text_reads_follow_external_changes_and_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("live.txt")).unwrap();
        std::fs::write(&path, "before").unwrap();
        let mut vfs = VirtualFs::new();
        vfs.read_disk(&path).unwrap();
        let cached = vfs.snapshot();
        vfs.reject_hunks(&path, &[]).unwrap();
        assert!(vfs.reject_hunks(&path, &[0]).is_err());
        assert!(matches!(vfs.get(&path), Some(VirtualFsEntry::Original { .. })));

        std::fs::write(&path, "after!").unwrap();
        assert_eq!(vfs.read(&path).unwrap(), "after!");
        // Restoring an overlay snapshot is not a rollback of external disk I/O.
        vfs.restore(cached);
        assert_eq!(vfs.read(&path).unwrap(), "after!");
        std::fs::remove_file(&path).unwrap();
        assert!(vfs.read(&path).is_err());
        assert!(!vfs.exists(&path));
    }

    #[test]
    fn freshness_byte_reads_and_transfers_use_actual_disk_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let path = root.join("live.bin");
        std::fs::write(&path, [0xff, 0x00]).unwrap();
        let mut vfs = VirtualFs::new();
        vfs.read_disk(&path).unwrap();
        // The cached text placeholder must never become a binary file's bytes.
        assert_eq!(vfs.read_bytes(&path).unwrap(), [0xff, 0x00]);
        std::fs::write(&path, [0xfe, 0x01, 0x02]).unwrap();
        assert_eq!(vfs.read_bytes(&path).unwrap(), [0xfe, 0x01, 0x02]);
        let copy = root.join("copy.bin");
        vfs.copy_file(&path, &copy).unwrap();
        assert_eq!(vfs.read_bytes(&copy).unwrap(), [0xfe, 0x01, 0x02]);
        std::fs::remove_file(&path).unwrap();
        assert!(vfs.read_bytes(&path).is_err());
    }

    #[test]
    fn freshness_bounded_reads_enforce_limits_on_current_disk_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("live.txt")).unwrap();
        std::fs::write(&path, "old").unwrap();
        let mut vfs = VirtualFs::new();
        vfs.read_disk(&path).unwrap();
        std::fs::write(&path, "larger").unwrap();
        assert!(vfs.read_bounded(&path, 3).is_err());
        assert_eq!(vfs.read_bounded(&path, 6).unwrap(), "larger");
        std::fs::write(&path, "é").unwrap();
        assert_eq!(vfs.read_bounded(&path, 2).unwrap(), "é");
        std::fs::write(&path, [0xff]).unwrap();
        assert!(vfs.read_bounded(&path, 2).is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(vfs.read_bounded(&path, 6).is_err());
    }

    #[test]
    fn freshness_append_uses_current_disk_content_and_retains_its_preimage() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("live.txt")).unwrap();
        std::fs::write(&path, "old").unwrap();
        let mut vfs = VirtualFs::new();
        vfs.read_disk(&path).unwrap();
        std::fs::write(&path, "external").unwrap();
        vfs.append(&path, " + appended").unwrap();
        assert_eq!(vfs.read(&path).unwrap(), "external + appended");
        assert_eq!(vfs.get(&path).unwrap().original_content(), Some("external"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "external");
    }

    #[test]
    fn freshness_append_rejects_an_external_binary_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("live.txt")).unwrap();
        std::fs::write(&path, "text").unwrap();
        let mut vfs = VirtualFs::new();
        vfs.read_disk(&path).unwrap();
        std::fs::write(&path, [0xff, 0x00]).unwrap();
        assert!(vfs.append(&path, "suffix").is_err());
        assert!(vfs.changed_paths().is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), [0xff, 0x00]);
        assert_eq!(vfs.read_bytes(&path).unwrap(), [0xff, 0x00]);
    }

    #[test]
    fn freshness_move_preserves_the_current_source_text_preimage() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let source = root.join("source.txt");
        let destination = root.join("destination.txt");
        std::fs::write(&source, "old").unwrap();
        let mut vfs = VirtualFs::new();
        vfs.read_disk(&source).unwrap();
        std::fs::write(&source, "external").unwrap();
        vfs.move_file(&source, &destination).unwrap();
        assert_eq!(vfs.read(&destination).unwrap(), "external");
        assert_eq!(vfs.get(&source).unwrap().original_content(), Some("external"));
        assert!(vfs.read(&source).is_err());
        assert_eq!(std::fs::read_to_string(&source).unwrap(), "external");
    }

    #[test]
    fn freshness_staged_entries_keep_precedence_over_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("staged.txt")).unwrap();
        for entry in [
            VirtualFsEntry::Created { path: path.clone(), current: "staged".into() },
            VirtualFsEntry::Modified {
                path: path.clone(),
                original: "old".into(),
                current: "staged".into(),
            },
            VirtualFsEntry::CreatedBytes { path: path.clone(), current: vec![0xff] },
            VirtualFsEntry::ModifiedBytes {
                path: path.clone(),
                original: vec![0xfe],
                current: vec![0xff],
            },
            VirtualFsEntry::Deleted { path: path.clone(), original: "old".into() },
            VirtualFsEntry::DeletedBytes { path: path.clone(), original: vec![0xfe] },
        ] {
            std::fs::write(&path, "external").unwrap();
            let mut vfs = VirtualFs::new();
            vfs.insert(entry.clone());
            let snapshot = vfs.snapshot();
            vfs.read_disk(&path).unwrap();
            assert_eq!(vfs.get(&path), Some(&entry));
            vfs.restore(snapshot);
            match entry {
                VirtualFsEntry::Deleted { .. } | VirtualFsEntry::DeletedBytes { .. } => {
                    assert!(vfs.read(&path).is_err());
                    assert!(vfs.read_bytes(&path).is_err());
                    assert!(vfs.read_bounded(&path, 100).is_err());
                }
                VirtualFsEntry::CreatedBytes { .. } | VirtualFsEntry::ModifiedBytes { .. } => {
                    assert_eq!(vfs.read_bytes(&path).unwrap(), [0xff]);
                    assert_eq!(vfs.read(&path).unwrap(), binary_placeholder(1));
                    assert_eq!(vfs.read_bounded(&path, 1).unwrap(), binary_placeholder(1));
                }
                _ => {
                    assert_eq!(vfs.read(&path).unwrap(), "staged");
                    assert_eq!(vfs.read_bytes(&path).unwrap(), b"staged");
                    assert_eq!(vfs.read_bounded(&path, 6).unwrap(), "staged");
                }
            }
        }
    }

    #[test]
    fn freshness_full_rejection_remains_authoritative_until_materialized() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("review.txt")).unwrap();
        std::fs::write(&path, "modified\n").unwrap();
        let mut vfs = VirtualFs::new();
        vfs.insert(VirtualFsEntry::Modified {
            path: path.clone(),
            original: "original\n".into(),
            current: "modified\n".into(),
        });
        vfs.reject_hunks(&path, &[0]).unwrap();
        let restored = vfs.snapshot();
        vfs.read_disk(&path).unwrap();
        assert_eq!(vfs.read(&path).unwrap(), "original\n");
        assert_eq!(vfs.read_bytes(&path).unwrap(), b"original\n");
        assert_eq!(vfs.read_bounded(&path, 9).unwrap(), "original\n");
        assert!(vfs.changed_paths().is_empty());
        vfs.restore(restored);
        vfs.materialize_paths(std::slice::from_ref(&path)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "original\n");
    }

    #[test]
    fn virtual_fs_read_write() {
        let mut fs = VirtualFs::new();
        fs.write(Utf8Path::new("test.txt"), "hello".to_string()).unwrap();
        assert_eq!(fs.read(Utf8Path::new("test.txt")).unwrap(), "hello");
    }

    #[test]
    fn virtual_fs_append() {
        let mut fs = VirtualFs::new();
        fs.write(Utf8Path::new("test.txt"), "hello".to_string()).unwrap();
        fs.append(Utf8Path::new("test.txt"), " world").unwrap();
        assert_eq!(fs.read(Utf8Path::new("test.txt")).unwrap(), "hello world");
    }

    #[test]
    fn write_preserves_unicode_through_staging_and_commit() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("data.json")).unwrap();
        let mut fs = VirtualFs::new();
        let original = "{\"message\":\"“hello” →\"}\n";
        let updated = "{\"message\":\"‘hi’ ‐‑‒–\u{00a0}\u{202f}東京\"}\n";
        fs.write(&path, original.into()).unwrap();
        assert_eq!(fs.read_bytes(&path).unwrap(), original.as_bytes());
        fs.commit_to_disk().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original.as_bytes());

        // An overwrite retains the exact original for diff/rejection and
        // stages the supplied replacement without altering either version.
        let mut fs = VirtualFs::new();
        fs.read_disk(&path).unwrap();
        fs.write(&path, updated.into()).unwrap();
        assert_eq!(fs.get(&path).unwrap().original_content(), Some(original));
        assert_eq!(fs.read_bytes(&path).unwrap(), updated.as_bytes());
        fs.commit_to_disk().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), updated.as_bytes());
    }

    #[test]
    fn write_preserves_em_dash_in_vfs() {
        let mut fs = VirtualFs::new();
        fs.write(Utf8Path::new("test.txt"), "prose \u{2014} keep".to_string()).unwrap();
        assert_eq!(fs.read(Utf8Path::new("test.txt")).unwrap(), "prose \u{2014} keep");
    }

    #[test]
    fn write_bytes_binary_stages_bytes_and_reads_placeholder() {
        let mut fs = VirtualFs::new();
        let path = Utf8Path::new("bin.dat");
        let bytes = vec![0x00, 0xFF, 0xFE, 0x01, 0x02];
        fs.write_bytes(path, bytes.clone()).unwrap();
        assert!(matches!(fs.get(path), Some(VirtualFsEntry::CreatedBytes { .. })));
        assert_eq!(fs.read(path).unwrap(), binary_placeholder(bytes.len()));
        assert_eq!(fs.read_bytes(path).unwrap(), bytes);
        // No text view for byte entries.
        assert_eq!(fs.get(path).unwrap().current_content(), None);
        assert_eq!(fs.get(path).unwrap().original_content(), None);
    }

    #[test]
    fn write_bytes_utf8_stages_verbatim_text() {
        // Byte replay preserves UTF-8 content as text without changing bytes.
        let mut fs = VirtualFs::new();
        let path = Utf8Path::new("quotes.txt");
        let text = "say \u{201C}hi\u{201D}";
        fs.write_bytes(path, text.as_bytes().to_vec()).unwrap();
        assert!(matches!(fs.get(path), Some(VirtualFsEntry::Created { .. })));
        assert_eq!(fs.read(path).unwrap(), text);
        assert_eq!(fs.read_bytes(path).unwrap(), text.as_bytes());
    }

    #[test]
    fn write_bytes_over_existing_file_stages_modified_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("f.bin")).unwrap();
        std::fs::write(&path, b"old-text").unwrap();
        let mut fs = VirtualFs::new();
        fs.read_disk(&path).unwrap();
        let bytes = vec![0xFF, 0x00, 0x01];
        fs.write_bytes(&path, bytes.clone()).unwrap();
        assert!(matches!(fs.get(&path), Some(VirtualFsEntry::ModifiedBytes { .. })));
        // Commit round-trips the exact bytes to disk.
        fs.commit_to_disk().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn delete_of_binary_staged_file_keeps_byte_original() {
        // Fresh binary creations delete to "removed" (no original to keep,
        // mirroring text `Created`).
        let mut fs = VirtualFs::new();
        let fresh = Utf8Path::new("fresh.bin");
        fs.write_bytes(fresh, vec![0xFF, 0x00]).unwrap();
        fs.delete(fresh).unwrap();
        assert!(fs.get(fresh).is_none());

        // A binary modification stages `DeletedBytes` with the exact
        // original bytes (never a lossy decode).
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("f.bin")).unwrap();
        std::fs::write(&path, b"old-text").unwrap();
        fs.read_disk(&path).unwrap();
        fs.write_bytes(&path, vec![0xFF, 0x00]).unwrap();
        fs.delete(&path).unwrap();
        assert!(!fs.exists(&path), "deleted paths do not exist");
        assert!(matches!(fs.get(&path), Some(VirtualFsEntry::DeletedBytes { .. })));
        assert!(fs.read(&path).is_err());
        assert!(fs.read_bytes(&path).is_err());
        // A text write over the byte deletion recovers with an honest
        // (lossless-here) original.
        fs.write(&path, "recovered".to_string()).unwrap();
        assert_eq!(fs.read(&path).unwrap(), "recovered");
    }

    #[test]
    fn move_and_copy_transfer_binary_byte_exact() {
        let mut fs = VirtualFs::new();
        let src = Utf8Path::new("a.bin");
        let bytes = vec![0x00, 0xFF, 0x01, 0x02, 0x03];
        fs.write_bytes(src, bytes.clone()).unwrap();
        let dst = Utf8Path::new("b.bin");
        fs.copy_file(src, dst).unwrap();
        assert_eq!(fs.read_bytes(dst).unwrap(), bytes);
        let moved = Utf8Path::new("c.bin");
        fs.move_file(src, moved).unwrap();
        assert_eq!(fs.read_bytes(moved).unwrap(), bytes);
    }

    #[test]
    fn append_and_hunk_reject_refuse_binary_staged_files() {
        let mut fs = VirtualFs::new();
        let path = Utf8Path::new("bin.dat");
        fs.write_bytes(path, vec![0xFF, 0x00]).unwrap();
        assert!(fs.append(path, "text").is_err(), "append must not corrupt binary");
        assert!(fs.reject_hunks(path, &[0]).is_err(), "hunks cannot address bytes");
        // The bytes are untouched by the refusals.
        assert_eq!(fs.read_bytes(path).unwrap(), vec![0xFF, 0x00]);
    }

    #[test]
    fn materialize_paths_writes_byte_entries_exact() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("m.bin")).unwrap();
        let mut fs = VirtualFs::new();
        let bytes = vec![0xDE, 0xAD, 0xBE, 0xEF];
        fs.write_bytes(&path, bytes.clone()).unwrap();
        fs.materialize_paths(std::slice::from_ref(&path)).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn append_preserves_unicode_in_existing_and_appended_text() {
        for staged in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = Utf8PathBuf::from_path_buf(dir.path().join("example.rs")).unwrap();
            let original = "const OLD: &str = \"“hello” →\";\n";
            let appended = "const NEW: &str = \"‘hi’ ‐‑‒–\u{00a0}\u{202f}東京\";\n";
            std::fs::write(&path, original).unwrap();
            let mut fs = VirtualFs::new();
            fs.read_disk(&path).unwrap();
            let prefix = if staged {
                fs.write(&path, appended.into()).unwrap();
                appended
            } else {
                original
            };
            fs.append(&path, appended).unwrap();
            assert_eq!(fs.get(&path).unwrap().original_content(), Some(original));
            let expected = format!("{prefix}{appended}");
            assert_eq!(fs.read_bytes(&path).unwrap(), expected.as_bytes());
            fs.commit_to_disk().unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), expected.as_bytes());
        }
    }

    #[test]
    fn virtual_fs_delete() {
        let mut fs = VirtualFs::new();
        fs.write(Utf8Path::new("test.txt"), "hello".to_string()).unwrap();
        fs.delete(Utf8Path::new("test.txt")).unwrap();
        assert!(fs.read(Utf8Path::new("test.txt")).is_err());
    }

    #[test]
    fn virtual_fs_unstage_removes_staged_entry() {
        let mut fs = VirtualFs::new();
        fs.write(Utf8Path::new("test.txt"), "staged".to_string()).unwrap();
        assert!(fs.get(Utf8Path::new("test.txt")).is_some());
        fs.unstage(Utf8Path::new("test.txt"));
        assert!(fs.get(Utf8Path::new("test.txt")).is_none());
        assert!(fs.read(Utf8Path::new("test.txt")).is_err());
        assert!(fs.changed_paths().is_empty());
        assert!(fs.is_empty());
    }

    #[test]
    fn virtual_fs_unstage_is_noop_for_unknown_path() {
        let mut fs = VirtualFs::new();
        fs.write(Utf8Path::new("a.txt"), "x".to_string()).unwrap();
        fs.unstage(Utf8Path::new("nope.txt"));
        // Unrelated entries are untouched.
        assert_eq!(fs.read(Utf8Path::new("a.txt")).unwrap(), "x");
        assert_eq!(fs.len(), 1);
    }

    #[test]
    fn virtual_fs_unstage_differs_from_delete_staging() {
        let mut fs = VirtualFs::new();
        fs.write(Utf8Path::new("test.txt"), "hello".to_string()).unwrap();
        fs.unstage(Utf8Path::new("test.txt"));
        // No Deleted entry remains: a later commit must not apply a phantom
        // deletion just because the editor dropped a stale staged entry.
        assert!(fs.changed_paths().is_empty());
    }

    #[test]
    fn virtual_fs_move_file() {
        let mut fs = VirtualFs::new();
        fs.write(Utf8Path::new("a.txt"), "hello пере".to_string()).unwrap();
        fs.move_file(Utf8Path::new("a.txt"), Utf8Path::new("b.txt")).unwrap();
        assert!(fs.read(Utf8Path::new("a.txt")).is_err());
        assert_eq!(fs.read(Utf8Path::new("b.txt")).unwrap(), "hello пере");
    }

    #[test]
    fn virtual_fs_copy_file() {
        let mut fs = VirtualFs::new();
        fs.write(Utf8Path::new("a.txt"), "hello".to_string()).unwrap();
        fs.copy_file(Utf8Path::new("a.txt"), Utf8Path::new("b.txt")).unwrap();
        assert_eq!(fs.read(Utf8Path::new("a.txt")).unwrap(), "hello");
        assert_eq!(fs.read(Utf8Path::new("b.txt")).unwrap(), "hello");
    }

    // -----------------------------------------------------------------------
    // Repro — move/copy of an on-disk source that was never staged in the
    // overlay. Reproduces the Windows "file not found" bail: `read` consults
    // only the overlay, so it never touches the filesystem.
    // -----------------------------------------------------------------------

    #[test]
    fn move_file_loads_unstaged_disk_source() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        std::fs::write(root.join("a.txt"), "from disk").unwrap();

        let mut fs = VirtualFs::new();
        fs.move_file(&root.join("a.txt"), &root.join("b.txt"))
            .expect("an on-disk source absent from the overlay must move");

        assert_eq!(fs.read(&root.join("b.txt")).unwrap(), "from disk");
        assert!(matches!(fs.get(&root.join("a.txt")), Some(VirtualFsEntry::Deleted { .. })));
    }

    #[test]
    fn copy_file_loads_unstaged_disk_source() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        std::fs::write(root.join("a.txt"), "from disk").unwrap();

        let mut fs = VirtualFs::new();
        fs.copy_file(&root.join("a.txt"), &root.join("b.txt"))
            .expect("an on-disk source absent from the overlay must copy");

        assert_eq!(fs.read(&root.join("b.txt")).unwrap(), "from disk");
        assert_eq!(fs.read(&root.join("a.txt")).unwrap(), "from disk");
    }

    #[test]
    fn move_file_missing_source_reports_file_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let mut fs = VirtualFs::new();
        let error = fs
            .move_file(&root.join("ghost.txt"), &root.join("ghost2.txt"))
            .expect_err("a missing source must not move");
        assert!(error.to_string().contains("file not found"), "got: {error}");
    }

    #[test]
    fn virtual_fs_snapshot_restore() {
        let mut fs = VirtualFs::new();
        fs.write(Utf8Path::new("test.txt"), "hello".to_string()).unwrap();
        let snapshot = fs.snapshot();
        fs.write(Utf8Path::new("test.txt"), "world".to_string()).unwrap();
        fs.restore(snapshot);
        assert_eq!(fs.read(Utf8Path::new("test.txt")).unwrap(), "hello");
    }

    #[test]
    fn virtual_fs_commit_to_disk() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let file_path = root.join("test.txt");

        let mut fs = VirtualFs::new();
        fs.write(&file_path, "hello".to_string()).unwrap();
        let report = fs.commit_to_disk().unwrap();
        assert_eq!(report.created, 1);
        assert_eq!(report.modified, 0);
        assert_eq!(report.deleted, 0);

        let content = std::fs::read_to_string(file_path.as_std_path()).unwrap();
        assert_eq!(content, "hello");
    }

    #[test]
    fn virtual_fs_reject_hunk() {
        let mut fs = VirtualFs::new();
        let original = "line1\nline2\nline3\n";
        let current = "line1\nmodified\nline3\n";
        fs.write(Utf8Path::new("test.txt"), original.to_string()).unwrap();
        // Simulate modification by replacing the entry
        fs.insert(VirtualFsEntry::Modified {
            path: Utf8PathBuf::from("test.txt"),
            original: original.to_string(),
            current: current.to_string(),
        });

        fs.reject_hunk(Utf8Path::new("test.txt"), 0).unwrap();
        assert_eq!(fs.read(Utf8Path::new("test.txt")).unwrap(), original);
    }

    #[test]
    fn rejected_hunks_are_materialized_to_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("review.txt")).unwrap();
        let original = "zero\none\ntwo\nthree\n";
        let changed = "zero\nONE\ntwo\nTHREE\n";
        std::fs::write(path.as_std_path(), changed).unwrap();
        let mut fs = VirtualFs::new();
        fs.insert(VirtualFsEntry::Modified {
            path: path.clone(),
            original: original.into(),
            current: changed.into(),
        });
        fs.reject_hunks(&path, &[0]).unwrap();
        fs.materialize_paths(std::slice::from_ref(&path)).unwrap();
        assert_eq!(std::fs::read_to_string(path.as_std_path()).unwrap(), "zero\none\ntwo\nTHREE\n");
    }

    #[test]
    fn virtual_fs_list_dir() {
        let mut fs = VirtualFs::new();
        fs.write(Utf8Path::new("dir/a.txt"), "a".to_string()).unwrap();
        fs.write(Utf8Path::new("dir/b.txt"), "b".to_string()).unwrap();
        fs.write(Utf8Path::new("dir/sub/c.txt"), "c".to_string()).unwrap();

        let entries = fs.list_dir(Utf8Path::new("dir")).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.contains(&Utf8PathBuf::from("dir/a.txt")));
        assert!(entries.contains(&Utf8PathBuf::from("dir/b.txt")));
    }

    #[test]
    fn virtual_fs_entry_variants() {
        let entry = VirtualFsEntry::Original {
            path: Utf8PathBuf::from("test.txt"),
            content: "hello".to_string(),
        };
        assert_eq!(entry.path(), Utf8Path::new("test.txt"));
        assert_eq!(entry.current_content(), Some("hello"));
        assert_eq!(entry.original_content(), Some("hello"));

        let entry = VirtualFsEntry::Modified {
            path: Utf8PathBuf::from("test.txt"),
            original: "hello".to_string(),
            current: "world".to_string(),
        };
        assert_eq!(entry.current_content(), Some("world"));
        assert_eq!(entry.original_content(), Some("hello"));

        let entry = VirtualFsEntry::Deleted {
            path: Utf8PathBuf::from("test.txt"),
            original: "hello".to_string(),
        };
        assert_eq!(entry.current_content(), None);
        assert_eq!(entry.original_content(), Some("hello"));

        let entry = VirtualFsEntry::Created {
            path: Utf8PathBuf::from("test.txt"),
            current: "hello".to_string(),
        };
        assert_eq!(entry.current_content(), Some("hello"));
        assert_eq!(entry.original_content(), None);
    }

    /// Verify that a path completely outside the project root does not
    /// start with the root prefix.
    #[test]
    fn path_outside_root_does_not_start_with_root() {
        let root = Utf8PathBuf::from("/home/user/project");
        let outside = Utf8PathBuf::from("/etc/passwd");
        assert!(
            !outside.starts_with(&root),
            "absolute path outside root should not start with root"
        );
    }

    /// Verify that an absolute path replaces the root when joined.
    #[test]
    fn absolute_path_replaces_root() {
        let root = Utf8PathBuf::from("/home/user/project");
        let absolute = Utf8PathBuf::from("/etc/passwd");
        let normalized = root.join(&absolute);
        // On Linux, Path::join discards root when the second component is absolute.
        assert_eq!(
            normalized, absolute,
            "absolute path should replace the root rather than stay within it"
        );
    }

    /// Recursively snapshot a directory as a sorted (relative path, content)
    /// list so two trees can be compared for equality.
    fn snapshot_tree(root: &Utf8Path) -> Vec<(String, String)> {
        let mut files = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let read_dir = std::fs::read_dir(dir.as_std_path()).unwrap();
            for entry in read_dir {
                let entry = entry.unwrap();
                let path = Utf8PathBuf::from_path_buf(entry.path()).unwrap();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    let content = std::fs::read_to_string(path.as_std_path()).unwrap();
                    let relative = path.strip_prefix(root).unwrap().to_string();
                    files.push((relative, content));
                }
            }
        }
        files.sort();
        files
    }

    #[test]
    fn commit_is_deterministic_across_runs() {
        // The same staged set committed into two fresh roots must produce
        // identical disk state, independent of HashMap iteration order.
        let stage = |root: &Utf8Path| {
            let mut fs = VirtualFs::new();
            fs.write(&root.join("z.txt"), "z".to_string()).unwrap();
            fs.write(&root.join("dir/a.txt"), "a".to_string()).unwrap();
            fs.write(&root.join("dir/sub/b.txt"), "b".to_string()).unwrap();
            fs.write(&root.join("m.txt"), "changed".to_string()).unwrap();
            fs.commit_to_disk().unwrap();
        };
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let root_a = Utf8PathBuf::from_path_buf(dir_a.path().to_path_buf()).unwrap();
        let root_b = Utf8PathBuf::from_path_buf(dir_b.path().to_path_buf()).unwrap();
        stage(&root_a);
        stage(&root_b);
        assert_eq!(snapshot_tree(&root_a), snapshot_tree(&root_b));
    }

    #[test]
    fn commit_partial_failure_reports_applied_and_failed_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();

        let fail_path = root.join("b.txt");
        std::fs::write(fail_path.as_std_path(), "original").unwrap();

        let mut fs = VirtualFs::new();
        fs.stage_delete(&fail_path).unwrap(); // staged Deleted
                                              // Remove the file behind the VFS's back so the apply phase fails.
        std::fs::remove_file(fail_path.as_std_path()).unwrap();

        fs.write(&root.join("a.txt"), "a".to_string()).unwrap();
        fs.write(&root.join("c.txt"), "c".to_string()).unwrap();

        let err = fs.commit_to_disk().unwrap_err();
        // Applied in ascending byte order; the failing deletion is reported.
        assert_eq!(err.applied, vec![root.join("a.txt"), root.join("c.txt")]);
        assert!(err.rejected.is_empty());
        assert_eq!(err.failed.len(), 1);
        assert_eq!(err.failed[0].path, fail_path);
        assert!(err.to_string().contains("b.txt"));
    }

    #[test]
    fn commit_preflight_conflict_applies_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();

        let mut fs = VirtualFs::new();
        // A staged file at `file.txt` conflicts with a staged child under it.
        fs.write(&root.join("file.txt"), "file".to_string()).unwrap();
        fs.write(&root.join("file.txt/child.txt"), "child".to_string()).unwrap();

        let err = fs.commit_to_disk().unwrap_err();
        assert!(err.applied.is_empty());
        assert!(err.failed.is_empty());
        assert_eq!(err.rejected.len(), 1);
        assert!(err.rejected[0].path.ends_with("file.txt/child.txt"));
        assert!(err.to_string().contains("file.txt"));

        // Nothing was applied to disk.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn commit_preflight_rejects_relative_and_traversal_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();

        let mut fs = VirtualFs::new();
        fs.write(Utf8Path::new("relative.txt"), "x".to_string()).unwrap();
        fs.write(&root.join("ok.txt"), "y".to_string()).unwrap();

        let err = fs.commit_to_disk().unwrap_err();
        assert!(err.applied.is_empty());
        assert_eq!(err.rejected.len(), 1);
        assert_eq!(err.rejected[0].path, Utf8PathBuf::from("relative.txt"));
        assert!(err.to_string().contains("not absolute"));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

        // Parent traversal is rejected too, before anything touches disk. The
        // traversal is anchored on this platform's workspace root: `/tmp/...`
        // is absolute only off Windows, and `path_legality_error` reports the
        // absoluteness failure first, which would hide the `'..'` refusal the
        // second half of this test is about.
        let mut fs2 = VirtualFs::new();
        fs2.write(&root.join("../escape.txt"), "z".to_string()).unwrap();
        let err2 = fs2.commit_to_disk().unwrap_err();
        assert!(!err2.rejected.is_empty());
        assert!(err2.rejected[0].reason.contains("'..'"));
    }

    #[test]
    fn read_disk_preserves_staged_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();

        // A staged Modified entry survives read_disk.
        let path = root.join("m.txt");
        std::fs::write(path.as_std_path(), "original").unwrap();
        let mut fs = VirtualFs::new();
        fs.read_disk(&path).unwrap(); // Original
        fs.write(&path, "staged".to_string()).unwrap(); // Modified
        fs.read_disk(&path).unwrap(); // must NOT clobber
        assert_eq!(fs.read(&path).unwrap(), "staged");
        assert!(matches!(
            fs.get(&path),
            Some(VirtualFsEntry::Modified { current, .. }) if current == "staged"
        ));

        // A staged Deleted entry survives read_disk (is not resurrected).
        let del_path = root.join("d.txt");
        std::fs::write(del_path.as_std_path(), "gone").unwrap();
        let mut fs2 = VirtualFs::new();
        fs2.stage_delete(&del_path).unwrap(); // Deleted
        fs2.read_disk(&del_path).unwrap();
        assert!(!fs2.exists(&del_path));
        assert!(matches!(fs2.get(&del_path), Some(VirtualFsEntry::Deleted { .. })));

        // With no staged entry, read_disk registers a clean Original.
        let mut fs3 = VirtualFs::new();
        let content = fs3.read_disk(&path).unwrap();
        assert_eq!(content, "original");
        assert!(matches!(fs3.get(&path), Some(VirtualFsEntry::Original { .. })));
    }

    #[test]
    fn read_disk_returns_binary_placeholder_and_never_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("binary.bin")).unwrap();
        std::fs::write(path.as_std_path(), b"\xFF\x00binary\xFE").unwrap();

        let mut fs = VirtualFs::new();
        let content = fs.read_disk(&path).unwrap();
        assert!(content.contains("binary file"), "expected placeholder, got: {content}");
        assert!(content.contains("bytes"), "placeholder should carry a byte count: {content}");
        // The file still registers as an Original entry without crashing.
        assert!(matches!(fs.get(&path), Some(VirtualFsEntry::Original { .. })));
    }

    #[test]
    fn read_disk_returns_valid_utf8_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("text.txt")).unwrap();
        std::fs::write(path.as_std_path(), "héllo wörld\n").unwrap();

        let mut fs = VirtualFs::new();
        assert_eq!(fs.read_disk(&path).unwrap(), "héllo wörld\n");
    }

    #[test]
    fn stage_delete_does_not_fail_on_binary_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().join("binary.bin")).unwrap();
        std::fs::write(path.as_std_path(), b"\xFF\xFE\x00").unwrap();

        let mut fs = VirtualFs::new();
        fs.stage_delete(&path).unwrap();
        assert!(!fs.exists(&path));
        assert!(matches!(fs.get(&path), Some(VirtualFsEntry::Deleted { .. })));
    }

    #[test]
    fn materialize_paths_rejects_conflict_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let dir_path = root.join("existing_dir");
        std::fs::create_dir_all(dir_path.as_std_path()).unwrap();

        let mut fs = VirtualFs::new();
        // A Created file staged where a directory already exists on disk.
        fs.write(&root.join("existing_dir"), "should not land".to_string()).unwrap();
        let good_path = root.join("good.txt");
        fs.write(&good_path, "good".to_string()).unwrap();

        let err =
            fs.materialize_paths(&[good_path.clone(), root.join("existing_dir")]).unwrap_err();
        assert!(err.to_string().contains("existing_dir"));
        assert!(!good_path.as_std_path().exists());
        assert_eq!(std::fs::read_dir(dir_path.as_std_path()).unwrap().count(), 0);
    }

    // -----------------------------------------------------------------------
    // Windows reserved device names (nul/con/prn/aux/com1..9/lpt1..9).
    // -----------------------------------------------------------------------

    #[test]
    fn reserved_device_names_rejected_by_read_and_delete_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        for name in ["nul", "NUL", "Con", "PRN", "aux", "com1", "com9", "lpt1", "lpt9"] {
            let path = root.join(name);
            let assert_reserved = |result: Result<(), ToolError>, op: &str| {
                let err = result.unwrap_err();
                let text = err.to_string();
                assert!(
                    text.contains("reserved Windows device name")
                        && text.to_ascii_lowercase().contains(&name.to_ascii_lowercase()),
                    "{op} '{name}' must produce the reserved-name error, got: {text}"
                );
                assert!(matches!(err, ToolError::ExecutionFailed { .. }));
            };

            let mut fs = VirtualFs::new();
            assert_reserved(fs.read(&path).map(|_| ()), "read");
            assert_reserved(fs.read_disk(&path).map(|_| ()), "read_disk");
            assert_reserved(fs.stage_delete(&path), "stage_delete");
            let detected = reserved_device_name(&path).expect("device name must be detected");
            assert_eq!(detected, name.to_ascii_lowercase(), "{name} must be detected");
        }
    }

    #[test]
    fn commit_and_materialize_reject_reserved_device_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();

        // Staging itself is allowed (keeps move/copy semantics untouched), but
        // a staged device-name entry must be rejected by preflight before
        // anything materializes on disk.
        let mut fs = VirtualFs::new();
        fs.write(&root.join("nul"), "x".to_string()).unwrap();
        let err = fs.commit_to_disk().unwrap_err();
        assert!(err.applied.is_empty() && err.failed.is_empty());
        assert_eq!(err.rejected.len(), 1);
        assert!(err.rejected[0].reason.contains("reserved Windows device name 'nul'"));
        assert!(!root.join("nul").as_std_path().exists(), "device file must never materialize");

        // materialize_paths rejects a device-name path the same way.
        let err = fs.materialize_paths(&[root.join("NUL")]).unwrap_err();
        assert!(err.to_string().contains("reserved Windows device name"));
        assert!(!root.join("NUL").as_std_path().exists());
    }

    #[test]
    fn device_lookalike_names_stay_ordinary_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();

        // `nul.txt`, `CON.txt`, and `com10` are not device names (exact
        // basename match only): staging, reading, and committing them works
        // like any other file.
        let mut fs = VirtualFs::new();
        for name in ["nul.txt", "CON.txt", "com10"] {
            let path = root.join(name);
            assert_eq!(reserved_device_name(&path), None, "{name} must not be a device name");
            fs.write(&path, "content".to_string()).unwrap();
            assert_eq!(fs.read(&path).unwrap(), "content");
        }
        fs.commit_to_disk().unwrap();
        assert!(root.join("nul.txt").as_std_path().is_file());
        assert!(root.join("CON.txt").as_std_path().is_file());
        assert!(root.join("com10").as_std_path().is_file());
    }
}
