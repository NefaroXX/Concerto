//! Compile once per search. Matching always returns offsets into the original
//! UTF-8 text, including when Unicode case folding changes byte lengths.

use super::{invalid, ToolError};
use ignore::overrides::{Override, OverrideBuilder};
use regex::{Regex, RegexBuilder};
use serde_json::Value;

const MAX_PATTERN_BYTES: usize = 256;
const MAX_COMPILED_BYTES: usize = 1024 * 1024;

/// A single-line pattern shared by directory searches and explicit file reads.
pub struct SearchPattern<'a>(Matcher<'a>);

enum Matcher<'a> {
    Literal(&'a str),
    Compiled(Regex),
}

impl<'a> SearchPattern<'a> {
    /// Keep literal searches allocation-free. Escape all metacharacters when
    /// only case folding is requested.
    pub fn new(term: &'a str, regex: bool, ignore_case: bool) -> Result<Self, ToolError> {
        if term.is_empty() || term.contains(['\n', '\r', '\0']) {
            return Err(invalid("use a nonempty, single-line search query"));
        }
        if !regex && !ignore_case {
            return Ok(Self(Matcher::Literal(term)));
        }
        if term.len() > MAX_PATTERN_BYTES {
            return Err(invalid("search patterns may contain at most 256 bytes"));
        }
        let escaped;
        let source = if regex {
            term
        } else {
            escaped = regex::escape(term);
            &escaped
        };
        let compiled = RegexBuilder::new(source)
            .case_insensitive(ignore_case)
            .size_limit(MAX_COMPILED_BYTES)
            .dfa_size_limit(MAX_COMPILED_BYTES)
            .nest_limit(64)
            .build()
            .map_err(|_| invalid("invalid or excessively complex search pattern"))?;
        Ok(Self(Matcher::Compiled(compiled)))
    }

    /// First match as a byte offset at a character boundary.
    pub fn find(&self, text: &str) -> Option<usize> {
        match &self.0 {
            Matcher::Literal(term) => text.find(term),
            Matcher::Compiled(pattern) => pattern.find(text).map(|m| m.start()),
        }
    }
}

pub(super) fn flag(value: &Value, name: &str) -> Result<bool, ToolError> {
    match value {
        Value::Null => Ok(false),
        Value::Bool(enabled) => Ok(*enabled),
        _ => Err(invalid(&format!("{name} must be a boolean"))),
    }
}

// Use the same path conventions as the repository's ignore files. This
// filter only narrows already visible files and never changes traversal.
pub(super) fn file_filter(value: &Value) -> Result<Override, ToolError> {
    if value.is_null() {
        return Ok(Override::empty());
    }
    let glob = value.as_str().ok_or_else(|| invalid("glob must be a string"))?;
    if glob.trim().is_empty()
        || glob.len() > MAX_PATTERN_BYTES
        || glob.trim() != glob
        || glob.starts_with(['!', '#'])
        || glob.ends_with('/')
        || glob.chars().any(char::is_control)
        || glob.split('/').any(|part| part == "..")
    {
        return Err(invalid("use one file inclusion glob of at most 256 bytes"));
    }
    let mut builder = OverrideBuilder::new(".");
    builder.add(glob).map_err(|_| invalid("invalid file glob"))?;
    builder.build().map_err(|_| invalid("invalid file glob"))
}
