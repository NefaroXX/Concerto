//! Shared conversation preflight. Presentation adapters may display its reason,
//! but cannot impose their own provider/model or assignment requirements.

use concerto_config::{AgentModelAssignment, AppConfig, CredentialStore, ProviderConfig};
use concerto_providers::factory::ProviderFactory;
use concerto_providers::provider_defs::{provider_definition, provider_readiness};

use super::{ConversationOptions, InspectionMode};

pub fn validate_provider_setup(
    providers: &[ProviderConfig],
    assignments: &[AgentModelAssignment],
    provider_id: &str,
    model: &str,
) -> Option<String> {
    if providers.is_empty() {
        return Some("no providers are configured".into());
    }
    let credentials = CredentialStore::new();
    let ready = |provider: &ProviderConfig, selected_model: &str| {
        let mut resolved = provider.clone();
        if !selected_model.trim().is_empty() {
            resolved.model = selected_model.to_owned();
        }
        let definition = provider_definition(&resolved.provider);
        let ready = !definition.requires_credential()
            || resolved
                .effective_api_key(&credentials)
                .is_ok_and(|key| !key.expose().trim().is_empty());
        provider_readiness(&resolved, &definition, ready).is_ready()
    };
    let Some(provider) =
        providers.iter().find(|provider| ProviderFactory::config_id(provider) == provider_id)
    else {
        return Some("no active provider is selected".into());
    };
    if !ready(provider, model) {
        return Some(format!(
            "active provider '{}' is not ready (missing model or required API key)",
            provider.name
        ));
    }
    for assignment in assignments {
        // The coordinator always uses the run selection. Stale roster data
        // for that name must not block a valid choice.
        if assignment.agent_role.trim().eq_ignore_ascii_case("coordinator") {
            continue;
        }
        let valid = providers
            .iter()
            .find(|provider| ProviderFactory::config_id(provider) == assignment.provider_config_id)
            .zip(assignment.model_override.as_deref().filter(|model| !model.trim().is_empty()))
            .is_some_and(|(provider, model)| ready(provider, model));
        if !valid {
            return Some(format!(
                "agent role '{}' is assigned to an incomplete provider/model",
                assignment.agent_role
            ));
        }
    }
    None
}

/// Use the same destination for new-session labels as the runtime uses for
/// inference. Resuming a session never rewrites its original labels.
pub(super) fn session_route(
    config: &AppConfig,
    options: &ConversationOptions,
) -> Result<(String, String), String> {
    let (provider, model) = ProviderFactory::select_configured_model(
        config,
        options.provider_id.as_deref(),
        options.model.as_deref(),
    )?;
    Ok((ProviderFactory::config_id(provider), model.to_owned()))
}

pub(super) fn validate_options(
    config: &AppConfig,
    options: &ConversationOptions,
    inspection: Option<InspectionMode>,
) -> Option<String> {
    // A read-only turn needs only its own destination. Unused specialist
    // assignments cannot block a question or cause another provider call.
    if inspection.is_none()
        && config.model_settings.as_ref().is_none_or(|settings| settings.providers.is_empty())
    {
        return Some("multi-agent mode requires a provider configured in model_settings".into());
    }
    let (provider_id, model) = match session_route(config, options) {
        Ok(pair) => pair,
        Err(error) => return Some(error),
    };
    let assignments = config
        .model_settings
        .as_ref()
        .filter(|_| inspection.is_none())
        .map(|settings| settings.agent_assignments.as_slice())
        .unwrap_or_default();
    validate_provider_setup(
        ProviderFactory::configured_providers(config),
        assignments,
        &provider_id,
        &model,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_preflight_and_session_label_follow_the_same_selection() {
        let mut config = AppConfig {
            model_settings: Some(concerto_config::ModelSettings {
                providers: vec![ProviderConfig {
                    id: "local".into(),
                    provider: "ollama".into(),
                    model: "primary".into(),
                    extra_models: vec!["alternate".into()],
                    ..Default::default()
                }],
                global_default_model: Some("alternate".into()),
                agent_assignments: vec![AgentModelAssignment {
                    agent_role: "coordinator".into(),
                    provider_config_id: "deleted".into(),
                    model_override: None,
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut options = ConversationOptions {
            project_dir: ".".into(),
            provider_id: None,
            model: None,
            fast: true,
        };
        assert_eq!(validate_options(&config, &options, None), None);
        config.model_settings.as_mut().unwrap().agent_assignments.push(AgentModelAssignment {
            agent_role: "coder".into(),
            provider_config_id: "unavailable".into(),
            model_override: Some("other".into()),
        });
        assert!(validate_options(&config, &options, None).unwrap().contains("coder"));
        assert_eq!(validate_options(&config, &options, Some(InspectionMode::Plan)), None);
        assert_eq!(session_route(&config, &options).unwrap(), ("local".into(), "alternate".into()));
        options.provider_id = Some("local".into());
        assert_eq!(session_route(&config, &options).unwrap(), ("local".into(), "primary".into()));
        options.model = Some("missing".into());
        assert!(validate_options(&config, &options, None).unwrap().contains("missing"));
        options.model = None;
        options.provider_id = Some("deleted".into());
        assert!(validate_options(&config, &options, None).unwrap().contains("deleted"));
        config.model_settings = None;
        assert!(validate_options(&config, &options, None).unwrap().contains("model_settings"));
    }
}
