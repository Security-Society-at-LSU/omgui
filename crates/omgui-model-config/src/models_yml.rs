use std::path::Path;

use omgui_util_api::error::{Context, Result};
use omgui_fs::Snapshot;

use omgui_settings_api::validation::SettingsValidator;
use super::yaml::{Yaml, YamlDocument};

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

#[derive(Debug, Clone)]
pub struct ModelsYml {
    pub(crate) doc: YamlDocument,
    snapshot: Snapshot,
}

impl ModelsYml {
    pub fn load(path: &Path) -> Result<Self> {
        let snapshot = Snapshot::load(path).with_context(|| path.display())?;
        let doc = YamlDocument::from_snapshot(&snapshot)?;
        Ok(Self { doc, snapshot })
    }

    pub fn snapshot(&self) -> &Snapshot { &self.snapshot }
    pub fn text(&self) -> &str { self.doc.text() }
    pub fn save(&mut self) -> Result<()> { self.snapshot.save_checked(self.doc.text().as_bytes()) }
    pub async fn validate(&self, validator: &dyn SettingsValidator<serde_json::Value>) -> Result<()> { validator.check_models(self.doc.text()).await }

    pub(crate) fn providers(&self) -> impl Iterator<Item = (&str, &Yaml)> {
        self.doc.get(&["providers"]).and_then(Yaml::as_hash).into_iter().flatten()
            .filter_map(|(key, value)| Some((key.as_str()?, value)))
    }
}

pub(crate) fn api_key(provider: &Yaml) -> Option<ApiKeySetting> {
    provider["apiKey"].as_str().map(|key| match key {
        _ if key.starts_with('!') => ApiKeySetting::Command,
        _ if is_env_var_name(key) => ApiKeySetting::EnvVar(key.to_owned()),
        _ => ApiKeySetting::Literal,
    })
}
