use omgui_account_api::McpTransport;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub trait McpStore: Send + Sync {
    fn load_servers(&self) -> omgui_util_api::error::Result<BTreeMap<String, McpServer>>;
    fn save_servers(&self, servers: BTreeMap<String, McpServer>) -> omgui_util_api::error::Result<()>;
}

fn yes() -> bool { true }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "McpServerRepr")]
pub struct McpServer {
    pub enabled: bool,
    #[serde(flatten)] pub transport: McpTransport,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct McpServerRepr {
    #[serde(default = "yes")] enabled: bool,
    command: Option<String>,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    url: Option<String>,
    headers: BTreeMap<String, String>,
}

impl TryFrom<McpServerRepr> for McpServer {
    type Error = &'static str;

    fn try_from(r: McpServerRepr) -> Result<Self, Self::Error> {
        let transport = match (r.command, r.url) {
            (Some(command), None) if r.headers.is_empty() => McpTransport::Stdio { command, args: r.args, env: r.env },
            (None, Some(url)) if r.args.is_empty() && r.env.is_empty() => McpTransport::Http { url, headers: r.headers },
            (Some(_), Some(_)) => return Err("set `command` or `url`, not both"),
            (None, None) => return Err("set `command` (stdio) or `url` (HTTP)"),
            _ => return Err("`args` and `env` only apply to `command` servers, `headers` only to `url` ones"),
        };
        Ok(Self { transport, enabled: r.enabled })
    }
}
