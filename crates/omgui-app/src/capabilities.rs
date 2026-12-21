use std::sync::Arc;
use omgui_bus::SessionWriter;
use omgui_core_api::{Dom, NodeId};
use omgui_harness_api::{Answer, Prompt, workspace::{AppEvent, LaunchAdmissionStatus}};
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_session::{library::Library, services::Sessions};
use omgui_settings_api::{ProjectTools, SandboxSettings};
use omgui_util_api::error::Result;
use tokio::sync::broadcast;
use omgui_p2p::{NetdSlot, NodeConfig, NodeSlot, RemoteSession, binding::{Peers, RemoteBinding}};
use omgui_remote::{Audit, PromptView, RemoteService, RemoteServiceConfig, host_prompts::HostPrompts};
use crate::Application;

impl Application {
    pub fn tool_settings(&self, project: &str) -> Result<(ProjectTools, SandboxSettings)> {
        let mut config = self.config().load()?;
        Ok((config.projects.remove(project).unwrap_or_default(), config.sandbox))
    }
}

#[async_trait::async_trait]
impl Sessions for Application {
    fn library(&self) -> &Arc<Library> {
        Application::library(self)
    }

    fn node(&self) -> &str {
        Application::node(self)
    }

    fn snapshot(&self, id: &str) -> Result<Arc<Dom>> {
        Application::snapshot(self, id)
    }

    fn bindings(&self) -> Vec<String> {
        Application::bindings(self)
    }

    fn binding(&self, id: &str) -> Option<Arc<dyn HarnessSession>> {
        Application::binding(self, id)
    }

    fn binding_and_writer(&self, id: &str) -> Option<(Arc<dyn HarnessSession>, Arc<SessionWriter>)> {
        Application::binding_and_writer(self, id)
    }

    fn session_disconnect(&self, id: &str) -> Option<String> {
        Application::session_disconnect(self, id)
    }

    fn subscribe(&self) -> broadcast::Receiver<AppEvent> {
        Application::subscribe(self)
    }

    async fn send(&self, id: &str, prompt: Prompt) -> Result<()> {
        Application::send(self, id, prompt).await
    }

    async fn answer(&self, id: &str, decision: NodeId, answer: Answer) -> Result<()> {
        Application::answer(self, id, decision, answer).await
    }

    async fn interrupt(&self, id: &str) -> Result<()> {
        Application::interrupt(self, id).await
    }

    async fn interrupt_bound(&self, id: &str, running: &Arc<dyn HarnessSession>) -> Result<()> {
        Application::interrupt_bound(self, id, running).await
    }

    fn visit_queued_prompts(&self, id: &str, visit: &mut dyn FnMut(u64, &Prompt)) {
        self.visit_queued_prompts(id, visit)
    }

    async fn shutdown(&self) -> Result<()> {
        Application::shutdown(self).await
    }

    fn register_adapter(&self, adapter: Arc<dyn Adapter>, modes: &'static [&'static str]) {
        Application::register_adapter(self, adapter, modes)
    }

    async fn start(&self, harness: &str, config: SessionConfig) -> Result<Arc<dyn HarnessSession>> {
        Application::start(self, harness, config).await
    }

    fn launch_admission_status(&self) -> LaunchAdmissionStatus {
        Application::launch_admission_status(self)
    }
}

#[async_trait::async_trait]
impl Peers for Application {
    fn peer_slot(&self) -> &NodeSlot {
        Application::peer_slot(self)
    }

    async fn start_peer_node(&self, config: NodeConfig) -> Result<()> {
        Application::start_peer_node(self, config).await
    }

    async fn stop_peer_node(&self) {
        Application::stop_peer_node(self).await
    }

    fn cached_remote_sessions(&self) -> Vec<RemoteSession> {
        Application::cached_remote_sessions(self)
    }

    async fn open_remote_session(&self, peer: &str, session: &str) -> Result<RemoteBinding> {
        Application::open_remote_session(self, peer, session).await
    }

    fn close_remote_session(&self, binding: &RemoteBinding) -> bool {
        Application::close_remote_session(self, binding)
    }

    async fn fork_remote_session(&self, peer: &str, session: &str) -> Result<String> {
        Application::fork_remote_session(self, peer, session).await
    }
}

#[async_trait::async_trait]
impl HostPrompts for Application {
    fn configure_ssh(&self, audit: Audit, config: RemoteServiceConfig, netd: Option<(NetdSlot, Arc<dyn omgui_bus_api::trust::TlsVerifySigner>)>) -> Arc<RemoteService> {
        self.configure_ssh(audit, config, netd)
    }

    fn pending_host_prompts(&self) -> Vec<PromptView> {
        Application::pending_host_prompts(self)
    }

    async fn answer_host_prompt(&self, prompt: u64, value: &str) -> Result<()> {
        Application::answer_host_prompt(self, prompt, value).await
    }
}
