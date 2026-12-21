use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::body::{Bytes, to_bytes};
use axum::extract::{Request, State};
use axum::handler::Handler;
use axum::response::{IntoResponse, Response};
use http::header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE};
use http::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::net::TcpListener;
use omgui_task::OwnedTask;

const CALL_PREFIX: &str = "omgui-omp-bridge-call ";
const DONE_TEXT: &str = "Done.";

#[derive(Serialize, Deserialize)]
struct CallMarker {
    id: String,
    tool: String,
    arguments: Map<String, Value>,
}

pub fn call_prompt(id: &str, tool: &str, arguments: Map<String, Value>) -> String {
    let marker = CallMarker { id: id.into(), tool: tool.into(), arguments };
    format!("{CALL_PREFIX}{}", serde_json::to_string(&marker).unwrap_or_default())
}

pub struct ScriptedProvider {
    _task: OwnedTask<std::io::Result<()>>,
    addr: SocketAddr,
}

impl ScriptedProvider {
    pub async fn start(token: &str) -> std::io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let expected: Arc<str> = format!("Bearer {token}").into();
        let service = handle.with_state(expected).into_make_service();
        let task = tokio::spawn(axum::serve(listener, service).into_future());
        Ok(Self { _task: OwnedTask::new(task), addr })
    }

    pub fn base_url(&self) -> String {
        format!("http://{}/v1", self.addr)
    }
}

async fn handle(State(expected): State<Arc<str>>, request: Request) -> Response {
    if request.headers().get(AUTHORIZATION).is_none_or(|value| value.as_bytes() != expected.as_bytes()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if request.method() != Method::POST || !request.uri().path().ends_with("/chat/completions") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(stream) = to_bytes(request.into_body(), usize::MAX).await.ok().and_then(|body| completion(&body)) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    ([(CONTENT_TYPE, "text/event-stream"), (CACHE_CONTROL, "no-cache")], stream).into_response()
}

fn completion(body: &[u8]) -> Option<Bytes> {
    let request: Value = serde_json::from_slice(body).ok()?;
    let model = request["model"].as_str().unwrap_or("scripted");
    let call = request.get("tools").and_then(|_| request["messages"].as_array()?.last().and_then(requested_call));
    let (delta, finish) = match call {
        Some(call) => {
            let function = json!({"name": call.tool, "arguments": serde_json::to_string(&call.arguments).ok()?});
            (json!({"role": "assistant", "tool_calls": [{"index": 0, "id": call.id, "type": "function", "function": function}]}), "tool_calls")
        }
        None => (json!({"role": "assistant", "content": DONE_TEXT}), "stop"),
    };
    let mut out = String::new();
    for choice in [json!({"index": 0, "delta": delta, "finish_reason": null}), json!({"index": 0, "delta": {}, "finish_reason": finish})] {
        let chunk = json!({"id": "omgui-omp-bridge", "object": "chat.completion.chunk", "created": 0, "model": model, "choices": [choice]});
        out.push_str(&format!("data: {chunk}\n\n"));
    }
    out.push_str("data: [DONE]\n\n");
    Some(Bytes::from(out))
}

fn requested_call(message: &Value) -> Option<CallMarker> {
    if message["role"] != "user" {
        return None;
    }
    let marker = |text: &str| serde_json::from_str(text.strip_prefix(CALL_PREFIX)?).ok();
    match &message["content"] {
        Value::String(text) => marker(text),
        Value::Array(parts) => parts.iter().filter_map(|part| part["text"].as_str()).find_map(marker),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
