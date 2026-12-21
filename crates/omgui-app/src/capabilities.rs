use std::sync::Arc;
use omgui_bus::SessionWriter;
use omgui_core_api::{Dom, NodeId};
use omgui_harness_api::{Answer, Prompt, workspace::{AppEvent, LaunchAdmissionStatus}};
use omgui_harness_runtime::HarnessSession;
use omgui_session::{library::Library, services::Sessions};
use omgui_settings_api::{ProjectTools, SandboxSettings};
use omgui_util_api::error::Result;
use tokio::sync::broadcast;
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

    fn launch_admission_status(&self) -> LaunchAdmissionStatus {
        Application::launch_admission_status(self)
    }
}
