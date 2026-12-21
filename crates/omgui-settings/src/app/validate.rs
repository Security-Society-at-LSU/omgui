use super::{CHAT_LINE_LENGTH_MAX, CHAT_LINE_LENGTH_MIN, CHAT_TEXT_SIZE_MAX, CHAT_TEXT_SIZE_MIN, CHAT_TEXT_SIZE_STEP, Config, Relay, invalid, valid_chat_text_size};
use omgui_util_api::error::Result;
use omgui_util_api::text::is_http_url;
use omgui_account_api::McpTransport;
use omgui_core_api::answer;

const PORT: &str = "must be between 1 and 65535";
const EMPTY: &str = "must not be empty";
const POSITIVE: &str = "must be at least 1";

fn each<K: AsRef<str>, T, R: std::fmt::Display>(
    path: &str, map: impl IntoIterator<Item = (K, T)>, reason: impl Fn(T) -> Option<R>,
) -> Result<()> {
    for (key, item) in map {
        if let Some(error) = reason(item) {
            return Err(invalid(path.replacen('*', key.as_ref(), 1), error));
        }
    }
    Ok(())
}

impl Config {
    pub fn check_chat_line_length(length: Option<u16>) -> std::result::Result<(), String> {
        length.is_none_or(|l| (CHAT_LINE_LENGTH_MIN..=CHAT_LINE_LENGTH_MAX).contains(&l)).then_some(())
            .ok_or_else(|| format!("must be between {CHAT_LINE_LENGTH_MIN} and {CHAT_LINE_LENGTH_MAX}"))
    }

    pub fn check_chat_text_size(size: u16) -> std::result::Result<(), String> {
        valid_chat_text_size(size).then_some(())
            .ok_or_else(|| format!("must be a multiple of {CHAT_TEXT_SIZE_STEP} between {CHAT_TEXT_SIZE_MIN} and {CHAT_TEXT_SIZE_MAX}"))
    }

    pub fn validate(&self) -> Result<()> {
        if self.harness.default.trim().is_empty() { return Err(invalid("harness.default", "must name a harness")); }
        each("harness.executables.*", &self.harness.executables, |p| p.as_os_str().is_empty().then_some(EMPTY))?;
        if self.network.port == 0 { return Err(invalid("network.port", PORT)); }
        if let Relay::Url(url) = &self.network.relay && !is_http_url(url) {
            return Err(invalid("network.relay", format!("must be \"default\", \"off\" or an http(s) URL, found {url:?}")));
        }
        Self::check_chat_line_length(self.chat_line_length).map_err(|e| invalid("chat_line_length", e))?;
        Self::check_chat_text_size(self.chat_text_size).map_err(|e| invalid("chat_text_size", e))?;
        if !self.composer_glow.valid_colors() { return Err(invalid("composer_glow.colors", "must contain three #RRGGBB colors")); }
        if let Some(ts) = &self.network.tailscale {
            let name = &ts.hostname;
            if name.len() > 63 || name.starts_with('-') || name.ends_with('-') || name.bytes().any(|b| !b.is_ascii_alphanumeric() && b != b'-') {
                return Err(invalid("network.tailscale.hostname",
                    "must be a DNS label of at most 63 ASCII alphanumeric or hyphen characters, beginning and ending with an alphanumeric character"));
            }
        }
        if self.updater.check_interval_secs == 0 { return Err(invalid("updater.check_interval_secs", POSITIVE)); }
        self.unattended.validate()?;
        if self.mcp_servers.keys().any(|k| k.trim().is_empty()) { return Err(invalid("mcp_servers", "server names must not be empty")); }
        each("mcp_servers.*.command", &self.mcp_servers, |s| match &s.transport {
            McpTransport::Stdio { command, .. } => command.trim().is_empty().then_some(EMPTY),
            McpTransport::Http { .. } => None,
        })?;
        each("mcp_servers.*.url", &self.mcp_servers, |s| match &s.transport {
            McpTransport::Http { url, .. } => (!is_http_url(url)).then(|| format!("must be an http(s) URL, found {url:?}")),
            McpTransport::Stdio { .. } => None,
        })?;
        each("remote_hosts.*.host", &self.remote_hosts, |h| h.host.trim().is_empty().then_some(EMPTY))?;
        each("remote_hosts.*.port", &self.remote_hosts, |h| (h.port == Some(0)).then_some(PORT))?;
        each("remote_hosts.*.allowed_paths", &self.remote_hosts, |h| {
            let bad = h.allowed_paths.iter().find(|p| !p.starts_with('/') || p.split('/').any(|part| part == ".."))?;
            Some(format!("must hold absolute paths without `..`, found {bad:?}"))
        })
    }
}

impl super::UnattendedSettings {
    fn validate(&self) -> Result<()> {
        let defaults = [("approval", &self.approval), ("question", &self.question), ("plan", &self.plan), ("form", &self.form)];
        each("unattended.*.timeout_secs", defaults, |d| d.as_ref().is_some_and(|d| d.timeout_secs == 0).then_some(POSITIVE))?;
        let choice = |kind: &str, default: &Option<super::DecisionDefault>, allowed: &[&str]| {
            if let Some(d) = default && !allowed.contains(&d.answer.as_str()) {
                return Err(invalid(kind, format!("must be one of {}, found {:?}", allowed.join(", "), d.answer)));
            }
            Ok(())
        };
        choice("unattended.approval.answer", &self.approval, &[answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY])?;
        if self.question.as_ref().is_some_and(|d| d.answer.trim().is_empty()) { return Err(invalid("unattended.question.answer", EMPTY)); }
        choice("unattended.plan.answer", &self.plan, &[answer::APPROVE, answer::REJECT])?;
        if let Some(d) = &self.form {
            serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&d.answer)
                .map_err(|e| invalid("unattended.form.answer", format!("must be a JSON object: {e}")))?;
        }
        Ok(())
    }
}
