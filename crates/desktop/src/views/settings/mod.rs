use iced::widget::{
    button, checkbox, column, container, pick_list, row, scrollable, text, text_input,
};
use iced::{Alignment, Background, Border, Element, Length};
use std::fmt;

use concerto_config::shell::WorkingDirBehavior;
use concerto_config::ProviderConfig;
use concerto_providers::provider_defs::{provider_definition, PROVIDER_TYPE_IDS};

use crate::theme::AppTheme;
use crate::ui::{labeled_slider, segmented, Segment, SPACING_MD, SPACING_SM, SPACING_XS};
use crate::views::model_options::{
    split_model_key, unified_model_options_from_map, UnifiedModelOption,
};

mod coverage;
mod ext_mcp_view;
mod ext_plugins_view;
mod ext_skills_view;
mod helpers;

pub mod message;
pub mod shell;
pub mod state;
mod state_mcp_validate;
mod state_sync;
mod update_mcp;
mod update_misc;
mod update_plugins;
mod update_policy;
mod update_providers;
mod update_skills;
mod view_policy;
mod view_providers;

pub use message::AdvancedField;
pub use message::AdvancedToggle;
pub use message::ExtensionTab;
pub use message::Message;
pub use state::InstalledPluginInfo;
pub use state::McpAddDraft;
pub use state::McpEditDraft;
pub use state::SkillEditDraft;
pub use state::State;

// Use the single source of truth for provider types from provider_defs
const PROVIDER_TYPES: &[&str] = PROVIDER_TYPE_IDS;

/// Sentinel option appended to model pickers to reveal a custom-model text input.
const CUSTOM_MODEL_SENTINEL: &str = "Custom model ID…";

/// Widget id of the Settings main content `scrollable`, targeted by
/// [`Message::JumpToSection`] to scroll a section header into view.
pub(crate) const MAIN_SCROLL_ID: &str = "settings_main_scroll";

/// Inline refresh message when discovery produced nothing while a previous
/// catalog exists: the refresh is reported as a failure and the retained list
/// is named, so "0 models · updated just now" can never be shown as a valid
/// fresh discovery.
pub(crate) const EMPTY_DISCOVERY_KEPT: &str =
    "Discovery returned no models — keeping the previous list. Check credentials/network.";

/// Inline refresh message when discovery produced nothing and there was no
/// previous catalog to keep.
pub(crate) const EMPTY_DISCOVERY_NO_CACHE: &str =
    "Discovery returned no models — check credentials/network.";

/// A selectable parent-directory option in the skill-create wizard (ADR-43).
/// `raw` stays the configured search path (e.g. `~/.config/concerto/skills`);
/// `label` is the resolved absolute path plus an existence badge, so the user
/// picks an actual file path rather than the raw configuration string. The
/// picker's `Display` renders the label.
#[derive(Debug, Clone, PartialEq)]
pub struct CreateParentOption {
    pub(crate) raw: String,
    pub(crate) label: String,
}

impl fmt::Display for CreateParentOption {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

pub(crate) fn readable_provider_label(provider: &ProviderConfig) -> String {
    let definition = provider_definition(&provider.provider);
    let configured_name = provider.name.trim();
    if configured_name.is_empty()
        || configured_name.eq_ignore_ascii_case(&provider.provider)
        || configured_name.eq_ignore_ascii_case(&definition.display_name)
    {
        definition.display_name.to_string()
    } else {
        format!("{configured_name} ({})", definition.display_name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyActionChoice {
    Allow,
    Ask,
    Deny,
}

impl PolicyActionChoice {
    fn config_value(self) -> &'static str {
        match self {
            Self::Allow => "auto_approve",
            Self::Ask => "require_approval",
            Self::Deny => "auto_deny",
        }
    }
}

impl fmt::Display for PolicyActionChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Allow => "Allow automatically",
            Self::Ask => "Ask for approval",
            Self::Deny => "Deny",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyConditionChoice {
    Tool,
    ToolOperation,
    ProjectPath,
    ShellCommand,
    Always,
}

impl fmt::Display for PolicyConditionChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Tool => "Tool is",
            Self::ToolOperation => "Tool operation is",
            Self::ProjectPath => "Project path matches",
            Self::ShellCommand => "Shell command matches",
            Self::Always => "Every operation",
        })
    }
}

