//! Project AGENTS.md context injection (ADR-70).
//!
//! [`ProjectContext`] reads the user-global `AGENTS.md` (a config-supplied
//! path, or the platform default `~/.config/concerto/AGENTS.md`) plus the
//! per-project `<root>/AGENTS.md`, combines both into one bounded markdown
//! section, and serves that section to every prompt path (the single-agent
//! [`crate::prompts::PromptBuilder`] and the coordinator dispatch assembly).
//!
//! Unlike [`crate::skills_context::SkillsContext`] — which is process-scoped
//! and shared — the project context is **run-scoped**: it needs
//! `req.project_dir`, so the runtime constructs one instance per run and calls
//! [`ProjectContext::refresh`] once at startup. Reading
//! [`ProjectContext::section`] is cheap: it is formatted once in `refresh` and
//! cloned per call, so no filesystem work happens in the prompt hot path.
//!
//! Disabled contexts perform no filesystem work. Missing or empty sources
//! are skipped. On a read error, keep the last valid copy of that source and
//! update any others. Work mode logs a warning and proceeds with available
//! instructions. Inspection stops before inference.
//!
//! Conflicts between the global and project files resolve project-over-global;
//! when both are present the section names both sources and states that
//! precedence explicitly so the model can disambiguate.
//!
//! The optional coordinator nudge ([`ProjectContext::nudge_frequency`]) is
//! advisory text only — the coordinator never edits AGENTS.md itself.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use tracing::debug;

/// Default byte budget for the full section, including headings and markers.
pub const DEFAULT_PROJECT_CONTEXT_MAX_BYTES: usize = 32 * 1024;

/// Advisory note appended to the coordinator dispatch prompt when
/// `auto_update_agents_md` is on and the cadence is due (ADR-70 §6).
/// Text only — the coordinator never edits AGENTS.md itself; the note points
/// the orchestrated agent at the policy-gated filesystem tool when the
/// injected instructions are stale.
pub const PROJECT_CONTEXT_NUDGE: &str = "## Project context maintenance\nA project AGENTS.md is injected into these prompts. If its instructions became stale, refresh that file with the policy-gated filesystem tool (rewrite it in place). Do not edit anything else for this.";

/// Marker appended when a single source exceeds its share of the section
/// budget.
const TRUNCATION_MARKER: &str =
    "\n\n[truncated: AGENTS.md exceeds the project-context budget; raise max_bytes to include it]";

/// Header emitted only when at least one source is present.
const SECTION_HEADER: &str = "## Project context (AGENTS.md)";

/// Precedence line emitted only when both sources are present.
const PRECEDENCE_LINE: &str = "The project AGENTS.md overrides the global AGENTS.md on conflict.";

/// One injected source, ready to format.
#[derive(Debug)]
struct Source {
    /// Display path used as the `###` heading for this block.
    heading: String,
    /// Valid UTF-8 prefix, with a separate indicator for a bounded read.
    content: String,
    shortened: bool,
}

/// Mutable state behind the context's read/write lock.
#[derive(Debug, Default)]
struct ProjectContextState {
    /// Retain each last good source separately. A broken project file must
    /// never displace valid global instructions.
    global: Option<Source>,
    project: Option<Source>,
    project_complete: bool,
    /// The formatted, budgeted section served to prompts.
    section: String,
}

/// Run-scoped handle to the injected project-context section (ADR-70).
///
/// Constructed once per run ([`ProjectContext::from_config`]) and consumed by
/// both prompt paths. The constructor performs no filesystem work; call
/// [`ProjectContext::refresh`] once at startup.
#[derive(Debug)]
pub struct ProjectContext {
    /// Whether the feature is on. A disabled context stores no paths of
    /// consequence, performs no filesystem work in [`ProjectContext::refresh`],
    /// and yields an empty [`ProjectContext::section`].
    enabled: bool,
    project_dir: PathBuf,
    global_path: Option<PathBuf>,
    max_bytes: usize,
    nudge_frequency: Option<u64>,
    state: RwLock<ProjectContextState>,
}

impl Default for ProjectContext {
    fn default() -> Self {
        Self::disabled()
    }
}

