use omgui_core_api::{DecisionKind, SCHEMA_VERSION};
use serde::{Deserialize, Serialize};

harness_enum!(Feature + Hash + Serialize + Deserialize {
    Fork, Rewind, Compaction, ClearContext, CancelSubagent, SessionOptions, Shell, Subagents,
    SubagentMessages, PlanMode, OmpTools, AdvisorRules, RewindInPlace, SessionExtras, LiveVoice,
    McpAuth, McpPluginDirs, SubagentTranscripts, FastMode, NativeTitles,
});
harness_enum!(ModelSwitch + Default + Serialize + Deserialize { #[default] Never, PerTurn, PerCall });
harness_enum!(ContextDelivery + Hash + Serialize + Deserialize { SystemPrompt, ContextFile, McpResource });

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub schema_version: u32,
    pub features: Vec<Feature>,
    pub model_switch: ModelSwitch,
    pub decisions: Vec<DecisionKind>,
    pub context_delivery: Vec<ContextDelivery>,
    pub host_tools: bool,
    pub mcp_servers: bool,
    pub sandbox_only: bool,
    pub queue_mid_turn: bool,
    pub effort: bool,
    pub import: bool,
    pub export: bool,
}

impl Capabilities {
    pub fn interactive(features: Vec<Feature>, extra: &[DecisionKind]) -> Self {
        let decisions = [DecisionKind::Approval, DecisionKind::Question].into_iter().chain(extra.iter().copied()).collect();
        Self { schema_version: SCHEMA_VERSION, model_switch: ModelSwitch::PerTurn, features, decisions, ..Self::default() }
    }

    pub fn host_tools() -> Self { Self { host_tools: true, ..Self::default() } }

    pub fn mcp_servers() -> Self { Self { mcp_servers: true, ..Self::default() } }

    pub fn has(&self, feature: Feature) -> bool { self.features.contains(&feature) }
}
