use camino::Utf8PathBuf;
use concerto_core::types::{AgentId, AgentStage, ModelInfo, OutputMode};
use concerto_core::SecretString;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::blueprint::{OrchestrationConfig, ResolvedBlueprint};
use crate::credentials::CredentialStore;
use crate::shell::ShellSettings;
use crate::ConfigError;

/// Bump this whenever a breaking change is made to [`AppConfig`]'s shape.
/// See "Schema Migration Policy" in the roadmap — config migration is print
/// clear-error-and-stop for now; automatic migration is a later phase.
///
/// v3 -> v4: add `shell_settings` (ADR-28 shell profiles). Additive; old
/// configs migrate to host-detected profiles and one canonical selection.
///
/// v4 -> v5: add `[skills]` and `[mcp]` sections (ADR-43). Additive; old
/// configs keep working via serde defaults (skills enabled with standard
/// search paths, MCP disabled) and an insert-only migration step.
///
/// v5 -> v6: drop `mode` and `[intent]` (ADR-55 §7) — the intent gate is
/// now the only routing path and there is no user-selectable Build/Chat/Plan
/// mode. The keys simply cease to exist; stale TOML keys are ignored at load
/// because `AppConfig` has no `deny_unknown_fields`.
///
/// v6 -> v7: re-add `[intent]` (ADR-55 §10) with the three classifier
/// keys only. This does NOT resurrect the `mode`/`enabled` keys dropped at v6 —
/// the gate stays always-on; v7 adds only `classifier_enabled`,
/// `classifier_model`, and `classifier_confidence_threshold`. Additive;
/// `migrate_v6_to_v7` inserts the section with defaults when absent.
///
/// v7 -> v8: drop the retired `[intent]` classifier surface (ADR-56). With
/// the classifier off the run hot path the three keys serve no reader; the
/// section ceases to exist in the struct and stale TOML keys are ignored at
/// load because `AppConfig` has no `deny_unknown_fields` (v5 -> v6
/// precedent).
///
/// ADR-56 supersedes the Phase 2c `classifier_enabled` default pin (off → on):
/// the LLM classifier is the primary intent decider, so the omitted-key
/// default now enables it. Nothing else changes.
///
/// ADR-70 (`[project_context]`, AGENTS.md injection) is additive serde-default
/// only — no version bump, mirroring the `[skills]`/`[mcp]` trajectory at v5.
pub const SCHEMA_VERSION: u32 = 8;

// ---------------------------------------------------------------------------
// Provider retry configuration
// ---------------------------------------------------------------------------

fn default_retry_enabled() -> bool {
    true
}

fn default_retry_initial_delay_ms() -> u64 {
    2_000
}

fn default_retry_max_delay_ms() -> u64 {
    30_000
}

fn default_retry_multiplier() -> f64 {
    2.0
}

fn default_retry_jitter() -> bool {
    true
}

fn default_respect_retry_after() -> bool {
    true
}

fn default_retry_max_attempts() -> u32 {
    8
}

fn default_retry_max_elapsed_seconds() -> Option<u64> {
    Some(15 * 60)
}

fn default_time_to_first_byte_seconds() -> u64 {
    120
}

fn default_stream_idle_timeout_seconds() -> u64 {
    300
}

/// Centralized configuration for automatic retries of transient provider
/// failures (HTTP 429/5xx, connection resets, timeouts, etc.).
///
/// This controls *transport recovery* only. It is deliberately separate from
/// `ProviderConfig::timeout_seconds` (per-request timeout) and from the
/// agent's autonomy/continuation budget.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RetryConfig {
    /// Enable automatic retries for transient provider failures.
    #[serde(default = "default_retry_enabled")]
    pub enabled: bool,

    /// Initial exponential-backoff delay (milliseconds).
    #[serde(default = "default_retry_initial_delay_ms")]
    pub initial_delay_ms: u64,

    /// Maximum delay between retries (milliseconds).
    #[serde(default = "default_retry_max_delay_ms")]
    pub max_delay_ms: u64,

    /// Exponential multiplier, normally 2.0.
    #[serde(default = "default_retry_multiplier")]
    pub multiplier: f64,

    /// Add randomized jitter to avoid synchronized retries.
    #[serde(default = "default_retry_jitter")]
    pub jitter: bool,

    /// Fixed delay override (milliseconds).
    ///
    /// When `Some`, use this delay for every retry instead of calculating
    /// exponential backoff. Provider `Retry-After` metadata still takes
    /// precedence unless `respect_retry_after` is false.
    #[serde(default)]
    pub fixed_delay_ms: Option<u64>,

    /// Respect `Retry-After` and `retry-after-ms` response headers.
    #[serde(default = "default_respect_retry_after")]
    pub respect_retry_after: bool,

    /// Maximum attempts for one logical provider request, including the first.
    #[serde(default = "default_retry_max_attempts")]
    pub max_attempts: u32,

    /// Elapsed-time safety fuse for one uninterrupted provider outage.
    ///
    /// Explicit `None` remains supported for migrated configurations, but the
    /// production default is finite.
    #[serde(default = "default_retry_max_elapsed_seconds")]
    pub max_elapsed_seconds: Option<u64>,

    /// Deadline for receiving response headers / the provider response stream.
    #[serde(default = "default_time_to_first_byte_seconds")]
    pub time_to_first_byte_seconds: u64,

    /// Maximum quiet period between response chunks. This is reset whenever a
    /// chunk arrives, so a long but progressing generation remains valid.
    #[serde(default = "default_stream_idle_timeout_seconds")]
    pub stream_idle_timeout_seconds: u64,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            initial_delay_ms: 2_000,
            max_delay_ms: 30_000,
            multiplier: 2.0,
            jitter: true,
            fixed_delay_ms: None,
            respect_retry_after: true,
            max_attempts: default_retry_max_attempts(),
            max_elapsed_seconds: default_retry_max_elapsed_seconds(),
            time_to_first_byte_seconds: default_time_to_first_byte_seconds(),
            stream_idle_timeout_seconds: default_stream_idle_timeout_seconds(),
        }
    }
}

impl RetryConfig {
    /// Validate retry settings during config loading.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.initial_delay_ms == 0 && self.fixed_delay_ms.is_none() {
            return Err(ConfigError::InvalidValue(
                "retry.initial_delay_ms must be greater than zero".into(),
            ));
        }

        if self.max_delay_ms == 0 {
            return Err(ConfigError::InvalidValue(
                "retry.max_delay_ms must be greater than zero".into(),
            ));
        }

        if self.multiplier < 1.0 || !self.multiplier.is_finite() {
            return Err(ConfigError::InvalidValue(
                "retry.multiplier must be finite and at least 1.0".into(),
            ));
        }

        if let Some(delay) = self.fixed_delay_ms {
            if delay == 0 {
                return Err(ConfigError::InvalidValue(
                    "retry.fixed_delay_ms must be greater than zero".into(),
                ));
            }
        }

        if self.max_attempts == 0 {
            return Err(ConfigError::InvalidValue(
                "retry.max_attempts must be greater than zero".into(),
            ));
        }
        if self.max_elapsed_seconds == Some(0) {
            return Err(ConfigError::InvalidValue(
                "retry.max_elapsed_seconds must be greater than zero when set".into(),
            ));
        }
        if self.time_to_first_byte_seconds == 0 {
            return Err(ConfigError::InvalidValue(
                "retry.time_to_first_byte_seconds must be greater than zero".into(),
            ));
        }
        if self.stream_idle_timeout_seconds == 0 {
            return Err(ConfigError::InvalidValue(
                "retry.stream_idle_timeout_seconds must be greater than zero".into(),
            ));
        }

        Ok(())
    }
}

// ---- ADR-55: intent routing and intent-gated authorization ----------------

fn default_classifier_enabled() -> bool {
    // ADR-56 (model-first): when `[intent] classifier_enabled` is true the LLM
    // classifier is the PRIMARY intent decider for every non-fast-path
    // message. The deterministic rule corpora remain the offline / fail-soft
    // fallback and supply the two fast-path detections (negation-override,
    // smalltalk). Default is ON — one bounded model call per non-fast-path
    // message is the intended primary path, not an opt-in extra (ADR-56 §1/§2).
    true
}

fn default_classifier_confidence_threshold() -> f32 {
    // Bound to the gate's constant (not a literal) so no configured threshold
    // can create a [threshold, LOW_CONFIDENCE_THRESHOLD) band where a
    // classifier Execute re-route would miss the gate's arm-1 dialog
    // (ADR-55 §10).
    concerto_core::LOW_CONFIDENCE_THRESHOLD
}

/// LLM intent classifier configuration (ADR-55 §10; ADR-56).
///
/// `[intent]` is additive and default-on. When the classifier is enabled it is
/// the primary intent decider for every non-fast-path request (ADR-56 §1); a
/// missing `[intent]` section or a disabled classifier leaves the run
/// deterministic — the offline / fail-soft fallback (ADR-56 §3). The section
/// carries the three classifier keys only — the `mode`/`enabled` keys dropped
/// at v6 are NOT resurrected; the intent gate stays always-on.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IntentConfig {
    /// Whether the LLM classifier is the primary intent decider. Default:
    /// true (ADR-56 §2) — the classifier runs for every non-fast-path message;
    /// only the negation-override and smalltalk fast paths bypass it (ADR-56
    /// §1).
    #[serde(default = "default_classifier_enabled")]
    pub classifier_enabled: bool,

    /// Model used for the classifier call. `None` = the run's effective chat
    /// model (ADR-55 §10 "same chat model").
    #[serde(default)]
    pub classifier_model: Option<String>,

    /// Minimum classifier confidence required to re-route the deterministic
    /// routing result to the suggested outcome. Default: 0.7 — validated at
    /// config load to be `>= concerto_core::LOW_CONFIDENCE_THRESHOLD` (the
    /// gate's constant), so a classifier Execute re-route always clears the
    /// intent gate's arm-1 confirmation dialog (ADR-55 §10; ADR-56 §4
    /// keeps the invariant).
    #[serde(default = "default_classifier_confidence_threshold")]
    pub classifier_confidence_threshold: f32,
}

impl Default for IntentConfig {
    fn default() -> Self {
        Self {
            classifier_enabled: default_classifier_enabled(),
            classifier_model: None,
            classifier_confidence_threshold: default_classifier_confidence_threshold(),
        }
    }
}

impl IntentConfig {
    /// Validate the classifier settings during config loading, mirroring
    /// [`RetryConfig::validate`].
    ///
    /// The threshold is bound to `concerto_core::LOW_CONFIDENCE_THRESHOLD`
    /// (not a literal): the intent gate's auto-grant predicate (ADR-55 §1)
    /// uses that constant, so a configured threshold below it could
    /// re-route a classifier Execute at a confidence the gate treats as
    /// ambiguous — landing it in the read-only wildcard instead of the
    /// auto-grant (ADR-55 §10 invariant retained by the ADR-56
    /// amendment).
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !self.classifier_confidence_threshold.is_finite()
            || self.classifier_confidence_threshold < concerto_core::LOW_CONFIDENCE_THRESHOLD
        {
            return Err(ConfigError::InvalidValue(format!(
                "intent.classifier_confidence_threshold must be finite and >= {} \
                 (concerto_core::LOW_CONFIDENCE_THRESHOLD)",
                concerto_core::LOW_CONFIDENCE_THRESHOLD
            )));
        }
        Ok(())
    }
}

/// `[display]` — frontend motion/accessibility controls shared by desktop
/// and CLI. Additive serde-default only: a missing section (or missing knob)
/// keeps both motion cues fully enabled, matching pre-section behavior. No
/// schema migration is required.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DisplayConfig {
    /// Skip scan-line pulse, first-token emphasis, paragraph handoff hold,
    /// and line wipe (desktop) / bold, hold, and wipe-analog rule (CLI).
    /// Default false; the system a11y API hookup lands later.
    #[serde(default)]
    pub reduced_motion: bool,
    /// Faint horizontal scan-line pattern behind the desktop chat column
    /// (desktop only; the CLI has no scan-line). Default false.
    #[serde(default)]
    pub scanline_overlay_enabled: bool,
    /// Broadcast the run stage to the terminal title via OSC (`ESC ] 0 ; … BEL`).
    /// Default true; disable with `[display] animated_terminal_title = false`,
    /// the CLI `--no-terminal-title` flag, or `CONCERTO_NO_TITLE=1`.
    #[serde(default = "default_animated_terminal_title")]
    pub animated_terminal_title: bool,
    /// CLI theme name bridging the desktop palettes (`Midnight` / `Slate` /
    /// `Chalk` / `Nebula`) to ANSI role colors. Additive serde-default only:
    /// `None` (missing key) keeps the `Midnight` default; unknown names fall
    /// back to `Midnight` at resolve time (same contract as the desktop
    /// `AppTheme::by_name`). Precedence is flag > `CONCERTO_THEME` env >
    /// this key > default — see `concerto_cli::theme::resolve_cli_theme`.
    #[serde(default)]
    pub theme: Option<String>,
    /// Muted thinking-bucket agents (score accordion). Hide-not-delete: the
    /// WAL and transcript keep every thought; muted buckets simply don't
    /// render in chat. Additive serde-default only (empty = nothing muted),
    /// so old configs load unchanged with no migration. Entries are
    /// normalized (trimmed + lowercased, empties dropped, deduped) on write
    /// via [`normalize_muted_agents`]; the desktop toggle writes through
    /// this key and seeds its filter from it at startup.
    ///
    /// Config-only editing for now (no Settings checkbox list — agent ids
    /// are dynamic per run); e.g. `[display] muted_agents = ["reviewer"]`.
    #[serde(default)]
    pub muted_agents: Vec<String>,
}

/// Normalize a `[display] muted_agents` list the same way chat buckets do:
/// trim + lowercase each entry, drop empties, dedupe preserving first-seen
/// order. Applied on every config write ([`crate::save_config`]) and when
/// the desktop seeds its filter, so the file and the buckets always agree.
pub fn normalize_muted_agents(raw: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for entry in raw {
        let normalized = concerto_core::types::normalize_agent_id(&entry);
        if normalized.is_empty() || !seen.insert(normalized.clone()) {
            continue;
        }
        out.push(normalized);
    }
    out
}

fn default_animated_terminal_title() -> bool {
    true
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            reduced_motion: false,
            scanline_overlay_enabled: false,
            animated_terminal_title: default_animated_terminal_title(),
            theme: None,
            muted_agents: Vec::new(),
        }
    }
}

/// Resolve the effective reduced-motion flag.
///
/// Precedence: explicit CLI flag > `CONCERTO_REDUCED_MOTION` env > config
/// file > default (false). The env var is truthy for `1`/`true`/`yes`/`on`
/// (case-insensitive); unset or any other value means "not set". `NO_COLOR`
/// is orthogonal: `styling_enabled` stays independent of this flag.
pub fn resolve_reduced_motion(explicit: Option<bool>, config: &AppConfig) -> bool {
    if let Some(flag) = explicit {
        return flag;
    }
    if let Ok(raw) = std::env::var("CONCERTO_REDUCED_MOTION") {
        match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => return true,
            _ => {}
        }
    }
    config.display.reduced_motion
}

/// Resolve whether the CLI may broadcast run stages to the terminal title.
///
/// Precedence: explicit `--no-terminal-title` flag > `CONCERTO_NO_TITLE` env >
/// config file (`[display] animated_terminal_title`, default true). The env
/// var is truthy for `1`/`true`/`yes`/`on` (case-insensitive); unset or any
/// other value means "not set". `explicit_no_title` is `Some(true)` only when
/// the flag was passed (there is no `--terminal-title` opt-in); `None`
/// follows env, then config.
pub fn resolve_terminal_title_enabled(explicit_no_title: Option<bool>, config: &AppConfig) -> bool {
    if explicit_no_title.unwrap_or(false) {
        return false;
    }
    if let Ok(raw) = std::env::var("CONCERTO_NO_TITLE") {
        match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => return false,
            _ => {}
        }
    }
    config.display.animated_terminal_title
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    /// Origin of the effective project layer. A reload must update this
    /// even when the only change to the document was a comment.
    #[serde(skip)]
    pub project_source: Option<crate::project_trust::ProjectSource>,
    /// Operator-approved project settings keyed by canonical project directory.
    /// The project layer and inherited environment cannot supply grants.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub trusted_project_configs: std::collections::BTreeMap<String, String>,
    /// Explicit USD/MTok reporting prices keyed by "provider / model".
    /// Empty keeps legacy nominal estimates; these do not change spend caps.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub cache_pricing: std::collections::BTreeMap<String, concerto_core::cache_usage::CachePricing>,
    pub schema_version: u32,

    /// Legacy default-provider field retained for deserializing older configs.
    /// Current Settings saves clear it; execution is model-first.
    pub primary_provider: Option<String>,

    /// Legacy single-provider record retained for migration compatibility.
    pub primary_provider_config: Option<ProviderConfig>,

    /// Legacy fallback-provider field retained for migration compatibility.
    pub fallback_provider: Option<String>,

    /// Legacy fallback-provider record retained for migration compatibility.
    pub fallback_provider_config: Option<ProviderConfig>,

    pub ollama_base_url: Option<String>,

    /// Per-session spend cap in USD. `None` = no cap.
    pub session_spend_cap_usd: Option<f64>,

    /// Policy rules for tool execution gating.
    pub policy: Option<PolicyConfig>,

    /// Multi-agent configuration.
    pub multi_agent: Option<MultiAgentConfig>,

    /// Observability export configuration.
    /// `None` = all exporters disabled.
    pub observability: Option<ObservabilityConfig>,

    // ---- Phase 7.1: plugin configuration ------------------------------------------
    /// WASM plugin system configuration.
    #[serde(default)]
    pub plugins: Option<PluginConfig>,

    // ---- ADR-43: skills and MCP configuration -------------------------------------
    /// Skill pack configuration. `None` = defaults (enabled, standard search
    /// paths, auto-load).
    #[serde(default)]
    pub skills: Option<SkillsConfig>,

    /// MCP client configuration. `None` = disabled with no servers.
    #[serde(default)]
    pub mcp: Option<McpConfig>,

    /// Project AGENTS.md injection into prompts (ADR-70).
    ///
    /// `None` (no `[project_context]` section) keeps the feature off entirely.
    /// Additive serde-default only — every pre-existing and migrated config
    /// loads unchanged, mirroring the `[skills]`/`[mcp]` trajectory.
    #[serde(default)]
    pub project_context: Option<ProjectContextConfig>,

    /// Multi-provider model management settings.
    /// `None` = single-provider mode (backward compatible).
    #[serde(default)]
    pub model_settings: Option<ModelSettings>,

    /// Startup update check configuration.
    /// `None` = defaults to enabled (check on startup).
    #[serde(default)]
    pub updates: Option<UpdatesConfig>,

    /// Centralized provider retry configuration.
    /// Absent in older configs defaults to [`RetryConfig::default`].
    #[serde(default)]
    pub retry: RetryConfig,

    /// Shared project-memory behavior for every frontend.
    #[serde(default)]
    pub memory: MemoryConfig,

    /// Frontend motion/accessibility controls shared by desktop and CLI.
    /// Absent in older configs defaults to [`DisplayConfig::default`]
    /// (both cues off-disabled, i.e. full motion).
    #[serde(default)]
    pub display: DisplayConfig,

    /// Shell profile and toolchain configuration (ADR-28/ADR-30).
    /// `None` = detect installed host shells. Additive since v4.
    #[serde(default)]
    pub shell_settings: Option<ShellSettings>,

    /// User-global native shell security. Project/environment layers cannot override it.
    #[serde(default)]
    pub shell_security: concerto_core::shell_security::ShellSecurity,

    /// Shared project-root allowlist (ADR-44).
    ///
    /// When non-empty, the desktop gates out-of-root project opens and the
    /// api-server refuses session roots outside this allowlist. Empty (the
    /// default) keeps local-first behavior permissive. The
    /// `CONCERTO_PROJECT_ROOTS` environment variable (path-separated) replaces
    /// this value on load; see `concerto_config::load_config`.
    #[serde(default)]
    pub project_roots: Vec<Utf8PathBuf>,

    /// Deterministic context budget for the single-agent loop (ADR-048).
    ///
    /// When non-None, the knobs override the engine's embedded defaults
    /// (`trigger_tokens` 16000, `retain_user_turns` 4, `minimum_user_turns` 6
    /// in `context_compaction.rs`). Additive serde-default only: old configs
    /// without a `[context]` section load unchanged and keep today's behavior.
    #[serde(default)]
    pub context: Option<ContextConfig>,

    /// Tool-level runtime settings applied at session start.
    ///
    /// `None` (a config without a `[tool_settings]` section) keeps the embedded
    /// defaults — currently `git_auto_init` is ON, so brand-new project
    /// directories get a bare `git init` before the agent writes files. See
    /// `concerto_tools::git_init`. Additive: no `deny_unknown_fields`, so a
    /// config file carrying stale `[tool_settings]` keys keeps loading.
    #[serde(default)]
    pub tool_settings: Option<ToolSettings>,

    /// `[audit]` — SQLCipher at-rest encryption and audit-log retention
    /// (security threat model gap #5 / DEFERRED row 44 incl. row 19).
    ///
    /// `None` (no `[audit]` section) keeps the status quo: plaintext database,
    /// grow-only audit log. Additive serde-default only — every pre-existing
    /// config loads unchanged and needs no schema-version bump.
    #[serde(default)]
    pub audit: Option<AuditConfig>,

    /// `[agent]` — single-agent completion-honesty gate (ADR-82 slice 4).
    ///
    /// `None` (no `[agent]` section) keeps the gate off: `decide_exit` keeps
    /// today's warn-and-continue exactly. Additive serde-default only — every
    /// pre-existing config loads unchanged and needs no schema-version bump
    /// (the `[skills]`/`[mcp]`/ADR-70 trajectory). Deliberately NOT under
    /// `[orchestration]`, which rejects unknown keys (`deny_unknown_fields`),
    /// so older binaries ignore this section entirely.
    #[serde(default)]
    pub agent: Option<AgentConfig>,

    /// `[harness]` — the H13 shared settings home for harness operations
    /// (checkpoint retention, recall limit, verifier selection, capability
    /// declarations). `None` (no `[harness]` section) keeps today's behavior.
    /// Additive serde-default only: every pre-existing config loads unchanged
    /// and needs no schema-version bump. All client/operator-controlled.
    #[serde(default)]
    pub harness: Option<HarnessConfig>,

    /// ADR-58 `[orchestration]` — the Orchestration Blueprint pipeline.
    ///
    /// `None` (no `[orchestration]` table) keeps the engine's embedded
    /// five-stage pipeline: nothing here runs, so every pre-existing config
    /// loads unchanged (legacy equivalence). When present, the section opts
    /// into the blueprint data model: the selected blueprint (named variant,
    /// include file, or inline definition) is loaded and validated against
    /// the relaxed rulebook at config load (ADR-58 Consequences — validation
    /// shifts to load time). The engine consumes the resolved blueprint in
    /// the P2+P3 table-driven rewrite.
    #[serde(default)]
    pub orchestration: Option<OrchestrationConfig>,

    /// ADR-58 P2+P3: the validated, resolved blueprint captured at load.
    ///
    /// Derived state — never round-trips through config files
    /// (`#[serde(skip)]`); populated exactly once by the load seam
    /// (`crates/config/src/lib.rs`, `load_config_layers`) and consumed
    /// read-only by the runtime facade (`BlueprintFacade`).
    /// `None` means "not yet resolved" (constructors and direct struct
    /// literals); the runtime attaches the default `standard` blueprint when a
    /// config object was not built through the load seam.
    #[serde(skip)]
    pub resolved_blueprint: Option<Arc<ResolvedBlueprint>>,

    /// Whether the working roster was sourced from the per-agent config files
    /// under `<global-config-dir>/agents/` (the single source of truth).
    ///
    /// Derived load-time state — never round-trips through a config file
    /// (`#[serde(skip)]`); set by the load seam when the agents directory
    /// exists. Ensures an intentionally empty file-backed roster (every agent
    /// deleted) still owns the roster, so no builtin seed is resurrected.
    #[serde(skip)]
    pub agent_files_authoritative: bool,
}

