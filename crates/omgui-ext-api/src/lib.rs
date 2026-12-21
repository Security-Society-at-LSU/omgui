mod protocol;
mod transport;

pub use protocol::*;
pub use transport::*;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub manifest: u32,
    pub id: String,
    pub version: String,
    pub title: String,
    pub trust: Trust,
    pub enabled_by_default: bool,
    pub permissions: Vec<Capability>,
    pub contributes: Contributions,
    pub entry: Entry,
}

pub fn valid_id(id: &str) -> bool {
    (2..=32).contains(&id.len()) && id.as_bytes()[0].is_ascii_lowercase()
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

macro_rules! manifest_enum {
    ($name:ident $(+ $extra:ident)? { $($variant:ident $(=> $wire:literal)?),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize $(, $extra)?)]
        #[serde(rename_all = "camelCase")]
        pub enum $name { $($(#[serde(rename = $wire)])? $variant),+ }
    };
}

manifest_enum!(Trust { Bundled, Trusted, Local, Imported });

manifest_enum!(Capability + Hash {
    Ui,
    SessionsRead => "sessions.read",
    SessionsSpawn => "sessions.spawn",
    SessionsSend => "sessions.send",
    SessionsNotice => "sessions.notice",
    ToolsRegister => "tools.register",
    CommandsRegister => "commands.register",
    StorageExtension => "storage.extension",
    ExecGated => "exec.gated",
});

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Contributions {
    #[serde(skip_serializing_if = "Vec::is_empty")] pub tiles: Vec<Tile>,
    #[serde(skip_serializing_if = "Vec::is_empty")] pub slots: Vec<Slot>,
    #[serde(skip_serializing_if = "Vec::is_empty")] pub notices: Vec<Notice>,
    #[serde(skip_serializing_if = "Vec::is_empty")] pub commands: Vec<Command>,
    #[serde(skip_serializing_if = "Vec::is_empty")] pub tools: Vec<Tool>,
    #[serde(skip_serializing_if = "Option::is_none")] pub settings: Option<Settings>,
    #[serde(skip_serializing_if = "Vec::is_empty")] pub gated_actions: Vec<GatedAction>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tile {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")] pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")] pub lifecycle: Option<String>,
    pub view: View,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct View { pub kind: ViewKind, pub entry: String }

manifest_enum!(ViewKind { Builtin, Tree, Frame });

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Slot { pub slot: SlotPoint, pub id: String }

manifest_enum!(SlotPoint {
    ChatReviewBanner => "chat.reviewBanner",
    TranscriptNotice => "transcript.notice",
    ComposerAccessory => "composer.accessory",
    DecisionsAccessory => "decisions.accessory",
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Notice { pub role: String, pub label: String }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Command {
    pub name: String,
    #[serde(default)] pub aliases: Vec<String>,
    pub r#match: CommandMatch,
    pub description: String,
}

manifest_enum!(CommandMatch { Slash, LeadingKeyword });

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
    pub destructive: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings { pub schema: Value, pub scopes: Vec<Scope> }

manifest_enum!(Scope { User, Session });

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GatedAction { pub action: String, pub tiles: Vec<String>, pub surfaces: Vec<String> }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry { pub runtime: Runtime, pub main: String }

manifest_enum!(Runtime { Native, Js });
