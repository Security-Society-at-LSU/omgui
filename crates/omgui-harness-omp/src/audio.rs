use std::time::Duration;

use omgui_harness_api::{AudioCommand, AudioRequest, AudioResponse, unsupported};
use omgui_util_api::error::{Errc, Result};
use serde::Deserialize;
use serde_json::Value;

use super::rpc::{Command, RpcClient};
use super::HARNESS;

const CAPABILITY_TIMEOUT: Duration = Duration::from_secs(2);
const LIVE_TIMEOUT: Duration = Duration::from_secs(60);
pub async fn probe(client: &RpcClient) -> bool {
    matches!(tokio::time::timeout(CAPABILITY_TIMEOUT, client.request_value(Command::LiveStop)).await, Ok(Ok(_)))
}

pub fn request(client: &RpcClient, supported: bool, command: AudioCommand) -> Result<AudioRequest> {
    if !supported {
        return Err(unsupported(HARNESS, "live voice"));
    }
    let (wire, response): (_, fn(Value) -> Result<AudioResponse>) = match command {
        AudioCommand::StartLive => (Command::LiveStart { voice: None, instructions: None }, |value| {
            #[derive(Deserialize)]
            struct Started { voice: String }
            Ok(AudioResponse::LiveStarted { voice: decode::<Started>(value)?.voice })
        }),
        AudioCommand::ConnectLive { sdp_offer } => (Command::LiveConnect { sdp_offer, voice: None, instructions: None }, |value| {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Connected { voice: String, sdp_answer: String }
            let Connected { voice, sdp_answer } = decode(value)?;
            Ok(AudioResponse::LiveConnected { voice, sdp_answer })
        }),
        AudioCommand::StopLive => (Command::LiveStop, |_| Ok(AudioResponse::LiveStopped)),
        AudioCommand::MuteLive(muted) => (Command::LiveMute { muted: Some(muted) }, |value| {
            #[derive(Deserialize)]
            struct Muted { muted: bool }
            Ok(AudioResponse::LiveMuted { muted: decode::<Muted>(value)?.muted })
        }),
    };
    let pending = client.begin_request_as(client.reserve_id(), wire)?;
    Ok(Box::pin(async move {
        let value = tokio::time::timeout(LIVE_TIMEOUT, pending).await.map_err(|_| omgui_util_api::error::err(Errc::Timeout, "omp timed out responding to the audio command"))??;
        response(value)
    }))
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|error| omgui_util_api::error::err(Errc::Protocol, error.to_string()))
}