impl PartialEq for AppConfig {
    /// Equality over the persisted surface. The derived
    /// `resolved_blueprint` (ADR-58 P2+P3) is deliberately excluded: it is
    /// filled at load in the validation seam, so two configs sharing the same
    /// persisted bytes compare equal whether or not either was resolved
    /// (design doc §1.2, review F8/Q1).
    fn eq(&self, other: &Self) -> bool {
        self.schema_version == other.schema_version
            && self.project_source == other.project_source
            && self.trusted_project_configs == other.trusted_project_configs
            && self.cache_pricing == other.cache_pricing
            && self.primary_provider == other.primary_provider
            && self.primary_provider_config == other.primary_provider_config
            && self.fallback_provider == other.fallback_provider
            && self.fallback_provider_config == other.fallback_provider_config
            && self.ollama_base_url == other.ollama_base_url
            && self.session_spend_cap_usd == other.session_spend_cap_usd
            && self.policy == other.policy
            && self.multi_agent == other.multi_agent
            && self.observability == other.observability
            && self.plugins == other.plugins
            && self.skills == other.skills
            && self.mcp == other.mcp
            && self.project_context == other.project_context
            && self.model_settings == other.model_settings
            && self.updates == other.updates
            && self.retry == other.retry
            && self.memory == other.memory
            && self.display == other.display
            && self.shell_settings == other.shell_settings
            && self.shell_security == other.shell_security
            && self.project_roots == other.project_roots
            && self.context == other.context
            && self.tool_settings == other.tool_settings
            && self.audit == other.audit
            && self.agent == other.agent
            && self.orchestration == other.orchestration
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            project_source: None,
            trusted_project_configs: Default::default(),
            cache_pricing: Default::default(),
            primary_provider: None,
            primary_provider_config: None,
            fallback_provider: None,
            fallback_provider_config: None,
            ollama_base_url: Some("http://localhost:11434".into()),
            session_spend_cap_usd: None,
            policy: None,
            multi_agent: None,
            observability: None,
            plugins: None,
            skills: None,
            mcp: None,
            project_context: None,
            model_settings: None,
            updates: None,
            retry: RetryConfig::default(),
            memory: MemoryConfig::default(),
            display: DisplayConfig::default(),
            shell_settings: None,
            shell_security: Default::default(),
            project_roots: Vec::new(),
            context: None,
            tool_settings: None,
            audit: None,
            agent: None,
            harness: None,
            orchestration: None,
            resolved_blueprint: None,
            agent_files_authoritative: false,
        }
    }
}

/// `[context]` — deterministic context budget for the single-agent loop (ADR-048).
///
/// Additive serde-default only: every knob is optional, and a missing
/// `[context]` section (or missing knob) keeps the engine's embedded defaults
/// from `context_compaction.rs` (`trigger_tokens` 16000, `retain_user_turns` 4,
/// `minimum_user_turns` 6). `cache_stable_prefix` is the ADR-048
/// prefix-discipline knob: it is resolved on the engine's budget policy and
/// consumed by the prompt builder's stable-head seam (additive, no behavior
/// change when unset or `false`).
/// No schema migration is required; this section is a first-class v5 field but
/// defaults to `None` for old configs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ContextConfig {
    /// Token budget that triggers deterministic compaction. When unset the
    /// default trigger (`16000`) applies.
    #[serde(default)]
    pub trigger_tokens: Option<u64>,
    /// How many most-recent user turns are always retained verbatim after
    /// compaction. When unset the default (`4`) applies.
    #[serde(default)]
    pub retain_user_turns: Option<usize>,
    /// Minimum user turns before compaction may fire. When unset the default
    /// (`6`) applies.
    #[serde(default)]
    pub minimum_user_turns: Option<usize>,
    /// Pin a byte-stable head on every single-agent system prompt and append
    /// the volatile working memory (active state plus retrieved chunks) after
    /// it, so per-turn content never lands inside the cached prefix.
    /// `false` or unset (`None`, the default) keeps today's byte-identical
    /// assembly. The provider-level
    /// `[model_settings.providers].cache_breakpoints` dial remains the
    /// separate, provider-level cache-marker path.
    ///
    /// Consumed by `PromptBuilder::with_cache_stable_prefix` through the
    /// engine's budget policy (`ContextBudgetPolicy::from_config`); the
    /// discipline is applied at assembly time, so no dialect cache op and no
    /// `Message`-level carrier are involved (ADR-048).
    #[serde(default)]
    pub cache_stable_prefix: Option<bool>,
}

/// Runtime memory controls shared by CLI and desktop.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryConfig {
    /// Enable retrieval, background indexing, and memory persistence.
    #[serde(default = "default_memory_enabled")]
    pub enabled: bool,
    /// Default retention window for indexed chunks.
    #[serde(default = "default_memory_ttl_days")]
    pub ttl_days: u16,
    /// Additional project-relative patterns excluded from background indexing.
    #[serde(default)]
    pub exclude_patterns: Vec<String>,
    /// Optional project-relative or absolute ignore file loaded after
    /// `.gitignore` and `.concertoignore`.
    #[serde(default)]
    pub ignore_file: Option<Utf8PathBuf>,
    /// ADR-65 §8 retention for derived summary chunks (`Fact` +
    /// `SessionSummary`): keep the newest N per session bucket and prune
    /// older ones. `0` disables the count cap (keep everything).
    #[serde(default = "default_summary_keep_per_session")]
    pub summary_keep_per_session: u32,
    /// ADR-65 §8 retention window (days) for derived summary chunks:
    /// summaries older than this are pruned at memory init. `0` disables the
    /// age-based prune. Source chunks are never window-pruned here.
    #[serde(default = "default_summary_retention_days")]
    pub summary_retention_days: u16,
    /// ADR-46 L1 dedup judge: before storing each project-namespace memory
    /// entry, consult an LLM judge that rules store / update / merge / skip
    /// against the already-stored chunks. Default: `true`. Set
    /// `[memory] dedup_judge = false` to restore the plain always-store
    /// behavior. The judge is advisory and fail-open — provider or judge
    /// failures store the entry unchanged, never drop it.
    #[serde(default = "default_true")]
    pub dedup_judge: bool,
    /// ADR-69 A2 per-chunk out-degree cap: a memory chunk may point at at
    /// most this many other chunks before NEW `memory_links` rows are
    /// rejected (advisory — a warning, never a failure). `None` uses the
    /// link store's built-in default (32). `0` is rejected at validation:
    /// a zero cap would disable link writing entirely.
    #[serde(default)]
    pub max_out_degree: Option<usize>,
    /// ADR-69 slice 2 link-evidence decay window in days. `None` uses the
    /// 90-day ADR A5 floor; `Some(0)` disables decay (evidence never cools).
    /// Values above 365 are rejected at validation.
    #[serde(default)]
    pub cascade_decay_days: Option<u16>,
}

fn default_memory_enabled() -> bool {
    true
}

fn default_memory_ttl_days() -> u16 {
    30
}

fn default_summary_keep_per_session() -> u32 {
    20
}

fn default_summary_retention_days() -> u16 {
    365
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            enabled: default_memory_enabled(),
            ttl_days: default_memory_ttl_days(),
            exclude_patterns: Vec::new(),
            ignore_file: None,
            summary_keep_per_session: default_summary_keep_per_session(),
            summary_retention_days: default_summary_retention_days(),
            dedup_judge: true,
            max_out_degree: None,
            cascade_decay_days: None,
        }
    }
}

impl MemoryConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !(1..=365).contains(&self.ttl_days) {
            return Err(ConfigError::InvalidValue(
                "memory.ttl_days must be between 1 and 365".into(),
            ));
        }
        if self.summary_retention_days > 365 {
            return Err(ConfigError::InvalidValue(
                "memory.summary_retention_days must be 0 (disabled) or between 1 and 365".into(),
            ));
        }
        if self.max_out_degree == Some(0) {
            return Err(ConfigError::InvalidValue(
                "memory.max_out_degree must be 0-free: 0 would disable link writing entirely"
                    .into(),
            ));
        }
        if self.cascade_decay_days.is_some_and(|days| days > 365) {
            return Err(ConfigError::InvalidValue(
                "memory.cascade_decay_days must be 0 (disabled) or between 1 and 365".into(),
            ));
        }
        Ok(())
    }
}

impl AppConfig {
    /// Multi-agent work uses the configured multiplier. A read-only
    /// question always uses the single-agent cap, even from the desktop.
    pub fn session_spend_limit(&self, multi_agent: bool) -> Option<f64> {
        let cap = self.session_spend_cap_usd?;
        if !multi_agent {
            return Some(cap);
        }
        let multiplier = self
            .multi_agent
            .as_ref()
            .map_or_else(default_spend_cap_multiplier, |settings| settings.spend_cap_multiplier);
        Some(cap * multiplier)
    }

    /// Resolve shell settings and refresh the host-detected profile list.
    pub fn resolved_shell_settings(&self) -> ShellSettings {
        match &self.shell_settings {
            Some(settings) => settings.clone().normalized_for_host(),
            None => ShellSettings::default(),
        }
    }

    /// Whether the opt-in single-agent completion-honesty gate is armed
    /// (ADR-82 slice 4). Absent section or absent key both read `false`:
    /// default-off preserves today's `decide_exit` behavior exactly.
    pub fn strict_verification_gate(&self) -> bool {
        self.agent.as_ref().is_some_and(|agent| agent.strict_verification_gate)
    }
}

// ---- Tool settings: automatic `git init` -------------------------------------

/// Tool-level runtime settings applied at session start.
///
/// `[tool_settings]` is additive and default-on: a missing `[tool_settings]` section keeps
/// every knob at its embedded default. The only knob today is `git_auto_init`
/// — the session manager runs a bare `git init` for project directories that
/// are not yet inside a git repository (see `concerto_tools::git_init`). No
/// initial commit, `.gitignore`, identity, or remote is ever created; the
/// first commit stays the agent's job.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolSettings {
    /// Automatically run a bare `git init` for a project directory at session
    /// start when it is not already inside a git repository. Default: true.
    /// Set `[tool_settings] git_auto_init = false` to disable the subprocess entirely
    /// (e.g. host environments that manage repos themselves).
    #[serde(default = "default_true")]
    pub git_auto_init: bool,
}

impl Default for ToolSettings {
    fn default() -> Self {
        Self { git_auto_init: true }
    }
}

// ---- [audit] : at-rest encryption + audit-log retention -----------------------

/// `[audit]` — at-rest protection and lifetime of the audit log
/// (security threat model gap #5, DEFERRED row 44 incl. row 19).
///
/// Additive serde-default only: a config without an `[audit]` section keeps
/// today's behavior exactly (plaintext database, grow-only audit log), so no
/// schema-version bump is needed (the `[skills]`/`[mcp]`/ADR-70 trajectory).
/// Every knob below is explicit opt-in — nothing is ever deleted or encrypted
/// behind the user's back.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct AuditConfig {
    /// Encrypt the sessions/audit SQLite database at rest with SQLCipher.
    ///
    /// Default: false (opt-in). When enabled the at-rest key is generated on
    /// first use and stored in the OS keychain under the
    /// `audit/db_encryption_key` account (`CONCERTO_AUDIT_DB_ENCRYPTION_KEY`
    /// overrides it, which is also the supported way to provision a key on a
    /// headless host without a keychain). The store refuses to start when the
    /// build cannot provide SQLCipher or the key is unavailable — encryption
    /// is never silently downgraded to plaintext.
    #[serde(default)]
    pub encrypt_at_rest: bool,

    /// Days an `audit_log` row is retained before it is archived out of the
    /// hot database and deleted. `None` (the default) or `0` keeps every row
    /// forever, preserving ADR-40's "no age-based audit-only truncation"
    /// until a user opts in. Rows strictly older than the cutoff are moved to
    /// the archive first; a failed archive write aborts the prune, so rows are
    /// never deleted un-archived.
    #[serde(default)]
    pub retention_days: Option<u64>,

    /// Directory holding the encrypted `audit-archive.db` that pruned rows are
    /// moved into. `None` = the Concerto data directory. The archive is
    /// written with the same at-rest key as the hot database, so it is only
    /// readable while `encrypt_at_rest` stays enabled with the same key.
    #[serde(default)]
    pub archive_dir: Option<Utf8PathBuf>,
}

// ---- [harness]: H13 shared harness operations settings -----------------------

/// `[harness]` — the ONE settings home for the H13 harness operations
/// (`environment_describe`, `checkpoint_create`/`checkpoint_inspect`/
/// `checkpoint_restore`, `verify_run`, `memory_recall`/`memory_inspect`).
///
/// Additive serde-default only: a config without a `[harness]` section keeps
/// today's behavior exactly (no automatic checkpoint retention, recall's
/// built-in 5-chunk default, `verify_run`'s `all` selector, no declared
/// capabilities), so no schema-version bump is needed.
///
/// **Every key here is client/operator-controlled.** None of them feeds the
/// policy engine, the write gate, or the sandbox ceiling — they tune how much
/// the local operator's own harness retains and which verifier it prefers.
/// Security-impacting configuration stays in `[policy]`, `[shell_security]`,
/// and `project_roots`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct HarnessConfig {
    /// Days a file-checkpoint byte row is retained before the operator-invoked
    /// prune collects it. `None` (the default) or `0` keeps every row forever.
    /// This never runs automatically: it is the window
    /// `concerto harness checkpoint prune` applies when no explicit
    /// `--retention-days` overrides it.
    #[serde(default)]
    pub checkpoint_retention_days: Option<u64>,

    /// Default `memory_recall` `top_k` when the caller omits one. `None` uses
    /// the operation's built-in default (5). Validated to `1..=50`, the
    /// operation's ceiling.
    #[serde(default)]
    pub recall_limit: Option<u32>,

    /// Default `verify_run` verifier selector when the caller omits one.
    /// One of `all`, `project-tests`, `build`, `lsp-diagnostics`,
    /// `existence` (plus the documented aliases). `None` uses `all`.
    #[serde(default)]
    pub verify_selector: Option<String>,

    /// Descriptive capability declarations surfaced by `environment_describe`.
    /// Purely descriptive labels (e.g. `sandboxed-ci`); they never widen a
    /// policy decision and are not read by any authorization path.
    #[serde(default)]
    pub declared_capabilities: Vec<String>,
}

impl HarnessConfig {
    /// Validate at config load time (mirrors `MemoryConfig::validate`).
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.recall_limit.is_some_and(|limit| !(1..=50).contains(&limit)) {
            return Err(ConfigError::InvalidValue(
                "harness.recall_limit must be between 1 and 50".into(),
            ));
        }
        if self.checkpoint_retention_days.is_some_and(|days| days > 3650) {
            return Err(ConfigError::InvalidValue(
                "harness.checkpoint_retention_days must be 0 (keep all) or at most 3650".into(),
            ));
        }
        if let Some(selector) = self.verify_selector.as_deref().map(str::trim) {
            if !selector.is_empty() {
                let known = [
                    "all",
                    "project-tests",
                    "project_tests",
                    "eval",
                    "build",
                    "build-check",
                    "build_check",
                    "syntax",
                    "lsp",
                    "lsp-diagnostics",
                    "lsp_diagnostics",
                    "diagnostics",
                    "existence",
                    "reference",
                    "reference-check",
                    "references",
                ];
                if !known.iter().any(|name| name.eq_ignore_ascii_case(selector)) {
                    return Err(ConfigError::InvalidValue(format!(
                        "harness.verify_selector '{selector}' is unknown: expected one of all|project-tests|build|lsp-diagnostics|existence"
                    )));
                }
            }
        }
        Ok(())
    }

    /// The effective `memory_recall` `top_k`: the configured value or the
    /// operation's built-in default (5), clamped to the operation ceiling.
    #[must_use]
    pub fn effective_recall_limit(&self) -> u32 {
        self.recall_limit.unwrap_or(5).clamp(1, 50)
    }

    /// The effective `verify_run` selector label (trimmed), if configured.
    #[must_use]
    pub fn effective_verify_selector(&self) -> Option<&str> {
        self.verify_selector.as_deref().map(str::trim).filter(|value| !value.is_empty())
    }
}

// ---- [agent]: single-agent completion-honesty gate (ADR-82 slice 4) ----------