impl ProjectContext {
    /// Build a run-scoped context from config plus the run's project directory.
    ///
    /// `None` — or a config with `enabled = false` — yields the fully disabled
    /// context: no filesystem work and an empty section. `global_path` falls
    /// back to the platform default (`~/.config/concerto/AGENTS.md` on POSIX)
    /// when unset; `max_bytes` falls back to
    /// [`DEFAULT_PROJECT_CONTEXT_MAX_BYTES`] when unset. No filesystem work
    /// happens here; call [`ProjectContext::refresh`] once at startup.
    pub fn from_config(
        config: Option<&concerto_config::ProjectContextConfig>,
        project_dir: &Path,
    ) -> Self {
        let Some(config) = config.filter(|config| config.enabled) else {
            return Self::disabled();
        };
        Self::new(
            project_dir.to_path_buf(),
            config.resolved_global_path(),
            config.max_bytes.unwrap_or(DEFAULT_PROJECT_CONTEXT_MAX_BYTES),
            config.nudge_frequency(),
        )
    }

    /// Direct constructor (tests and embedders). `nudge_frequency` is the
    /// resolved cadence from config; [`ProjectContext::nudge_frequency`]
    /// additionally requires the project AGENTS.md to be present.
    pub fn new(
        project_dir: PathBuf,
        global_path: Option<PathBuf>,
        max_bytes: usize,
        nudge_frequency: Option<u64>,
    ) -> Self {
        Self {
            enabled: true,
            project_dir,
            global_path,
            max_bytes: max_bytes.min(concerto_config::ProjectContextConfig::MAX_BYTES),
            nudge_frequency,
            state: RwLock::new(ProjectContextState::default()),
        }
    }

    /// A disabled context by construction: empty section, no I/O, no nudge.
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            project_dir: PathBuf::new(),
            global_path: None,
            max_bytes: DEFAULT_PROJECT_CONTEXT_MAX_BYTES,
            nudge_frequency: None,
            state: RwLock::new(ProjectContextState::default()),
        }
    }

    /// Update the sources independently. Return any failure to the caller
    /// after applying successful changes. A disabled handle never opens files.
    pub fn refresh(&self) -> std::io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let global = self.read_source(self.global_path.as_deref());
        let project = self.read_source(Some(&self.project_dir.join("AGENTS.md")));
        let mut state = self.state.write().unwrap_or_else(|poison| poison.into_inner());
        let mut error = None;
        match global {
            Ok(source) => state.global = source,
            Err(e) => {
                debug!(error = %e, "global AGENTS.md unreadable");
                error = Some(e);
            }
        }
        match project {
            Ok(source) => state.project = source,
            Err(e) => {
                debug!(error = %e, "project AGENTS.md unreadable");
                error = Some(e);
            }
        }
        let (section, project_complete) =
            format_section(state.global.as_ref(), state.project.as_ref(), self.max_bytes);
        if section.is_empty()
            && (state.global.is_some() || state.project.is_some())
            && error.is_none()
        {
            error =
                Some(invalid_data("project_context.max_bytes cannot fit the instruction headings"));
        }
        state.section = section;
        state.project_complete = project_complete && error.is_none();
        match error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn read_source(&self, path: Option<&Path>) -> std::io::Result<Option<Source>> {
        let Some(path) = path else {
            return Ok(None);
        };
        let file = match concerto_core::file_io::open_regular(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        // One lookahead byte distinguishes exact fits without trusting stale
        // metadata or allocating in proportion to an arbitrarily large file.
        let mut bytes = Vec::new();
        file.take(self.max_bytes as u64 + 1).read_to_end(&mut bytes)?;
        let shortened = bytes.len() > self.max_bytes;
        bytes.truncate(self.max_bytes);
        let content = match std::str::from_utf8(&bytes) {
            Ok(text) => text,
            Err(e) if shortened && e.error_len().is_none() => {
                std::str::from_utf8(&bytes[..e.valid_up_to()]).map_err(invalid_data)?
            }
            Err(e) => return Err(invalid_data(e)),
        };
        if content.contains('\0') {
            return Err(invalid_data("AGENTS.md contains binary data"));
        }
        if !shortened && content.trim().is_empty() {
            return Ok(None);
        }
        Ok(Some(Source {
            heading: path.to_string_lossy().replace(char::is_control, "?"),
            content: content.to_owned(),
            shortened,
        }))
    }

    /// The formatted project-context section for this run. Empty when disabled
    /// or when no source is present. Cheap (one `String` clone); no I/O per
    /// prompt build.
    pub fn section(&self) -> String {
        if !self.enabled {
            return String::new();
        }
        self.state.read().unwrap_or_else(|poison| poison.into_inner()).section.clone()
    }

    /// Whether the project `<root>/AGENTS.md` is currently being injected.
    pub fn project_present(&self) -> bool {
        let state = self.state.read().unwrap_or_else(|poison| poison.into_inner());
        state.project.is_some() && !state.section.is_empty()
    }

    /// Only suggest updates to a complete, freshly read project document.
    pub fn nudge_frequency(&self) -> Option<u64> {
        let state = self.state.read().unwrap_or_else(|poison| poison.into_inner());
        self.nudge_frequency.filter(|_| state.project_complete)
    }
}