const POLICY_ACTIONS: &[PolicyActionChoice] =
    &[PolicyActionChoice::Allow, PolicyActionChoice::Ask, PolicyActionChoice::Deny];
const POLICY_CONDITION_KINDS: &[PolicyConditionChoice] = &[
    PolicyConditionChoice::Tool,
    PolicyConditionChoice::ToolOperation,
    PolicyConditionChoice::ProjectPath,
    PolicyConditionChoice::ShellCommand,
    PolicyConditionChoice::Always,
];

/// UI dropdown choices for `WorkingDirBehavior` (ADR-28).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkingDirBehaviorChoice {
    ProjectRoot,
    Home,
    ShellDefault,
}

impl WorkingDirBehaviorChoice {
    fn from_behavior(b: &WorkingDirBehavior) -> Self {
        match b {
            WorkingDirBehavior::ProjectRoot => Self::ProjectRoot,
            WorkingDirBehavior::Home => Self::Home,
            WorkingDirBehavior::ShellDefault => Self::ShellDefault,
            _ => Self::ShellDefault,
        }
    }

    fn to_behavior(self) -> WorkingDirBehavior {
        match self {
            Self::ProjectRoot => WorkingDirBehavior::ProjectRoot,
            Self::Home => WorkingDirBehavior::Home,
            Self::ShellDefault => WorkingDirBehavior::ShellDefault,
        }
    }
}

impl fmt::Display for WorkingDirBehaviorChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ProjectRoot => "Project root",
            Self::Home => "Home directory",
            Self::ShellDefault => "Shell default",
        })
    }
}

const WORKING_DIR_CHOICES: &[WorkingDirBehaviorChoice] = &[
    WorkingDirBehaviorChoice::ProjectRoot,
    WorkingDirBehaviorChoice::Home,
    WorkingDirBehaviorChoice::ShellDefault,
];
// Keep this list aligned with the tools registered by runtime_runner.
const POLICY_TOOLS: &[&str] = &["filesystem", "shell"];
const POLICY_OPERATION_TOOLS: &[&str] = &["filesystem"];
const FILESYSTEM_OPERATIONS: &[&str] = &["read", "write", "delete", "exists"];
const AGENT_ROLES: &[&str] =
    &["coordinator", "architect", "researcher", "coder", "reviewer", "validator"];
const RELATIONSHIP_TYPES: &[&str] =
    &["supervises", "provides_context_to", "reports_to", "owns_design"];

/// Cap for one discovery-diagnostic line in the Skills tab. A formatted
/// search path can be very long (e.g. `C:\Users\…\AppData\Roaming\concerto\…`)
/// and one pathological line must not balloon the settings pane.
const SKILL_DIAGNOSTIC_MAX_CHARS: usize = 140;

