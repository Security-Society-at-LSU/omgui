use omgui_settings_api::selector::{Selector, THINKING_LEVELS};
use omgui_util_api::error::{Errc, Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Component, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct JamOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_dir: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph_dirs: Option<Vec<PathBuf>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program_timeout_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_live: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest_items: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest_interval_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_prompt_titles: Option<usize>,
}

pub const JAM_MAX_DEPTH: usize = 8;

const JAM_PROJECT_DIR: &str = ".omp/jams";
const JAM_PERMISSIONS: &str = "ask";
const JAM_DIGEST_ITEMS: usize = 10;
const JAM_DIGEST_INTERVAL_SECS: u64 = 600;
const JAM_FIRST_PROMPT_TITLES: usize = 20;

pub fn jam_overrides_empty(value: &JamOverrides) -> bool { *value == JamOverrides::default() }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct JamSettings {
    pub permissions: String,
    pub project_dir: PathBuf,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub graph_dirs: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub program_timeout_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_live: Option<usize>,
    pub max_depth: usize,
    pub digest_items: usize,
    pub digest_interval_secs: u64,
    pub first_prompt_titles: usize,
}

static DEFAULTS: std::sync::LazyLock<JamSettings> = std::sync::LazyLock::new(JamSettings::default);

impl Default for JamSettings {
    fn default() -> Self {
        Self {
            permissions: JAM_PERMISSIONS.into(),
            project_dir: JAM_PROJECT_DIR.into(),
            graph_dirs: Vec::new(),
            model: None,
            effort: None,
            program_timeout_secs: Self::DEFAULT_PROGRAM_TIMEOUT_SECS,
            concurrency: None,
            max_live: None,
            max_depth: Self::DEFAULT_MAX_DEPTH,
            digest_items: JAM_DIGEST_ITEMS,
            digest_interval_secs: JAM_DIGEST_INTERVAL_SECS,
            first_prompt_titles: JAM_FIRST_PROMPT_TITLES,
        }
    }
}

impl JamSettings {
    pub const DEFAULT_MAX_DEPTH: usize = 4;
    pub const DEFAULT_PROGRAM_TIMEOUT_SECS: u64 = 600;

    pub fn is_default(&self) -> bool { self == &*DEFAULTS }

    pub fn with(&self, overrides: &JamOverrides) -> Self {
        Self {
            permissions: self.permissions.clone(),
            project_dir: overrides.project_dir.as_ref().unwrap_or(&self.project_dir).clone(),
            graph_dirs: overrides.graph_dirs.as_ref().unwrap_or(&self.graph_dirs).clone(),
            model: overrides.model.as_ref().or(self.model.as_ref()).cloned(),
            effort: overrides.effort.as_ref().or(self.effort.as_ref()).cloned(),
            program_timeout_secs: overrides.program_timeout_secs.unwrap_or(self.program_timeout_secs),
            concurrency: overrides.concurrency.or(self.concurrency),
            max_live: overrides.max_live.or(self.max_live),
            max_depth: overrides.max_depth.unwrap_or(self.max_depth),
            digest_items: overrides.digest_items.unwrap_or(self.digest_items),
            digest_interval_secs: overrides.digest_interval_secs.unwrap_or(self.digest_interval_secs),
            first_prompt_titles: overrides.first_prompt_titles.unwrap_or(self.first_prompt_titles),
        }
    }
}

fn invalid(key: impl Into<String>, reason: impl Into<String>) -> Error {
    omgui_util_api::error::err(Errc::InvalidArgument, format!("`{}` {}", key.into(), reason.into()))
}

pub fn validate_jam_overrides(overrides: &JamOverrides) -> Result<()> {
    DEFAULTS.validate_with(overrides)
}

impl JamSettings {
    pub fn validate(&self) -> Result<()> {
        self.validate_with(&JamOverrides::default())
    }

    fn validate_with(&self, overrides: &JamOverrides) -> Result<()> {
        let path = overrides.project_dir.as_deref().unwrap_or(&self.project_dir);
        if path.as_os_str().is_empty() || !path.components().all(|part| matches!(part, Component::CurDir | Component::Normal(_))) {
            return Err(invalid("jam.project_dir", "must be a non-empty project-relative path without `..`"));
        }
        for (i, path) in overrides.graph_dirs.as_deref().unwrap_or(&self.graph_dirs).iter().enumerate() {
            if !path.is_absolute() && path.strip_prefix("~").is_err() {
                return Err(invalid(format!("jam.graph_dirs[{i}]"), "must be an absolute path or start with `~/`"));
            }
        }
        if let Some(model) = overrides.model.as_deref().or(self.model.as_deref()) {
            Selector::parse(model).map_err(|error| invalid("jam.model", error.message))?;
        }
        if let Some(effort) = overrides.effort.as_deref().or(self.effort.as_deref())
            && !THINKING_LEVELS.contains(&effort)
        {
            return Err(invalid("jam.effort", format!("unknown thinking level `{effort}`")));
        }
        let timeout = overrides.program_timeout_secs.unwrap_or(self.program_timeout_secs);
        if timeout == 0 || timeout > u64::MAX / 1000 {
            return Err(invalid("jam.program_timeout_secs", "must be a positive timeout in seconds representable in milliseconds"));
        }
        if !(1..=86_400).contains(&overrides.digest_interval_secs.unwrap_or(self.digest_interval_secs)) {
            return Err(invalid("jam.digest_interval_secs", "must be between 1 and 86400"));
        }
        for (key, n) in [
            ("jam.concurrency", overrides.concurrency.or(self.concurrency)),
            ("jam.max_live", overrides.max_live.or(self.max_live)),
        ] {
            if n == Some(0) {
                return Err(invalid(key, "must be at least 1"));
            }
        }
        for (key, n, min, max) in [
            ("jam.max_depth", overrides.max_depth.unwrap_or(self.max_depth), 1, JAM_MAX_DEPTH),
            ("jam.digest_items", overrides.digest_items.unwrap_or(self.digest_items), 1, 50),
            ("jam.first_prompt_titles", overrides.first_prompt_titles.unwrap_or(self.first_prompt_titles), 0, 100),
        ] {
            if !(min..=max).contains(&n) {
                return Err(invalid(key, format!("must be between {min} and {max}")));
            }
        }
        Ok(())
    }
}

#[cfg(test)] mod tests;
