//! Prepare an exact replacement as a version-bound filesystem write. The
//! ordinary read has its own policy decision. The write gate and direct path
//! then receive the complete proposed text before the user grants approval.

use serde_json::{json, Value};

use super::{Evaluation, SessionContext, ToolError, ToolExecutor};
use crate::CancellationToken;

/// Bound both input and output, including an expansion of the replacement.
pub const MAX_EDIT_BYTES: usize = 1024 * 1024;

fn invalid(message: &str) -> ToolError {
    ToolError::ExecutionFailed { message: message.to_string() }
}

fn string<'a>(input: &'a Value, field: &str) -> Result<&'a str, ToolError> {
    input
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid(&format!("exact edit requires a string '{field}'")))
}

fn replace_once(text: &str, old: &str, new: &str) -> Result<String, ToolError> {
    if old.is_empty() || old == new {
        return Err(invalid("old_string must be nonempty and different from new_string"));
    }
    let start = text.find(old).ok_or_else(|| invalid(
        "old_string was not found. Read the file again and copy the exact text, including whitespace."
    ))?;
    // A reverse search also catches overlaps such as 'aa' in 'aaa'.
    if text.rfind(old) != Some(start) {
        return Err(invalid(
            "old_string matches more than once. Include enough context for a unique match.",
        ));
    }
    let size = (text.len() - old.len()).saturating_add(new.len());
    if text.len() > MAX_EDIT_BYTES || size > MAX_EDIT_BYTES {
        return Err(invalid("exact edits require UTF-8 files and results of at most 1 MiB"));
    }
    let mut output = String::with_capacity(size);
    output.push_str(&text[..start]);
    output.push_str(new);
    output.push_str(&text[start + old.len()..]);
    Ok(output)
}

/// Validate caller-supplied preconditions before audit, approval and WAL
/// capture. Tool implementations check again when invoked directly.
pub fn validate_text_mutation(input: &Value) -> Result<(), ToolError> {
    if input["operation"] != "read"
        && (!input["start_line"].is_null() || !input["end_line"].is_null())
    {
        return Err(invalid("start_line and end_line only apply to reads"));
    }
    let create_only = match &input["create_only"] {
        Value::Bool(value) => *value,
        Value::Null => false,
        _ => return Err(invalid("create_only must be a boolean")),
    };
    let pinned = !input["expected_content_hash"].is_null();
    if !create_only && !pinned {
        return Ok(());
    }
    if pinned {
        let hash = string(input, "expected_content_hash")?;
        if hash.len() != 64
            || !hash.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(invalid("expected_content_hash must be a content_hash from a read"));
        }
        if create_only {
            return Err(invalid("choose either create_only or expected_content_hash"));
        }
    }
    let replacement = !input["old_string"].is_null() || !input["new_string"].is_null();
    let text = input["content"]
        .as_str()
        .is_some_and(|s| s.len() <= MAX_EDIT_BYTES && !s.as_bytes().contains(&0));
    let valid = match input["operation"].as_str() {
        Some("delete") => pinned && !replacement && input["content"].is_null(),
        Some("write") if replacement => pinned && input["content"].is_null(),
        Some("write") => text,
        _ => false,
    };
    if !valid || !input["content_b64"].is_null() {
        return Err(invalid("a guarded change requires a text write or a revision-checked delete"));
    }
    Ok(())
}

impl ToolExecutor {
    /// Expand only an explicit exact replacement. The write gate calls this
    /// after deduplication and before policy or WAL capture. Replays and
    /// pre-approved executions must never resolve a second version.
    pub async fn prepare_text_edit(
        &self,
        input: &mut Value,
        session: &SessionContext,
        cancel: CancellationToken,
    ) -> Result<(), ToolError> {
        let replacement = !input["old_string"].is_null() || !input["new_string"].is_null();
        if replacement
            && ["replaceAll", "replace_all"]
                .iter()
                .any(|key| !input[*key].is_null() && input[*key] != false)
        {
            return Err(invalid(
                "exact edits require one unique match. Replace-all is unsupported.",
            ));
        }
        validate_text_mutation(input)?;
        if !replacement {
            return Ok(());
        }
        // Keep a second execution future off the stack for ordinary calls.
        Box::pin(self.expand_text_edit(input, session, cancel)).await
    }

    async fn expand_text_edit(
        &self,
        input: &mut Value,
        session: &SessionContext,
        cancel: CancellationToken,
    ) -> Result<(), ToolError> {
        if input["operation"] != "write"
            || !input["content"].is_null()
            || !input["content_b64"].is_null()
        {
            return Err(invalid(
                "use old_string and new_string only with a write and without whole-file content",
            ));
        }
        if cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let path = string(input, "path")?;
        let old = string(input, "old_string")?;
        let new = string(input, "new_string")?;
        if old.is_empty()
            || old == new
            || old.len() > MAX_EDIT_BYTES
            || new.len() > MAX_EDIT_BYTES
            || old.as_bytes().contains(&0)
            || new.as_bytes().contains(&0)
        {
            return Err(invalid(
                "provide a nonempty old_string and a different new_string, each at most 1 MiB",
            ));
        }
        let tool = self
            .registry
            .get("filesystem")
            .ok_or_else(|| invalid("filesystem tool unavailable"))?;
        let read = self
            .execute_resolved(
                "filesystem",
                tool,
                json!({"operation": "read", "path": path, "max_bytes": MAX_EDIT_BYTES}),
                session,
                cancel.clone(),
                Evaluation::Policy { orchestrator_authority: false },
            )
            .await?;
        if cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let text = string(&read.data, "content")?;
        let revision = string(&read.data, "content_hash")?;
        if text.as_bytes().contains(&0)
            || blake3::hash(text.as_bytes()).to_hex().as_str() != revision
        {
            return Err(invalid("exact edits require UTF-8 text, without binary placeholders"));
        }
        if !input["expected_content_hash"].is_null() && input["expected_content_hash"] != revision {
            return Err(invalid("file changed since the supplied revision. Read the file again."));
        }
        let content = replace_once(text, old, new)?;
        *input = json!({"operation": "write", "path": path, "content": content, "expected_content_hash": revision});
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_unicode_line_endings_and_neighboring_bytes() {
        let text = "π\r\nname = “a”\r\n🦉";
        assert_eq!(replace_once(text, "“a”", "'b'").unwrap(), "π\r\nname = 'b'\r\n🦉");
        assert_eq!(replace_once(text, "name = “a”\r\n", "").unwrap(), "π\r\n🦉");
    }

    #[test]
    fn rejects_missing_ambiguous_overlapping_noop_and_oversized_edits() {
        for (text, old, new) in [
            ("x", "", "a"),
            ("x", "missing", "a"),
            ("x x", "x", "a"),
            ("aaa", "aa", "a"),
            ("unchanged", "changed", "changed"),
        ] {
            assert!(replace_once(text, old, new).is_err());
        }
        assert!(replace_once("xy", "x", &"z".repeat(MAX_EDIT_BYTES)).is_err());
    }
}