/// Truncate a display string to `max` chars, appending an ellipsis when cut.
/// Used to keep skill descriptions and snippets compact in the Extensions UI.
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// Bottom-of-page footer: a one-line status message plus the Save button.
///
/// The Save button is ALWAYS rendered here. It previously lived only in the
/// `settings_dirty` branch of the inline `save_area` expression, so the moment
/// `SaveSettings` cleared that flag the button vanished from the widget tree
/// (regression: "Save button disappears after saving"). The status text fills
/// the row width on the left, keeping the button pinned to the right edge at a
/// stable one-line height in every state, so a save can never displace or
/// hide the button.
fn save_footer<'a>(state: &'a State, theme: &'a AppTheme) -> Element<'a, Message> {
    let palette = &theme.palette;

    let status: Element<'_, Message> = if let Some(error) = &state.settings_save_error {
        text(error.as_str()).size(12).color(palette.danger).width(Length::Fill).into()
    } else if state.settings_dirty {
        // Unsaved policy/relationship/memory/retry/shell changes exist.
        text("Unsaved changes").size(12).color(palette.text_muted).width(Length::Fill).into()
    } else if state.settings_saved_notice {
        text("Settings saved. Some changes (theme, font) apply immediately.")
            .size(12)
            .color(palette.success)
            .width(Length::Fill)
            .into()
    } else {
        text("All changes saved").size(12).color(palette.text_muted).width(Length::Fill).into()
    };

    let save_btn = button(text("Save Settings").size(13))
        .style(crate::ui::button::primary)
        .padding([6, 14])
        .on_press(Message::SaveSettings);

    row![status, save_btn].spacing(SPACING_SM).align_y(iced::Alignment::Center).into()
}

