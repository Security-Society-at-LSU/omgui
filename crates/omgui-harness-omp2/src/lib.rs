use std::sync::Arc;
pub mod mapper;
pub mod wire;

pub use mapper::Omp2Mapper;

use omgui_engine::{Cmd, Dialect, Engine, Frame, Out, Probe, Start};
use omgui_rpc::rpc::{Framing, Incoming, RpcError, id_key, v1_command, v1_result};
use omgui_harness_api::{Capabilities, DeliveryError, Feature, HarnessModel, Prompt, unsupported};
use omgui_harness_runtime::SessionConfig;
use omgui_core_api::{SessionMode, TurnStatus};
use omgui_util_api::error::{Errc, Result, err};
use serde::Deserialize;
use serde_json::{Value as Json, json};
use tokio::process::Command;
use wire::{Input, ModelEntry, Reply};

pub const HARNESS: &str = "omp2";
pub const EXECUTABLE: &str = "omp";

struct Frames;

impl Framing for Frames {
    fn request(&self, id: &Json, method: &str, params: Json) -> Json {
        v1_command(id, method, params)
    }

    fn response(&self, _: Json, _: &str, result: Result<Json, RpcError>) -> Json {
        result.unwrap_or_default()
    }

    fn classify(&self, msg: Json, _: &dyn Fn(&str) -> bool) -> Option<Incoming> {
        if msg["type"] != "response" {
            return Some(Incoming::Notification { method: String::new(), params: msg });
        }
        Some(Incoming::Response { id: id_key(&msg["id"]), result: v1_result(&msg) })
    }
}

pub static DIALECT: Dialect<Omp2Mapper> = Dialect {
    harness: HARNESS,
    framing: &Frames,
    caps: |_| Capabilities {
        effort: true,
        ..Capabilities::interactive(vec![Feature::Compaction, Feature::Subagents, Feature::OmpTools, Feature::AdvisorRules], &[])
    },
    launch,
    setup: |e, _, _| Box::pin(async move {
        e.request("set_dom_subscription", json!({ "enabled": true })).await.map_err(|error| match error.code {
            Errc::Rejected => err(Errc::Unsupported, format!("doesn't stream omp2's DOM: {}", error.message)),
            _ => error,
        })?;
        Ok(e.request("get_state", json!({})).await?["sessionId"].as_str().map(str::to_owned))
    }),
    decode: |m, w, frame| {
        if let Frame::Note(_, frame) = frame {
            m.input(w, Input::deserialize(frame)?)?;
        }
        Ok(Out::Frames(Vec::new()))
    },
    prompt: |e, prompt| Box::pin(async move {
        let params = prompt_params(&prompt).await.map_err(DeliveryError::Rejected)?;
        e.with(|m, w| m.begin(w, &prompt).map(drop)).map_err(DeliveryError::Rejected)?;
        let sent = e.request("prompt", params).await;
        if sent.is_err() {
            e.with(|m, w| m.finish(w, TurnStatus::Error)).map_err(DeliveryError::Uncertain)?;
        }
        sent.map(drop).map_err(DeliveryError::Uncertain)
    }),
    command: |e, cmd| Box::pin(command(e, cmd)),
    approval_mode: |_, _| None,
    models: |e| Box::pin(models(e)),
    ledger: |m| &mut m.ledger,
    quit: Some(|| json!({ "type": "quit", "id": "omgui-quit" })),
    new_mapper: |root, _| Ok(Omp2Mapper::new(root)),
    resume_mapper: |dom, _| Ok(Omp2Mapper::from_dom(dom)),
    probe: Probe::Session,
    qualify: None,
    support: None,
    launch_review: |_| Ok(Vec::new()),
};

