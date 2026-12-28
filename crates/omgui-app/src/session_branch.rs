use std::sync::Arc;
use std::time::Duration;

use omgui_base_api::Summarize;
use omgui_harness_api::{Feature, SessionState};
use omgui_harness_runtime::{HarnessSession, SessionConfig};
use omgui_core_api::{Dom, Draft, PatchSink, attr};
use omgui_core_api::NodeId;
use omgui_session::{Compaction, hooks::SMALL_MODEL};
use omgui_util_api::error::{Errc, Error, Result, fail};

use crate::Application;

impl Application {
    pub async fn fork(&self, id: &str, turn: Option<NodeId>, config: SessionConfig) -> Result<Arc<dyn HarnessSession>> {
        match turn {
            Some(turn) => self.fork_source(&self.library().through_turn(id, turn)?, Some(id), config).await,
            None => self.fork_source(self.snapshot(id)?.as_ref(), None, config).await,
        }
    }

    pub(super) async fn fork_source(&self, source: &Dom, historical: Option<&str>, config: SessionConfig) -> Result<Arc<dyn HarnessSession>> {
        let harness = source.root().and_then(|root| root.str_attr(attr::HARNESS)).ok_or_else(no_harness)?;
        let current = historical.filter(|_| harness == "codex").map(|id| self.snapshot(id)).transpose()?;
        let launch_from = (harness == "codex").then(|| current.as_deref().unwrap_or(source));
        let mut config = self.session_config(harness, config, launch_from);
        self.ensure_native_interop(harness, &mut config).await?;
        branch_allowed(source, "fork")?;
        let adapter = self.require_adapter(harness)?.adapter;
        let id = config.session_id.clone();
        let saved = launch_from.and_then(|_| crate::session_controls::launch_approval(&config));
        self.launch_with(&id, async {
            self.prepare_branch(harness, &mut config).await;
            self.stage_hooks(harness, &mut config, true);
            let running = omgui_session::fork(adapter.as_ref(), self.library(), source, config).await?;
            if let Some(pref) = saved {
                let admission = self.library().live(&id).ok_or_else(no_harness)
                    .and_then(|live| crate::session_controls::record_launch_approval(&live.writer, Some(&pref)));
                crate::session::check_admission(running.as_ref(), admission).await?;
            }
            Ok(Arc::from(running))
        }).await
    }

    async fn prepare_branch(&self, harness: &str, config: &mut SessionConfig) {
        self.add_project_context(config).await;
        if !config.app_plan { self.prepare_interop(harness, config); }
    }

    pub async fn compact(&self, id: &str, mut next: SessionConfig, instructions: Option<&str>) -> Result<Option<Arc<dyn HarnessSession>>> {
        let running = self.binding(id).ok_or_else(|| omgui_util_api::error::err(Errc::Closed, "Compaction requires a live session"))?;
        next = self.session_config(running.harness(), next, None);
        self.ensure_native_interop(running.harness(), &mut next).await?;
        self.compact_inner(id, next, instructions, None).await
    }

    pub async fn compact_prepared(&self, id: &str, next: SessionConfig, instructions: Option<&str>, summarize: Summarize) -> Result<Option<Arc<dyn HarnessSession>>> {
        self.compact_inner(id, next, instructions, Some(summarize)).await
    }

    async fn compact_inner(&self, id: &str, mut next: SessionConfig, instructions: Option<&str>, summarize: Option<Summarize>) -> Result<Option<Arc<dyn HarnessSession>>> {
        let slot = self.existing_slot(id).ok_or_else(|| omgui_util_api::error::err(Errc::Closed, "Compaction requires a live session"))?;
        let _lane = slot.lane.try_write().map_err(|_| omgui_util_api::error::err(Errc::Busy, "The session is handling another operation"))?;
        let (running, live) = self.running_journal(id, &slot)?;
        let adapter = self.require_adapter(running.harness())?.adapter;
        let native = adapter.capabilities().has(Feature::Compaction);
        let (open, source) = live.writer.with_dom(|dom| -> Result<_> {
            branch_allowed(dom, "compact")?;
            Ok((dom.has_open_turn(), (!native).then(|| dom.clone())))
        })?;
        Errc::Busy.reject_if(open || running.has_pending_input(), "Wait for the turn to end before compacting")?;
        let Some(source) = source else {
            Errc::Busy.reject_if(running.state() != SessionState::Idle, "session is not idle")?;
            running.compact(instructions.map(str::to_owned)).await?;
            return Ok(None);
        };
        let next_id = next.session_id.clone();
        if id == next_id { return fail(Errc::InvalidArgument, "Compaction needs a different successor session id"); }
        if self.library().live(&next_id).is_some() || self.library().store().inspect(&next_id).is_ok() {
            return fail(Errc::AlreadyExists, "The successor session already exists");
        }
        let running = self.launch_with(&next_id, async {
            if summarize.is_none() { self.prepare_branch(running.harness(), &mut next).await; }
            self.stage_turn_hooks(running.harness(), &mut next);
            let summarize = summarize.unwrap_or_else(|| self.small_model());
            let request = Compaction { running: running.as_ref(), source: &source, source_sink: &*live.writer, next, smol_model: SMALL_MODEL, instructions };
            omgui_session::compact_translated(adapter.as_ref(), self.library(), &summarize, request).await.map(Arc::from)
        }).await?;
        self.unbind_closed(id).await;
        Ok(Some(running))
    }

    pub async fn name_branch(&self, id: &str, running: &dyn HarnessSession, title: String) -> Result<()> {
        let live = self.library().live(id).ok_or_else(no_harness)?;
        let root = live.writer.with_dom(|dom| dom.root().map(|root| root.id)).ok_or_else(no_harness)?;
        live.writer.commit(Draft::set(root, attr::TITLE, title.as_str()))?;
        let _ = tokio::time::timeout(Duration::from_secs(10), running.rename(title)).await;
        Ok(())
    }
}

fn branch_allowed(dom: &Dom, verb: &str) -> Result<()> {
    if crate::delegated(dom) {
        return fail(Errc::PermissionDenied, format!("Can't {verb} a delegated session"));
    }
    Ok(())
}

fn no_harness() -> Error { omgui_util_api::error::err(Errc::NotFound, "Session has no recorded harness") }
