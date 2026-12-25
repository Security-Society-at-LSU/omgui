use super::models_yml::{ApiKeySetting, ModelsYml, api_key};

pub fn env_present(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

pub fn credential_hint(models: &ModelsYml, provider: &str, builtin: bool, has_env: impl Fn(&str) -> bool) -> Option<(Option<String>, String)> {
    let names = BUILTIN_KEYS.iter().find(|(id, ..)| *id == provider).map_or(&[][..], |&(_, _, names)| names);
    let hint = match models.doc.get(&["providers", provider]).and_then(api_key) {
        Some(ApiKeySetting::Command) => (
            Some("a secret command (models.yml)".into()),
            "Configured through an omp models.yml secret command. Manage the credential with the command's own secret manager; omp runs it when making a request.".into(),
        ),
        Some(ApiKeySetting::EnvVar(name)) => (
            Some(format!("{name} (models.yml)")),
            format!("Configured through models.yml: set {name} in your shell or an omp .env file before starting omp."),
        ),
        Some(ApiKeySetting::Literal) => (
            Some("models.yml".into()),
            "Configured in omp models.yml. For safer storage, replace the inline value with an environment variable name or a !secret command.".into(),
        ),
        None => {
            if let Some(&name) = names.iter().find(|name| has_env(name)) {
                return Some((Some(name.into()), format!("Configured through {name}. Manage it in your shell or an omp .env file; restart omp to pick up changes.")));
            }
            if builtin { return None; }
            let setup = if names.is_empty() { "Use omp's own login".into() } else { format!("Set {} in your shell or an omp .env file", names.join(" or ")) };
            (None, format!("{setup} or configure providers.{provider}.apiKey in omp models.yml as an environment variable name or !secret command. Never paste a key into this app."))
        }
    };
    Some(hint)
}

#[rustfmt::skip]
static BUILTIN_KEYS: &[(&str, bool, &[&str])] = &[
    ("anthropic", true, &["ANTHROPIC_OAUTH_TOKEN", "ANTHROPIC_API_KEY"]), ("openai", true, &["OPENAI_API_KEY"]), ("openai-codex", false, &["OPENAI_CODEX_OAUTH_TOKEN"]),
    ("google", true, &["GEMINI_API_KEY"]), ("groq", true, &["GROQ_API_KEY"]), ("openrouter", true, &["OPENROUTER_API_KEY"]), ("mistral", true, &["MISTRAL_API_KEY"]),
    ("xai", true, &["XAI_API_KEY"]), ("deepseek", true, &["DEEPSEEK_API_KEY"]), ("together", true, &["TOGETHER_API_KEY"]), ("fireworks", true, &["FIREWORKS_API_KEY"]),
    ("cerebras", true, &["CEREBRAS_API_KEY"]), ("ollama", false, &["OLLAMA_API_KEY"]), ("lm-studio", false, &["LM_STUDIO_API_KEY"]), ("llama.cpp", false, &["LLAMA_CPP_API_KEY"]),
    ("litellm", false, &["LITELLM_API_KEY"]), ("bifrost", false, &["BIFROST_API_KEY"]), ("typesafe", false, &["TYPESAFE_API_KEY"]), ("azure", true, &["AZURE_OPENAI_API_KEY"]),
    ("github-copilot", false, &["COPILOT_GITHUB_TOKEN"]), ("cursor", false, &["CURSOR_ACCESS_TOKEN"]), ("zai", false, &["ZAI_API_KEY"]),
    ("moonshot", true, &["MOONSHOT_API_KEY"]), ("kimi-code", true, &["KIMI_API_KEY"]), ("kimi-code-global", true, &["KIMI_CODE_GLOBAL_API_KEY"]), ("minimax", false, &["MINIMAX_API_KEY"]), ("huggingface", false, &["HUGGINGFACE_HUB_TOKEN", "HF_TOKEN"]),
    ("amazon-bedrock", true, &["AWS_BEARER_TOKEN_BEDROCK"]), ("google-vertex", true, &["GOOGLE_CLOUD_API_KEY"]),
];

pub fn candidates(models: &ModelsYml) -> impl Iterator<Item = (&str, bool)> {
    let custom = models.providers().filter(|(_, p)| p["apiKey"].as_str().is_some() || p["baseUrl"].as_str().is_some());
    let builtin = BUILTIN_KEYS.iter().filter(|&&(id, listed, _)| listed && models.doc.get(&["providers", id]).is_none());
    custom.map(|(id, _)| (id, false)).chain(builtin.map(|&(id, ..)| (id, true)))
}

#[cfg(test)]
mod tests;
