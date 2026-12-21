//! Trust applies to the exact project configuration reviewed by the operator.
//! Only the global user file can store grants. Neither a project document
//! nor an environment override can approve a different set of settings.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use concerto_core::error::ConfigError;
use serde::Serialize;

use crate::{saving, shell_security, AppConfig};

const MAX_DOCUMENT: usize = 2 * 1024 * 1024;
const GRANTS: &str = "trusted_project_configs";

fn invalid(error: impl std::fmt::Display) -> ConfigError {
    ConfigError::Load(error.to_string())
}

fn project_key(root: &Path) -> Result<String, ConfigError> {
    let dir = root.canonicalize().map_err(invalid)?;
    if !dir.is_dir() {
        return Err(invalid("the selected project is not a directory"));
    }
    dir.to_str().map(str::to_owned).ok_or_else(|| invalid("project path is not UTF-8"))
}

/// Validate, hash and merge the very same bytes. Opening the file a second
/// time for Figment would let a replacement miss the authorization check.
pub fn read_project(root: &Path) -> Result<Option<String>, ConfigError> {
    read_document(&root.join(crate::legacy::NEW_PROJECT_CONFIG_FILE))
}

pub(crate) fn read_document(file: &Path) -> Result<Option<String>, ConfigError> {
    let file = match concerto_core::file_io::open_regular(file) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(invalid(format!("cannot open .concerto.toml: {error}"))),
    };
    if file.metadata().map_err(invalid)?.len() > MAX_DOCUMENT as u64 {
        return Err(invalid(".concerto.toml exceeds the 2 MiB configuration limit"));
    }
    let mut raw = String::new();
    file.take(MAX_DOCUMENT as u64 + 1).read_to_string(&mut raw).map_err(invalid)?;
    if raw.len() > MAX_DOCUMENT {
        return Err(invalid(".concerto.toml exceeds the 2 MiB configuration limit"));
    }
    Ok(Some(raw))
}

fn guarded_keys(document: &str, global: &AppConfig) -> Result<Vec<String>, ConfigError> {
    let table: toml::Table = toml::from_str(document).map_err(invalid)?;
    if table.contains_key(GRANTS) {
        return Err(invalid("project trust may only be configured in the user-global file"));
    }
    let mut guarded = Vec::new();
    for (key, value) in table {
        // New settings require review by default. Shell settings always come
        // from the human profile, even for an approved project.
        let safe = match key.as_str() {
            // Downgrading the schema would run migrations on global settings.
            "schema_version" => value.as_integer() == Some(i64::from(global.schema_version)),
            "shell_settings" | "shell_security" => true,
            "display" => value.as_table().is_some_and(|settings| {
                settings.keys().all(|key| {
                    matches!(
                        key.as_str(),
                        "reduced_motion"
                            | "scanline_overlay_enabled"
                            | "animated_terminal_title"
                            | "theme"
                            | "muted_agents"
                    )
                })
            }),
            "context" => value.as_table().is_some_and(|settings| {
                settings.keys().all(|key| {
                    matches!(
                        key.as_str(),
                        "trigger_tokens"
                            | "retain_user_turns"
                            | "minimum_user_turns"
                            | "cache_stable_prefix"
                    )
                })
            }),
            "memory" => value.as_table().is_some_and(|settings| {
                settings.iter().all(|(k, v)| k == "enabled" && v.as_bool() == Some(false))
            }),
            "multi_agent" => value.as_table().is_some_and(|settings| {
                let limits = global.multi_agent.clone().unwrap_or_default();
                settings.iter().all(|(key, value)| {
                    let max = match key.as_str() {
                        "max_concurrent_agents" => limits.max_concurrent_agents,
                        "max_concurrent_per_provider" => limits.max_concurrent_per_provider,
                        _ => return false,
                    };
                    value
                        .as_integer()
                        .and_then(|n| usize::try_from(n).ok())
                        .is_some_and(|n| n > 0 && n <= max)
                })
            }),
            "session_spend_cap_usd" => value.as_float().is_some_and(|cap| {
                cap.is_finite()
                    && cap > 0.0
                    && global.session_spend_cap_usd.is_none_or(|prior| cap <= prior)
            }),
            _ => false,
        };
        if !safe {
            guarded.push(key);
        }
    }
    guarded.sort();
    Ok(guarded)
}

fn revision(raw: &str) -> String {
    blake3::hash(raw.as_bytes()).to_hex().to_string()
}

pub(crate) fn authorize(
    root: &Path,
    raw: &str,
    effective: &str,
    global: &AppConfig,
    preview: bool,
) -> Result<(), ConfigError> {
    let keys = guarded_keys(effective, global)?;
    if !keys.is_empty() && !preview {
        let key = project_key(root)?;
        if global.trusted_project_configs.get(&key) != Some(&revision(raw)) {
            return Err(invalid(format!(
                "unapproved .concerto.toml settings {:?}. Review the project file and run `concerto workspace trust status` before granting trust",
                keys
            )));
        }
    }
    Ok(())
}

/// In-memory origin for checking cached settings before the next prompt.
/// Never deserialize this from a user or project document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSource {
    project: String,
    revision: String,
    global: Option<PathBuf>,
}