impl State {
    /// Render a collapsible section card. When collapsed only the clickable
    /// header row ([+]/[-] toggle + title) is shown. When expanded the full
    /// content is rendered inside the card.
    fn collapsible_section<'a>(
        &'a self,
        theme: &'a AppTheme,
        id: message::SectionId,
        title: &'a str,
        content: impl Into<Element<'a, Message>>,
    ) -> Element<'a, Message> {
        let content = content.into();
        let palette = &theme.palette;
        let collapsed = self.collapsed_sections.contains(&id);
        let icon = if collapsed { "[+]" } else { "[-]" };

        let header = button(
            row![
                text(icon).size(13).color(palette.text_muted),
                text(title).size(16).color(palette.text).width(Length::Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .style(button::text)
        .on_press(Message::ToggleSection(id));

        let body = if collapsed {
            column![header].spacing(12)
        } else {
            column![header, content].spacing(12)
        };

        container(body)
            .width(Length::Fill)
            .padding(16)
            .style(move |_theme: &iced::Theme| container::Style {
                background: Some(Background::Color(palette.surface_variant)),
                border: Border { color: palette.border, width: 1.0, radius: 12.0.into() },
                ..container::Style::default()
            })
            .into()
    }

    /// Render the full settings page.
    ///
    /// `hide_relationships` (Slice 4a, spec §7): when `[orchestration]` is
    /// present the blueprint's open relationship registry replaces the legacy
    /// rule manager, so both the "Agent Relationships" sidebar item and the
    /// relationship section in the main column are omitted.
    pub fn view<'a>(
        &'a self,
        theme: &'a AppTheme,
        hide_relationships: bool,
    ) -> Element<'a, Message> {
        let palette = &theme.palette;

        // ── Display section (Theme + Font) ────────────────────────────────
        let display_content = column![
            row![
                text("Theme:").size(13).color(palette.text),
                pick_list(&self.theme_names[..], Some(self.selected_theme), Message::ThemeSelected),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            labeled_slider(
                theme,
                "Font Size",
                self.font_size,
                12.0..=20.0,
                Message::FontSizeChanged,
                |v| format!("{:.0}px", v),
            ),
            checkbox(self.reduced_motion)
                .label("Reduced motion (skip pulse, emphasis, handoff hold, line wipe)")
                .on_toggle(Message::ReducedMotionToggled),
            checkbox(self.scanline_overlay_enabled)
                .label("Scanline overlay behind chat (default off)")
                .on_toggle(Message::ScanlineOverlayToggled),
        ]
        .spacing(SPACING_SM);
        let display_section =
            self.collapsible_section(theme, message::SectionId::Theme, "Display", display_content);

        // ── Providers section ─────────────────────────────────────────────
        let provider_content = self.provider_section(theme);

        let provider_section = self.collapsible_section(
            theme,
            message::SectionId::Providers,
            "Providers & Credentials",
            provider_content,
        );

        // ── Global Default Model section ───────────────────────────────────
        let palette = &theme.palette;

        // Unified cross-provider model picker (shared resolver). Each option is
        // rendered as "model — provider"; selecting stores just the model name
        // so the persisted `global_default_model` schema is unchanged.
        let mut model_options: Vec<UnifiedModelOption> = Vec::new();
        model_options.push(UnifiedModelOption {
            key: String::new(),
            label: "Automatic (first available provider)".into(),
        });
        model_options.extend(unified_model_options_from_map(
            &self.cached_models_by_provider,
            |provider_id| {
                self.providers
                    .iter()
                    .find(|provider| provider.id.as_str() == provider_id)
                    .map(readable_provider_label)
                    .unwrap_or_else(|| provider_id.to_string())
            },
        ));

        let current_model = self.global_default_model.as_deref().unwrap_or("");
        let selected = if current_model.is_empty() {
            model_options.first().cloned()
        } else {
            model_options
                .iter()
                .find(|option| split_model_key(&option.key).1.as_deref() == Some(current_model))
                .cloned()
        };

        let default_pick: Element<'_, Message> =
            pick_list(model_options, selected, move |option: UnifiedModelOption| {
                let model = split_model_key(&option.key).1;
                Message::GlobalDefaultModelChanged(model)
            })
            .width(Length::Fixed(400.0))
            .into();

        let default_content: Element<'_, Message> = container(
            column![
                text("Select the default model used for single-agent chat and as a fallback when an agent's assigned provider no longer exists.")
                    .size(12)
                    .color(palette.text_muted),
                row![
                    text("Default Model").size(14).width(Length::Fill),
                    default_pick,
                ]
                .spacing(SPACING_SM)
                .align_y(iced::Alignment::Center),
            ]
            .spacing(SPACING_XS),
        )
        .into();

        let default_section = self.collapsible_section(
            theme,
            message::SectionId::Assignments,
            "Default Model",
            default_content,
        );

        let relationship_builder = row![
            pick_list(
                AGENT_ROLES,
                Some(self.new_relationship_from),
                Message::RelationshipFromChanged,
            ),
            text("→"),
            pick_list(AGENT_ROLES, Some(self.new_relationship_to), Message::RelationshipToChanged,),
            pick_list(
                RELATIONSHIP_TYPES,
                Some(self.new_relationship_type),
                Message::RelationshipTypeChanged,
            ),
            text_input("cycles (optional)", &self.new_relationship_cycles)
                .on_input(Message::RelationshipCyclesChanged)
                .width(120),
            button(text("Add / replace").size(13))
                .style(crate::ui::button::secondary)
                .padding([6, 14])
                .on_press(Message::RelationshipAdded),
        ]
        .spacing(SPACING_XS)
        .align_y(iced::Alignment::Center);

        let relationship_rows: Vec<Element<'_, Message>> = self
            .relationship_rules
            .iter()
            .enumerate()
            .map(|(index, rule)| {
                row![
                    text(State::relationship_display(rule)).width(Length::Fill),
                    button(text("X").size(13))
                        .style(crate::ui::button::secondary)
                        .padding([6, 14])
                        .on_press(Message::RelationshipRemoved(index)),
                ]
                .spacing(SPACING_XS)
                .into()
            })
            .collect();
        let relationship_warning: Element<'_, Message> = match &self.relationship_warning {
            Some(msg) => container(text(msg).size(12).color(palette.warning)).padding(4).into(),
            None => container(text("")).height(0).into(),
        };
        let relationship_section = self.collapsible_section(
            theme,
            message::SectionId::Relationships,
            "Agent Relationship Manager",
            column![
                text("Directed rules control handoffs and review/validation cycle limits. An empty list uses Concerto's defaults.")
                    .size(12)
                    .color(palette.text_muted),
                relationship_builder,
                relationship_warning,
                column(relationship_rows).spacing(2),
            ]
            .spacing(SPACING_SM),
        );

        // ── Policy section ────────────────────────────────────────────────
        let policy_content = self.policy_section(theme);

        let policy_section = self.collapsible_section(
            theme,
            message::SectionId::Policy,
            "Policy Rules",
            policy_content,
        );

        // ── Provider retry & recovery section ───────────────────────────
        let retry_content = self.retry_section(theme);

        let retry_section = self.collapsible_section(
            theme,
            message::SectionId::Retry,
            "Provider Retry & Recovery",
            retry_content,
        );

        // ── Memory section ────────────────────────────────────────────────
        let memory_content = self.memory_section(theme);

        let memory_section = self.collapsible_section(
            theme,
            message::SectionId::Memory,
            "Memory Settings",
            memory_content,
        );

        // ── Save ──────────────────────────────────────────────────────────
        // The footer always renders the Save button; only the status text
        // changes with state (see `save_footer`).
        let save_area = save_footer(self, theme);

        let shell_content = self.shell_section(theme);
        let shell_section = self.collapsible_section(
            theme,
            message::SectionId::Shell,
            "Terminal & Shell",
            shell_content,
        );

        // ── Extensions section (ADR-37/43/70) ─────────────────────────────
        // Unified hub: Skills, MCP servers, Plugins, and project context share
        // one collapsible section and switch via sub-tabs.
        let extension_section = self.collapsible_section(
            theme,
            message::SectionId::Extensions,
            "Extensions",
            self.extensions_section(theme),
        );

        // ── Advanced coverage section (Part 3) ────────────────────────────
        // Previously config-file-only knobs: spend cap, tooling/agent gate,
        // recovery timeouts, policy window, memory retention, and the
        // audit/observability/updates/context/harness sections.
        let advanced_section = self.collapsible_section(
            theme,
            message::SectionId::Advanced,
            "Advanced",
            self.advanced_section(theme),
        );

        // ── Sidebar nav ──
        // Quick navigation: each entry jumps to its section (expand + scroll)
        // via `Message::JumpToSection`. Labels intentionally repeat the
        // collapsible_section titles (minor duplication keeps both readable).
        let sidebar_items = vec![
            (message::SectionId::Theme, "Display"),
            (message::SectionId::Providers, "Providers & Credentials"),
            (message::SectionId::Assignments, "Default Model"),
            (message::SectionId::Policy, "Safety & Policy"),
            (message::SectionId::Relationships, "Agent Relationships"),
            (message::SectionId::Retry, "Retry & Recovery"),
            (message::SectionId::Memory, "Memory"),
            (message::SectionId::Shell, "Terminal & Shell"),
            (message::SectionId::Extensions, "Extensions"),
            (message::SectionId::Advanced, "Advanced"),
        ];
        // Slice 4a (spec §7): with `[orchestration]` present the blueprint's
        // open relationship registry replaces the legacy rule manager, so the
        // sidebar entry is dropped (the section itself is omitted below).
        let sidebar_items: Vec<_> = if hide_relationships {
            sidebar_items
                .into_iter()
                .filter(|(id, _)| *id != message::SectionId::Relationships)
                .collect()
        } else {
            sidebar_items
        };

        let mut sidebar_buttons: Vec<Element<'_, Message>> = Vec::new();
        for (id, label) in sidebar_items {
            let is_expanded = !self.collapsed_sections.contains(&id);
            sidebar_buttons.push(crate::ui::list_item(
                theme,
                is_expanded,
                Message::JumpToSection(id),
                text(label)
                    .size(13)
                    .style(move |_| crate::theme::sidebar_item_style(palette, is_expanded)),
            ));
        }
        let sidebar = column(sidebar_buttons).spacing(4).width(180);

        // ── Main content ──
        // Sections are pushed conditionally: the relationship manager only
        // renders while the blueprint surface is inactive (Slice 4a, spec §7).
        let mut main_sections: Vec<Element<'_, Message>> =
            vec![display_section, provider_section, default_section, policy_section];
        if !hide_relationships {
            main_sections.push(relationship_section);
        }
        main_sections.extend([
            retry_section,
            memory_section,
            shell_section,
            extension_section,
            advanced_section,
            save_area,
        ]);
        let main_content = column(main_sections).spacing(SPACING_MD).padding(20);

        let main_scrollable = scrollable(container(main_content).width(Length::Fill))
            .id(iced::widget::Id::new(MAIN_SCROLL_ID));

        // ── Combined layout ──
        row![
            container(sidebar).width(180).padding(12).style(move |_theme: &iced::Theme| {
                container::Style {
                    background: Some(Background::Color(palette.surface_variant)),
                    border: Border { color: palette.border, width: 0.0, radius: 0.0.into() },
                    ..container::Style::default()
                }
            }),
            main_scrollable.width(Length::Fill),
        ]
        .spacing(0)
        .into()
    }

    // ── Extensions (ADR-37/43/70) — unified hub ─────────────────────────
    //
    // One collapsible section hosts Skills, MCP servers, Plugins, and project
    // context, switched with a segmented control. The Skills, MCP and Plugins
    // tabs share a master–detail pattern: the master pane carries an enable
    // toggle per row (plus per-item status), and the detail pane shows
    // read-only metadata and the per-item action (instructions preview /
    // probe / revoke). Everything is config-driven v1 with next-run
    // semantics: the desktop builds a fresh ServicesBuilder per agent run, so
    // these load on the next run.
    fn extensions_section<'a>(&'a self, theme: &'a AppTheme) -> Element<'a, Message> {
        let palette = &theme.palette;

        // A staging banner is shown whenever any settings edit is unsaved; it
        // drives home that extension changes apply to the next run only.
        let banner: Element<'a, Message> = if self.settings_dirty {
            container(
                row![
                    text("•").size(15).color(palette.warning),
                    text(
                        "Changes are staged. Press Save Settings below — skills, MCP \
                         servers, plugins, and project context load on the next run."
                    )
                    .size(12)
                    .color(palette.text)
                    .width(Length::Fill),
                ]
                .spacing(SPACING_SM)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([10, 12])
            .style(move |_theme: &iced::Theme| container::Style {
                background: Some(Background::Color(palette.surface_variant)),
                border: Border { color: palette.border, width: 1.0, radius: 8.0.into() },
                ..container::Style::default()
            })
            .into()
        } else {
            iced::widget::Space::new().height(0).into()
        };

        let tabs = [
            Segment {
                label: "Skills",
                active: self.active_extension_tab == ExtensionTab::Skills,
                on_press: Message::ExtensionTabSelected(ExtensionTab::Skills),
            },
            Segment {
                label: "MCP Servers",
                active: self.active_extension_tab == ExtensionTab::Mcp,
                on_press: Message::ExtensionTabSelected(ExtensionTab::Mcp),
            },
            Segment {
                label: "Plugins",
                active: self.active_extension_tab == ExtensionTab::Plugins,
                on_press: Message::ExtensionTabSelected(ExtensionTab::Plugins),
            },
            Segment {
                label: "Project Context",
                active: self.active_extension_tab == ExtensionTab::ProjectContext,
                on_press: Message::ExtensionTabSelected(ExtensionTab::ProjectContext),
            },
        ];

        let tab_content: Element<'a, Message> = match self.active_extension_tab {
            ExtensionTab::Skills => self.ext_skills_tab(theme),
            ExtensionTab::Mcp => self.ext_mcp_tab(theme),
            ExtensionTab::Plugins => self.ext_plugins_tab(theme),
            ExtensionTab::ProjectContext => self.ext_project_context_tab(theme),
        };

        column![banner, segmented(theme, &tabs), tab_content].spacing(SPACING_MD).into()
    }

    // ── Project context tab (ADR-70) ────────────────────────────────────
    fn ext_project_context_tab<'a>(&'a self, theme: &'a AppTheme) -> Element<'a, Message> {
        let palette = &theme.palette;

        // The nudge toggle is meaningful only while the feature is enabled;
        // keep it inert (and visually distinct) otherwise.
        let nudge = checkbox(self.project_context_auto_update_agents_md)
            .label("Remind the coordinator to refresh AGENTS.md (advisory nudge)");
        let nudge = if self.project_context_enabled {
            nudge.on_toggle(Message::ProjectContextNudgeToggled)
        } else {
            nudge
        };

        let global_path = agents_label(self.project_context_global_path.as_deref());
        let budget = self
            .project_context_max_bytes
            .map(|bytes| format!("{bytes} bytes total"))
            .unwrap_or_else(|| "default (32 KiB total)".to_string());
        let cadence = if self.project_context_update_frequency <= 1 {
            "every dispatch".to_string()
        } else {
            format!("every {} dispatches", self.project_context_update_frequency)
        };

        column![
            checkbox(self.project_context_enabled)
                .label("Enable project context (inject AGENTS.md into prompts)")
                .on_toggle(Message::ProjectContextEnabledToggled),
            nudge,
            ext_meta_row(theme, "Global AGENTS.md", global_path),
            ext_meta_row(theme, "Budget", budget),
            ext_meta_row(theme, "Nudge cadence", cadence),
            text(
                "Review both instruction files before sharing them with a provider. \
                 Use Advanced settings for the combined byte limit and reminder interval. \
                 Changes take effect on the next run."
            )
            .size(11)
            .color(palette.text_muted),
        ]
        .spacing(SPACING_SM)
        .into()
    }
}

