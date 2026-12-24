use super::*;
use omgui_harness_api::{Answer, workspace::LaunchAdmissionStatus};
use omgui_session::library::Library;
use tokio::sync::broadcast;

#[async_trait::async_trait]
impl omgui_session::services::Sessions for Application {
    fn library(&self) -> &Arc<Library> {
        Application::library(self)
    }

    fn bindings(&self) -> Vec<String> {
        Application::bindings(self)
    }

    fn binding(&self, id: &str) -> Option<Arc<dyn HarnessSession>> {
        Application::binding(self, id)
    }

    fn binding_and_writer(&self, id: &str) -> Option<(Arc<dyn HarnessSession>, Arc<SessionWriter>)> {
        self.with_live(id, |bound| (bound.running.clone(), bound.writer.clone()))
    }

    fn session_disconnect(&self, id: &str) -> Option<String> { self.existing_slot(id)?.state.locked().disconnect_reason() }

    fn subscribe(&self) -> broadcast::Receiver<AppEvent> {
        Application::subscribe(self)
    }

    async fn answer(&self, id: &str, decision: NodeId, answer: Answer) -> Result<()> {
        Application::answer(self, id, decision, answer).await
    }

    async fn interrupt(&self, id: &str) -> Result<()> {
        Application::interrupt(self, id).await
    }

    async fn interrupt_bound(&self, id: &str, binding: &Arc<dyn HarnessSession>) -> Result<()> {
        self.interrupt_inner(id, Some(binding)).await
    }

    fn visit_queued_prompts(&self, id: &str, visit: &mut dyn FnMut(u64, &Prompt)) {
        self.visit_queued_prompts(id, visit)
    }

    fn launch_admission_status(&self) -> LaunchAdmissionStatus {
        Application::launch_admission_status(self)
    }
}