fn invalid_data(reason: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, reason.to_string())
}

/// Reserve the headings, then share remaining bytes equally. Return spare
/// space from a shorter source to a longer one. Never invent partial headings.
fn format_section(
    global: Option<&Source>,
    project: Option<&Source>,
    limit: usize,
) -> (String, bool) {
    if global.is_none() && project.is_none() {
        return (String::new(), false);
    }
    let mut out = String::from(SECTION_HEADER);
    if global.is_some() && project.is_some() {
        out.push('\n');
        out.push_str(PRECEDENCE_LINE);
    }
    let headings: usize =
        [global, project].into_iter().flatten().map(|s| 6 + s.heading.len()).sum();
    let available = limit.saturating_sub(out.len() + headings);
    let (global_budget, project_budget) = match (global, project) {
        (Some(g), Some(p)) => {
            let g_min = available.div_ceil(2).min(g.content.len());
            let p_budget = (available - g_min).min(p.content.len());
            (available - p_budget, p_budget)
        }
        _ => (available, available),
    };
    let mut complete = false;
    for (source, budget, is_project) in
        [(global, global_budget, false), (project, project_budget, true)]
    {
        let Some(source) = source else { continue };
        let fits = !source.shortened && source.content.len() <= budget;
        let marker = if fits {
            ""
        } else if budget >= TRUNCATION_MARKER.len() {
            TRUNCATION_MARKER
        } else {
            "[truncated]"
        };
        if budget < marker.len() || budget == 0 {
            return (String::new(), false);
        }
        let end = source.content.floor_char_boundary(budget - marker.len());
        out.push_str("\n### ");
        out.push_str(&source.heading);
        out.push('\n');
        out.push_str(&source.content[..end]);
        out.push_str(marker);
        complete |= is_project && fits;
    }
    debug_assert!(out.len() <= limit);
    (out, complete)
}

#[cfg(test)]
mod tests {
    use super::*;
    use concerto_config::ProjectContextConfig;
    use std::fs;

    fn write(root: &Path, name: &str, content: &str) {
        fs::create_dir_all(root).expect("create dir");
        fs::write(root.join(name), content).expect("write file");
    }

    #[test]
    fn disabled_yields_empty_section() {
        let context = ProjectContext::disabled();
        context.refresh().expect("disabled refresh is a no-op");
        assert_eq!(context.section(), "");
        assert_eq!(context.nudge_frequency(), None);
        assert!(!context.project_present());
    }

    #[test]
    fn none_config_disables_feature() {
        let temp = tempfile::tempdir().expect("tempdir");
        write(temp.path(), "AGENTS.md", "Project rules.");
        let context = ProjectContext::from_config(None, temp.path());
        context.refresh().expect("refresh succeeds");
        assert_eq!(context.section(), "", "None config keeps the feature off");
    }

