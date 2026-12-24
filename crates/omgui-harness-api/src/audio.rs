use omgui_util_api::error::Result;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioCommand {
    StartLive,
    ConnectLive { sdp_offer: String },
    StopLive,
    MuteLive(bool),
}

pub type AudioRequest = crate::BoxFuture<Result<AudioResponse>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioResponse {
    LiveStarted { voice: String },
    LiveConnected { voice: String, sdp_answer: String },
    LiveMuted { muted: bool },
    LiveStopped,
}

harness_enum!(LivePhase + Deserialize + Serialize as "snake_case" { Connecting, Listening, Working, Speaking, Muted, Error });
harness_enum!(LiveRole + Deserialize + Serialize + PartialOrd + Ord as "snake_case" { User, Assistant });

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum AudioEvent {
    LivePhase { phase: LivePhase },
    LiveLevels { input: f32, output: f32 },
    LiveTranscript {
        role: LiveRole,
        turn: u64,
        text: String,
        #[serde(rename = "final")]
        is_final: bool,
    },
    LiveEnd { error: Option<String> },
    #[serde(skip)]
    Closed,
}
