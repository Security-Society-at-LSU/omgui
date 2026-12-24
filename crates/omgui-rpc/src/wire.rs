use super::*;
use serde_json::json;

type CallGate = (oneshot::Sender<()>, oneshot::Receiver<()>);

#[derive(Default)]
pub(super) struct WireCall {
    gate: Mutex<Option<CallGate>>,
    _settled: Option<oneshot::Sender<()>>,
}

#[async_trait]
impl Inbound for WireCall {
    async fn on_request(&self, method: &str, params: Json) -> Result<Json> {
        let gate = self.gate.locked().take();
        if let Some((entered, release)) = gate {
            entered.send(()).unwrap();
            release.await.unwrap();
        }
        if method == "host_tool_call" {
            Ok(json!({"type":"host_tool_result","id":params["id"],"result":params["label"]}))
        } else {
            Ok(params)
        }
    }

    async fn on_notification(&self, _: &str, _: Json) {}
    async fn on_closed(&self, _: Option<ExitStatus>, _: &str) {}
}

pub struct Wire {
    pub(super) core: Arc<Core>,
    pub peer: mpsc::UnboundedReceiver<Vec<u8>>,
}

impl Wire {
    pub fn new(framing: impl Framing) -> Self {
        let (core, peer) = Core::channel(framing);
        Self { core, peer }
    }

    pub async fn dispatch(&self, line: &[u8]) -> oneshot::Receiver<()> {
        self.dispatch_with_gate(line, None).await
    }

    async fn dispatch_with_gate(&self, line: &[u8], gate: Option<CallGate>) -> oneshot::Receiver<()> {
        let (settled, done) = oneshot::channel();
        let inbound = Arc::new(WireCall { gate: Mutex::new(gate), _settled: Some(settled) });
        self.core.dispatch(line, &inbound).await;
        done
    }

    pub async fn hold(&self, line: &[u8]) -> (oneshot::Sender<()>, oneshot::Receiver<()>) {
        let (entered, ready) = oneshot::channel();
        let (release, held) = oneshot::channel();
        let done = self.dispatch_with_gate(line, Some((entered, held))).await;
        ready.await.expect("the wire request must reach its handler");
        (release, done)
    }
}