fn launch(command: &mut Command, config: &SessionConfig, start: &Start<'_>) -> Result<()> {
    let tools = !config.mcp_servers.is_empty() || !config.host_tools.is_empty() || !config.disabled_tools.is_empty();
    let refuse = |what| Err(unsupported(HARNESS, what));
    match start {
        Start::Fork(_) => return refuse("fork"),
        _ if tools => return refuse("configuring tools over omp2 RPC"),
        _ if config.context.is_some() => return refuse("injecting project context over omp2 RPC"),
        _ if config.instructions.is_some() => return refuse("system instructions over omp2 RPC"),
        _ if config.model_role.is_some() || config.mode.is_some_and(|mode| mode != SessionMode::Normal) => return refuse("model roles or mode over omp2 RPC"),
        _ => {}
    }
    command.args(["--mode", "rpc"]);
    for (flag, value) in [("--resume", start.native()), ("--model", config.model.as_deref()), ("--thinking", config.effort.as_deref())] {
        command.args(value.map(|value| [flag, value]).into_iter().flatten());
    }
    Ok(())
}

async fn command(e: &Engine<Omp2Mapper>, cmd: Cmd) -> Result<Json> {
    let (method, params) = match cmd {
        Cmd::Interrupt => ("abort", json!({})),
        Cmd::Answer(decision, answer) => {
            let reply = e.with(|m, w| m.answer(decision, answer, w))?;
            let frame = serde_json::to_value(&reply)?;
            match reply {
                Reply::Approve { .. } => ("approve", frame),
                Reply::ExtensionUiResponse { .. } => return e.send(&frame).map(|()| Json::Null),
            }
        }
        Cmd::SetModel(selection) if selection.role.is_some() => return Err(unsupported(HARNESS, "setting a model role over RPC")),
        Cmd::SetModel(selection) => {
            let (provider, model) = omgui_settings_api::selector::split_model(&selection.model)
                .ok_or_else(|| err(Errc::InvalidArgument, format!("omp2 models are `provider/model`, got `{}`", selection.model)))?;
            ("set_model", json!({ "provider": provider, "modelId": model }))
        }
        Cmd::SetEffort(level) => ("set_thinking_level", json!({ "level": level })),
        Cmd::Compact(Some(text)) => ("compact", json!({ "customInstructions": text })),
        Cmd::Compact(None) => ("compact", json!({})),
        Cmd::SetMode(_) => return Err(unsupported(HARNESS, "set_mode")),
    };
    e.request(method, params).await
}

async fn prompt_params(prompt: &Prompt) -> Result<Json> {
    let (mut params, mut images) = (json!({ "message": prompt.model_text() }), Vec::new());
    let mut remaining_image_bytes = 20 * 1024 * 1024;
    for attachment in &prompt.attachments {
        let (mime, data) = omgui_codec::attachment::image_base64(attachment, &mut remaining_image_bytes).await?.ok_or_else(|| unsupported(HARNESS, "attachments other than images"))?;
        images.push(json!({ "data": data, "mimeType": mime }));
    }
    if !images.is_empty() {
        params["images"] = images.into();
    }
    Ok(params)
}

async fn models(e: &Engine<Omp2Mapper>) -> Result<Vec<HarnessModel>> {
    let mut data = e.request("get_available_models", json!({})).await?;
    let models = Vec::<ModelEntry>::deserialize(data.get_mut("models").map(Json::take).unwrap_or_default()).map_err(|e| err(Errc::Protocol, format!("get_available_models: {e}")))?;
    let efforts = |reasoning: bool| if reasoning { omgui_settings_api::selector::EFFORTS.map(str::to_owned).into() } else { Vec::new() };
    Ok(models.into_iter().map(|m| HarnessModel { id: format!("{}/{}", m.provider, m.id), name: if m.name.is_empty() { m.id } else { m.name }, efforts: efforts(m.reasoning), provider: m.provider }).collect())
}

pub const BACKEND: omgui_harness_runtime::registry::Harness = omgui_harness_runtime::registry::Harness {
    id: HARNESS,
    label: HARNESS,
    icon: "harness.omp",
    program: "omp (from PATH)",
    executable: EXECUTABLE,
    traits: omgui_harness_runtime::registry::PLAIN,
    build: |_, exe| Arc::new(omgui_engine::EngineAdapter::new(&DIALECT, exe.unwrap_or_else(|| EXECUTABLE.into()))),
    account: |_| None,
};