impl ProjectSource {
    pub(crate) fn capture(
        root: &Path,
        raw: &str,
        global: Option<PathBuf>,
    ) -> Result<Self, ConfigError> {
        Ok(Self { project: project_key(root)?, revision: revision(raw), global })
    }
}

/// Keep the last good settings for the UI while refusing to use stale project
/// data for a new run or a follow-up. Recheck the actual user grant even if
/// the file watcher has not delivered a change yet.
pub fn verify_for_run(config: &AppConfig, root: &Path) -> Result<(), ConfigError> {
    let changed = || {
        invalid("project settings changed. Reload and review them with `concerto workspace trust status` before sending")
    };
    let document = read_project(root)?;
    let (source, raw) = match (&config.project_source, &document) {
        (None, None) => return Ok(()),
        (Some(source), Some(raw)) => (source, raw),
        _ => return Err(changed()),
    };
    if source.project != project_key(root)? || source.revision != revision(raw) {
        return Err(changed());
    }
    let user = crate::load_global_config(source.global.as_ref())?;
    let stripped = saving::strip_project_orchestration_keys(raw)?;
    let effective = stripped.as_ref().map_or(raw.as_str(), |s| s.document.as_str());
    authorize(root, raw, effective, &user, false)
}

/// Status contains no values from the project document.
#[derive(Debug, Serialize)]
pub struct ProjectTrustStatus {
    pub project: String,
    pub revision: Option<String>,
    pub approved: bool,
    pub guarded_keys: Vec<String>,
}

pub fn status(global: &Path, root: &Path) -> Result<ProjectTrustStatus, ConfigError> {
    let user = crate::load_global_config(Some(&global.to_owned()))?;
    let project = project_key(root)?;
    let Some(raw) = read_project(root)? else {
        return Ok(ProjectTrustStatus {
            project,
            revision: None,
            approved: false,
            guarded_keys: Vec::new(),
        });
    };
    let hash = revision(&raw);
    let stripped = saving::strip_project_orchestration_keys(&raw)?;
    let effective = stripped.as_ref().map_or(raw.as_str(), |s| s.document.as_str());
    let guarded_keys = guarded_keys(effective, &user)?;
    let approved = user.trusted_project_configs.get(&project) == Some(&hash);
    Ok(ProjectTrustStatus { project, revision: Some(hash), approved, guarded_keys })
}

pub(crate) fn saved_grants(global: &Path) -> Result<BTreeMap<String, String>, ConfigError> {
    #[derive(serde::Deserialize)]
    struct Grants {
        #[serde(default)]
        trusted_project_configs: BTreeMap<String, String>,
    }
    match fs::read_to_string(global) {
        Ok(raw) => Ok(toml::from_str::<Grants>(&raw).map_err(invalid)?.trusted_project_configs),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(invalid(error)),
    }
}