/// `[agent]` — opt-in, default-off completion-honesty gate for the
/// single-agent action-required path.
///
/// Additive serde-default only: a config without an `[agent]` section (or
/// without the key) keeps today's behavior exactly — no run outcome tightens
/// unless the operator opts in — so no schema-version bump is needed.
/// No validation beyond the bool itself: the flag is a pure opt-in switch.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct AgentConfig {
    /// When `true`, the single-agent loop refuses to report `Done` for an
    /// `ActionRequired { require_verification: true }` task whose run-scoped
    /// verification ledger holds no typed `Passed` record, exiting `Blocked`
    /// with a machine-checkable reason instead of warn-and-complete.
    /// Default: `false` (opt-in). Single-agent path only — the multi-agent
    /// Coordinator path never reads this key.
    #[serde(default)]
    pub strict_verification_gate: bool,
}

// ---- Phase 8: observability export configuration ------------------------------

/// Observability export configuration. All fields are `Option` so that
/// leaving a section out of the config file defaults to disabled.
///
/// Three optional exporters: Prometheus, OTLP, Langfuse.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ObservabilityConfig {
    /// Prometheus metrics export port (e.g. 9091).
    /// `None` = Prometheus export disabled.
    pub prometheus_port: Option<u16>,

    /// Service name reported in traces and metrics.
    #[serde(default = "default_service_name")]
    pub service_name: String,

    /// OTLP HTTP endpoint, e.g. "http://localhost:4318". `None` = OTLP disabled.
    #[serde(default)]
    pub otlp_endpoint: Option<String>,

    /// Langfuse host, e.g. "https://cloud.langfuse.com". `None` = Langfuse disabled.
    #[serde(default)]
    pub langfuse_host: Option<String>,

    /// Langfuse public key. When starts with "keyring:", resolve via keyring.
    #[serde(default)]
    pub langfuse_public_key: Option<String>,

    /// Langfuse secret key. When starts with "keyring:", resolve via keyring.
    #[serde(default)]
    pub langfuse_secret_key: Option<String>,
}

fn default_service_name() -> String {
    "concerto".into()
}

impl Default for ObservabilityConfig {
    fn default() -> Self {
        Self {
            prometheus_port: None,
            service_name: default_service_name(),
            otlp_endpoint: None,
            langfuse_host: None,
            langfuse_public_key: None,
            langfuse_secret_key: None,
        }
    }
}

// ---- Startup update check configuration -----------------------------------

/// Configuration for the non-blocking startup update check.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UpdatesConfig {
    /// Whether to check for updates on startup. Default: true.
    #[serde(default = "default_updates_check_on_startup")]
    pub check_on_startup: bool,
    /// Custom update endpoint URL. `None` = use crates.io API. Source builds
    /// should disable the check while the workspace remains unpublished.
    #[serde(default)]
    pub update_endpoint: Option<String>,
}

fn default_updates_check_on_startup() -> bool {
    true
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self { check_on_startup: true, update_endpoint: None }
    }
}

// ---- Phase 7.1: plugin configuration ------------------------------------------
/// WASM plugin system configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PluginConfig {
    /// Whether the plugin system is enabled.
    /// Default: false (disabled until UI/CLI wiring is stable).
    #[serde(default)]
    pub enabled: bool,

    /// Directories to search for plugin .wasm files.
    /// If empty, the default XDG data directory is used.
    #[serde(default)]
    pub search_paths: Vec<String>,

    /// Whether to scan the bundled plugin directory.
    #[serde(default)]
    pub bundled_plugins_enabled: bool,

    /// Whether to auto-load discovered plugins on startup.
    #[serde(default)]
    pub auto_load: bool,
}

// ---------------------------------------------------------------------------
// ADR-43 — skills and MCP client configuration
// ---------------------------------------------------------------------------

fn default_skills_enabled() -> bool {
    // ADR-43 decision 5: skill activation is explicit and default-off for
    // safety; users opt in per project via the [skills] section.
    false
}

fn default_skills_search_paths() -> Vec<String> {
    skills_search_paths_for(dirs::data_dir().as_deref(), dirs::home_dir().as_deref())
}

/// Build the default skill search paths for the platform.
///
/// Order and contents depend on [`dirs`], which resolves `%APPDATA%` on
/// Windows and `$XDG_DATA_HOME`/`~/.local/share` on Unix:
///
/// 1. **Primary per-user root** — `<data_dir>/concerto/skills`
///    (`%APPDATA%\concerto\skills` on Windows, `~/.local/share/concerto/skills`
///    on a default Linux desktop, `~/Library/Application Support/concerto/skills`
///    on macOS).
/// 2. **Project-local** — `./.concerto/skills`.
/// 3. **Legacy literal** — `~/.local/share/concerto/skills`, kept only when it
///    resolves to a *different* directory than the primary *and that directory
///    currently exists*. Historically the default was written as this literal
///    path; keeping it as a fallback lets pre-existing packs under the XDG
///    data dir keep loading even when the platform root moved (e.g. Windows)
///    or the data dir is customized. The existence gate prunes the entry for
///    users who never had packs there — on a typical Windows install the
///    `~/.local/share/concerto/skills` tree does not exist, so no scan is
///    wasted on it and no spurious "missing search path" warning is emitted.
///    On a default Linux install the legacy literal expands to the same tree
///    as the primary, so it is dropped regardless. The `is_dir` probe runs at
///    config-default time using `home_dir`; when no home directory is known
///    (and so the literal could not be resolved anyway), the entry is omitted.
#[doc(hidden)]
pub(crate) fn skills_search_paths_for(
    data_dir: Option<&Path>,
    home_dir: Option<&Path>,
) -> Vec<String> {
    let mut paths = vec!["./.concerto/skills".to_string()];
    if let Some(data_dir) = data_dir {
        let primary = data_dir.join("concerto").join("skills");
        paths.insert(0, primary.to_string_lossy().into_owned());
        let legacy_resolved =
            home_dir.map(|home| home.join(".local/share").join("concerto").join("skills"));
        let legacy_is_redundant = legacy_resolved.as_deref() == Some(primary.as_path());
        let legacy_exists = legacy_resolved.as_deref().is_some_and(|legacy| legacy.is_dir());
        if !legacy_is_redundant && legacy_exists {
            paths.push("~/.local/share/concerto/skills".to_string());
        }
    }
    paths
}

fn default_skills_auto_load() -> bool {
    true
}

/// Skill pack configuration (ADR-43). Skills are local filesystem packs whose
/// instructions are injected into prompts; they never execute code.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkillsConfig {
    /// Whether skill discovery and instruction injection are enabled.
    /// Default: false (ADR-43 decision 5: skill activation is explicit and
    /// default-off for safety; users opt in per project via `[skills]`).
    #[serde(default = "default_skills_enabled")]
    pub enabled: bool,

    /// Directories to search for skill packs. Defaults to the per-user data
    /// directory (`%APPDATA%\concerto\skills` on Windows,
    /// `~/.local/share/concerto/skills` on Linux) plus the per-project
    /// `./.concerto/skills`; `~` and `%VAR%` are expanded at discovery time.
    #[serde(default = "default_skills_search_paths")]
    pub search_paths: Vec<String>,

    /// Whether to auto-load all discovered skills on startup.
    /// Default: true.
    #[serde(default = "default_skills_auto_load")]
    pub auto_load: bool,

    /// Explicit allow-list of skill ids to load. `None` = all discovered
    /// skills are candidates (subject to `auto_load`).
    #[serde(default)]
    pub enabled_ids: Option<Vec<String>>,

    /// Hard character cap on the injected skills section. `None` = use the
    /// orchestrator's default budget (4000 characters) — the section is
    /// truncated to this budget with a clear marker (ADR-43 decision 5).
    #[serde(default)]
    pub max_chars: Option<usize>,
}

impl Default for SkillsConfig {
    fn default() -> Self {
        Self {
            enabled: default_skills_enabled(),
            search_paths: default_skills_search_paths(),
            auto_load: default_skills_auto_load(),
            enabled_ids: None,
            max_chars: None,
        }
    }
}

fn default_mcp_enabled() -> bool {
    false
}

fn default_mcp_server_enabled() -> bool {
    true
}

/// MCP client configuration (ADR-43). Each configured server is a stdio child
/// process whose tools are bridged into the shared `ToolRegistry`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpConfig {
    /// Whether the MCP client is enabled. Default: false — MCP servers are
    /// network-capable child processes and require explicit opt-in.
    #[serde(default = "default_mcp_enabled")]
    pub enabled: bool,

    /// Configured MCP servers. Default: empty.
    #[serde(default)]
    pub servers: Vec<McpServerConfig>,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self { enabled: default_mcp_enabled(), servers: Vec::new() }
    }
}

impl McpConfig {
    /// Validate server entries at config load time (ADR-43 §4): every server
    /// id must be non-empty, contain no `:` — tools are namespaced
    /// `mcp:<server_id>:<tool_name>` — and be unique. Duplicate ids are
    /// rejected here so `McpManager` registration can never silently collide;
    /// the manager additionally re-checks as defense in depth.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let mut seen = std::collections::HashSet::new();
        for server in &self.servers {
            if let Some(env) = &server.env {
                McpServerConfig::validate_env(env)?;
            }
            if server.command.trim().is_empty() {
                return Err(ConfigError::InvalidValue("MCP command must not be empty".into()));
            }
            if server.id.is_empty() {
                return Err(ConfigError::InvalidValue("mcp.servers[].id must be non-empty".into()));
            }
            if server.id.contains(':') {
                return Err(ConfigError::InvalidValue(format!(
                    "mcp.servers[].id '{}' must not contain ':'",
                    server.id
                )));
            }
            if !seen.insert(server.id.as_str()) {
                return Err(ConfigError::InvalidValue(format!(
                    "mcp.servers[].id '{}' is duplicated — each server id must be unique",
                    server.id
                )));
            }
        }
        Ok(())
    }
}

/// A single MCP stdio server definition (ADR-43).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpServerConfig {
    /// Unique server id, used to namespace tools as
    /// `mcp:<server_id>:<tool_name>`. Must be non-empty and contain no `:`.
    pub id: String,

    /// Executable to spawn for the server.
    pub command: String,

    /// Arguments passed to the executable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,

    /// Explicit environment overrides. Secret-like keys require `keyring:<account>`.
    /// References resolve through CredentialStore only when launching the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, String>>,

    /// Whether this server is enabled. Default: true.
    #[serde(default = "default_mcp_server_enabled")]
    pub enabled: bool,

    /// Per-call timeout in seconds; `None` = crate default (60s), hard cap
    /// enforced in the bridge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

impl McpServerConfig {
    pub fn validate_env(env: &BTreeMap<String, String>) -> Result<(), ConfigError> {
        for (key, value) in env {
            if key.trim().is_empty() || key.contains(['=', '\0']) || value.contains('\0') {
                return Err(ConfigError::InvalidValue("Invalid MCP environment variable".into()));
            }
            let upper = key.to_ascii_uppercase();
            let secret =
                ["TOKEN", "SECRET", "PASSWORD", "API_KEY", "APIKEY", "CREDENTIAL", "AUTHORIZATION"]
                    .iter()
                    .any(|s| upper.contains(s));
            if secret && !value.starts_with("keyring:") {
                return Err(ConfigError::InvalidValue(format!(
                    "MCP credential {key} requires a keyring: reference"
                )));
            }
            if value.strip_prefix("keyring:").is_some_and(|key| key.trim().is_empty()) {
                return Err(ConfigError::InvalidValue(
                    "MCP keyring reference must not be empty".into(),
                ));
            }
        }
        Ok(())
    }
    pub fn resolved_env(
        &self,
        store: &crate::CredentialStore,
    ) -> Result<BTreeMap<String, SecretString>, ConfigError> {
        let env = self.env.clone().unwrap_or_default();
        Self::validate_env(&env)?;
        env.into_iter()
            .map(|(key, value)| {
                let value = match value.strip_prefix("keyring:") {
                    Some(account) => store.get_secret(account).map_err(|_| {
                        ConfigError::InvalidValue(format!(
                            "MCP credential for {key} is unavailable"
                        ))
                    })?,
                    None => SecretString::from(value),
                };
                Ok((key, value))
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// ADR-70 — project context (AGENTS.md) injection configuration
// ---------------------------------------------------------------------------

fn default_project_context_enabled() -> bool {
    // ADR-70 decision: AGENTS.md content is injected into every prompt, so
    // activation is explicit and default-off for safety. Users opt in per
    // project via the [project_context] section.
    false
}

fn default_project_context_update_frequency() -> u64 {
    1
}

/// Resolve the default global AGENTS.md path.
///
/// `dirs::config_dir()` yields `~/.config` on POSIX and `%APPDATA%` on
/// Windows — the same roots Concerto's own global `config.toml` uses — so an
/// unset `global_path` reads `~/.config/concerto/AGENTS.md` (POSIX) or
/// `%APPDATA%\concerto\AGENTS.md` (Windows). Returns `None` when no config
/// directory resolves (headless containers); the global source is then
/// skipped silently by the runtime.
pub fn default_global_agents_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("concerto").join("AGENTS.md"))
}

/// Project AGENTS.md injection into prompts (ADR-70).
///
/// Opt-in (`enabled` defaults to `false` — AGENTS.md content is injected into
/// every prompt, so activation is explicit). A missing `[project_context]`
/// section keeps the feature off; the section is additive serde-default only,
/// so no schema migration is required.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectContextConfig {
    /// Whether the global + project AGENTS.md files are read and injected
    /// into prompts. Default: `false` (ADR-70 — explicit opt-in).
    #[serde(default = "default_project_context_enabled")]
    pub enabled: bool,

    /// Path to the user-global AGENTS.md file. `None` (default) resolves the
    /// platform default via [`default_global_agents_path`]:
    /// `~/.config/concerto/AGENTS.md` (POSIX) or
    /// `%APPDATA%\concerto\AGENTS.md` (Windows).
    #[serde(default)]
    pub global_path: Option<String>,

    /// Shared UTF-8 byte budget including the headings of both sources.
    /// The orchestrator defaults to 32 KiB and labels shortened documents.
    #[serde(default)]
    pub max_bytes: Option<usize>,

    /// Coordinator nudge opt-in (ADR-70 §6): when `true`, the multi-agent
    /// coordinator's dispatch prompt periodically notes that the project
    /// AGENTS.md exists and may be refreshed via the policy-gated filesystem
    /// tool. The nudge is advisory text only — the coordinator never edits
    /// AGENTS.md itself (`false` for all settings-facing toggles here).
    #[serde(default)]
    pub auto_update_agents_md: bool,

    /// Nudge cadence in model dispatches when `auto_update_agents_md` is on.
    /// `1` (the default) nudges before every dispatch; `5` nudges before
    /// every 5th dispatch.
    #[serde(default = "default_project_context_update_frequency")]
    pub update_frequency: u64,
}

impl Default for ProjectContextConfig {
    fn default() -> Self {
        Self {
            enabled: default_project_context_enabled(),
            global_path: None,
            max_bytes: None,
            auto_update_agents_md: false,
            update_frequency: default_project_context_update_frequency(),
        }
    }
}

impl ProjectContextConfig {
    /// Bound file reads and prompt allocation even for programmatic callers.
    pub const MAX_BYTES: usize = 1024 * 1024;

    /// The effective coordinator nudge cadence: `Some(f)` with `f >= 1` only
    /// when the whole feature is enabled AND the nudge is opted in, otherwise
    /// `None`. Keeps the coordinator free of decoder logic.
    pub fn nudge_frequency(&self) -> Option<u64> {
        if self.enabled && self.auto_update_agents_md && self.update_frequency > 0 {
            Some(self.update_frequency)
        } else {
            None
        }
    }

    /// Resolve a user path without consulting the process working directory.
    /// Otherwise a checkout with a literal `~` subdirectory could supply the
    /// global prompt when the user followed the example configuration.
    pub fn resolved_global_path(&self) -> Option<PathBuf> {
        let Some(raw) = &self.global_path else {
            return default_global_agents_path().filter(|p| p.is_absolute());
        };
        if raw.chars().any(char::is_control) {
            return None;
        }
        let path = Path::new(raw);
        let resolved = match path.strip_prefix("~") {
            Ok(relative) => dirs::home_dir()?.join(relative),
            Err(_) => path.to_owned(),
        };
        resolved.is_absolute().then_some(resolved)
    }

    /// Check the global source, the reminder interval and the shared byte budget.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.global_path.is_some() && self.resolved_global_path().is_none() {
            return Err(ConfigError::InvalidValue(
                "project_context.global_path must be absolute or start with ~/".into(),
            ));
        }
        if self.update_frequency == 0 {
            return Err(ConfigError::InvalidValue(
                "project_context.update_frequency must be greater than zero".into(),
            ));
        }
        if self.max_bytes.is_some_and(|n| n == 0 || n > Self::MAX_BYTES) {
            return Err(ConfigError::InvalidValue(
                "project_context.max_bytes must be between 1 and 1048576".into(),
            ));
        }
        Ok(())
    }
}

// The policy rule configuration cluster (PolicyConfig, PolicyTimeWindowConfig,
// PolicyRuleDef, ConditionDef, POLICY_ACTIONS) and the tool-schema
// presentation tier (ToolSchemaMode, parse_tool_schema_mode), extracted to
// `schema/schema_policy.rs`; re-exported so every existing
// `crate::schema::{...}` path — including the crate-root re-exports in
// `lib.rs` — keeps resolving unchanged.
mod schema_policy;
pub use schema_policy::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProviderConfig {
    /// Unique identifier for referencing in agent assignments.
    /// Auto-generated as UUID if empty.
    #[serde(default)]
    pub id: String,
    /// User-friendly display name.
    #[serde(default)]
    pub name: String,
    /// Provider type: "openai" / "anthropic" / "google" / "openrouter" / "nim" / "ollama" / "opencode"
    pub provider: String,
    /// Legacy provider-local model field and model-route discovery hint.
    /// User-facing execution choices live on chat and agent assignments.
    #[serde(default)]
    pub model: String,
    /// Optional custom API base URL.
    pub api_base: Option<String>,
    pub timeout_seconds: u64,
    /// Keyring account name for API key storage.
    pub keyring_key: String,
    /// Models discovered via live model discovery, cached separately from the
    /// user's selected model. Additive; merged with static known models by the
    /// shared resolver. Not a user-intent field.
    #[serde(default)]
    pub cached_models: Vec<String>,
    /// Unix timestamp (seconds) of the last successful discovery, or 0.
    #[serde(default)]
    pub cached_models_fetched_at: i64,
    /// Extra models this provider config advertises for model resolution.
    ///
    /// Each name is a model the provider may serve in addition to `model` and
    /// any `cached_models` discovered at runtime. The catalog resolver
    /// (`ProviderFactory::config_for_model`) treats every entry as an offering
    /// candidate; they never shadow the primary `model`.
    /// Mostly useful for config-first setups that point one `api_base` at an
    /// OpenAI-compatible gateway serving several models.
    #[serde(default)]
    pub extra_models: Vec<String>,
    /// Reasoning-content echo policy for OpenAI-compatible providers (ADR-46).
    ///
    /// One of `"always"` (emit `reasoning_content` on every assistant message,
    /// empty string when no reasoning was captured) or `"if-present"` (emit
    /// only when the assistant message carries captured reasoning).
    /// `None` leaves the provider's built-in policy untouched (current
    /// behavior). Unsupported values are tolerated: a warning is logged and the
    /// value is treated as unset, keeping configs forward-compatible.
    #[serde(default)]
    pub reasoning_echo: Option<String>,
    /// Emit Anthropic prompt-cache breakpoints; default off.
    ///
    /// When enabled, the Anthropic connector annotates each request body with
    /// `cache_control` markers on stable system blocks, tools and the conversation tail so
    /// the provider can reuse the byte-identical conversation prefix across
    /// consecutive turns (ADR-48 decision 3 — opt-in extension point). Only
    /// meaningful for `provider == "anthropic"`; other families treat it as a
    /// no-op. Off preserves the current wire output exactly.
    #[serde(default)]
    pub cache_breakpoints: bool,
    /// Tool-schema presentation tier for this provider's models.
    ///
    /// One of `"auto"` (default — adapt schemas only for weak tool-calling
    /// model families such as MiMo), `"strict"` (never adapt), or
    /// `"loose"` (always adapt). `None`/unrecognized resolves to `"auto"`.
    /// See [`ToolSchemaMode`] for what adaptation changes on the wire.
    #[serde(default)]
    pub tool_schema_mode: Option<String>,
    /// Provider-advertised per-model tool-calling capability captured from the
    /// last model-discovery listing (ADR-66 §3 precedence level 2, ADR-75).
    ///
    /// Keyed by the discovered model id; only models whose listing explicitly
    /// advertised a `supports_tool_calling` flag appear here. This is
    /// **additive derived state** parallel to `cached_models`: it survives
    /// reload because the config is persisted, and
    /// [`ProviderConfig::advertised_tool_support_for`] feeds it into
    /// `ProviderFactory::build` so a provider that advertises tool support is
    /// believed and one that advertises its absence is not forced onto the
    /// native path when a fallback exists. `#[serde(default)]` keeps configs
    /// written before this field deserializable.
    #[serde(default)]
    pub cached_model_tool_support: HashMap<String, bool>,
}

