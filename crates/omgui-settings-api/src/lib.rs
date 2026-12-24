pub mod front_matter;
pub mod mcp;
pub mod selector;
pub mod theme;
pub mod validation;

use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, BTreeSet}, path::PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmpFiles { pub agent_dir: PathBuf }

impl OmpFiles {
    pub fn new(agent_dir: impl Into<PathBuf>) -> Self { Self { agent_dir: agent_dir.into() } }
    pub fn config(&self) -> PathBuf { self.agent_dir.join("config.yml") }
    pub fn models(&self) -> PathBuf { self.agent_dir.join("models.yml") }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectTools {
    pub disabled_tools: BTreeSet<String>,
    pub disabled_mcp_tools: BTreeMap<String, BTreeSet<String>>,
}

impl ProjectTools {
    pub fn mcp_tool_enabled(&self, server: &str, tool: &str) -> bool { self.disabled_mcp_tools.get(server).is_none_or(|tools| !tools.contains(tool)) }
}

pub const DEFAULT_PORT: u16 = 31415;

fn docker_image() -> String { "debian:stable-slim".to_owned() }
fn yes() -> bool { true }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxSettings {
    #[serde(default = "docker_image")] pub docker_image: String,
    #[serde(default)] pub docker_network: bool,
    #[serde(skip_serializing_if = "Option::is_none")] pub firecracker_kernel: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")] pub firecracker_rootfs: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")] pub vm_disk: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")] pub vm_kernel: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub ssh_hosts: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum TailscaleMode {
    #[default]
    Off,
    System,
    Builtin,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscaleSettings {
    #[serde(default)] pub mode: TailscaleMode,
    #[serde(default, skip_serializing_if = "String::is_empty")] pub hostname: String,
    #[serde(default = "yes")] pub ssh_routing: bool,
}

pub const DEFAULT_TAILSCALE: TailscaleSettings = TailscaleSettings {
    mode: TailscaleMode::Off,
    hostname: String::new(),
    ssh_routing: true,
};

impl Default for TailscaleSettings {
    fn default() -> Self {
        DEFAULT_TAILSCALE
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHost {
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")] pub user: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")] pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")] pub proxy_jump: Option<String>,
    #[serde(default)] pub allowed_paths: Vec<String>,
    #[serde(default = "yes")] pub read_only: bool,
    #[serde(default)] pub commands: bool,
    #[serde(default)] pub auto_approve: bool,
}

pub trait TileDefinition: Serialize + std::fmt::Debug {
    fn id(&self) -> &str;
}
