//! Resolve a single destination before any prompt leaves the project.

use std::collections::HashMap;
use std::sync::Arc;

use concerto_config::{AppConfig, CredentialStore};
use concerto_core::traits::provider::LlmProvider;
use concerto_core::OrchestratorError;
use concerto_providers::factory::ProviderFactory;

use super::non_empty;

/// A built connector, the model it will receive and its configuration ID.
/// Plugin and environment routes have no model profile configuration.
pub(crate) type ResolvedRunModel = (Arc<dyn LlmProvider>, String, Option<String>);

pub(crate) fn resolve_provider_and_model(
    config: &AppConfig,
    selected_provider_id: Option<&str>,
    selected_model: Option<&str>,
    plugins: &HashMap<String, Arc<dyn LlmProvider>>,
) -> Result<ResolvedRunModel, OrchestratorError> {
    let id = non_empty(selected_provider_id);
    let model = non_empty(selected_model);
    let providers = ProviderFactory::configured_providers(config);
    // Identically named destinations must never depend on plugin load order.
    if let Some((id, plugin)) = id.and_then(|id| plugins.get_key_value(id)) {
        if providers.iter().any(|p| ProviderFactory::config_id(p) == *id) {
            return Err(OrchestratorError::AgentLoopError(format!(
                "provider configuration '{id}' conflicts with a plugin"
            )));
        }
        return plugin_model(plugin, model);
    }
    if !providers.is_empty() || id.is_some() {
        let (provider, model) = ProviderFactory::select_configured_model(config, id, model)
            .map_err(OrchestratorError::AgentLoopError)?;
        let mut selected = provider.clone();
        selected.model = model.to_owned();
        let built = ProviderFactory::build(&selected, &CredentialStore::new())
            .map_err(OrchestratorError::Provider)?;
        return Ok((built, selected.model, Some(ProviderFactory::config_id(provider))));
    }

    // Removing the last configured route can leave a stale global model.
    // That model does not authorize a plugin or an environment key.
    let global = config
        .model_settings
        .as_ref()
        .and_then(|settings| non_empty(settings.global_default_model.as_deref()));
    if let (None, Some(global)) = (model, global) {
        return Err(OrchestratorError::AgentLoopError(format!(
            "no configured provider offers model '{global}'"
        )));
    }
    if config.primary_provider.as_deref().is_none_or(|p| p == "plugin") {
        // Use a stable order across processes. An explicit selection above
        // never falls through to this implicit choice.
        if let Some((_, plugin)) = plugins.iter().min_by_key(|(id, _)| *id) {
            return plugin_model(plugin, model);
        }
    }
    if let Some(model) = model {
        return Err(OrchestratorError::AgentLoopError(format!(
            "no configured provider offers model '{model}'"
        )));
    }
    environment_provider(|name| std::env::var(name).ok())
}

fn plugin_model(
    plugin: &Arc<dyn LlmProvider>,
    requested: Option<&str>,
) -> Result<ResolvedRunModel, OrchestratorError> {
    let model = non_empty(plugin.declared_model()).ok_or_else(|| {
        OrchestratorError::AgentLoopError(format!(
            "provider '{}' declares no model",
            plugin.provider_name()
        ))
    })?;
    if let Some(requested) = requested.filter(|name| *name != model) {
        return Err(OrchestratorError::AgentLoopError(format!(
            "provider '{}' does not declare model '{requested}'",
            plugin.provider_name()
        )));
    }
    Ok((plugin.clone(), model.to_string(), None))
}

fn environment_provider(
    key: impl Fn(&str) -> Option<String>,
) -> Result<ResolvedRunModel, OrchestratorError> {
    use concerto_providers::anthropic::AnthropicProvider;
    use concerto_providers::openai::{OpenAiProvider, UsageRequest};

    let present = |value: &String| !value.trim().is_empty();
    if let Some(key) = key("ANTHROPIC_API_KEY").filter(present) {
        let model = "claude-sonnet-4-6".to_string();
        let provider = AnthropicProvider::new(key, model.clone(), 15);
        return Ok((Arc::new(provider), model, None));
    }
    if let Some(key) = key("OPENAI_API_KEY").filter(present) {
        let model = "gpt-4o".to_string();
        let provider = OpenAiProvider::new(key, model.clone(), 15)
            .with_usage_request(UsageRequest::IncludeStreamUsage);
        return Ok((Arc::new(provider), model, None));
    }
    Err(OrchestratorError::AgentLoopError(
        "no LLM provider configured. Add a provider entry in config or set ANTHROPIC_API_KEY/OPENAI_API_KEY".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_connector_and_model_match_even_when_the_other_key_is_blank() {
        for (name, expected, model) in [
            ("ANTHROPIC_API_KEY", "anthropic", "claude-sonnet-4-6"),
            ("OPENAI_API_KEY", "openai", "gpt-4o"),
        ] {
            let (connector, selected, id) = environment_provider(|key| {
                Some(if key == name { "local-fixture" } else { " " }.to_string())
            })
            .unwrap();
            assert_eq!(connector.provider_name(), expected);
            assert_eq!(selected, model);
            assert!(id.is_none());
        }
        assert!(environment_provider(|_| None).is_err());
    }

    #[test]
    fn removing_the_last_provider_does_not_redirect_a_stale_default() {
        let config = AppConfig {
            model_settings: Some(concerto_config::ModelSettings {
                global_default_model: Some("retired".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = resolve_provider_and_model(&config, None, None, &HashMap::new());
        assert!(
            matches!(result, Err(OrchestratorError::AgentLoopError(text)) if text.contains("retired"))
        );
    }

    #[test]
    fn unknown_destinations_never_fall_through_to_environment_keys() {
        let config = AppConfig::default();
        for (id, model) in [(Some("missing"), None), (None, Some("missing"))] {
            let result = resolve_provider_and_model(&config, id, model, &HashMap::new());
            assert!(
                matches!(result, Err(OrchestratorError::AgentLoopError(text)) if text.contains("missing"))
            );
        }
    }
}