/// Outcome of [`ProviderConfig::record_discovered_models`].
///
/// Separates "the cache was refreshed" from "the refresh produced nothing, so
/// the previous catalog was kept". Callers need the distinction to tell the
/// user which happened — from the cache contents alone an ignored empty
/// refresh is indistinguishable from a genuine one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoveryOutcome {
    /// The incoming list replaced `cached_models` and
    /// `cached_models_fetched_at` was stamped with the current time.
    Updated,
    /// The incoming list normalized to nothing while a non-empty catalog was
    /// already cached: neither `cached_models` nor `cached_models_fetched_at`
    /// was touched.
    EmptyIgnored,
}

impl ProviderConfig {
    /// Retrieve the API key from the credential store (keyring) only.
    ///
    /// Runtime resolution additionally falls back to the `<PROVIDER>_API_KEY`
    /// env var; use [`Self::effective_api_key`] when the key the runtime would
    /// actually use must be known (e.g. `concerto health`).
    ///
    /// The key comes back in a zero-on-drop [`SecretString`]: the buffer is
    /// wiped when the returned value drops and neither `Debug` nor `Display`
    /// renders it, so a key held across a `.await` (or embedded in a struct
    /// that gets logged) cannot leak.
    pub fn api_key(&self, store: &CredentialStore) -> Result<SecretString, ConfigError> {
        store.get_secret(&self.keyring_key)
    }

    /// Resolve the key the runtime would use: keyring first, then the
    /// `<PROVIDER>_API_KEY` env var (provider uppercased) — the exact
    /// resolution `ProviderFactory::build` uses.
    ///
    /// When both are missing, the original keyring error from
    /// [`Self::api_key`] is returned, preserving the credential-missing
    /// semantics callers rely on.
    pub fn effective_api_key(&self, store: &CredentialStore) -> Result<SecretString, ConfigError> {
        // Empty/whitespace keyring entries must not shadow a valid env key:
        // a stale `Ok("")` used to win and produce a 401 downstream that
        // looked like "new keys don't work".
        match self.api_key(store) {
            Ok(key) if !key.expose().trim().is_empty() => Ok(key),
            _ => {
                let env_key = format!("{}_API_KEY", self.provider.to_uppercase());
                match std::env::var(env_key) {
                    Ok(key) if !key.trim().is_empty() => Ok(SecretString::from(key)),
                    _ => self.api_key(store),
                }
            }
        }
    }

    /// Generate a stable id if empty, using the project convention
    /// (`prov_<ulid>`). Returns `true` if an id was generated.
    ///
    /// Used to repair legacy config entries that were created before provider
    /// ids were required.
    pub fn ensure_id(&mut self) -> bool {
        if self.id.trim().is_empty() {
            self.id = format!("prov_{}", concerto_core::ids::Ulid::new());
            true
        } else {
            false
        }
    }

    /// Record a model-discovery result: normalize (trim, dedupe, sort) the
    /// incoming list, capture any per-model capability metadata the listing
    /// advertised, and stamp the fetch time. Additive state, separate from
    /// the user's selected `model`.
    ///
    /// # No-clobber contract
    ///
    /// An **empty** result — an empty list, or one containing only blank
    /// entries — never overwrites an existing non-empty `cached_models` and
    /// never advances `cached_models_fetched_at`. A refresh that fails or
    /// returns an empty catalog must not erase a previously discovered list,
    /// and must not stamp a fresh time that would make the empty state look
    /// like a valid, just-completed discovery. In that case a
    /// `tracing::warn!` naming the provider id, the retained count, and the
    /// fact that the previous cache was kept is emitted and
    /// [`DiscoveryOutcome::EmptyIgnored`] is returned, so the failure is
    /// visible rather than silent.
    ///
    /// An empty result against an **already-empty** cache is still recorded —
    /// there is no good cache to protect — and still stamps the time
    /// ([`DiscoveryOutcome::Updated`]).
    ///
    /// A non-empty result always replaces the cache and stamps the time
    /// ([`DiscoveryOutcome::Updated`]). Advertised capability metadata
    /// ([`concerto_core::types::ModelInfo::supports_tool_calling`]) is
    /// preserved per model in `cached_model_tool_support`, keyed by the
    /// trimmed model id; models that advertised no flag are absent (their
    /// resolution falls through to the last-resort heuristic and the
    /// optimistic default).
    pub fn record_discovered_models(&mut self, models: Vec<ModelInfo>) -> DiscoveryOutcome {
        // Capture advertised capability keyed by the trimmed id the catalog
        // stores, so `advertised_tool_support_for` matches without re-trimming
        // surprises.
        let mut advertised: HashMap<String, bool> = HashMap::new();
        for model in &models {
            let id = model.id.trim();
            if id.is_empty() {
                continue;
            }
            if let Some(supports) = model.supports_tool_calling {
                advertised.insert(id.to_string(), supports);
            }
        }
        let normalized = normalize_model_list(models.into_iter().map(|model| model.id).collect());
        if normalized.is_empty() && !self.cached_models.is_empty() {
            let retained = self.cached_models.len();
            tracing::warn!(
                provider_id = %self.id,
                provider = %self.provider,
                retained,
                "discovery returned no models; keeping the previously cached model list"
            );
            return DiscoveryOutcome::EmptyIgnored;
        }
        self.cached_model_tool_support = advertised;
        self.cached_models = normalized;
        self.cached_models_fetched_at = now_unix_secs();
        DiscoveryOutcome::Updated
    }

    /// The provider-advertised tool-calling capability for `model`, if the last
    /// discovery listing published one (ADR-66 §3 precedence level 2).
    ///
    /// `None` means the provider advertised no flag for this model: resolution
    /// falls through to the last-resort name heuristic and then the optimistic
    /// provider default. This is the accessor `ProviderFactory::build` consults
    /// so advertised metadata reaches the connector.
    pub fn advertised_tool_support_for(&self, model: &str) -> Option<bool> {
        self.cached_model_tool_support.get(model.trim()).copied()
    }

    /// Count of cached discovered models (for compact UI summary).
    pub fn cached_model_count(&self) -> usize {
        self.cached_models.len()
    }

    /// Human-readable age of the cached discovery for UI display.
    /// Returns `None` when no cache exists.
    pub fn cached_models_age(&self) -> Option<String> {
        if self.cached_models_fetched_at <= 0 {
            return None;
        }
        let now = now_unix_secs();
        let delta = now - self.cached_models_fetched_at;
        if delta < 0 {
            return Some("unknown".to_string());
        }
        Some(humanize_duration(delta as u64))
    }
}

/// Trim, de-duplicate (case-insensitive), and sort a model id list.
fn normalize_model_list(models: Vec<String>) -> Vec<String> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut out: Vec<String> = Vec::with_capacity(models.len());
    for m in models {
        let t = m.trim().to_string();
        if t.is_empty() {
            continue;
        }
        let key = t.to_lowercase();
        if seen.insert(key) {
            out.push(t);
        }
    }
    out.sort();
    out
}

fn now_unix_secs() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn humanize_duration(secs: u64) -> String {
    const MIN: u64 = 60;
    const HOUR: u64 = 60 * MIN;
    const DAY: u64 = 24 * HOUR;
    if secs < 30 {
        "just now".to_string()
    } else if secs < HOUR {
        format!("{} min ago", secs / MIN)
    } else if secs < DAY {
        format!("{} hr ago", secs / HOUR)
    } else {
        format!("{} d ago", secs / DAY)
    }
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            provider: String::new(),
            model: String::new(),
            api_base: None,
            timeout_seconds: 30,
            keyring_key: String::new(),
            cached_models: Vec::new(),
            cached_models_fetched_at: 0,
            extra_models: Vec::new(),
            reasoning_echo: None,
            cache_breakpoints: false,
            tool_schema_mode: None,
            cached_model_tool_support: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ModelPinConfig {
    pub pins: HashMap<AgentId, String>,
    /// Fallback model used when an agent's pinned/routed model is exhausted
    /// (LimitReached class in the coordinator fallback ladder). `None`
    /// disables this tier of the ladder (preserves current behavior).
    ///
    /// Honest semantics: the fallback re-dispatches the same agent, and an
    /// agent is bound to one provider at construction time. `default_model`
    /// must therefore be a model name offered by the role's OWN bound
    /// provider; only the model string (and the routing/concurrency profile)
    /// changes, never the serving provider.
    pub default_model: Option<String>,
    /// Optional provider config id to pair with `default_model`. `None`
    /// accepts any provider config that offers the model name.
    ///
    /// This does NOT switch the provider serving the fallback request (the
    /// role's bound provider still serves it). It only disambiguates which
    /// routing profile matches when the same model name exists across several
    /// providers, and selects the profile's diagnostics/concurrency bucket.
    pub default_provider_config_id: Option<String>,
}

// ---- Multi-Provider Model Management (Phase 9) ------------------------------

/// Container for multi-provider model management settings.
///
/// Replaces the single `primary_provider_config` with a list of provider
/// configurations and per-agent model assignments.
/// Per-provider override of model-level compatibility and cost metadata.
///
/// These overrides are applied on top of the hardcoded defaults in
/// `ProviderFactory::build_profiles()` so users can tune model-specific
/// cost, latency, context, and tool metadata without changing code.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ModelProfileOverride {
    /// Override estimated blended cost per 1,000 tokens in USD.
    #[serde(default)]
    pub cost_per_1k_tokens: Option<f64>,
    /// Override expected average provider latency in milliseconds.
    #[serde(default)]
    pub avg_latency_ms: Option<u64>,
    /// Override the context window size in tokens.
    #[serde(default)]
    pub context_window: Option<u32>,
    /// Override tool-calling support.
    #[serde(default)]
    pub supports_tool_calling: Option<bool>,
    /// Override the API base URL.
    #[serde(default)]
    pub base_url: Option<String>,
    /// Override the human-readable description.
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ModelSettings {
    /// All configured providers.
    #[serde(default)]
    pub providers: Vec<ProviderConfig>,
    /// Per-agent model assignments.
    #[serde(default)]
    pub agent_assignments: Vec<AgentModelAssignment>,
    /// Model selected when a new chat session starts. Its provider route is
    /// resolved from configured providers rather than stored as a default.
    #[serde(default)]
    pub global_default_model: Option<String>,
    /// Deprecated: ID of the default provider. Superseded by
    /// `global_default_model` with model-first routing. Kept for desktop
    /// UI backward compatibility; the runtime no longer uses this field.
    #[serde(default)]
    pub global_default_id: Option<String>,
    /// Per-provider overrides for model-level compatibility and cost metadata.
    /// Keyed by `ProviderConfig.id`.
    #[serde(default)]
    pub model_profile_overrides: HashMap<String, ModelProfileOverride>,
}

impl ModelSettings {
    /// Ensure every provider has a stable, unique id.
    ///
    /// Repairs empty ids (via [`ProviderConfig::ensure_id`]) and de-duplicates
    /// collisions deterministically by suffixing `-N`. Returns `true` if any
    /// change was made, so callers can persist the repaired config.
    ///
    /// Idempotent: a config that already has unique non-empty ids is left
    /// unchanged, so repeated loads do not churn ids.
    pub fn repair_ids(&mut self) -> bool {
        let mut changed = false;
        for p in &mut self.providers {
            changed |= p.ensure_id();
        }

        let mut counts: HashMap<String, usize> = HashMap::new();
        for p in &mut self.providers {
            let n = counts.get(&p.id).copied().unwrap_or(0);
            if n == 0 {
                counts.insert(p.id.clone(), 1);
            } else {
                // Find a unique suffixed id.
                let mut candidate = format!("{}-{}", p.id, n);
                let mut k = n + 1;
                while counts.contains_key(&candidate) {
                    candidate = format!("{}-{}", p.id, k);
                    k += 1;
                }
                p.id = candidate.clone();
                counts.insert(candidate, 1);
                changed = true;
            }
        }
        changed
    }

    /// Resolve the coordinator fallback-ladder tier-1 target model (ADR-42/45).
    ///
    /// Tier 0 is the model selected for a run (session selection, global
    /// default); tier 1 is the model the ladder re-dispatches a failed role on
    /// after a `LimitReached` failure. The run's explicit
    /// `multi_agent.default_model` wins when set; otherwise
    /// `self.global_default_model` fills the tier-1 target so users who only
    /// configured a global default still get ladder fallback. `None` when
    /// neither is set — the tier is then disabled (the routing engine's
    /// `NoAffordableModel` keeps the "ladder skips tier 1" behavior).
    ///
    /// Shared by the orchestrator (`runtime_runner`) and the `concerto health`
    /// CLI so both agree on the resolved tier-1 pin. Whitespace-only values are
    /// treated as unset in both positions.
    pub fn resolved_default_model(&self, multi_agent: Option<&MultiAgentConfig>) -> Option<String> {
        let explicit = multi_agent
            .and_then(|config| config.default_model.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        if explicit.is_some() {
            return explicit;
        }
        self.global_default_model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
    }
}

/// Maps an agent role to a specific provider config and optional model override.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentModelAssignment {
    /// The agent role this assignment applies to (e.g. "coordinator", "coder").
    pub agent_role: String,
    /// References `ProviderConfig.id` in the parent `ModelSettings.providers`.
    pub provider_config_id: String,
    /// Optional model override. When `None`, the provider's default model is used.
    #[serde(default)]
    pub model_override: Option<String>,
}

// ---- Phase 5: multi-agent configuration ------------------------------------

/// Source of truth for an approved plan's Execute state (ADR-60 D7, issue
/// #152). Kebab-case on the wire (`whiteboard` / `legacy`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlanBindingSource {
    /// Whiteboard events keyed by `plan_id` are the source of truth: an
    /// approved-plan Execute rehydrates the content-addressed structured
    /// artifact + carry-forward ledger from the log and forbids silent
    /// re-decompose (loud failure on divergence without re-approval).
    #[default]
    Whiteboard,
    /// Pre-D7 behavior kept byte-identical as the migration escape hatch:
    /// the rendered plan text rides as prose and conversation history is
    /// injected as before. Plans without whiteboard rows degrade here too
    /// (with a warn), so bindings created before the D7 slice keep working.
    Legacy,
}

/// Multi-agent orchestration configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MultiAgentConfig {
    /// Whether multi-agent mode is the default for new sessions.
    #[serde(default)]
    pub default_enabled: bool,
    /// Spend cap multiplier relative to single-agent mode (default 3.0).
    #[serde(default = "default_spend_cap_multiplier")]
    pub spend_cap_multiplier: f64,
    /// Per-agent model overrides.
    #[serde(default)]
    pub model_pins: HashMap<AgentId, String>,
    /// Directed relationships that govern handoffs and revision limits.
    /// Empty uses the orchestrator's validated default topology.
    #[serde(default)]
    pub relationships: Vec<AgentRelationshipConfig>,
    /// User-defined agents (prompts, capabilities, model overrides) managed in
    /// the Orchestration Studio. The working agent roster is config-owned:
    /// once ANY entry exists here (or an `[orchestration]` section is present),
    /// the roster is these entries ONLY — the embedded `builtin_agent_seeds()`
    /// are not merged back in, and an id deleted from config stays deleted.
    #[serde(default)]
    pub custom_agents: Vec<CustomAgentConfig>,
    /// Saved pipeline presets (topologies + bundled agents) for one-click load.
    #[serde(default)]
    pub presets: Vec<PipelinePreset>,
    /// Maximum specialist runs executing concurrently across all providers.
    #[serde(default = "default_max_concurrent_agents")]
    pub max_concurrent_agents: usize,
    /// Maximum specialist runs executing concurrently against one provider.
    #[serde(default = "default_max_concurrent_per_provider")]
    pub max_concurrent_per_provider: usize,
    /// Global default model for the coordinator fallback ladder tier 1.
    /// When unset, the ladder skips to reassignment/self-execution.
    ///
    /// Model-first semantics: tier 1 re-dispatches the SAME role on this
    /// model, but only when the role's effective serving pipe offers it — the
    /// per-agent provider assignment, or the run's default provider for
    /// unassigned roles. When the model is registered on a different pipe,
    /// tier 1 is skipped cleanly and tier 1b rebuilds the role on the pipe
    /// that actually serves the model.
    #[serde(default)]
    pub default_model: Option<String>,
    /// Optional provider config id paired with `default_model`.
    ///
    /// Model-first semantics: this pin selects which routing profile matches
    /// `default_model` when the model name is shared across providers (used by
    /// the routing engine — it does not force a provider switch). Tier 1 still
    /// re-dispatches the SAME role on its own serving pipe and only runs when
    /// that pipe offers `default_model`; when the model lives on a different
    /// pipe — or no serving pipe resolves — tier 1 is skipped and tier 1b
    /// rebuilds the role on the run's default provider (the pipe that serves
    /// the model).
    #[serde(default)]
    pub default_provider_config_id: Option<String>,
    /// Whether the coordinator's fallback ladder may dispatch the global
    /// default model on the run's default provider (the pipe that serves it)
    /// when the role's bound provider is the failure (latency, quota,
    /// outage). Defaults to enabled. Tier 1b of the ladder (ADR-45): same
    /// agent role rebuilt on the run's default provider, served with the
    /// default model.
    #[serde(default = "default_true")]
    pub default_model_fallback: bool,
    /// Maximum dispatch attempts per subtask before the fallback ladder
    /// walks in. `None` uses the runtime default (6).
    #[serde(default)]
    pub max_subtask_attempts: Option<u32>,
    /// Global ceiling on total model-dispatch cycles for one multi-agent
    /// run (a doom guard). Every subtask dispatch — including retries,
    /// escalation, replans, review follow-up tasks, and every fallback-ladder
    /// tier re-dispatch — counts toward this limit; when the next ready batch
    /// would push the run past the cap, the coordinator pauses with a
    /// `Partial` outcome instead of spending more tokens. `None` (the
    /// default) means unlimited.
    #[serde(default)]
    pub max_total_iterations: Option<usize>,
    /// Supplementary prompt appended to the coordinator self's built-in
    /// instructions when the coordinator carries an unstaffed implement stage
    /// (ADR-35 §8). Additive only — it never replaces or overrides the
    /// built-in system instructions (ADR-35 §5). `None` (the default) keeps
    /// the coordinator self on its stock instructions.
    ///
    /// Written by the Orchestration Studio; shipped only through the Studio's
    /// settings surface, so this field is intentionally not a runtime
    /// config-file knob.
    #[serde(default)]
    pub coordinator_prompt: Option<String>,
    /// ADR-60 Phase 1 (thin slice): when `true`, an Execute-classified
    /// multi-agent run dispatches through the process supervisor
    /// ([`Supervisor`] + real `orchestrator-agent-process` children) instead
    /// of the in-process `CoordinatorAgent` waves. Defaults to `false` — the
    /// coordinator remains the production path until supervised parity lands.
    /// When enabled but the supervisor cannot start (no session-DB pool,
    /// missing child binary, empty roster), the run degrades loudly (a warn)
    /// back to the coordinator.
    ///
    /// [`Supervisor`]: concerto_orchestrator::supervisor::Supervisor
    #[serde(default)]
    pub supervisor_enabled: bool,
    /// ADR-60 D7 (#152): how an approved plan's Execute run sources its
    /// state. Defaults to [`PlanBindingSource::Whiteboard`]; D7 whiteboard
    /// persistence is gated solely by this switch — `supervisor_enabled` only
    /// controls the supervised concurrency runtime (issue #19 decoupling).
    /// `legacy` keeps the exact pre-D7 prose path for operators who need it
    /// during migration.
    #[serde(default)]
    pub plan_binding_source: PlanBindingSource,
}

