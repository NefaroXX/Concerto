//! Return complete text or an explicitly labelled page. The revision always
//! describes the full bytes observed under the overlay lock.

use super::{
    check_cancel, CancellationToken, FilesystemInput, ToolError, ToolOutput, Utf8Path, VirtualFs,
    VirtualFsEntry,
};
use serde_json::{json, Value};

const WHOLE_BYTES: usize = 1024 * 1024;
const SOURCE_BYTES: usize = 8 * WHOLE_BYTES;
const PAGE_BYTES: usize = 64 * 1024;
const PAGE_LINES: usize = 400;

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::ExecutionFailed { message: message.into() }
}

fn read_limit(value: Option<&Value>, cap: usize) -> Result<usize, ToolError> {
    match value {
        None => Ok(cap),
        Some(value) => {
            let limit =
                value.as_u64().ok_or_else(|| invalid("max_bytes must be an unsigned integer"))?;
            Ok(usize::try_from(limit).unwrap_or(cap).min(cap))
        }
    }
}

pub(super) fn file(
    vfs: &mut VirtualFs,
    path: &Utf8Path,
    input: &FilesystemInput,
    max_bytes: Option<&Value>,
    cancel: &CancellationToken,
) -> Result<ToolOutput, ToolError> {
    if input.start_line.is_some() || input.end_line.is_some() {
        let first = input.start_line.unwrap_or(1);
        let last = input.end_line.unwrap_or_else(|| first.saturating_add(PAGE_LINES - 1));
        if first == 0 || first > last || last - first >= PAGE_LINES {
            return Err(invalid(
                "use 1-based line numbers and request at most 400 consecutive lines",
            ));
        }
        let text = vfs.read_bounded(path, read_limit(max_bytes, SOURCE_BYTES)?)?;
        if text.as_bytes().contains(&0)
            || matches!(
                vfs.get(path),
                Some(VirtualFsEntry::CreatedBytes { .. } | VirtualFsEntry::ModifiedBytes { .. })
            )
        {
            return Err(invalid("line ranges require a UTF-8 text file"));
        }
        // Never stage an excerpt as the original. Refresh clean observations
        // on the next read without retaining a large document per request.
        if matches!(vfs.get(path), Some(VirtualFsEntry::Original { .. })) {
            vfs.unstage(path);
        }
        return page(&input.path, &text, first, last, cancel);
    }
    let (content, content_hash) = whole(vfs, path, max_bytes)?;
    check_cancel(cancel)?;
    Ok(ToolOutput {
        summary: format!("Read {} bytes from {}", content.len(), input.path),
        data: json!({ "content": content, "path": input.path, "content_hash": content_hash }),
    })
}

fn whole(
    vfs: &mut VirtualFs,
    path: &Utf8Path,
    max_bytes: Option<&Value>,
) -> Result<(String, String), ToolError> {
    let limit = read_limit(max_bytes, WHOLE_BYTES)?;
    let observed = matches!(vfs.get(path), Some(VirtualFsEntry::Original { .. }));
    if max_bytes.is_none() && (observed || vfs.get(path).is_none()) {
        return vfs.read_disk_versioned(path, limit);
    }
    // Staged changes and deletions win over disk. A binary display
    // placeholder must never be hashed as if it were the file's content.
    let content = vfs.read_bounded(path, limit)?;
    if observed {
        vfs.insert(VirtualFsEntry::Original { path: path.to_owned(), content: content.clone() });
    }
    let bytes = match vfs.get(path) {
        Some(
            VirtualFsEntry::CreatedBytes { current, .. }
            | VirtualFsEntry::ModifiedBytes { current, .. },
        ) => current.as_slice(),
        _ => content.as_bytes(),
    };
    let hash = blake3::hash(bytes).to_hex().to_string();
    Ok((content, hash))
}

fn page(
    path: &str,
    text: &str,
    first: usize,
    last: usize,
    cancel: &CancellationToken,
) -> Result<ToolOutput, ToolError> {
    let mut selected = String::new();
    let mut total = 0usize;
    let mut end = 0;
    let mut full = false;
    for line in text.split_inclusive('\n') {
        total += 1;
        if total.is_multiple_of(4096) {
            check_cancel(cancel)?;
        }
        if total < first || total > last || full {
            continue;
        }
        if selected.len() + line.len() > PAGE_BYTES {
            if selected.is_empty() {
                return Err(invalid(format!("line {first} exceeds the 64 KiB page limit")));
            }
            full = true;
            continue;
        }
        selected.push_str(line);
        end = total;
    }
    check_cancel(cancel)?;
    if first > total {
        return Err(invalid(format!(
            "start_line {first} is past the end of the file ({total} lines)"
        )));
    }
    let next = (end < total).then_some(end + 1);
    let hash = blake3::hash(text.as_bytes()).to_hex().to_string();
    Ok(ToolOutput {
        summary: format!("Read lines {first}–{end} of {total} from {path}"),
        data: json!({
            "content": selected, "path": path, "content_hash": hash,
            "start_line": first, "end_line": end, "total_lines": total,
            "partial": first != 1 || end < total, "next_start_line": next
        }),
    })
}