// ── Extensions helpers (module-level) ─────────────────────────────────
/// A muted label with a fill-width value, used for read-only metadata rows
/// inside the extension detail panes.
fn ext_meta_row<'a>(
    theme: &'a AppTheme,
    label: &'a str,
    value: impl Into<String>,
) -> Element<'a, Message> {
    let palette = &theme.palette;
    row![
        text(label).size(11).color(palette.text_muted).width(150),
        text(value.into()).size(12).color(palette.text).width(Length::Fill),
    ]
    .spacing(SPACING_XS)
    .align_y(Alignment::Center)
    .into()
}

/// Master–detail split for the extension tabs: a fixed-width master pane
/// (surface_tinted with a hairline border) beside a fill-width detail pane.
fn ext_master_detail<'a>(
    theme: &'a AppTheme,
    master: Element<'a, Message>,
    detail: Element<'a, Message>,
) -> Element<'a, Message> {
    let palette = &theme.palette;
    row![
        container(master).width(300).padding([12, 12]).style(move |_theme: &iced::Theme| {
            container::Style {
                background: Some(Background::Color(palette.surface_variant)),
                border: Border { color: palette.border, width: 1.0, radius: 8.0.into() },
                ..container::Style::default()
            }
        }),
        container(detail).width(Length::Fill).padding([12, 12]),
    ]
    .spacing(SPACING_MD)
    .align_y(Alignment::Start)
    .into()
}

