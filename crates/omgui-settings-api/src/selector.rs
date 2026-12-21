use std::fmt;

use omgui_util_api::error::{Errc, Error, Result, err};

pub fn invalid(field: &str, reason: impl fmt::Display) -> Error {
    err(Errc::InvalidArgument, format!("invalid value for {field}: {reason}"))
}

pub const EFFORTS: [&str; 6] = ["off", "minimal", "low", "medium", "high", "xhigh"];

pub const THINKING_LEVELS: [&str; 9] = ["off", "minimal", "low", "medium", "high", "xhigh", "max", "auto", "inherit"];

pub const BUILTIN_ROLES: [&str; 16] = [
    "default", "smol", "slow", "vision", "plan", "commit", "tiny", "memory", "task", "advisor", "widget",
    "image", "web", "speech", "dictation", "judge",
];

pub fn validate_role_name(role: &str) -> Result<()> {
    (!role.is_empty() && role.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
        .then_some(()).ok_or_else(|| invalid("role", format_args!("`{role}` must be letters, digits, `_` or `-`")))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selector {
    target: String,
    pub thinking: Option<String>,
}

impl Selector {
    pub fn parse_launch(text: &str) -> Result<Self> {
        if text.len() > 256 || text.starts_with('-') || text.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(invalid("selector", "must be at most 256 bytes, contain no whitespace or control characters, and not start with `-`"));
        }
        Self::parse(text)
    }

    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        let (body, thinking) = match text.rsplit_once(':') {
            Some((body, level)) if THINKING_LEVELS.contains(&level) => (body, Some(level.to_owned())),
            _ => (text, None),
        };
        if let Some(role) = body.strip_prefix('@') {
            validate_role_name(role)?;
        } else if body.is_empty() || body.chars().any(|c| c.is_whitespace() || c.is_control() || c == ',') {
            return Err(invalid("selector", format_args!("`{body}` must be non-empty without spaces or commas")));
        }
        Ok(Self { target: body.to_owned(), thinking })
    }

    pub fn role_name(&self) -> Option<&str> { self.target.strip_prefix('@') }
    pub fn model_name(&self) -> Option<&str> { (!self.target.starts_with('@')).then_some(&self.target) }
    pub fn thinking(&self) -> Option<&str> { self.thinking.as_deref() }

    pub fn validate(&self) -> Result<()> {
        match self.thinking() {
            Some(level) if !THINKING_LEVELS.contains(&level) => Err(invalid("selector", format_args!("unknown thinking level `{level}`"))),
            _ => Ok(()),
        }
    }
}

impl fmt::Display for Selector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.target)?;
        self.thinking().map_or(Ok(()), |t| write!(f, ":{t}"))
    }
}

pub fn split_model(selector: &str) -> Option<(&str, &str)> {
    selector.split_once('/').filter(|(provider, id)| !provider.is_empty() && !id.is_empty())
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ModelInfo { pub selector: String, pub name: String, pub provider: String }

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct RoleAssignment { pub role: String, pub selector: String }

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Catalog { pub models: Vec<ModelInfo>, pub roles: Vec<RoleAssignment> }

#[cfg(test)]
mod tests;
