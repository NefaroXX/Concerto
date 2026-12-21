use super::{invalid, Query, Search, ToolError, MAX_IGNORE_BYTES};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

#[derive(Deserialize)]
pub(super) struct Entry {
    name: String,
    pub kind: String,
}

impl Entry {
    pub fn unsupported(&self) -> bool {
        self.name.is_empty()
            || self.name.contains(['/', '\\', ':', '�'])
            || self.name.chars().any(char::is_control)
    }
}

pub(super) struct Directory {
    path: String,
    pub depth: usize,
    rules: Vec<Arc<Gitignore>>,
}

impl Directory {
    pub fn root() -> Self {
        Self { path: String::new(), depth: 0, rules: Vec::new() }
    }

    fn path(&self) -> &str {
        if self.path.is_empty() {
            "."
        } else {
            &self.path
        }
    }

    fn join(&self, name: &str) -> String {
        if self.path.is_empty() {
            name.to_owned()
        } else {
            format!("{}/{name}", self.path)
        }
    }

    pub fn child(&self, path: String) -> Self {
        Self { path, depth: self.depth + 1, rules: self.rules.clone() }
    }

    pub fn is_target(&self, query: &Query<'_>) -> bool {
        self.path == query.directory
    }

    pub fn in_scope(&self, query: &Query<'_>) -> bool {
        self.is_target(query)
            || query.directory.is_empty()
            || self.path.starts_with(&format!("{}/", query.directory))
    }

    pub fn child_path(&self, entry: &Entry, query: &Query<'_>) -> Option<String> {
        let is_dir = entry.kind == "directory";
        if entry.name.starts_with('.')
            || (is_dir && matches!(entry.name.as_str(), "target" | "node_modules" | "__pycache__"))
        {
            return None;
        }
        let path = self.join(&entry.name);
        // Walk only the ancestors leading to an explicitly requested
        // subtree. This keeps their ignore rules in effect for that subtree.
        if !self.in_scope(query)
            && (!is_dir
                || (path != query.directory && !query.directory.starts_with(&format!("{path}/"))))
        {
            return None;
        }
        for rules in self.rules.iter().rev() {
            let matched = rules.matched(&path, is_dir);
            if matched.is_ignore() {
                return None;
            }
            if matched.is_whitelist() {
                break;
            }
        }
        Some(path)
    }
}

impl Search<'_> {
    pub(super) async fn entries(
        &mut self,
        directory: &mut Directory,
    ) -> Result<Vec<Entry>, ToolError> {
        let mut data = self.invoke(json!({"operation":"list","path":directory.path()})).await?;
        // A partial listing could hide an ignore file. Never guess about
        // rules in that directory or silently report an empty complete scan.
        if data["truncated"] != false {
            self.results.truncated = true;
            return Ok(Vec::new());
        }
        let entries: Vec<Entry> = serde_json::from_value(data["entries"].take())
            .map_err(|_| invalid("search received an invalid directory listing"))?;
        if let Some(entry) = entries.iter().find(|e| e.name == ".gitignore") {
            if entry.kind != "file" {
                return Err(invalid("a search ignore file must be a regular file"));
            }
            let path = directory.join(".gitignore");
            let text = self.read(&path, MAX_IGNORE_BYTES).await?;
            let mut builder = GitignoreBuilder::new(directory.path());
            for (index, line) in text.lines().enumerate() {
                if index >= 2048 || line.len() > 4096 {
                    return Err(invalid("search ignore rules exceed the supported limits"));
                }
                self.check_cancelled()?;
                builder.add_line(None, line).map_err(|_| invalid("invalid search ignore rule"))?;
            }
            let rules = builder.build().map_err(|_| invalid("invalid search ignore rules"))?;
            directory.rules.push(Arc::new(rules));
        }
        Ok(entries)
    }
}