/// Compact, single-line summary of a list of configured paths for metadata
/// rows. Each path is shown resolved to its absolute form (`~` / `%VAR%`
/// expanded) with a trailing `(exists)`/`(missing)` badge for the matching
/// existence check. Paths that cannot be expanded are shown verbatim.
fn path_summary(paths: &[String]) -> String {
    if paths.is_empty() {
        "none configured".to_string()
    } else {
        paths.iter().map(|raw| resolved_path_label(raw)).collect::<Vec<_>>().join(", ")
    }
}

/// Resolve a configured path (`~` / `%VAR%` → absolute) for display and append
/// an existence badge. Falls back to the configured literal when the path
/// cannot be expanded. Performs no writes and only a `stat`-class check, so it
/// is safe to call from `view`.
fn resolved_path_label(raw: &str) -> String {
    let display = concerto_skills::expanded_search_path(std::path::Path::new(raw))
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| raw.to_string());
    let exists = std::path::Path::new(&display).is_dir();
    format!("{display} ({})", if exists { "exists" } else { "missing" })
}

/// Use the runtime's path expansion. A linked instruction file cannot
/// supply global rules even when its target is readable.
fn agents_label(configured: Option<&str>) -> String {
    let context = concerto_config::ProjectContextConfig {
        global_path: configured.map(str::to_owned),
        ..Default::default()
    };
    let Some(path) = context.resolved_global_path() else {
        return "global path unavailable".to_string();
    };
    let badge = match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => "exists",
        Ok(_) => "not a regular file",
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "missing",
        Err(_) => "unavailable",
    };
    let origin = if configured.is_some() { "" } else { "platform default · " };
    format!("{origin}{} ({badge})", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_context_global_path_badge_matches_the_loader() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("AGENTS.md");
        assert!(agents_label(path.to_str()).ends_with("(missing)"));
        std::fs::write(&path, "File").unwrap();
        assert!(agents_label(path.to_str()).ends_with("(exists)"));
        assert!(agents_label(temp.path().to_str()).ends_with("(not a regular file)"));
        assert_eq!(agents_label(Some("relative.md")), "global path unavailable");
        #[cfg(unix)]
        {
            let link = temp.path().join("link");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(agents_label(link.to_str()).ends_with("(not a regular file)"));
        }
    }

    /// The diff-tree tag of the Save button, fingerprinted from a button built
    /// exactly like the one inside `save_footer`. Button widgets carry an
    /// opaque private `State`, so we compare against a probe instead of naming
    /// the type.
    fn save_button_tag() -> iced_core::widget::tree::Tag {
        let probe: Element<'_, Message> = button(text("Save Settings"))
            .style(crate::ui::button::primary)
            .on_press(Message::SaveSettings)
            .into();
        probe.as_widget().tag()
    }

    /// Regression test for "Save button disappears after saving": the footer
    /// used to render the button only while `settings_dirty` was set, so the
    /// moment `SaveSettings` cleared the flag the button was removed from the
    /// widget tree. The footer must keep the button in every state the page
    /// can reach (dirty → just-saved → idle).
    #[test]
    fn save_button_is_present_in_every_footer_state() {
        let theme = AppTheme::by_name("Midnight");
        let button_tag = save_button_tag();

        for (dirty, notice) in [(true, false), (false, true), (false, false)] {
            let mut state = State::new();
            state.settings_dirty = dirty;
            state.settings_saved_notice = notice;

            let footer = save_footer(&state, &theme);
            let has_button =
                footer.as_widget().children().iter().any(|child| child.tag == button_tag);
            assert!(
                has_button,
                "Save button missing from footer with settings_dirty={dirty}, \
                 settings_saved_notice={notice}"
            );
        }
    }

    /// Smoke test: the full settings view renders in the exact post-save state
    /// (the state reached after `SaveSettings`) without panicking.
    #[test]
    fn settings_view_renders_in_post_save_state() {
        let mut state = State::new();
        let _ = state.update(Message::SaveSettings);
        assert!(!state.settings_dirty, "Save Settings must clear the dirty flag");
        assert!(state.settings_saved_notice, "Save Settings must show the success notice");

        let theme = AppTheme::by_name("Midnight");
        let _element = state.view(&theme, false);
    }

    /// Slice 4a (spec §7): the Relationships-hide flag (plumbed from
    /// `[orchestration]` presence by the App) must render the page in both
    /// states — true (blueprint registry replaces the legacy rule manager)
    /// and false (legacy path keeps it) — without panicking.
    #[test]
    fn relationships_hide_flag_renders_both_section_states() {
        let state = State::new();
        let theme = AppTheme::by_name("Midnight");
        let _ = state.view(&theme, true);
        let _ = state.view(&theme, false);
    }
}
