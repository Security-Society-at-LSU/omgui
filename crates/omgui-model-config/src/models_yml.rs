use omgui_util_api::error::Result;
use omgui_settings_api::validation::SettingsValidator;
use super::yaml::{Yaml, YamlFile};

pub const APIS: [&str; 15] = [
    "openai-completions", "openai-responses", "openai-codex-responses", "azure-openai-responses", "anthropic-messages",
    "bedrock-converse-stream", "google-generative-ai", "google-vertex", "typesafe", "openrouter-decisions", "openai-decisions",
    "google-decisions", "workers-ai-systemone", "liquid-systemone", "nace-systemone",
];

use serde as _;
omgui_util_api::str_enum! {
    #[derive(Default)]
    pub AuthMode { #[default] ApiKey => "apiKey", None => "none", OAuth => "oauth" }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiKeySetting { EnvVar(String), Command, Literal }

pub fn is_env_var_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_uppercase() || c == '_')
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

pub fn is_provider_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

pub type ModelsYml = YamlFile<()>;

impl ModelsYml {
    pub async fn validate(&self, validator: &dyn SettingsValidator<serde_json::Value>) -> Result<()> { validator.check_models(self.doc.text()).await }

    pub(crate) fn providers(&self) -> impl Iterator<Item = (&str, &Yaml)> {
        self.doc.entries(&["providers"])
    }
}

pub(crate) fn api_key(provider: &Yaml) -> Option<ApiKeySetting> {
    provider["apiKey"].as_str().map(|key| match key {
        _ if key.starts_with('!') => ApiKeySetting::Command,
        _ if is_env_var_name(key) => ApiKeySetting::EnvVar(key.to_owned()),
        _ => ApiKeySetting::Literal,
    })
}