/// Explicit operator action only. A missing expected revision revokes a grant
/// even when the project configuration has been removed or is now invalid.
pub fn set_approval(global: &Path, root: &Path, expected: Option<&str>) -> Result<(), ConfigError> {
    let project = project_key(root)?;
    let mut lock = shell_security::config_lock(global)?;
    let _guard = lock.write().map_err(invalid)?;
    if let Some(expected) = expected {
        let current = status(global, root)?;
        if current.revision.as_deref() != Some(expected) || current.project != project {
            return Err(invalid("project settings changed or are missing. Review the current file before approving it"));
        }
        if current.guarded_keys.is_empty() {
            return Err(invalid("the project has no settings that require approval"));
        }
    }
    let raw = match fs::read_to_string(global) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(invalid(error)),
    };
    let mut document = raw.parse::<toml_edit::DocumentMut>().map_err(invalid)?;
    if !document.contains_key(GRANTS) {
        if expected.is_none() {
            return Ok(());
        }
        document[GRANTS] = toml_edit::Item::Table(toml_edit::Table::new());
    }
    let table = document[GRANTS]
        .as_table_like_mut()
        .ok_or_else(|| invalid("invalid project trust table"))?;
    if let Some(revision) = expected {
        table.insert(&project, toml_edit::value(revision));
    } else if table.remove(&project).is_none() {
        return Ok(());
    }
    saving::atomic_write(global, document.to_string().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_trust_pins_root_and_reviewed_bytes_and_blocks_stale_global_saves() {
        let home = tempfile::tempdir().unwrap();
        let global = home.path().join("config.toml");
        fs::write(&global, "# preserve\nschema_version=8\n").unwrap();
        let project = home.path().join("one.with.dots");
        let other = home.path().join("other");
        let document = "schema_version=8\n[project_context]\nenabled=true\n";
        for root in [&project, &other] {
            fs::create_dir_all(root).unwrap();
            fs::write(root.join(".concerto.toml"), document).unwrap();
        }
        let before = crate::load_global_config(Some(&global)).unwrap();
        let current = status(&global, &project).unwrap();
        assert!(!current.approved);
        assert!(crate::load_config(Some(&global), Some(&project)).is_err());
        set_approval(&global, &project, current.revision.as_deref()).unwrap();
        assert!(status(&global, &project.join(".")).unwrap().approved);
        assert!(
            crate::load_config(Some(&global), Some(&project))
                .unwrap()
                .project_context
                .unwrap()
                .enabled
        );
        assert!(crate::load_config(Some(&global), Some(&other)).is_err());
        assert!(crate::save_config(&before, &global).is_err());
        let granted = crate::load_global_config(Some(&global)).unwrap();
        fs::write(project.join(".concerto.toml"), format!("{document}# changed\n")).unwrap();
        assert!(!status(&global, &project).unwrap().approved);
        assert!(set_approval(&global, &project, current.revision.as_deref()).is_err());
        fs::write(project.join(".concerto.toml"), "invalid [").unwrap();
        set_approval(&global, &project, None).unwrap();
        assert!(crate::save_config(&granted, &global).is_err());
        assert!(fs::read_to_string(&global).unwrap().starts_with("# preserve"));
        assert!(saved_grants(&global).unwrap().is_empty());
    }

    #[test]
    fn project_trust_rechecks_cached_settings_including_revocation_and_root_changes() {
        let dir = tempfile::tempdir().unwrap();
        let global = dir.path().join("config.toml");
        let root = dir.path().join("project");
        let other = dir.path().join("other");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&other).unwrap();
        let raw = "[project_context]\nenabled=true\n";
        let file = root.join(".concerto.toml");
        let cached = crate::load_config(Some(&global), Some(&root)).unwrap();
        verify_for_run(&cached, &root).unwrap();
        fs::write(&file, raw).unwrap();
        fs::write(other.join(".concerto.toml"), raw).unwrap();
        assert!(verify_for_run(&cached, &root).is_err());
        set_approval(&global, &root, Some(&revision(raw))).unwrap();
        let cached = crate::load_config(Some(&global), Some(&root)).unwrap();
        verify_for_run(&cached, &root).unwrap();
        assert!(verify_for_run(&cached, &other).is_err());
        assert!(crate::save_config(&cached, &global).is_err());
        fs::write(&file, format!("{raw}# changed")).unwrap();
        assert!(verify_for_run(&cached, &root).is_err());
        fs::write(&file, raw).unwrap();
        set_approval(&global, &root, None).unwrap();
        assert!(verify_for_run(&cached, &root).is_err());
        fs::remove_file(file).unwrap();
        assert!(verify_for_run(&cached, &root).is_err());
    }

    #[test]
    fn project_trust_protects_sensitive_sections_without_blocking_safe_preferences() {
        let global = AppConfig { session_spend_cap_usd: Some(5.0), ..AppConfig::default() };
        let harmless =
            "session_spend_cap_usd=3.0\n[display]\nreduced_motion=true\n[memory]\nenabled=false\n";
        assert!(guarded_keys(harmless, &global).unwrap().is_empty());
        for section in [
            "model_settings",
            "skills",
            "mcp",
            "plugins",
            "observability",
            "policy",
            "audit",
            "memory",
            "updates",
            "project_context",
            "harness",
            "agent",
            "future_unrecognized",
            "context",
            "display",
            "multi_agent",
        ] {
            let doc = format!("[{section}]\nenabled=true\n");
            assert_eq!(guarded_keys(&doc, &global).unwrap(), [section]);
        }
        assert!(guarded_keys("[trusted_project_configs]", &global).is_err());
        assert_eq!(guarded_keys("schema_version=1", &global).unwrap(), ["schema_version"]);
        let agents = "[multi_agent]\nmax_concurrent_agents=";
        assert!(guarded_keys(&format!("{agents}2"), &global).unwrap().is_empty());
        assert_eq!(guarded_keys(&format!("{agents}100"), &global).unwrap(), ["multi_agent"]);
        for doc in
            ["session_spend_cap_usd=6.0", "session_spend_cap_usd=0.0", "session_spend_cap_usd=nan"]
        {
            assert_eq!(guarded_keys(doc, &global).unwrap(), ["session_spend_cap_usd"]);
        }
    }

    #[test]
    fn project_trust_rejects_self_approval_directories_and_oversize_documents() {
        let dir = tempfile::tempdir().unwrap();
        let global = dir.path().join("config.toml");
        let file = dir.path().join(".concerto.toml");
        fs::create_dir(&file).unwrap();
        assert!(read_project(dir.path()).is_err());
        fs::remove_dir(&file).unwrap();
        fs::write(&file, "[trusted_project_configs]\nanything='grant'\n").unwrap();
        assert!(crate::load_config(Some(&global), Some(dir.path())).is_err());
        fs::File::create(&file).unwrap().set_len(MAX_DOCUMENT as u64 + 1).unwrap();
        assert!(read_project(dir.path()).is_err());
        assert!(!global.exists());
    }

    #[cfg(unix)]
    #[test]
    fn project_trust_refuses_a_link_to_another_document() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let file = other.path().join("elsewhere");
        fs::write(&file, "schema_version=8").unwrap();
        std::os::unix::fs::symlink(file, dir.path().join(".concerto.toml")).unwrap();
        assert!(read_project(dir.path()).is_err());
    }
}