    #[test]
    fn disabled_config_performs_no_io() {
        let bad = PathBuf::from("/definitely/not/readable-AGENTS.md");
        let cfg = ProjectContextConfig {
            enabled: false,
            global_path: Some(bad.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let context = ProjectContext::from_config(Some(&cfg), Path::new("/tmp/irrelevant"));
        context.refresh().expect("disabled refresh performs no filesystem work");
        assert_eq!(context.section(), "");
        assert_eq!(context.nudge_frequency(), None);
    }

    #[test]
    fn project_only_section() {
        let temp = tempfile::tempdir().expect("tempdir");
        write(temp.path(), "AGENTS.md", "Project rules.");
        let context = ProjectContext::new(temp.path().to_path_buf(), None, 4000, None);
        context.refresh().expect("refresh succeeds");
        let section = context.section();
        assert!(section.contains("## Project context (AGENTS.md)"), "header missing: {section}");
        assert!(section.contains("Project rules."));
        assert!(section.contains("\n### "), "no per-source heading: {section}");
        assert!(
            !section.contains("overrides the global"),
            "no precedence line with a single source: {section}"
        );
        assert!(context.project_present());
    }

    #[test]
    fn global_only_section() {
        let temp = tempfile::tempdir().expect("tempdir");
        let global = temp.path().join("global-AGENTS.md");
        write(temp.path(), "global-AGENTS.md", "Global rules.");
        let context = ProjectContext::new(temp.path().to_path_buf(), Some(global), 4000, None);
        context.refresh().expect("refresh succeeds");
        let section = context.section();
        assert!(section.contains("Global rules."), "global content missing: {section}");
        assert!(!section.contains("Project rules."), "no project file was written");
        assert!(!context.project_present());
    }

    #[test]
    fn both_present_names_sources_and_orders_global_first() {
        let temp = tempfile::tempdir().expect("tempdir");
        let global = temp.path().join("global-AGENTS.md");
        write(temp.path(), "global-AGENTS.md", "Global rules.");
        write(temp.path(), "AGENTS.md", "Project rules.");
        let context = ProjectContext::new(temp.path().to_path_buf(), Some(global), 4000, None);
        context.refresh().expect("refresh succeeds");
        let section = context.section();
        assert!(section.contains("## Project context (AGENTS.md)"), "header missing: {section}");
        assert!(
            section.contains("overrides the global"),
            "precedence line missing with both sources: {section}"
        );
        let global_index = section.find("Global rules.").expect("global content present");
        let project_index = section.find("Project rules.").expect("project content present");
        assert!(
            global_index < project_index,
            "global block must precede the project block: {section}"
        );
        assert!(context.project_present());
    }

    #[test]
    fn missing_files_are_skipped_silently() {
        let temp = tempfile::tempdir().expect("tempdir");
        // Neither the project dir nor the global path contains a file.
        let context = ProjectContext::new(
            temp.path().join("no-such-project"),
            Some(temp.path().join("no-such-global-AGENTS.md")),
            4000,
            None,
        );
        context.refresh().expect("missing files are not errors");
        assert_eq!(context.section(), "");
        assert!(!context.project_present());
    }

    #[test]
    fn section_truncation_appends_marker_within_byte_budget() {
        let temp = tempfile::tempdir().expect("tempdir");
        let long = "A".repeat(2_000);
        write(temp.path(), "AGENTS.md", &long);
        let context = ProjectContext::new(temp.path().to_path_buf(), None, 512, None);
        context.refresh().expect("refresh succeeds");
        let section = context.section();
        assert!(
            section.contains("[truncated: AGENTS.md exceeds the project-context budget"),
            "marker missing: {section}"
        );
        assert!(section.len() <= 512, "section exceeds budget: {} bytes", section.len());
    }

    #[test]
    fn unreadable_source_keeps_previous_state_and_returns_err() {
        let temp = tempfile::tempdir().expect("tempdir");
        write(temp.path(), "AGENTS.md", "Project rules.");
        let context = ProjectContext::new(temp.path().to_path_buf(), None, 4000, None);
        context.refresh().expect("first refresh succeeds");
        let before = context.section();
        assert!(!before.is_empty(), "project file was injected");

        // Replace the project file with a directory so it becomes unreadable.
        let file = temp.path().join("AGENTS.md");
        fs::remove_file(&file).expect("remove file");
        fs::create_dir(&file).expect("replace with directory");
        assert!(context.refresh().is_err(), "unreadable source must surface Err");
        assert_eq!(context.section(), before, "failed refresh keeps the previous section");
    }

    #[test]
    fn project_context_preserves_exact_fits_without_reserving_a_marker() {
        let temp = tempfile::tempdir().unwrap();
        let rules = "π rules";
        let path = temp.path().join("AGENTS.md");
        let expected = format!("{SECTION_HEADER}\n### {}\n{rules}", path.display());
        write(temp.path(), "AGENTS.md", rules);
        let context = ProjectContext::new(temp.path().into(), None, expected.len(), Some(1));
        context.refresh().unwrap();
        assert_eq!(context.section(), expected);
        assert_eq!(context.nudge_frequency(), Some(1));
        let tiny = ProjectContext::new(temp.path().into(), None, 1, Some(1));
        assert!(tiny.refresh().is_err());
        assert_eq!(tiny.section(), "");
        assert!(!tiny.project_present());
        assert_eq!(tiny.nudge_frequency(), None);
    }

    #[test]
    fn project_context_cuts_multibyte_files_at_byte_boundaries_and_disables_updates() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("AGENTS.md");
        let global = temp.path().join("global.md");
        write(temp.path(), "global.md", "User rules");
        let mut bytes = "🦋".repeat(260).into_bytes();
        // Malformed bytes beyond the read budget must never be processed.
        bytes.extend_from_slice(&[0xff; 4096]);
        fs::write(&file, bytes).unwrap();
        for budget in 600..604 {
            let context =
                ProjectContext::new(temp.path().into(), Some(global.clone()), budget, Some(1));
            context.refresh().unwrap();
            let section = context.section();
            assert!(section.len() <= budget, "{} > {budget}", section.len());
            assert!(section.contains("User rules") && section.contains("🦋"));
            assert!(section.ends_with(TRUNCATION_MARKER));
            assert!(context.project_present());
            assert_eq!(context.nudge_frequency(), None);
        }
    }

    #[test]
    fn project_context_refreshes_valid_sources_independently_and_retains_no_binary_data() {
        let temp = tempfile::tempdir().unwrap();
        let global = temp.path().join("global.md");
        let project = temp.path().join("AGENTS.md");
        fs::write(&global, "Global rules").unwrap();
        fs::write(&project, b"\x00project binary").unwrap();
        let context = ProjectContext::new(temp.path().into(), Some(global.clone()), 1024, Some(1));
        assert!(context.refresh().is_err());
        assert!(context.section().contains("Global rules"));
        assert!(!context.section().contains("binary"));
        assert!(!context.project_present());
        fs::write(&project, "Project rules").unwrap();
        context.refresh().unwrap();
        assert_eq!(context.nudge_frequency(), Some(1));
        fs::write(&global, "Revised global rules").unwrap();
        fs::write(&project, [0xff]).unwrap();
        assert!(context.refresh().is_err());
        assert!(context.section().contains("Revised global rules"));
        assert!(context.section().contains("Project rules"));
        assert_eq!(context.nudge_frequency(), None);
        fs::remove_file(&project).unwrap();
        context.refresh().unwrap();
        assert!(!context.section().contains("Project rules"));
        assert!(!context.project_present());
    }

    #[cfg(unix)]
    #[test]
    fn project_context_does_not_follow_project_or_global_links() {
        let project = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let target = other.path().join("private");
        fs::write(&target, "must not be copied").unwrap();
        let global = other.path().join("global.md");
        std::os::unix::fs::symlink(&target, &global).unwrap();
        std::os::unix::fs::symlink(&target, project.path().join("AGENTS.md")).unwrap();
        let context = ProjectContext::new(project.path().into(), Some(global), 4000, Some(1));
        assert!(context.refresh().is_err());
        assert!(context.section().is_empty());
        assert_eq!(context.nudge_frequency(), None);
    }

    #[test]
    fn nudge_requires_project_file_and_opt_in() {
        let temp = tempfile::tempdir().expect("tempdir");
        write(temp.path(), "AGENTS.md", "Project rules.");

        // Opted in with a project file -> Some(frequency).
        let cfg = ProjectContextConfig {
            enabled: true,
            auto_update_agents_md: true,
            update_frequency: 3,
            ..Default::default()
        };
        let context = ProjectContext::from_config(Some(&cfg), temp.path());
        context.refresh().expect("refresh succeeds");
        assert_eq!(context.nudge_frequency(), Some(3));

        // Same config but no project AGENTS.md -> never nudge a phantom file.
        let empty = tempfile::tempdir().expect("tempdir");
        let phantom = ProjectContext::from_config(Some(&cfg), empty.path());
        phantom.refresh().expect("refresh succeeds");
        assert_eq!(phantom.nudge_frequency(), None);

        // Feature on but the nudge not opted in -> None even with a file.
        let off = ProjectContextConfig { enabled: true, ..Default::default() };
        let opted_out = ProjectContext::from_config(Some(&off), temp.path());
        opted_out.refresh().expect("refresh succeeds");
        assert_eq!(opted_out.nudge_frequency(), None);
    }
}
