use futures::future::{BoxFuture, Shared};
use omgui_bus::SessionWriter;
use omgui_core_api::{Dom, NodeId};
use omgui_harness_api::{Answer, Prompt, workspace::{AppEvent, LaunchAdmissionStatus}};
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_util_api::error::Result;
use std::sync::Arc;
use tokio::sync::broadcast;
use crate::library::Library;

pub type Retirement = Shared<BoxFuture<'static, Result<()>>>;

#[async_trait::async_trait]
pub trait Sessions: Send + Sync {
    fn library(&self) -> &Arc<Library>;
    fn node(&self) -> &str;
    fn snapshot(&self, id: &str) -> Result<Arc<Dom>>;
    fn bindings(&self) -> Vec<String>;
    fn binding(&self, id: &str) -> Option<Arc<dyn HarnessSession>>;
    fn binding_and_writer(&self, id: &str) -> Option<(Arc<dyn HarnessSession>, Arc<SessionWriter>)>;
    fn session_disconnect(&self, id: &str) -> Option<String>;
    fn subscribe(&self) -> broadcast::Receiver<AppEvent>;

    async fn send(&self, id: &str, prompt: Prompt) -> Result<()>;
    async fn answer(&self, id: &str, decision: NodeId, answer: Answer) -> Result<()>;
    async fn interrupt(&self, id: &str) -> Result<()>;
    async fn interrupt_bound(&self, id: &str, running: &Arc<dyn HarnessSession>) -> Result<()>;
    fn visit_queued_prompts(&self, id: &str, visit: &mut dyn FnMut(u64, &Prompt));
    async fn shutdown(&self) -> Result<()>;
    fn register_adapter(&self, adapter: Arc<dyn Adapter>, modes: &'static [&'static str]);
    async fn start(&self, harness: &str, config: SessionConfig) -> Result<Arc<dyn HarnessSession>>;
    fn launch_admission_status(&self) -> LaunchAdmissionStatus;
}
