use super::pattern::{file_filter, flag, SearchPattern};
use super::{invalid, CancellationToken, ToolError, ToolOutput, MAX_DEPTH};
use serde_json::{json, Value};

const OUTPUT_BYTES: usize = 32 * 1024;

pub(super) struct Query<'a> {
    pub directory: String,
    pub paths_only: bool,
    pattern: SearchPattern<'a>,
    pub filter: ignore::overrides::Override,
    limit: usize,
}

impl<'a> Query<'a> {
    pub fn parse(input: &'a Value) -> Result<Self, ToolError> {
        let term = input["query"].as_str().ok_or_else(|| invalid("search requires a query"))?;
        if term.trim().is_empty() || term.len() > 256 {
            return Err(invalid("use a nonempty search query of at most 256 bytes"));
        }
        let pattern = SearchPattern::new(
            term,
            flag(&input["regex"], "regex")?,
            flag(&input["ignore_case"], "ignore_case")?,
        )?;
        let filter = file_filter(&input["glob"])?;
        let paths_only = match &input["search_in"] {
            Value::Null => false,
            Value::String(value) if value == "content" => false,
            Value::String(value) if value == "paths" => true,
            _ => return Err(invalid("search_in must be content or paths")),
        };
        let limit = if input["max_results"].is_null() {
            40
        } else {
            input["max_results"]
                .as_u64()
                .filter(|n| (1..=100).contains(n))
                .ok_or_else(|| invalid("max_results must be between 1 and 100"))?
                as usize
        };
        let path =
            input["path"].as_str().ok_or_else(|| invalid("search requires a directory path"))?;
        if path.is_empty()
            || path.len() > 1024
            || path.starts_with(['/', '\\'])
            || path.contains([':', '\0'])
        {
            return Err(invalid("use a project-relative directory or . to search the project"));
        }
        let parts: Vec<_> =
            path.split(['/', '\\']).filter(|part| !part.is_empty() && *part != ".").collect();
        if parts.len() > MAX_DEPTH || parts.iter().any(|part| part.starts_with('.')) {
            return Err(invalid(
                "search requires a visible project directory without parent traversal",
            ));
        }
        Ok(Self { directory: parts.join("/"), paths_only, pattern, filter, limit })
    }
}

#[derive(Default)]
pub(super) struct Results {
    pub reached: bool,
    pub visited: usize,
    pub directories: usize,
    pub attempted: usize,
    pub scanned: usize,
    pub bytes: usize,
    pub skipped: usize,
    pub truncated: bool,
    rendered: usize,
    hits: Vec<Value>,
}

impl Results {
    pub fn skip(&mut self, error: ToolError) -> Result<(), ToolError> {
        match &error {
            // The executor currently reports approval timeouts as execution
            // failures. They must terminate a search just like other refusals.
            ToolError::ExecutionFailed { message } if message == super::super::APPROVAL_TIMEOUT => {
                Err(error)
            }
            ToolError::Io(_) | ToolError::ExecutionFailed { .. } => {
                self.skipped += 1;
                Ok(())
            }
            // Policy denials, unanswered approvals and cancellations must
            // reach the caller, even if earlier files matched.
            _ => Err(error),
        }
    }

    fn push(&mut self, hit: Value, limit: usize) {
        let size = hit.to_string().len() + 1;
        if self.hits.len() >= limit || self.rendered + size > OUTPUT_BYTES {
            self.truncated = true;
        } else {
            self.rendered += size;
            self.hits.push(hit);
        }
    }

    pub fn path(&mut self, path: &str, query: &Query<'_>) {
        self.scanned += 1;
        if query.pattern.find(path).is_some() {
            self.push(json!({"path":path}), query.limit);
        }
    }

    pub fn text(
        &mut self,
        path: &str,
        text: &str,
        query: &Query<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), ToolError> {
        for (index, line) in text.lines().enumerate() {
            if cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            let Some(offset) = query.pattern.find(line) else { continue };
            let column = line[..offset].chars().count() + 1;
            let start = line[..offset].char_indices().rev().nth(79).map_or(0, |(i, _)| i);
            let excerpt: String = line[start..].chars().take(360).collect();
            self.push(
                json!({
                    "path":path,"line":index+1,"column":column,"text":excerpt,
                    "excerpt":start != 0 || excerpt.len() != line.len(),
                }),
                query.limit,
            );
            if self.truncated {
                break;
            }
        }
        Ok(())
    }

    pub fn finish(self, query: &Query<'_>) -> Result<ToolOutput, ToolError> {
        if !self.reached && !self.truncated {
            return Err(invalid(
                "search directory does not exist, is ignored or is not a visible directory",
            ));
        }
        let complete = !self.truncated && self.skipped == 0;
        let suffix = if complete { "" } else { " (incomplete search)" };
        Ok(ToolOutput {
            summary: format!(
                "Found {} matches across {} files{suffix}",
                self.hits.len(),
                self.scanned
            ),
            data: json!({
                "matches":self.hits,"files_scanned":self.scanned,"directories":self.directories,
                "bytes_read":self.bytes,"skipped":self.skipped,"truncated":self.truncated,
                "complete":complete,"search_in":if query.paths_only {"paths"} else {"content"}
            }),
        })
    }
}