fn default_true() -> bool {
    true
}

fn default_max_concurrent_agents() -> usize {
    3
}

fn default_max_concurrent_per_provider() -> usize {
    2
}

impl Default for MultiAgentConfig {
    fn default() -> Self {
        Self {
            default_enabled: false,
            spend_cap_multiplier: default_spend_cap_multiplier(),
            model_pins: HashMap::new(),
            relationships: Vec::new(),
            custom_agents: Vec::new(),
            presets: Vec::new(),
            max_concurrent_agents: default_max_concurrent_agents(),
            max_concurrent_per_provider: default_max_concurrent_per_provider(),
            default_model: None,
            default_provider_config_id: None,
            default_model_fallback: default_true(),
            max_subtask_attempts: None,
            max_total_iterations: None,
            coordinator_prompt: None,
            supervisor_enabled: false,
            plan_binding_source: PlanBindingSource::default(),
        }
    }
}

impl MultiAgentConfig {
    /// ADR-35 §5 Coordinator contract: the coordinator is constructed in
    /// code only. Config entries targeting it are ignored by the registry;
    /// return a user-facing warning for each one so the load path can log it.
    pub fn pipeline_warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();

        for agent in &self.custom_agents {
            // `id` is the studio key; `role` is the legacy identity. Check
            // both and deduplicate when both match the same entry.
            let id_match = agent.id == "coordinator";
            let role_match = agent.role.eq_ignore_ascii_case("coordinator");
            // The Orchestration Studio persists the built-in coordinator row
            // as an `is_custom: false` mirror (it carries model/provider
            // pins for the Coordinator). Product-written mirrors are expected
            // and harmless — warn only about user-authored entries.
            let pure_mirror = !agent.is_custom && id_match && role_match;
            if (id_match || role_match) && !pure_mirror {
                warnings.push(
                    "custom agent 'coordinator' is ignored: the Coordinator is constructed in \
                     code only and cannot be replaced (ADR-35 §5)"
                        .to_string(),
                );
            }
        }

        for preset in &self.presets {
            for agent in &preset.agents {
                let id_match = agent.id == "coordinator";
                let role_match = agent.role.eq_ignore_ascii_case("coordinator");
                if id_match || role_match {
                    warnings.push(format!(
                        "preset '{}' defines agent 'coordinator' which is ignored: the \
                         Coordinator cannot be replaced (ADR-35 §5)",
                        preset.name
                    ));
                }
            }
        }

        warnings
    }
}

/// Serializable relationship definition kept in the config crate to avoid a
/// dependency from configuration back into the orchestrator.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentRelationshipConfig {
    pub from: String,
    pub to: String,
    pub relationship: String,
    #[serde(default)]
    pub max_cycles: Option<u32>,
}

// ---- Orchestration Studio: custom agents & presets --------------------------

/// Structured prompt sections for a (custom) agent.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PromptSections {
    /// Core system instructions.
    #[serde(default)]
    pub system_instructions: String,
    /// Guardrails / constraints the agent must respect.
    #[serde(default)]
    pub constraints: String,
    /// Expected output format / shape.
    #[serde(default)]
    pub output_format: String,
    /// Few-shot exemplars shown to the model.
    #[serde(default)]
    pub few_shot: Vec<FewShotExample>,
}

/// A single input/output exemplar for few-shot prompting.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FewShotExample {
    #[serde(default)]
    pub input: String,
    #[serde(default)]
    pub output: String,
}

/// Capability flags gating which tools an agent may use.
///
/// Each flag is an [`Option<bool>`] under the ADR-58 D1 authority model:
/// `None` (the default for the tool flags) means the flag is **unset** —
/// the blueprint resolver derives the effective value from the stage-kind
/// mask, and every consumer of the raw config resolves `None` to disabled
/// (see [`AgentCapabilities::effective`]). An explicit `Some(value)` is a
/// **narrowing override** over the stage-derived mask; widening beyond the
/// stage mask is a load error unless the agent is also staffed in an
/// `Execution`-kind stage.
///
/// The `eval` flag is not governed by any stage mask (ADR-58 D1: `fs_read`/
/// `git`/`lsp`/`eval` stay per-agent config). It defaults to *enabled* —
/// both for missing config keys and for structs built with `Default` — so
/// configs written before ADR-35 phase 4, and minimal hand-written entries
/// without a capabilities table, keep validation on instead of silently
/// disabling it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentCapabilities {
    #[serde(default)]
    pub fs_read: Option<bool>,
    #[serde(default)]
    pub fs_write: Option<bool>,
    #[serde(default)]
    pub shell: Option<bool>,
    #[serde(default)]
    pub git: Option<bool>,
    #[serde(default)]
    pub lsp: Option<bool>,
    /// Whether the agent may run the built-in eval/test engine (validator
    /// stage). Gated at runtime: without it, the validator runs without an
    /// eval engine.
    ///
    /// Defaults to *enabled* when the key is absent so configs written before
    /// ADR-35 phase 4 (which never serialized this field) keep validation on
    /// after upgrade instead of silently disabling it.
    #[serde(default = "default_eval_enabled")]
    pub eval: Option<bool>,
}

/// `AgentCapabilities.eval` defaults to enabled for config files that
/// predate the field (see the field docs).
fn default_eval_enabled() -> Option<bool> {
    Some(true)
}

impl Default for AgentCapabilities {
    /// Every tool flag unset (resolved from the stage mask or to disabled);
    /// the eval/test-engine flag **explicitly on** so the shape equals a
    /// config entry with an omitted capabilities table — the registry's
    /// `== AgentCapabilities::default()` check then inherits the seed caps
    /// exactly as it did before the `Option` conversion.
    fn default() -> Self {
        Self {
            fs_read: None,
            fs_write: None,
            shell: None,
            git: None,
            lsp: None,
            eval: default_eval_enabled(),
        }
    }
}

/// A capability flag fully resolved to a concrete boolean (ADR-58 D1).
///
/// Blueprint resolution replaces each `None` tool flag either with the
/// stage-kind default mask or with disabled; consumers of the *raw* config
/// (the pre-resolution runtime path) resolve `None` via
/// [`AgentCapabilities::effective`] until the P2+P3 rewrite wires them
/// through the resolved blueprint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedCapabilities {
    pub fs_read: bool,
    pub fs_write: bool,
    pub shell: bool,
    pub git: bool,
    pub lsp: bool,
    pub eval: bool,
}

impl AgentCapabilities {
    /// Resolve the optional flags to concrete booleans for the runtime path.
    ///
    /// An unset tool flag (`None`) resolves to disabled — matching the
    /// pre-ADR-58 all-false default — and an unset `eval` resolves to
    /// *enabled* (its upgrade-safe default). This is behavior-identical to
    /// the previous all-bool shape.
    pub fn effective(&self) -> ResolvedCapabilities {
        ResolvedCapabilities {
            fs_read: self.fs_read.unwrap_or(false),
            fs_write: self.fs_write.unwrap_or(false),
            shell: self.shell.unwrap_or(false),
            git: self.git.unwrap_or(false),
            lsp: self.lsp.unwrap_or(false),
            eval: self.eval.unwrap_or(true),
        }
    }
}

/// A user-defined agent persisted from the Orchestration Studio.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CustomAgentConfig {
    /// Stable id used as the relationship/assignment key.
    pub id: String,
    pub name: String,
    pub role: String,
    /// Pipeline stage tag (design/research/implement/review/validate).
    /// `None` means Freeform semantics: the agent runs once when ready in
    /// the DAG with full context and no lifecycle behavior.
    #[serde(default)]
    pub stage: Option<AgentStage>,
    /// Optional ADDITIONAL stage tags this agent can cover beyond its own
    /// `stage` (e.g. an architect with `can_cover = ["implement"]`).
    ///
    /// Empty (the default) means the agent covers ONLY its own `stage`; a
    /// stage-less agent therefore covers nothing unless it lists tags here.
    /// Read by the coordinator's agent-axis takeover BEFORE it escalates a
    /// failed subtask across providers, so an operator can make any agent able
    /// to cover any stage without touching code (owner doctrine: the roster
    /// stays completely customizable). Never a hardcoded role→stage table.
    #[serde(default)]
    pub can_cover: Vec<AgentStage>,
    #[serde(default)]
    pub prompt_sections: PromptSections,
    #[serde(default)]
    pub model_override: Option<String>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub capabilities: AgentCapabilities,
    #[serde(default)]
    pub is_custom: bool,
    /// When true the agent is not registered at runtime. Lets a user remove
    /// a built-in specialist (e.g. reviewer) from the pipeline via config.
    #[serde(default)]
    pub disabled: bool,
    /// Structured output mode for the agent. `Freeform` (the default) keeps
    /// the historical free-text result semantics; `DesignDoc` routes the
    /// agent through the typed `submit_design_doc` submission contract
    /// (audit H-01). Pre-existing configs omit the field and therefore keep
    /// Freeform behavior.
    #[serde(default)]
    pub output_mode: OutputMode,
}

/// The five built-in specialist seed entries (ADR-35 phase 4 + audit A-01).
///
/// All five are now config-driven seeds backed by `GenericSpecialistAgent`;
/// their `system_instructions` here are extracted verbatim from the
/// dedicated agent structs they replace, and their `output_mode` selects the
/// matching typed submission contract. The validator additionally carries a
/// `Pass/Fail` output format so the eval-runner summary is prefixed
/// accordingly.
///
/// The config owns the roster once it declares one: any
/// `[multi_agent.custom_agents]` entry (or an `[orchestration]` section)
/// makes the working roster the config entries ONLY, so these seeds stand
/// in as the /embedded default/ exactly when neither is present. Outside
/// that, a user entry for a built-in id replaces that seed, and
/// `disabled = true` removes it from the runtime topology.
pub fn builtin_agent_seeds() -> Vec<CustomAgentConfig> {
    vec![
        CustomAgentConfig {
            id: "architect".into(),
            name: "Architect".into(),
            role: "architect".into(),
            stage: Some(AgentStage::new(AgentStage::DESIGN)),
            prompt_sections: PromptSections {
                system_instructions: "You are the Architect agent. Your role is to produce a high-level design document for the following task. Use the submit_design_doc tool to submit your design.".into(),
                ..Default::default()
            },
            capabilities: AgentCapabilities::default(),
            output_mode: OutputMode::DesignDoc,
            ..Default::default()
        },
        CustomAgentConfig {
            id: "researcher".into(),
            name: "Researcher".into(),
            role: "researcher".into(),
            stage: Some(AgentStage::new(AgentStage::RESEARCH)),
            prompt_sections: PromptSections {
                system_instructions: "You are the Researcher agent. Your role is to research and gather information for the following task. Use the submit_research_report tool to submit your findings.".into(),
                ..Default::default()
            },
            capabilities: AgentCapabilities::default(),
            output_mode: OutputMode::ResearchReport,
            ..Default::default()
        },
        CustomAgentConfig {
            id: "coder".into(),
            name: "Coder".into(),
            role: "coder".into(),
            stage: Some(AgentStage::new(AgentStage::IMPLEMENT)),
            prompt_sections: PromptSections {
                system_instructions: "You are the Coder agent. Your role is to implement code for the following task:".into(),
                ..Default::default()
            },
            capabilities: AgentCapabilities::default(),
            output_mode: OutputMode::Freeform,
            ..Default::default()
        },
        CustomAgentConfig {
            id: "reviewer".into(),
            name: "Reviewer".into(),
            role: "reviewer".into(),
            stage: Some(AgentStage::new(AgentStage::REVIEW)),
            prompt_sections: PromptSections {
                system_instructions: "You are the Reviewer agent. Your role is to review code and produce a review report for the following task. Use the submit_review_report tool to submit your review.".into(),
                ..Default::default()
            },
            capabilities: AgentCapabilities { fs_read: Some(true), ..Default::default() },
            output_mode: OutputMode::ReviewReport,
            ..Default::default()
        },
        CustomAgentConfig {
            id: "validator".into(),
            name: "Validator".into(),
            role: "validator".into(),
            stage: Some(AgentStage::new(AgentStage::VALIDATE)),
            prompt_sections: PromptSections {
                // Audit A-01: the eval-runner's summary is prefixed with
                // "Pass: "/"Fail: " only when output_format mentions
                // Pass/Fail (see GenericSpecialistAgent::format_summary).
                output_format: "Pass/Fail report".into(),
                ..Default::default()
            },
            capabilities: AgentCapabilities::default(),
            output_mode: OutputMode::Freeform,
            ..Default::default()
        },
    ]
}

