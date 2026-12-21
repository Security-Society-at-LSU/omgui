use super::rpc::{Framing, Incoming, RpcError, id_key};
use serde_json::{Value as Json, json};

#[derive(Clone, Copy, Debug)]
pub struct JsonRpc2 {
    pub header: bool,
}

pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL: i64 = -32603;

impl JsonRpc2 {
    fn frame(&self, mut msg: Json) -> Json {
        if self.header {
            msg["jsonrpc"] = "2.0".into();
        }
        msg
    }
}

impl Framing for JsonRpc2 {
    fn request(&self, id: &Json, method: &str, params: Json) -> Json {
        let mut frame = json!({ "id": id, "method": method });
        frame["params"] = params;
        self.frame(frame)
    }

    fn notification(&self, method: &str, params: Json) -> Json {
        let mut frame = json!({ "method": method });
        if !params.is_null() { frame["params"] = params; }
        self.frame(frame)
    }

    fn response(&self, id: Json, _method: &str, result: Result<Json, RpcError>) -> Json {
        let mut frame = json!({});
        frame["id"] = id;
        match result {
            Ok(result) => frame["result"] = result,
            Err(RpcError::Command { message, code, .. }) => {
                let code = code.and_then(|c| c.parse().ok()).unwrap_or(INTERNAL);
                frame["error"] = json!({ "code": code, "message": message });
            }
            Err(err) => frame["error"] = json!({ "code": INTERNAL, "message": err.to_string() }),
        }
        self.frame(frame)
    }

    fn classify(&self, mut msg: Json, _: &dyn Fn(&str) -> bool) -> Option<Incoming> {
        let msg = msg.as_object_mut()?;
        let id = msg.remove("id").filter(|id| !id.is_null());
        let params = msg.remove("params").unwrap_or_default();
        match (msg.remove("method"), id) {
            (Some(Json::String(method)), Some(id)) => Some(Incoming::Request { id, method, params }),
            (Some(Json::String(method)), None) => Some(Incoming::Notification { method, params }),
            (_, Some(id)) => {
                let result = match msg.get("error") {
                    Some(error) => Err(RpcError::Command {
                        command: "request".to_owned(),
                        message: error["message"].as_str().unwrap_or("error").to_owned(),
                        code: error.get("code").map(Json::to_string),
                        data: error.get("data").filter(|data| !data.is_null()).map(Json::to_string),
                    }),
                    None => Ok(msg.remove("result").unwrap_or_default()),
                };
                Some(Incoming::Response { id: id_key(&id), result })
            }
            (_, None) => None,
        }
    }
}
