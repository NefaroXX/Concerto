//! A bounded workspace search is a sequence of ordinary, independently
//! authorized filesystem operations. No ambient walker or process is used.

mod entries;
mod pattern;
mod results;
pub use pattern::SearchPattern;

use super::{Evaluation, SessionContext, Tool, ToolError, ToolExecutor, ToolOutput};
use crate::CancellationToken;
use entries::{Directory, Entry};
use results::{Query, Results};
use serde_json::{json, Value};
use std::collections::VecDeque;

const MAX_ENTRIES: usize = 6000;
const MAX_DIRECTORIES: usize = 128;
const MAX_FILES: usize = 1000;
const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;
const MAX_IGNORE_BYTES: usize = 64 * 1024;
const MAX_DEPTH: usize = 24;

fn invalid(message: &str) -> ToolError {
    ToolError::ExecutionFailed { message: message.into() }
}

struct Search<'a> {
    executor: &'a ToolExecutor,
    tool: &'a dyn Tool,
    session: &'a SessionContext,
    cancel: &'a CancellationToken,
    query: Query<'a>,
    results: Results,
    pending: VecDeque<Directory>,
    remaining: usize,
}

impl ToolExecutor {
    pub(super) async fn search_workspace(
        &self,
        tool: &dyn Tool,
        input: &Value,
        session: &SessionContext,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let query = Query::parse(input)?;
        let mut search = Search {
            executor: self,
            tool,
            session,
            cancel,
            query,
            results: Results::default(),
            pending: VecDeque::from([Directory::root()]),
            remaining: MAX_TOTAL_BYTES,
        };
        search.walk().await?;
        search.check_cancelled()?;
        search.results.finish(&search.query)
    }
}

impl Search<'_> {
    fn check_cancelled(&self) -> Result<(), ToolError> {
        if self.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        Ok(())
    }

    async fn invoke(&self, input: Value) -> Result<Value, ToolError> {
        self.check_cancelled()?;
        // Never inherit approval for the search itself. Each child uses
        // the canonical tool and its own path facts and policy decision.
        let output = self
            .executor
            .execute_resolved(
                "filesystem",
                self.tool,
                input,
                self.session,
                self.cancel.clone(),
                Evaluation::Policy { orchestrator_authority: false },
            )
            .await?;
        self.check_cancelled()?;
        Ok(output.data)
    }

    async fn read(&self, path: &str, limit: usize) -> Result<String, ToolError> {
        let mut data = self
            .invoke(json!({
                "operation":"read","path":path,"max_bytes":limit
            }))
            .await?;
        let Value::String(text) = data["content"].take() else {
            return Err(invalid("search read returned no text"));
        };
        if text.len() > limit
            || text.as_bytes().contains(&0)
            || data["content_hash"] != blake3::hash(text.as_bytes()).to_hex().as_str()
        {
            return Err(invalid("search requires complete UTF-8 text"));
        }
        Ok(text)
    }

    async fn walk(&mut self) -> Result<(), ToolError> {
        while let Some(mut directory) = self.pending.pop_front() {
            self.check_cancelled()?;
            if self.results.directories >= MAX_DIRECTORIES {
                self.results.truncated = true;
                break;
            }
            self.results.directories += 1;
            self.results.reached |= directory.is_target(&self.query);
            let entries = match self.entries(&mut directory).await {
                Ok(entries) => entries,
                Err(error)
                    if !directory.in_scope(&self.query) || directory.is_target(&self.query) =>
                {
                    return Err(error);
                }
                Err(error) => {
                    self.results.skip(error)?;
                    continue;
                }
            };
            for entry in entries {
                self.check_cancelled()?;
                if self.results.visited >= MAX_ENTRIES {
                    self.results.truncated = true;
                    return Ok(());
                }
                self.results.visited += 1;
                self.visit(&directory, entry).await?;
                if self.results.truncated {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    async fn visit(&mut self, directory: &Directory, entry: Entry) -> Result<(), ToolError> {
        // Lossy names cannot safely be passed back through the UTF-8 tool.
        if entry.unsupported() {
            if directory.in_scope(&self.query) {
                self.results.skipped += 1;
            }
            return Ok(());
        }
        let Some(path) = directory.child_path(&entry, &self.query) else {
            return Ok(());
        };
        match entry.kind.as_str() {
            "directory" if directory.depth >= MAX_DEPTH => self.results.skipped += 1,
            "directory" if self.pending.len() < MAX_DIRECTORIES => {
                self.pending.push_back(directory.child(path))
            }
            "directory" => self.results.skipped += 1,
            "file" if self.query.filter.matched(&path, false).is_ignore() => {}
            "file" if self.query.paths_only => self.results.path(&path, &self.query),
            "file" => self.search_file(&path).await?,
            _ => self.results.skipped += 1,
        }
        Ok(())
    }

    async fn search_file(&mut self, path: &str) -> Result<(), ToolError> {
        if self.results.attempted >= MAX_FILES || self.remaining == 0 {
            self.results.truncated = true;
            return Ok(());
        }
        self.results.attempted += 1;
        let limit = MAX_FILE_BYTES.min(self.remaining);
        match self.read(path, limit).await {
            Ok(text) => {
                self.remaining -= text.len();
                self.results.bytes += text.len();
                self.results.scanned += 1;
                self.results.text(path, &text, &self.query, self.cancel)
            }
            Err(error) => {
                // A rejected binary or oversized read could have consumed
                // the full allowance even though it returned no text.
                self.remaining -= limit;
                self.results.skip(error)
            }
        }
    }
}