/// A saved pipeline topology with optional bundled custom agents.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PipelinePreset {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub agents: Vec<CustomAgentConfig>,
    #[serde(default)]
    pub relationships: Vec<AgentRelationshipConfig>,
    /// Built-in presets seeded by the app are never persisted back to config;
    /// the flag lets the UI filter them out of the save path.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_builtin: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn default_spend_cap_multiplier() -> f64 {
    3.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies credential-like MCP values require references and malformed references fail closed.
    #[test]
    fn mcp_credentials_are_references_in_serialized_config() {
        let mut env = BTreeMap::from([("API_TOKEN".into(), "synthetic-secret".into())]);
        assert!(McpServerConfig::validate_env(&env).is_err());
        env.insert("API_TOKEN".into(), "keyring:".into());
        assert!(McpServerConfig::validate_env(&env).is_err());
        env.insert("API_TOKEN".into(), "keyring:mcp/demo/API_TOKEN".into());
        assert!(McpServerConfig::validate_env(&env).is_ok());
        let config = McpServerConfig {
            id: "demo".into(),
            command: "fixture".into(),
            args: vec![],
            env: Some(env),
            enabled: true,
            timeout_secs: None,
        };
        let serialized = toml::to_string(&config).unwrap();
        assert!(!serialized.contains("synthetic-secret"));
        assert_eq!(toml::from_str::<McpServerConfig>(&serialized).unwrap().env, config.env);
    }

    #[test]
    fn retry_config_defaults_are_sane() {
        let rc = RetryConfig::default();
        assert!(rc.enabled);
        assert_eq!(rc.initial_delay_ms, 2_000);
        assert_eq!(rc.max_delay_ms, 30_000);
        assert_eq!(rc.multiplier, 2.0);
        assert!(rc.jitter);
        assert_eq!(rc.fixed_delay_ms, None);
        assert!(rc.respect_retry_after);
        assert_eq!(rc.max_attempts, 8);
        assert_eq!(rc.max_elapsed_seconds, Some(15 * 60));
        assert_eq!(rc.time_to_first_byte_seconds, 120);
        assert_eq!(rc.stream_idle_timeout_seconds, 300);
    }

    /// `[tool_settings] git_auto_init` defaults to true on both construction paths:
    /// the `Default` impl (what the session manager uses) and the serde
    /// default (what an omitted `git_auto_init` key loads).
    #[test]
    fn tool_settings_git_auto_init_defaults_to_enabled() {
        let settings = ToolSettings::default();
        assert!(settings.git_auto_init, "git_auto_init must default to true");

        let from_toml =
            crate::schema::ToolSettings::deserialize(toml::Value::Table(toml::map::Map::new()))
                .expect("omitted keys fall back to their serde defaults");
        assert!(from_toml.git_auto_init, "serde default must also be true");
    }

    // ------------------------------------------------------------------
    // [audit] — at-rest encryption + audit-log retention (row 44 / row 19)
    // ------------------------------------------------------------------

    /// Every `[audit]` knob is opt-in: an empty section must behave exactly
    /// like a config that never mentions `[audit]` (plaintext, grow-only).
    #[test]
    fn audit_config_defaults_keep_status_quo() {
        let defaults = AuditConfig::default();
        assert!(!defaults.encrypt_at_rest, "encryption must be opt-in");
        assert_eq!(defaults.retention_days, None, "no retention until explicitly configured");
        assert_eq!(defaults.archive_dir, None);

        let empty: AuditConfig =
            toml::from_str("").expect("an empty [audit] table must deserialize");
        assert_eq!(empty, defaults, "serde defaults must match Default");
    }

    /// A config without `[audit]` keeps `audit == None` — the load seam never
    /// invents a section, so no schema-version bump and no serialized churn.
    #[test]
    fn audit_section_absent_stays_none() {
        let parsed: AppConfig = toml::from_str("schema_version = 8\n").expect("must parse");
        assert_eq!(parsed.audit, None, "absent [audit] must stay None");
    }

    /// Partial sections fill the remaining knobs from their serde defaults, so
    /// `[audit] encrypt_at_rest = true` alone is a valid, complete opt-in.
    #[test]
    fn audit_section_partial_parses() {
        let parsed: AppConfig = toml::from_str(
            "schema_version = 8\n\
             [audit]\n\
             encrypt_at_rest = true\n\
             retention_days = 90\n",
        )
        .expect("must parse");
        let audit = parsed.audit.expect("[audit] section present");
        assert!(audit.encrypt_at_rest);
        assert_eq!(audit.retention_days, Some(90));
        assert_eq!(audit.archive_dir, None, "unset archive_dir falls back to the data dir");

        // A bare `[audit]` table is also valid: nothing is enabled by it.
        let bare: AppConfig = toml::from_str("schema_version = 8\n[audit]\n").expect("must parse");
        assert_eq!(bare.audit, Some(AuditConfig::default()));
    }

    /// `retention_days = 0` means "keep forever" (same as omitting it) and
    /// must round-trip, so a user can re-disarm retention explicitly.
    #[test]
    fn audit_retention_zero_disables() {
        let parsed: AppConfig =
            toml::from_str("schema_version = 8\n[audit]\nretention_days = 0\n").expect("parse");
        let audit = parsed.audit.as_ref().expect("[audit] present");
        assert_eq!(audit.retention_days, Some(0));
        // Round-trips through TOML: `0` is a real value, not a skip-everything None.
        let encoded = toml::to_string(&parsed).expect("serialize");
        let back: AppConfig = toml::from_str(&encoded).expect("reparse");
        assert_eq!(back, parsed, "[audit] must survive a settings round-trip");
    }

    /// Equality covers the new section: two configs that differ only in
    /// `[audit]` must not compare equal (settings save relies on `PartialEq`).
    #[test]
    fn appconfig_equality_covers_audit() {
        let base: AppConfig = toml::from_str("schema_version = 8\n").expect("must parse");
        let mut encrypted = base.clone();
        encrypted.audit = Some(AuditConfig { encrypt_at_rest: true, ..AuditConfig::default() });
        assert_ne!(base, encrypted, "audit settings must participate in AppConfig equality");
        assert_eq!(base, base.clone());
    }

    /// `[harness]` is additive: a config without the section has `None`, and a
    /// bare section parses to defaults.
    #[test]
    fn harness_section_is_additive_and_defaults() {
        let bare: AppConfig = toml::from_str("schema_version = 8\n").expect("must parse");
        assert_eq!(bare.harness, None, "no [harness] section -> None");
        let parsed: AppConfig = toml::from_str("schema_version = 8\n[harness]\n").expect("parse");
        assert_eq!(parsed.harness, Some(HarnessConfig::default()));
    }

    /// `[harness]` keys round-trip and validation enforces the recall bound and
    /// a known verifier selector.
    #[test]
    fn harness_config_round_trips_and_validates() {
        let parsed: AppConfig = toml::from_str(
            "schema_version = 8\n[harness]\ncheckpoint_retention_days = 30\nrecall_limit = 7\n\
             verify_selector = \"build\"\ndeclared_capabilities = [\"sandboxed-ci\"]\n",
        )
        .expect("parse");
        let harness = parsed.harness.as_ref().expect("[harness] present");
        assert_eq!(harness.checkpoint_retention_days, Some(30));
        assert_eq!(harness.effective_recall_limit(), 7);
        assert_eq!(harness.effective_verify_selector(), Some("build"));
        assert_eq!(harness.declared_capabilities, vec!["sandboxed-ci".to_string()]);
        harness.validate().expect("valid harness config");

        let encoded = toml::to_string(&parsed).expect("serialize");
        let back: AppConfig = toml::from_str(&encoded).expect("reparse");
        assert_eq!(back, parsed, "[harness] must survive a settings round-trip");
    }

    #[test]
    fn harness_config_rejects_out_of_range_and_unknown_selector() {
        let over = HarnessConfig { recall_limit: Some(51), ..HarnessConfig::default() };
        assert!(over.validate().is_err(), "recall limit above the operation ceiling is rejected");
        let zero = HarnessConfig { recall_limit: Some(0), ..HarnessConfig::default() };
        assert!(zero.validate().is_err(), "a zero recall limit is rejected");
        let bad_selector =
            HarnessConfig { verify_selector: Some("nonsense".into()), ..HarnessConfig::default() };
        assert!(bad_selector.validate().is_err(), "an unknown verifier selector is rejected");
        let retention =
            HarnessConfig { checkpoint_retention_days: Some(4000), ..HarnessConfig::default() };
        assert!(retention.validate().is_err(), "an absurd retention window is rejected");
    }

    #[test]
    fn tool_operation_config_is_scoped_to_its_tool() {
        let definition = ConditionDef::ToolOperation {
            tool_name: "filesystem".into(),
            operation: "write".into(),
        };
        let condition = definition.to_condition();

        assert_eq!(
            condition,
            concerto_core::types::Condition::All(vec![
                concerto_core::types::Condition::ToolName("filesystem".into()),
                concerto_core::types::Condition::Operation("write".into()),
            ])
        );

        let encoded = toml::to_string(&definition).unwrap();
        let decoded: ConditionDef = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded, definition);
    }

    #[test]
    fn retry_config_validate_accepts_defaults() {
        assert!(RetryConfig::default().validate().is_ok());
    }

    #[test]
    fn retry_config_validate_rejects_zero_initial_delay() {
        let rc =
            RetryConfig { initial_delay_ms: 0, fixed_delay_ms: None, ..RetryConfig::default() };
        assert!(rc.validate().is_err());
    }

    #[test]
    fn retry_config_validate_rejects_zero_fixed_delay() {
        let rc = RetryConfig { fixed_delay_ms: Some(0), ..RetryConfig::default() };
        assert!(rc.validate().is_err());
    }

    #[test]
    fn retry_config_validate_rejects_bad_multiplier() {
        let rc = RetryConfig { multiplier: 0.5, ..RetryConfig::default() };
        assert!(rc.validate().is_err());
    }

    #[test]
    fn custom_agent_config_stage_defaults_none_and_normalizes_case() {
        // Older configs without a stage tag must still load (None = Freeform).
        let legacy = toml::from_str::<CustomAgentConfig>(
            "id = \"docs-writer\"\nname = \"Docs Writer\"\nrole = \"docs-writer\"\n",
        )
        .unwrap();
        assert_eq!(legacy.stage, None);

        // Mixed-case stage tags are normalized to the canonical lowercase.
        let with_stage = toml::from_str::<CustomAgentConfig>(
            "id = \"docs-writer\"\nname = \"Docs Writer\"\nrole = \"docs-writer\"\nstage = \"Review\"\n",
        )
        .unwrap();
        assert_eq!(with_stage.stage, Some(AgentStage::new("review")));
        assert!(with_stage.stage.as_ref().unwrap().is_review());

        // Round-trips through serialization unchanged.
        let encoded = toml::to_string(&with_stage).unwrap();
        let decoded: CustomAgentConfig = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded, with_stage);
    }

    #[test]
    fn capability_and_disabled_fields_round_trip_with_upgrade_safe_defaults() {
        // A bare config without the new flags must still load. `disabled`
        // defaults to false; `eval` defaults to *enabled* so configs written
        // before the field existed keep validation on after upgrade.
        let bare = toml::from_str::<CustomAgentConfig>(
            "id = \"bare\"\nname = \"Bare\"\nrole = \"bare\"\n",
        )
        .unwrap();
        assert!(!bare.disabled);
        assert!(
            bare.capabilities.eval.is_some_and(|eval| eval),
            "missing capabilities must keep eval enabled"
        );

        // The actual pre-phase-4 upgrade shape: a capabilities table without
        // the `eval` key (as every Orchestration Studio save wrote). The
        // missing key must deserialize as enabled.
        let legacy_validator = toml::from_str::<CustomAgentConfig>(
            "id = \"validator\"\nname = \"Validator\"\nrole = \"validator\"\n\
             capabilities = { fs_read = true, shell = true }\n",
        )
        .unwrap();
        assert!(
            legacy_validator.capabilities.eval.is_some_and(|eval| eval),
            "pre-phase-4 validator entries must keep validation enabled"
        );

        // Explicit values survive a TOML round trip unchanged.
        let agent = CustomAgentConfig {
            id: "specialist".into(),
            name: "Specialist".into(),
            role: "specialist".into(),
            disabled: true,
            capabilities: AgentCapabilities { eval: Some(false), ..Default::default() },
            ..Default::default()
        };
        let encoded = toml::to_string(&agent).unwrap();
        let decoded: CustomAgentConfig = toml::from_str(&encoded).unwrap();
        assert!(decoded.disabled);
        assert_eq!(decoded.capabilities.eval, Some(false));
        assert_eq!(decoded, agent);
    }

    #[test]
    fn output_mode_defaults_to_freeform_and_round_trips() {
        // A config written before the field existed must keep Freeform
        // semantics (identical behavior to today).
        let legacy = toml::from_str::<CustomAgentConfig>(
            "id = \"docs-writer\"\nname = \"Docs Writer\"\nrole = \"docs-writer\"\n",
        )
        .unwrap();
        assert_eq!(legacy.output_mode, OutputMode::Freeform);

        // Explicit DesignDoc mode survives a round trip unchanged.
        let agent = CustomAgentConfig {
            id: "architect-v2".into(),
            name: "Architect v2".into(),
            role: "architect-v2".into(),
            output_mode: OutputMode::DesignDoc,
            ..Default::default()
        };
        let encoded = toml::to_string(&agent).unwrap();
        assert!(encoded.contains("output_mode = \"design_doc\""), "unexpected encoding: {encoded}");
        let decoded: CustomAgentConfig = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded, agent);
    }

    /// Maintainer decision 2026-09: the embedded agent seeds never contain the
    /// coordinator — it is constructed in code, not seeded or persisted.
    #[test]
    fn builtin_agent_seeds_never_contain_the_coordinator() {
        let seeds = builtin_agent_seeds();
        assert!(
            !seeds.iter().any(|seed| {
                seed.id.eq_ignore_ascii_case("coordinator")
                    || seed.role.eq_ignore_ascii_case("coordinator")
            }),
            "the config seed roster must never carry a coordinator entry: {seeds:?}"
        );
    }

    #[test]
    fn pipeline_warnings_flags_coordinator_entries() {
        let agent = |id: &str, role: &str| CustomAgentConfig {
            id: id.into(),
            name: id.into(),
            role: role.into(),
            ..Default::default()
        };

        let cfg = MultiAgentConfig {
            custom_agents: vec![
                agent("coordinator", "planner"), // matches by studio id
                agent("planner", "Coordinator"), // matches by legacy role (mixed case)
                agent("coder", "coder"),         // normal agent, no warning
                CustomAgentConfig {
                    id: "coordinator".into(),
                    name: "Coordinator".into(),
                    role: "coordinator".into(),
                    // Product-written mirror (studio persists the built-in
                    // coordinator row): expected, not warned about.
                    ..Default::default()
                },
            ],
            presets: vec![PipelinePreset {
                name: "strict".into(),
                agents: vec![agent("validator", "coordinator")],
                ..Default::default()
            }],
            ..Default::default()
        };

        let warnings = cfg.pipeline_warnings();
        assert_eq!(warnings.len(), 3, "two custom-agent + one preset warning");
        for w in &warnings {
            assert!(w.contains("coordinator"), "unexpected warning: {w}");
        }
        // Two entries matched in `custom_agents`.
        assert_eq!(warnings.iter().filter(|w| w.contains("custom agent 'coordinator'")).count(), 2);
        // The preset warning carries the preset name.
        assert_eq!(warnings.iter().filter(|w| w.contains("preset 'strict'")).count(), 1);
    }

    #[test]
    fn pipeline_warnings_empty_when_clean() {
        let agent = |id: &str| CustomAgentConfig {
            id: id.into(),
            name: id.into(),
            role: id.into(),
            ..Default::default()
        };

        let cfg = MultiAgentConfig {
            custom_agents: vec![agent("coder"), agent("reviewer")],
            presets: vec![PipelinePreset {
                name: "standard".into(),
                agents: vec![agent("docs-writer")],
                ..Default::default()
            }],
            ..Default::default()
        };

        assert!(cfg.pipeline_warnings().is_empty());
    }

    #[test]
    fn multi_agent_ladder_knobs_default_and_round_trip() {
        // ADR-45 §4: `default_model_fallback` defaults to ENABLED (gates the
        // default-model fallback ladder tier) and `max_subtask_attempts`
        // defaults to None (runtime default cap); older config files without
        // the keys still load.
        let cfg = MultiAgentConfig::default();
        assert!(cfg.default_model_fallback, "default-model fallback must default to enabled");
        assert_eq!(cfg.max_subtask_attempts, None, "attempt cap must default to None");

        let json = serde_json::to_string(&MultiAgentConfig {
            default_model_fallback: false,
            max_subtask_attempts: Some(7),
            ..Default::default()
        })
        .expect("serialize");
        let restored: MultiAgentConfig = serde_json::from_str(&json).expect("deserialize");
        assert!(!restored.default_model_fallback);
        assert_eq!(restored.max_subtask_attempts, Some(7));
    }

    #[test]
    fn multi_agent_global_cap_defaults_to_unlimited_and_round_trips() {
        // The run-wide dispatch cap is additive config: absent in older
        // files, defaults to None (unlimited), and survives a JSON round trip.
        let cfg = MultiAgentConfig::default();
        assert_eq!(
            cfg.max_total_iterations, None,
            "the global run cap must default to unlimited (None)"
        );

        let json = serde_json::to_string(&MultiAgentConfig {
            max_total_iterations: Some(2),
            ..Default::default()
        })
        .expect("serialize");
        let restored: MultiAgentConfig = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(restored.max_total_iterations, Some(2));

        // A config that never carried the key at all still parses.
        let legacy = r#"{"spend_cap_multiplier":3.0,"default_enabled":false}"#;
        let parsed: MultiAgentConfig = serde_json::from_str(legacy).expect("deserialize");
        assert_eq!(parsed.max_total_iterations, None);
    }

    #[test]
    fn multi_agent_coordinator_prompt_defaults_none_and_round_trips() {
        // ADR-35 §8: the Studio's supplemental coordinator prompt is additive
        // config — absent by default (stock coordinator self instructions),
        // preserved across a JSON round trip when set, and safely absent in
        // configs that never carried the key.
        let cfg = MultiAgentConfig::default();
        assert_eq!(cfg.coordinator_prompt, None, "the supplemental prompt must default to None");

        let json = serde_json::to_string(&MultiAgentConfig {
            coordinator_prompt: Some("Follow the studio playbook.".into()),
            ..Default::default()
        })
        .expect("serialize");
        let restored: MultiAgentConfig = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(
            restored.coordinator_prompt.as_deref(),
            Some("Follow the studio playbook."),
            "a set supplemental prompt must survive the round trip"
        );

        let legacy = r#"{"spend_cap_multiplier":3.0,"default_enabled":false}"#;
        let parsed: MultiAgentConfig = serde_json::from_str(legacy).expect("deserialize");
        assert_eq!(parsed.coordinator_prompt, None);
    }

    #[test]
    fn multi_agent_supervisor_enabled_defaults_off_and_round_trips() {
        // ADR-60 Phase 1: the supervised multi-agent path is opt-in. The flag
        // defaults to false (the coordinator stays the production path), and
        // configs that never carried the key keep loading as coordinator runs.
        let cfg = MultiAgentConfig::default();
        assert!(!cfg.supervisor_enabled, "the supervisor path must default to off");

        let json = serde_json::to_string(&MultiAgentConfig {
            supervisor_enabled: true,
            ..Default::default()
        })
        .expect("serialize");
        let restored: MultiAgentConfig = serde_json::from_str(&json).expect("deserialize");
        assert!(restored.supervisor_enabled, "an explicit opt-in must survive the round trip");

        let legacy = r#"{"spend_cap_multiplier":3.0,"default_enabled":false}"#;
        let parsed: MultiAgentConfig = serde_json::from_str(legacy).expect("deserialize");
        assert!(
            !parsed.supervisor_enabled,
            "legacy config without the key stays on the coordinator"
        );
    }

    #[test]
    fn plan_binding_source_defaults_to_whiteboard_and_round_trips_legacy() {
        // ADR-60 D7: the whiteboard is the default source of truth for an
        // approved plan's Execute state; `legacy` is the explicit migration
        // escape hatch and must survive a round trip byte-for-byte.
        let cfg = MultiAgentConfig::default();
        assert_eq!(
            cfg.plan_binding_source,
            PlanBindingSource::Whiteboard,
            "D7 is gated by plan_binding_source alone; whiteboard is a safe default \
             independent of supervisor_enabled",
        );

        let json = serde_json::to_string(&MultiAgentConfig {
            plan_binding_source: PlanBindingSource::Legacy,
            ..Default::default()
        })
        .expect("serialize");
        let restored: MultiAgentConfig = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(
            restored.plan_binding_source,
            PlanBindingSource::Legacy,
            "an explicit legacy opt-out must survive the round trip"
        );

        // Kebab-case on the wire.
        let wire = serde_json::to_value(PlanBindingSource::Legacy).expect("kind serializes");
        assert_eq!(wire, serde_json::json!("legacy"));

        let legacy = r#"{"spend_cap_multiplier":3.0,"default_enabled":false}"#;
        let parsed: MultiAgentConfig = serde_json::from_str(legacy).expect("deserialize");
        assert_eq!(
            parsed.plan_binding_source,
            PlanBindingSource::Whiteboard,
            "a config that never carried the key defaults to the D7 source of truth"
        );
    }

    #[test]
    fn app_config_carries_retry_field_with_defaults() {
        // Older config files without a [retry] section must still load, and the
        // field must fall back to RetryConfig::default().
        let cfg = AppConfig::default();
        assert_eq!(cfg.retry, RetryConfig::default());
    }

    #[test]
    fn ensure_id_repairs_empty_and_is_idempotent() {
        let mut pc = ProviderConfig {
            id: String::new(),
            name: "X".into(),
            provider: "openai".into(),
            model: "gpt-4o".into(),
            api_base: None,
            timeout_seconds: 30,
            keyring_key: "openai/api_key".into(),
            cached_models: Vec::new(),
            cached_models_fetched_at: 0,
            ..ProviderConfig::default()
        };
        assert!(pc.ensure_id());
        assert!(pc.id.starts_with("prov_"));
        // Second call is a no-op.
        assert!(!pc.ensure_id());
        assert!(pc.id.starts_with("prov_"));
    }

    #[test]
    fn repair_ids_fills_empty_and_deduplicates() {
        // Two providers with empty ids and one duplicate id.
        let mut ms = ModelSettings {
            providers: vec![
                ProviderConfig {
                    id: String::new(),
                    name: "A".into(),
                    provider: "openai".into(),
                    model: "gpt-4o".into(),
                    api_base: None,
                    timeout_seconds: 30,
                    keyring_key: "openai/api_key".into(),
                    cached_models: Vec::new(),
                    cached_models_fetched_at: 0,
                    ..ProviderConfig::default()
                },
                ProviderConfig {
                    id: String::new(),
                    name: "B".into(),
                    provider: "anthropic".into(),
                    model: "claude-3-5-sonnet-latest".into(),
                    api_base: None,
                    timeout_seconds: 30,
                    keyring_key: "anthropic/api_key".into(),
                    cached_models: Vec::new(),
                    cached_models_fetched_at: 0,
                    ..ProviderConfig::default()
                },
                ProviderConfig {
                    id: "dup".into(),
                    name: "C".into(),
                    provider: "ollama".into(),
                    model: "llama3".into(),
                    api_base: Some("http://localhost:11434".into()),
                    timeout_seconds: 30,
                    keyring_key: "ollama/api_key".into(),
                    cached_models: Vec::new(),
                    cached_models_fetched_at: 0,
                    ..ProviderConfig::default()
                },
                ProviderConfig {
                    id: "dup".into(),
                    name: "D".into(),
                    provider: "google".into(),
                    model: "gemini-1.5-pro".into(),
                    api_base: None,
                    timeout_seconds: 30,
                    keyring_key: "google/api_key".into(),
                    cached_models: Vec::new(),
                    cached_models_fetched_at: 0,
                    ..ProviderConfig::default()
                },
            ],
            ..Default::default()
        };

        assert!(ms.repair_ids());

        // All ids are now non-empty and unique.
        let ids: Vec<String> = ms.providers.iter().map(|p| p.id.clone()).collect();
        assert_eq!(ids.len(), 4);
        let unique: std::collections::HashSet<String> = ids.iter().cloned().collect();
        assert_eq!(unique.len(), 4, "ids must be unique after repair");
        assert!(ids.iter().all(|id| !id.is_empty()));

        // Idempotent: a second call makes no change.
        assert!(!ms.repair_ids());
    }

    #[test]
    fn repair_ids_keeps_existing_unique_ids() {
        let mut ms = ModelSettings {
            providers: vec![ProviderConfig {
                id: "keep-me".into(),
                name: "A".into(),
                provider: "openai".into(),
                model: "gpt-4o".into(),
                api_base: None,
                timeout_seconds: 30,
                keyring_key: "openai/api_key".into(),
                cached_models: Vec::new(),
                cached_models_fetched_at: 0,
                ..ProviderConfig::default()
            }],
            ..Default::default()
        };
        assert!(!ms.repair_ids());
        assert_eq!(ms.providers[0].id, "keep-me");
    }

    // ------------------------------------------------------------------
    // ProviderConfig::record_discovered_models — no-clobber contract
    // ------------------------------------------------------------------

    /// A fixed, long-past fetch stamp so "unchanged" assertions are exact
    /// rather than racing the wall clock.
    const SEED_FETCHED_AT: i64 = 1_700_000_000;

    /// A provider seeded with a discovery cache (already normalized) and a
    /// fixed fetch stamp. An empty seed starts at `0`, i.e. "never fetched".
    fn provider_with_cached_models(models: &[&str]) -> ProviderConfig {
        ProviderConfig {
            id: "prov_1".into(),
            name: "OpenAI".into(),
            provider: "openai".into(),
            model: "gpt-4o".into(),
            api_base: None,
            timeout_seconds: 30,
            keyring_key: "openai/api_key".into(),
            cached_models: models.iter().map(|m| (*m).to_string()).collect(),
            cached_models_fetched_at: if models.is_empty() { 0 } else { SEED_FETCHED_AT },
            ..ProviderConfig::default()
        }
    }

    /// One captured WARN event: its rendered message plus its fields.
    #[derive(Clone, Debug, Default)]
    struct CapturedWarn {
        message: String,
        fields: Vec<(String, String)>,
    }

    impl CapturedWarn {
        fn field(&self, name: &str) -> Option<&str> {
            self.fields.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
        }
    }

    impl tracing::field::Visit for CapturedWarn {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            let rendered = format!("{value:?}");
            if field.name() == "message" {
                // `fmt::Arguments` (the usual message carrier) renders
                // verbatim; a `&str`-backed debug value arrives quoted, so
                // strip the quotes to keep assertions readable.
                self.message = rendered.trim_matches('"').to_string();
            } else {
                self.fields.push((field.name().to_string(), rendered));
            }
        }

        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            if field.name() == "message" {
                self.message = value.to_string();
            } else {
                self.fields.push((field.name().to_string(), value.to_string()));
            }
        }

        fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
            self.fields.push((field.name().to_string(), value.to_string()));
        }

        fn record_i64(&mut self, field: &tracing::field::Field, value: i64) {
            self.fields.push((field.name().to_string(), value.to_string()));
        }
    }

    /// Minimal `tracing::Subscriber` collecting WARN events while a closure
    /// runs under `tracing::subscriber::with_default`, so the no-clobber
    /// warning can be asserted without pulling `tracing-subscriber` into
    /// dev-dependencies (workspace precedent: `concerto-providers`
    /// `openai::tests::WarnSink`).
    #[derive(Clone, Default)]
    struct WarnSink {
        warns: std::sync::Arc<std::sync::Mutex<Vec<CapturedWarn>>>,
    }

    impl WarnSink {
        fn warns(&self) -> Vec<CapturedWarn> {
            self.warns.lock().expect("warn capture mutex poisoned").clone()
        }
    }

    impl tracing::Subscriber for WarnSink {
        fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::Id {
            static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            tracing::Id::from_u64(NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
        }

        fn record(&self, _span: &tracing::Id, _values: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _span: &tracing::Id, _follows: &tracing::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            if event.metadata().level() != &tracing::Level::WARN {
                return;
            }
            let mut captured = CapturedWarn::default();
            event.record(&mut captured);
            self.warns.lock().expect("warn capture mutex poisoned").push(captured);
        }

        fn enter(&self, _span: &tracing::Id) {}

        fn exit(&self, _span: &tracing::Id) {}
    }

    #[test]
    fn record_discovered_models_normalizes_and_stamps() {
        let mut pc = provider_with_cached_models(&["legacy-model"]);
        // Duplicate + different casing + whitespace should be trimmed/deduped
        // and sorted, replacing whatever was cached, and the fetch time moves
        // off the seeded stamp.
        let outcome = pc.record_discovered_models(vec![
            " gpt-4o ".into(),
            "GPT-4O".into(),
            "gpt-4o-mini".into(),
            "".into(),
            "gpt-4o".into(),
        ]);
        assert_eq!(outcome, DiscoveryOutcome::Updated, "a non-empty result updates the cache");
        assert_eq!(pc.cached_models, vec!["gpt-4o", "gpt-4o-mini"]);
        assert!(
            pc.cached_models_fetched_at > SEED_FETCHED_AT,
            "a non-empty result must stamp a fresh fetch time"
        );
        assert_eq!(pc.cached_model_count(), 2);
        assert!(pc.cached_models_age().is_some());
    }

    /// Advertised tool-calling capability survives discovery into the config
    /// cache, keyed by the normalized model id, and a model that advertised
    /// nothing resolves to `None` (the optimistic default applies downstream).
    #[test]
    fn record_discovered_models_preserves_advertised_capability() {
        let mut pc = provider_with_cached_models(&[]);
        let mut supports = ModelInfo::from_id("gpt-4o");
        supports.supports_tool_calling = Some(true);
        let mut no_tools = ModelInfo::from_id("muse-v2");
        no_tools.supports_tool_calling = Some(false);
        let silent = ModelInfo::from_id("plain-model");

        let outcome = pc.record_discovered_models(vec![supports, no_tools, silent]);
        assert_eq!(outcome, DiscoveryOutcome::Updated);
        assert_eq!(pc.cached_models, vec!["gpt-4o", "muse-v2", "plain-model"]);
        assert_eq!(pc.advertised_tool_support_for("gpt-4o"), Some(true));
        assert_eq!(pc.advertised_tool_support_for("muse-v2"), Some(false));
        assert_eq!(
            pc.advertised_tool_support_for("plain-model"),
            None,
            "a model with no advertised flag stays unspecified"
        );
        // The lookup trims, matching the stored normalized id.
        assert_eq!(pc.advertised_tool_support_for("  gpt-4o  "), Some(true));
    }

    /// The no-clobber contract covers capability metadata too: an ignored
    /// empty refresh keeps the previous capability map alongside the catalog.
    #[test]
    fn record_discovered_models_empty_result_keeps_capability_metadata() {
        let mut pc = provider_with_cached_models(&["gpt-4o"]);
        pc.cached_model_tool_support.insert("gpt-4o".to_string(), true);

        // This empty-input + non-empty-cache path evaluates the same `warn!`
        // callsite the capturing tests assert on. tracing's callsite-interest
        // cache is process-global: an unsubscribed emit here can land between
        // a capturing test's scope-enter rebuild and its own emit, caching
        // `Never` and silently dropping that event. Draining this emit
        // through a WarnSink keeps the callsite evaluated under a subscriber;
        // the warn itself is not asserted, only tolerated.
        let subscriber = WarnSink::default();
        let outcome = tracing::subscriber::with_default(subscriber, || {
            pc.record_discovered_models(Vec::new())
        });

        assert_eq!(outcome, DiscoveryOutcome::EmptyIgnored);
        assert_eq!(pc.cached_models, vec!["gpt-4o"]);
        assert_eq!(pc.advertised_tool_support_for("gpt-4o"), Some(true));
    }

    /// The regression behind the bug: an empty refresh must not erase a good
    /// catalog or stamp a time that makes the empty state look freshly fetched.
    /// It must also say so, loudly, naming the provider and the retained count.
    #[test]
    fn record_discovered_models_empty_result_keeps_cache_and_warns() {
        let mut pc = provider_with_cached_models(&["gpt-4o", "gpt-4o-mini"]);
        let subscriber = WarnSink::default();
        let sink = subscriber.clone();

        let outcome = tracing::subscriber::with_default(subscriber, || {
            pc.record_discovered_models(Vec::new())
        });

        assert_eq!(outcome, DiscoveryOutcome::EmptyIgnored);
        assert_eq!(
            pc.cached_models,
            vec!["gpt-4o", "gpt-4o-mini"],
            "an empty result must not clobber a non-empty cache"
        );
        assert_eq!(
            pc.cached_models_fetched_at, SEED_FETCHED_AT,
            "an ignored empty result must not advance the fetch time"
        );

        let warns = sink.warns();
        assert_eq!(warns.len(), 1, "the ignored empty result must be visible, not silent");
        let warn = &warns[0];
        assert!(
            warn.message.contains("keeping the previously cached model list"),
            "the warning must say the previous cache was kept: {}",
            warn.message
        );
        assert_eq!(warn.field("provider_id"), Some("prov_1"), "the warning must name the provider");
        assert_eq!(warn.field("retained"), Some("2"), "the warning must name the retained count");
    }

    /// Nothing is being protected when the cache is already empty, so an empty
    /// result is still a real update and still records the fetch time.
    #[test]
    fn record_discovered_models_empty_result_into_empty_cache_is_recorded() {
        let mut pc = provider_with_cached_models(&[]);

        let outcome = pc.record_discovered_models(Vec::new());

        assert_eq!(outcome, DiscoveryOutcome::Updated);
        assert!(pc.cached_models.is_empty());
        assert!(
            pc.cached_models_fetched_at > 0,
            "an empty cache with an empty result must still stamp the time"
        );
    }

    /// `["   ", "\t"]` is what a blank-only catalog normalizes to, so it must
    /// take the same path as a truly empty list rather than overwriting a good
    /// cache with `[]`.
    #[test]
    fn record_discovered_models_whitespace_only_result_is_treated_as_empty() {
        let mut pc = provider_with_cached_models(&["gpt-4o"]);
        let subscriber = WarnSink::default();
        let sink = subscriber.clone();

        let outcome = tracing::subscriber::with_default(subscriber, || {
            pc.record_discovered_models(vec!["   ".into(), "\t".into(), "\n".into(), " ".into()])
        });

        assert_eq!(outcome, DiscoveryOutcome::EmptyIgnored);
        assert_eq!(pc.cached_models, vec!["gpt-4o"], "a blank-only result is an empty result");
        assert_eq!(pc.cached_models_fetched_at, SEED_FETCHED_AT);
        assert_eq!(sink.warns().len(), 1, "a blank-only result must warn like an empty one");
    }

    #[test]
    fn provider_config_extra_models_and_reasoning_echo_round_trip() {
        // New fields are additive (`serde(default)`): a provider block written
        // before they existed must still load with the new fields at their
        // defaults (backward compatibility).
        let legacy = toml::from_str::<ProviderConfig>(
            "id = \"outdated\"\nprovider = \"openai\"\nmodel = \"gpt-4o\"\n\
             timeout_seconds = 30\nkeyring_key = \"openai/api_key\"\n",
        )
        .unwrap();
        assert!(legacy.extra_models.is_empty(), "legacy provider must default to no extra models");
        assert_eq!(legacy.reasoning_echo, None, "legacy provider must default to unset echo");

        // Explicit values survive a round trip unchanged. `reasoning_echo` is
        // stored as a raw string; the factory leniently parses it at build time.
        let pc = ProviderConfig {
            id: "gateway".into(),
            provider: "openai".into(),
            model: "primary".into(),
            extra_models: vec!["extra-a".into(), "extra-b".into()],
            reasoning_echo: Some("always".into()),
            ..ProviderConfig::default()
        };
        let encoded = toml::to_string(&pc).unwrap();
        assert!(encoded.contains("extra_models"), "unexpected encoding: {encoded}");
        assert!(encoded.contains("reasoning_echo"), "unexpected encoding: {encoded}");
        let decoded: ProviderConfig = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded.extra_models, vec!["extra-a", "extra-b"]);
        assert_eq!(decoded.reasoning_echo.as_deref(), Some("always"));

        // An unknown `reasoning_echo` value is preserved as raw config data so
        // the factory can warn and fall back — never a hard parse failure.
        let lenient: ProviderConfig =
            toml::from_str(&encoded.replace("\"always\"", "\"sometimes\"")).unwrap();
        assert_eq!(lenient.reasoning_echo.as_deref(), Some("sometimes"));
    }

    #[test]
    fn provider_config_tool_schema_mode_round_trip() {
        // Legacy provider block without the field must load with the dial
        // unset (additive `serde(default)`, backward compatible).
        let legacy = toml::from_str::<ProviderConfig>(
            "id = \"outdated\"\nprovider = \"openrouter\"\nmodel = \"mimo-v2.5-free\"\n\
             timeout_seconds = 30\nkeyring_key = \"openrouter/api_key\"\n",
        )
        .unwrap();
        assert_eq!(
            legacy.tool_schema_mode, None,
            "legacy provider must default to unset tool_schema_mode"
        );

        // Explicit values survive a round trip unchanged. Like
        // `reasoning_echo`, the dial is stored as a raw string and leniently
        // parsed at provider-build time.
        let pc = ProviderConfig {
            id: "gateway".into(),
            provider: "openrouter".into(),
            model: "mimo-v2.5-free".into(),
            tool_schema_mode: Some("loose".into()),
            ..ProviderConfig::default()
        };
        let encoded = toml::to_string(&pc).unwrap();
        assert!(encoded.contains("tool_schema_mode"), "unexpected encoding: {encoded}");
        let decoded: ProviderConfig = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded.tool_schema_mode.as_deref(), Some("loose"));

        // An unknown value is preserved as raw config data so the factory can
        // warn and fall back — never a hard parse failure.
        let lenient: ProviderConfig =
            toml::from_str(&encoded.replace("\"loose\"", "\"sometimes\"")).unwrap();
        assert_eq!(lenient.tool_schema_mode.as_deref(), Some("sometimes"));
    }

    #[test]
    fn parse_tool_schema_mode_dial() {
        // Unset, empty, and unknown values all resolve to Auto (lenient,
        // forward-compatible parsing).
        assert_eq!(parse_tool_schema_mode(None), ToolSchemaMode::Auto);
        assert_eq!(parse_tool_schema_mode(Some("")), ToolSchemaMode::Auto);
        assert_eq!(parse_tool_schema_mode(Some("   ")), ToolSchemaMode::Auto);
        assert_eq!(parse_tool_schema_mode(Some("sometimes")), ToolSchemaMode::Auto);

        // Known values parse case-insensitively and tolerate whitespace.
        assert_eq!(parse_tool_schema_mode(Some("auto")), ToolSchemaMode::Auto);
        assert_eq!(parse_tool_schema_mode(Some("AUTO")), ToolSchemaMode::Auto);
        assert_eq!(parse_tool_schema_mode(Some("strict")), ToolSchemaMode::Strict);
        assert_eq!(parse_tool_schema_mode(Some("Strict")), ToolSchemaMode::Strict);
        assert_eq!(parse_tool_schema_mode(Some("loose")), ToolSchemaMode::Loose);
        assert_eq!(parse_tool_schema_mode(Some(" loose ")), ToolSchemaMode::Loose);
    }

    #[test]
    fn provider_config_cache_breakpoints_round_trip() {
        // Legacy provider block without the field must load with breakpoints
        // off (additive `serde(default)`, backward compatible).
        let legacy = toml::from_str::<ProviderConfig>(
            "id = \"outdated\"\nprovider = \"anthropic\"\nmodel = \"claude-sonnet-4\"\n\
             timeout_seconds = 30\nkeyring_key = \"anthropic/api_key\"\n",
        )
        .unwrap();
        assert!(!legacy.cache_breakpoints, "legacy provider must default cache breakpoints off");

        // Explicit true and false survive a round trip unchanged.
        for (enabled, rendered) in
            [(true, "cache_breakpoints = true"), (false, "cache_breakpoints = false")]
        {
            let pc = ProviderConfig { cache_breakpoints: enabled, ..ProviderConfig::default() };
            let encoded = toml::to_string(&pc).unwrap();
            assert!(encoded.contains(rendered), "unexpected encoding: {encoded}");
            let decoded: ProviderConfig = toml::from_str(&encoded).unwrap();
            assert_eq!(decoded.cache_breakpoints, enabled);
        }

        // Parsing an explicitly-true provider block sets the flag.
        let explicit = toml::from_str::<ProviderConfig>(
            "id = \"anth\"\nprovider = \"anthropic\"\nmodel = \"claude-sonnet-4\"\n\
             timeout_seconds = 30\nkeyring_key = \"anthropic/api_key\"\n\
             cache_breakpoints = true\n",
        )
        .unwrap();
        assert!(explicit.cache_breakpoints);
    }

    #[test]
    fn context_config_cache_stable_prefix_round_trip() {
        // Legacy `[context]` section without the knob loads with it unset
        // (additive `serde(default)`; None = existing behavior). This is the
        // ADR-048 gap knob and must never change what an old section means.
        let legacy = toml::from_str::<ContextConfig>("trigger_tokens = 8000\n").unwrap();
        assert_eq!(legacy.cache_stable_prefix, None, "unset knob stays None");

        // Explicit true and false survive a TOML round trip unchanged.
        for enabled in [true, false] {
            let config =
                ContextConfig { cache_stable_prefix: Some(enabled), ..ContextConfig::default() };
            let encoded = toml::to_string(&config).unwrap();
            assert!(
                encoded.contains(&format!("cache_stable_prefix = {enabled}")),
                "unexpected encoding: {encoded}"
            );
            let decoded: ContextConfig = toml::from_str(&encoded).unwrap();
            assert_eq!(decoded.cache_stable_prefix, Some(enabled));
            assert_eq!(
                toml::to_string(&decoded).unwrap(),
                encoded,
                "round trip is byte-stable for enabled={enabled}"
            );
        }

        // Parsing an explicitly-true section sets the knob.
        let explicit = toml::from_str::<ContextConfig>(
            "trigger_tokens = 8000\nretain_user_turns = 2\nminimum_user_turns = 4\n\
             cache_stable_prefix = true\n",
        )
        .unwrap();
        assert_eq!(explicit.cache_stable_prefix, Some(true));
    }

    // ------------------------------------------------------------------
    // humanize_duration
    // ------------------------------------------------------------------

    #[test]
    fn humanize_duration_seconds_returns_just_now() {
        assert_eq!(humanize_duration(0), "just now");
        assert_eq!(humanize_duration(29), "just now");
    }

    #[test]
    fn humanize_duration_minutes_returns_min_ago() {
        assert_eq!(humanize_duration(30), "0 min ago");
        assert_eq!(humanize_duration(60), "1 min ago");
        assert_eq!(humanize_duration(3599), "59 min ago");
    }

    #[test]
    fn humanize_duration_hours_returns_hr_ago() {
        assert_eq!(humanize_duration(3600), "1 hr ago");
        assert_eq!(humanize_duration(7200), "2 hr ago");
        assert_eq!(humanize_duration(86399), "23 hr ago");
    }

    #[test]
    fn humanize_duration_days_returns_d_ago() {
        assert_eq!(humanize_duration(86400), "1 d ago");
        assert_eq!(humanize_duration(172800), "2 d ago");
    }

    // ------------------------------------------------------------------
    // normalize_model_list
    // ------------------------------------------------------------------

    #[test]
    fn normalize_model_list_handles_empty_and_whitespace() {
        let result = normalize_model_list(vec![]);
        assert!(result.is_empty());

        let result = normalize_model_list(vec!["   ".into(), "".into()]);
        assert!(result.is_empty());
    }

    // ------------------------------------------------------------------
    // MemoryConfig validation
    // ------------------------------------------------------------------

    #[test]
    fn memory_config_validate_accepts_ttl_of_one_and_max() {
        let cfg = MemoryConfig { ttl_days: 1, ..Default::default() };
        assert!(cfg.validate().is_ok());

        let cfg = MemoryConfig { ttl_days: 365, ..Default::default() };
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn memory_config_validate_rejects_ttl_out_of_range() {
        let cfg = MemoryConfig { ttl_days: 0, ..Default::default() };
        assert!(cfg.validate().is_err());

        let cfg = MemoryConfig { ttl_days: 366, ..Default::default() };
        assert!(cfg.validate().is_err());
    }

    /// ADR-69 slice 2 defaults: both cascade knobs are `None` by default, which
    /// at runtime means "link store default cap" and "90-day decay floor".
    #[test]
    fn memory_config_slice2_defaults_are_none() {
        let cfg = MemoryConfig::default();
        assert_eq!(cfg.max_out_degree, None);
        assert_eq!(cfg.cascade_decay_days, None);
    }

    #[test]
    fn memory_config_validate_accepts_slice2_boundaries() {
        let cfg = MemoryConfig {
            max_out_degree: Some(1),
            cascade_decay_days: Some(0),
            ..Default::default()
        };
        assert!(cfg.validate().is_ok(), "cap 1 and decay-disabled (0) are valid");

        let cfg = MemoryConfig { cascade_decay_days: Some(365), ..Default::default() };
        assert!(cfg.validate().is_ok(), "decay window at the 365-day ceiling is valid");
    }

    #[test]
    fn memory_config_validate_rejects_slice2_out_of_range() {
        let cfg = MemoryConfig { max_out_degree: Some(0), ..Default::default() };
        assert!(cfg.validate().is_err(), "a zero cap would disable link writing");

        let cfg = MemoryConfig { cascade_decay_days: Some(366), ..Default::default() };
        assert!(cfg.validate().is_err(), "decay window above 365 days is invalid");
    }

    // ADR-70 — [project_context] defaults and resolution helpers.
    #[test]
    fn project_context_defaults_are_opt_in() {
        let cfg = ProjectContextConfig::default();
        assert!(!cfg.enabled, "ADR-70: injected into every prompt, so opt-in only");
        assert_eq!(cfg.global_path, None);
        assert_eq!(cfg.max_bytes, None);
        assert!(!cfg.auto_update_agents_md);
        assert_eq!(cfg.update_frequency, 1);
        assert_eq!(cfg.nudge_frequency(), None, "disabled feature never nudges");
    }

    #[test]
    fn project_context_nudge_frequency_gates_on_enabled_and_opt_in() {
        let base = ProjectContextConfig { enabled: true, ..Default::default() };
        assert_eq!(base.nudge_frequency(), None, "enabled alone does not nudge");

        let on = ProjectContextConfig {
            enabled: true,
            auto_update_agents_md: true,
            update_frequency: 5,
            ..Default::default()
        };
        assert_eq!(on.nudge_frequency(), Some(5));

        let zero = ProjectContextConfig {
            enabled: true,
            auto_update_agents_md: true,
            update_frequency: 0,
            ..Default::default()
        };
        assert_eq!(zero.nudge_frequency(), None, "zero cadence disables the nudge");
    }

    #[test]
    fn project_context_resolves_global_path_fallback() {
        let temp = tempfile::tempdir().unwrap();
        let absolute = temp.path().join("custom-AGENTS.md");
        let cfg = ProjectContextConfig {
            global_path: Some(absolute.to_string_lossy().into_owned()),
            ..Default::default()
        };
        assert_eq!(cfg.resolved_global_path(), Some(absolute));
        cfg.validate().unwrap();
        let home = ProjectContextConfig {
            global_path: Some("~/rules/AGENTS.md".into()),
            ..Default::default()
        };
        assert_eq!(
            home.resolved_global_path(),
            dirs::home_dir().map(|path| path.join("rules/AGENTS.md"))
        );
        for relative in ["", "AGENTS.md", "./AGENTS.md", "../outside", "~user/file", "~/a\nb"] {
            let cfg =
                ProjectContextConfig { global_path: Some(relative.into()), ..Default::default() };
            assert!(cfg.resolved_global_path().is_none());
            assert!(cfg.validate().is_err());
        }

        // Unset resolves through the OS config directory, exactly like the
        // schema's own helper (so the assertion is platform-neutral).
        let defaulted = ProjectContextConfig::default();
        assert_eq!(
            defaulted.resolved_global_path(),
            default_global_agents_path(),
            "resolved_global_path must fall back to the platform default"
        );
    }

    #[test]
    fn project_context_parses_from_toml() {
        let parsed: ProjectContextConfig = toml::from_str(
            "enabled = true\n\
             global_path = \"/x/AGENTS.md\"\n\
             max_bytes = 1000\n\
             auto_update_agents_md = true\n\
             update_frequency = 3",
        )
        .expect("must parse");
        assert!(parsed.enabled);
        assert_eq!(parsed.max_bytes, Some(1000));
        assert!(parsed.auto_update_agents_md);
        assert_eq!(parsed.update_frequency, 3);

        // Absent keys default (ADR-70: additive serde-default section).
        let parsed: ProjectContextConfig = toml::from_str("").expect("must parse");
        assert_eq!(parsed, ProjectContextConfig::default());
    }

    #[test]
    fn project_context_validate_rejects_zero_cadence_and_zero_budget() {
        let zero_cadence = ProjectContextConfig {
            enabled: true,
            auto_update_agents_md: true,
            update_frequency: 0,
            ..Default::default()
        };
        assert!(
            zero_cadence.validate().is_err(),
            "update_frequency=0 must be rejected at load time"
        );

        let zero_budget =
            ProjectContextConfig { enabled: true, max_bytes: Some(0), ..Default::default() };
        assert!(zero_budget.validate().is_err(), "max_bytes=0 must be rejected at load time");
        for (max_bytes, valid) in [
            (1, true),
            (ProjectContextConfig::MAX_BYTES, true),
            (ProjectContextConfig::MAX_BYTES + 1, false),
        ] {
            let config = ProjectContextConfig { max_bytes: Some(max_bytes), ..Default::default() };
            assert_eq!(config.validate().is_ok(), valid);
        }

        // Defaults (and the opt-in defaults) validate clean.
        assert!(ProjectContextConfig::default().validate().is_ok());
        let on = ProjectContextConfig {
            enabled: true,
            auto_update_agents_md: true,
            update_frequency: 1,
            ..Default::default()
        };
        assert!(on.validate().is_ok());
    }

    #[test]
    fn memory_config_parses_slice2_fields_from_toml() {
        let parsed: MemoryConfig =
            toml::from_str("max_out_degree = 16\ncascade_decay_days = 45").expect("must parse");
        assert_eq!(parsed.max_out_degree, Some(16));
        assert_eq!(parsed.cascade_decay_days, Some(45));

        // Absent keys default to None (serde(default)).
        let parsed: MemoryConfig = toml::from_str("").expect("must parse");
        assert_eq!(parsed.max_out_degree, None);
        assert_eq!(parsed.cascade_decay_days, None);
    }

    // ------------------------------------------------------------------
    // SkillsConfig / McpConfig defaults and validation
    // ------------------------------------------------------------------

    #[test]
    fn skills_config_defaults() {
        let skills = SkillsConfig::default();
        assert!(!skills.enabled, "skills default off per ADR-43 decision 5");
        assert_eq!(
            skills.search_paths,
            skills_search_paths_for(dirs::data_dir().as_deref(), dirs::home_dir().as_deref()),
            "search paths must resolve the platform data dir + project-local + legacy fallback"
        );
        assert!(skills.auto_load);
        assert_eq!(skills.enabled_ids, None);
        assert_eq!(skills.max_chars, None, "max_chars defaults to None (orchestrator budget)");
    }

    #[test]
    fn skills_search_paths_for_resolves_platform_shapes() {
        // Default Unix XDG layout: data dir == home/.local/share, so the
        // legacy literal collapses and is not scanned twice.
        let unix_data = std::path::Path::new("/home/alice/.local/share");
        let unix =
            skills_search_paths_for(Some(unix_data), Some(std::path::Path::new("/home/alice")));
        assert_eq!(
            unix,
            vec![
                unix_data.join("concerto").join("skills").to_string_lossy().into_owned(),
                "./.concerto/skills".to_string(),
            ]
        );

        // Windows: `%APPDATA%` is outside the legacy `~/.local/share` tree, so
        // the legacy fallback *would* be eligible — but on this host that
        // directory does not exist, so the existence gate prunes it (no wasted
        // scan, no spurious "missing search path" warning). Backslashes are
        // treated as ordinary characters by `Path::join` on non-Windows test
        // runners, so the primary is derived from the passed data dir.
        let windows_data = std::path::Path::new("C:\\Users\\alice\\AppData\\Roaming");
        let windows = skills_search_paths_for(
            Some(windows_data),
            Some(std::path::Path::new("C:\\Users\\alice")),
        );
        assert_eq!(
            windows,
            vec![
                windows_data.join("concerto").join("skills").to_string_lossy().into_owned(),
                "./.concerto/skills".to_string(),
            ]
        );

        // A custom XDG_DATA_HOME would also normally keep the legacy fallback
        // (different tree), but the directory does not exist here either, so
        // the existence gate drops it.
        let custom_data = std::path::Path::new("/srv/data");
        let custom =
            skills_search_paths_for(Some(custom_data), Some(std::path::Path::new("/home/alice")));
        assert_eq!(
            custom,
            vec![
                custom_data.join("concerto").join("skills").to_string_lossy().into_owned(),
                "./.concerto/skills".to_string(),
            ]
        );

        // No resolvable data dir degrades to the project-local location only.
        assert_eq!(
            skills_search_paths_for(None, Some(std::path::Path::new("/home/alice"))),
            vec!["./.concerto/skills".to_string()]
        );
    }

    #[test]
    fn skills_search_paths_keep_legacy_only_when_directory_exists() {
        let temp = tempfile::tempdir().expect("tempdir must succeed");
        let home = temp.path();
        let legacy = home.join(".local/share/concerto/skills");
        std::fs::create_dir_all(&legacy).expect("create legacy pack dir");

        // Custom-but-existing XDG data dir: legacy differs from the primary
        // *and* the directory exists, so the literal is retained.
        let custom_data = std::path::Path::new("/srv/data");
        let custom = skills_search_paths_for(Some(custom_data), Some(home));
        assert_eq!(
            custom,
            vec![
                custom_data.join("concerto").join("skills").to_string_lossy().into_owned(),
                "./.concerto/skills".to_string(),
                "~/.local/share/concerto/skills".to_string(),
            ]
        );

        // Default Unix XDG layout (data dir == home/.local/share): the legacy
        // literal is the *same* directory as the primary, so it is dropped even
        // when the directory exists, keeping a single scan of the tree.
        let unix_data = home.join(".local/share");
        let unix = skills_search_paths_for(Some(&unix_data), Some(home));
        assert_eq!(
            unix,
            vec![
                unix_data.join("concerto").join("skills").to_string_lossy().into_owned(),
                "./.concerto/skills".to_string(),
            ]
        );
    }

    #[test]
    fn skills_config_serde_defaults_when_fields_missing() {
        let parsed: SkillsConfig =
            toml::from_str("search_paths = [\"./custom-skills\"]").expect("must parse");
        assert!(!parsed.enabled, "missing enabled must default to false (ADR-43 decision 5)");
        assert!(parsed.auto_load, "missing auto_load must default to true");
        assert_eq!(parsed.search_paths, vec!["./custom-skills".to_string()]);
        assert_eq!(parsed.enabled_ids, None);
        assert_eq!(parsed.max_chars, None, "absent max_chars must deserialize to None");
    }

    #[test]
    fn skills_config_parses_max_chars() {
        let parsed: SkillsConfig =
            toml::from_str("enabled = true\nmax_chars = 2048").expect("must parse");
        assert!(parsed.enabled);
        assert_eq!(parsed.max_chars, Some(2048));
    }

    #[test]
    fn mcp_config_defaults() {
        let mcp = McpConfig::default();
        assert!(!mcp.enabled, "mcp defaults to disabled (ADR-43 §6)");
        assert!(mcp.servers.is_empty());
    }

    #[test]
    fn mcp_config_validate_accepts_valid_server_ids() {
        let cfg = McpConfig {
            enabled: true,
            servers: vec![McpServerConfig {
                id: "filesystem".into(),
                command: "npx".into(),
                args: Vec::new(),
                env: None,
                enabled: true,
                timeout_secs: None,
            }],
        };
        assert!(cfg.validate().is_ok());
        assert!(McpConfig::default().validate().is_ok());
    }

    #[test]
    fn mcp_config_validate_rejects_colon_in_server_id() {
        let cfg = McpConfig {
            enabled: true,
            servers: vec![McpServerConfig {
                id: "bad:id".into(),
                command: "npx".into(),
                args: Vec::new(),
                env: None,
                enabled: true,
                timeout_secs: None,
            }],
        };
        let err = cfg.validate().unwrap_err();
        assert!(
            format!("{err}").contains("must not contain ':'"),
            "expected colon rejection, got: {err}"
        );
    }

    #[test]
    fn mcp_config_validate_rejects_empty_server_id() {
        let cfg = McpConfig {
            enabled: true,
            servers: vec![McpServerConfig {
                id: String::new(),
                command: "npx".into(),
                args: Vec::new(),
                env: None,
                enabled: true,
                timeout_secs: None,
            }],
        };
        let err = cfg.validate().unwrap_err();
        assert!(
            format!("{err}").contains("must be non-empty"),
            "expected empty-id rejection, got: {err}"
        );
    }

    #[test]
    fn mcp_config_validate_rejects_duplicate_server_ids() {
        let server = McpServerConfig {
            id: "github".into(),
            command: "npx".into(),
            args: Vec::new(),
            env: None,
            enabled: true,
            timeout_secs: None,
        };
        let cfg = McpConfig { enabled: true, servers: vec![server.clone(), server] };
        let err = cfg.validate().unwrap_err();
        let text = format!("{err}");
        assert!(
            text.contains("duplicated") && text.contains("github"),
            "expected duplicate-id rejection naming both ids, got: {text}"
        );
    }

    #[test]
    fn mcp_config_validate_accepts_distinct_server_ids() {
        let cfg = McpConfig {
            enabled: true,
            servers: vec![
                McpServerConfig {
                    id: "github".into(),
                    command: "npx".into(),
                    args: Vec::new(),
                    env: None,
                    enabled: true,
                    timeout_secs: None,
                },
                McpServerConfig {
                    id: "filesystem".into(),
                    command: "npx".into(),
                    args: Vec::new(),
                    env: None,
                    enabled: true,
                    timeout_secs: None,
                },
            ],
        };
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn tool_name_prefix_condition_parses_and_maps() {
        let definition = ConditionDef::ToolNamePrefix { tool_name_prefix: "mcp:github:".into() };
        assert_eq!(
            definition.to_condition(),
            concerto_core::types::Condition::ToolNamePrefix("mcp:github:".into())
        );

        // Round trip through TOML (the untagged mirror must stay parseable).
        let encoded = toml::to_string(&definition).unwrap();
        let decoded: ConditionDef = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded, definition);

        // And a full policy rule parses from TOML text end to end.
        let rule_text = r#"
            schema_version = 5
            [[policy.rules]]
            action = "auto_deny"
            condition = { tool_name_prefix = "mcp:" }
        "#;
        let config: AppConfig = toml::from_str(rule_text).unwrap();
        let rules = config.policy.as_ref().expect("policy section parsed").to_rules();
        assert_eq!(
            rules,
            vec![concerto_core::types::PolicyRule::AutoDeny(
                concerto_core::types::Condition::ToolNamePrefix("mcp:".into())
            )]
        );
    }

    /// Load-time validation and `to_rules` must stay in lockstep: every action
    /// in `POLICY_ACTIONS` still validates AND maps to the same `PolicyRule`
    /// variant it always did (the arm table below is the pinned contract; a
    /// const entry with no matching `to_rules` arm falls through to the
    /// defensive `AutoDeny(Always)` and fails here).
    #[test]
    fn all_valid_policy_actions_map_as_before() {
        use concerto_core::types::{Condition, PolicyRule};

        for action in POLICY_ACTIONS {
            let config = PolicyConfig {
                rules: vec![PolicyRuleDef {
                    action: action.to_string(),
                    condition: ConditionDef::Always { always: true },
                }],
                time_window: None,
                approval_timeout_secs: None,
            };

            assert!(
                config.validate().is_ok(),
                "action '{action}' from POLICY_ACTIONS must pass validation"
            );

            let expected = match action {
                "auto_approve" => PolicyRule::AutoApprove(Condition::Always),
                "auto_deny" => PolicyRule::AutoDeny(Condition::Always),
                "require_approval" => PolicyRule::RequireApproval(Condition::Always),
                "require_managed_tool_approval" => {
                    PolicyRule::RequireManagedToolApproval(Condition::Always)
                }
                "require_toolchain_approval" => {
                    PolicyRule::RequireToolchainApproval(Condition::Always)
                }
                "deny_network_egress" => PolicyRule::DenyNetworkEgress(Condition::Always),
                other => panic!("POLICY_ACTIONS entry '{other}' has no mapping test arm"),
            };

            assert_eq!(
                config.to_rules(),
                vec![expected],
                "action '{action}' must keep its historical PolicyRule mapping"
            );
        }
    }

    // ------------------------------------------------------------------
    // ModelSettings::resolved_default_model (ADR-42/45 tier-1 pin source)
    // ------------------------------------------------------------------

    fn multi_agent_with_default(model: Option<&str>) -> MultiAgentConfig {
        MultiAgentConfig { default_model: model.map(ToOwned::to_owned), ..Default::default() }
    }

    #[test]
    fn resolved_default_model_multi_agent_default_wins() {
        // An explicit multi-agent default wins over the global default.
        let settings = ModelSettings {
            global_default_model: Some("global-default".into()),
            ..Default::default()
        };
        let multi_agent = multi_agent_with_default(Some("agent-default"));
        assert_eq!(
            settings.resolved_default_model(Some(&multi_agent)).as_deref(),
            Some("agent-default"),
            "multi_agent.default_model must win over global_default_model",
        );
    }

    #[test]
    fn resolved_default_model_falls_back_to_global_when_no_multi_agent() {
        // No multi-agent default: the global default fills the tier-1 target so
        // users who only set `model_settings.global_default_model` still get
        // ladder fallback.
        let settings = ModelSettings {
            global_default_model: Some("global-default".into()),
            ..Default::default()
        };
        assert_eq!(
            settings.resolved_default_model(None).as_deref(),
            Some("global-default"),
            "global_default_model must fill the tier-1 pin when no multi_agent default exists",
        );
    }

    #[test]
    fn resolved_default_model_traps_whitespace_as_unset() {
        // Whitespace-only values are treated as unset in both positions:
        // an empty multi-agent default falls through to the global default,
        // and an empty global default leaves nothing resolved.
        let settings = ModelSettings {
            global_default_model: Some("global-default".into()),
            ..Default::default()
        };
        let multi_agent = multi_agent_with_default(Some("   "));
        assert_eq!(
            settings.resolved_default_model(Some(&multi_agent)).as_deref(),
            Some("global-default"),
            "whitespace-only multi_agent.default_model must fall through to the global default",
        );

        let no_global =
            ModelSettings { global_default_model: Some("   ".into()), ..Default::default() };
        assert_eq!(
            no_global.resolved_default_model(None),
            None,
            "whitespace-only global_default_model must resolve to None",
        );
        assert_eq!(
            no_global.resolved_default_model(Some(&multi_agent)),
            None,
            "whitespace-only values in both positions must resolve to None",
        );
    }

    #[test]
    fn resolved_default_model_none_when_neither_is_set() {
        let settings = ModelSettings::default();
        assert_eq!(settings.resolved_default_model(None), None);
        assert_eq!(
            settings.resolved_default_model(Some(&multi_agent_with_default(None))),
            None,
            "an explicitly-None multi_agent default must not resolve anything",
        );
    }

    // ------------------------------------------------------------------
    // DisplayConfig defaults + resolve_reduced_motion precedence
    // (flag > CONCERTO_REDUCED_MOTION env > config > default false)
    // ------------------------------------------------------------------

    /// Serializes the `CONCERTO_REDUCED_MOTION`-mutating tests against each
    /// other (cargo runs tests in parallel threads and env is process-global).
    static REDUCED_MOTION_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn display_defaults_to_full_motion() {
        let config = AppConfig::default();
        assert!(!config.display.reduced_motion);
        assert!(!config.display.scanline_overlay_enabled);
        assert!(config.display.animated_terminal_title);
        assert!(config.display.muted_agents.is_empty());
    }

    #[test]
    fn normalize_muted_agents_trims_lowercases_dedupes() {
        assert_eq!(
            normalize_muted_agents(vec![
                " Reviewer ".into(),
                "reviewer".into(),
                "CODER".into(),
                "  ".into(),
                String::new(),
                "coder".into(),
            ]),
            vec!["reviewer".to_string(), "coder".to_string()]
        );
        assert!(normalize_muted_agents(Vec::new()).is_empty());
    }

    #[test]
    fn display_muted_agents_survives_toml_round_trip() {
        let mut config = AppConfig::default();
        config.display.muted_agents = vec!["reviewer".into()];
        let toml_str = toml::to_string(&config).expect("config serializes");
        let back: AppConfig = toml::from_str(&toml_str).expect("config deserializes");
        assert_eq!(back.display.muted_agents, vec!["reviewer".to_string()]);
        // Old files without the key load as empty (additive, no migration).
        let legacy: AppConfig =
            toml::from_str("schema_version = 7\n").expect("legacy config loads");
        assert!(legacy.display.muted_agents.is_empty());
    }

    #[test]
    fn resolve_reduced_motion_flag_beats_config() {
        let _lock = REDUCED_MOTION_ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _guard = EnvVarGuard("CONCERTO_REDUCED_MOTION");
        let mut config = AppConfig::default();
        config.display.reduced_motion = true;
        assert!(resolve_reduced_motion(None, &config));
        assert!(
            !resolve_reduced_motion(Some(false), &config),
            "explicit flag off must beat config on"
        );
        config.display.reduced_motion = false;
        assert!(resolve_reduced_motion(Some(true), &config));
        assert!(!resolve_reduced_motion(None, &config));
    }

    #[test]
    fn resolve_reduced_motion_env_beats_config() {
        let _lock = REDUCED_MOTION_ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _guard = EnvVarGuard("CONCERTO_REDUCED_MOTION");
        let config = AppConfig::default();
        std::env::set_var("CONCERTO_REDUCED_MOTION", "1");
        assert!(resolve_reduced_motion(None, &config));
        assert!(
            !resolve_reduced_motion(Some(false), &config),
            "explicit flag off must beat env on"
        );
        std::env::set_var("CONCERTO_REDUCED_MOTION", "0");
        assert!(!resolve_reduced_motion(None, &config), "unrecognized env value means not set");
    }

    // ------------------------------------------------------------------
    // ProviderConfig::effective_api_key (keyring -> <PROVIDER>_API_KEY env)
    // ------------------------------------------------------------------

    /// Drop guard deleting an env var even when the test panics, so it never
    /// leaks into tests running in parallel.
    struct EnvVarGuard(&'static str);
    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            std::env::remove_var(self.0);
        }
    }

    #[test]
    fn effective_api_key_falls_back_to_env_when_keyring_missing() {
        // A unique provider id keeps the env var from colliding with any real
        // provider or other tests.
        let provider = ProviderConfig { provider: "TESTPROVXYZ".into(), ..Default::default() };
        let store = CredentialStore::from_env();

        // Nothing configured anywhere: both resolutions refuse.
        assert!(provider.api_key(&store).is_err());
        assert!(provider.effective_api_key(&store).is_err());

        // Env-only key: the effective resolution must fill it while the raw
        // keyring-only `api_key` still errors (env is out of scope for it).
        let _guard = EnvVarGuard("TESTPROVXYZ_API_KEY");
        std::env::set_var("TESTPROVXYZ_API_KEY", "sk-test-xyz");
        assert!(provider.api_key(&store).is_err(), "keyring-only api_key must not read the env");
        assert_eq!(
            provider.effective_api_key(&store).unwrap().expose(),
            "sk-test-xyz",
            "effective_api_key must fall back to the <PROVIDER>_API_KEY env var",
        );
    }
}
