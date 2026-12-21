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
            permissions: "ask".into(),
            project_dir: ".omp/jams".into(),
            graph_dirs: Vec::new(),
            model: None,
            effort: None,
            program_timeout_secs: Self::DEFAULT_PROGRAM_TIMEOUT_SECS,
            concurrency: None,
            max_live: None,
            max_depth: Self::DEFAULT_MAX_DEPTH,
            digest_items: 10,
            digest_interval_secs: 600,
            first_prompt_titles: 20,
        }
    }
}

fn invalid(key: impl std::fmt::Display, reason: impl std::fmt::Display) -> Error {
    omgui_util_api::error::err(Errc::InvalidArgument, format!("`jam.{key}` {reason}"))
}

fn check_range<T: Ord + std::fmt::Display>(key: &str, value: T, bounds: std::ops::RangeInclusive<T>) -> Result<()> {
    if !bounds.contains(&value) {
        return Err(invalid(key, format_args!("must be between {} and {}", bounds.start(), bounds.end())));
    }
    Ok(())
}

pub fn validate_jam_overrides(overrides: &JamOverrides) -> Result<()> {
    DEFAULTS.validate_with(overrides)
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

    pub fn validate(&self) -> Result<()> {
        self.validate_with(&JamOverrides::default())
    }

    fn validate_with(&self, overrides: &JamOverrides) -> Result<()> {
        let path = overrides.project_dir.as_deref().unwrap_or(&self.project_dir);
        if path.as_os_str().is_empty() || !path.components().all(|part| matches!(part, Component::CurDir | Component::Normal(_))) {
            return Err(invalid("project_dir", "must be a non-empty project-relative path without `..`"));
        }
        for (i, path) in overrides.graph_dirs.as_deref().unwrap_or(&self.graph_dirs).iter().enumerate() {
            if !path.is_absolute() && path.strip_prefix("~").is_err() {
                return Err(invalid(format_args!("graph_dirs[{i}]"), "must be an absolute path or start with `~/`"));
            }
        }
        if let Some(model) = overrides.model.as_deref().or(self.model.as_deref()) {
            Selector::parse(model).map_err(|error| invalid("model", error.message))?;
        }
        if let Some(effort) = overrides.effort.as_deref().or(self.effort.as_deref())
            && !THINKING_LEVELS.contains(&effort)
        {
            return Err(invalid("effort", format_args!("unknown thinking level `{effort}`")));
        }
        let timeout = overrides.program_timeout_secs.unwrap_or(self.program_timeout_secs);
        if timeout == 0 || timeout > u64::MAX / 1000 {
            return Err(invalid("program_timeout_secs", "must be a positive timeout in seconds representable in milliseconds"));
        }
        check_range("digest_interval_secs", overrides.digest_interval_secs.unwrap_or(self.digest_interval_secs), 1..=86_400)?;
        for (key, n) in [
            ("concurrency", overrides.concurrency.or(self.concurrency)),
            ("max_live", overrides.max_live.or(self.max_live)),
        ] {
            if n == Some(0) {
                return Err(invalid(key, "must be at least 1"));
            }
        }
        check_range("max_depth", overrides.max_depth.unwrap_or(self.max_depth), 1..=JAM_MAX_DEPTH)?;
        check_range("digest_items", overrides.digest_items.unwrap_or(self.digest_items), 1..=50)?;
        check_range("first_prompt_titles", overrides.first_prompt_titles.unwrap_or(self.first_prompt_titles), 0..=100)
    }
}

#[cfg(test)] mod tests;
