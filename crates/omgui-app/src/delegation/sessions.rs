use std::sync::Arc;

use omgui_bus::SessionWriter;
use omgui_harness_api::{NoticeAdmission, NoticeSender, Prompt, SessionState};
use omgui_harness_runtime::HarnessSession;
use omgui_core_api::{Dom, ElementKind, JobStatus, Node, TurnStatus};
use omgui_core_api::NodeId;
use omgui_util_api::error::Errc;

use crate::Application;
use super::{DelegatedSend, Runtime, Spawn, Starting, finish};

#[derive(Clone, Copy)]
pub(crate) enum Change {
    Loaded,
    Closed,
    TurnStarted,
    TurnEnded { turn: NodeId, status: TurnStatus },
    DecisionWaiting(NodeId),
    DecisionAnswered,
}

pub(crate) struct Session {
    pub writer: Arc<SessionWriter>,
    pub harness: Option<Arc<dyn HarnessSession>>,
    pub sent: bool,
}

impl Runtime<'_> {
    pub fn writer(&self, id: &str) -> Option<Arc<SessionWriter>> { Some(self.handle.library().live(id)?.writer) }

    pub fn session(&self, id: &str) -> Option<Session> {
        Some(Session { writer: self.writer(id)?, harness: self.handle.binding(id), sent: self.state.sent.contains_key(id) })
    }

    pub fn open_sessions(&self) -> impl Iterator<Item = (String, Session)> + '_ {
        self.handle.bindings().into_iter().filter_map(|id| self.session(&id).map(|session| (id, session)))
    }
}

impl Session {
    pub fn live_harness(&self) -> Option<Arc<dyn HarnessSession>> { self.harness.clone().filter(|harness| harness.state() != SessionState::Closed) }
    pub fn with_journal<T>(&self, read: impl FnOnce(&Dom) -> T) -> T { self.writer.with_dom(read) }
    pub fn busy(&self) -> bool {
        self.sent || self.live_harness().is_some_and(|harness| harness.state() == SessionState::Running) || self.with_journal(dom_busy)
    }
    pub fn binding_send_block(&self) -> Option<&'static str> {
        self.with_journal(omgui_session::rewind::recovery_block).unwrap_or(Some("the rewind recovery record is invalid"))
    }
    pub fn decision_open(&self, decision: NodeId) -> bool {
        self.live_harness().is_some() && self.with_journal(|dom| dom.get(decision).is_some_and(Node::is_waiting_decision))
    }
}

pub fn turns(dom: &Dom) -> impl DoubleEndedIterator<Item = &Node> {
    dom.root().into_iter().flat_map(|root| root.children.iter()).filter_map(|&id| dom.get(id)).filter(|node| node.kind == ElementKind::Turn)
}

pub fn dom_busy(dom: &Dom) -> bool {
    dom.has_open_turn() || dom.has_running_shell()
}

pub(super) fn spawn(app: &mut Runtime, mut spawn: Spawn, prompt: Prompt) {
    let id = spawn.config.session_id.clone();
    let capabilities = spawn.adapter.capabilities();
    app.state.interop.starting = Some(Starting { id: id.clone(), cancelled: false });
    app.defer(move |app| async move {
        let launch = if capabilities.mcp_servers { app.ensure_interop_host().await } else { Ok(()) };
        app.prepare_interop_config(&spawn.harness, &capabilities, &mut spawn.config, Some(spawn.parent.clone()));
        let running = match launch {
            Ok(()) => app.launch_with(&id, async {
                super::start_child(&app, spawn).await.map_err(|error| omgui_util_api::error::err(Errc::Internal, error))
            }).await,
            Err(error) => Err(error),
        };
        let cancelled = app.with_orchestration(|runtime| {
            let cancelled = runtime.state.interop.starting.take().expect("admitted launch").cancelled;
            if let Some((owner, board_join)) = runtime.state.interop.live.get(&id).and_then(|child| child.extension.clone()) {
                let kind = omgui_ext_api::EventKind::LaunchSettled { started: running.is_ok() && !cancelled, by: owner.clone(), board_join };
                crate::extensions::owner_event(runtime, &owner, &id, kind);
            } else if running.is_ok() && !cancelled {
                crate::extensions::hooks(runtime, &id, "joined", serde_json::Value::Null);
            }
            if !cancelled && let Err(error) = &running {
                runtime.batch(|runtime| finish(runtime, &id, JobStatus::Error, error.to_string()));
            }
            if cancelled || running.is_err() { runtime.state.interop.forget(&id); }
            cancelled
        });
        match running {
            Ok(_) if cancelled => { let _ = app.close(&id, false).await; }
            Ok(harness) => {
                app.observe_orchestration(&id);
                let delegated = app.begin_delegated_send(&id);
                dispatch(&app, id, prompt, Dispatch::Bound(harness), delegated).await;
            }
            Err(_) => { let _ = app.library().close(&id); }
        }
    })
}

pub fn interrupt(app: &mut Runtime, id: &str, harness: Arc<dyn HarnessSession>) {
    let id = id.to_string();
    app.state.sent.remove(&id);
    app.defer(move |app| async move {
        if let Err(error) = app.interrupt_bound(&id, &harness).await { app.orchestration_notice(error.to_string()); }
    })
}

pub fn interrupt_and_close(app: &mut Runtime, id: &str) {
    if let Some(start) = app.state.interop.starting.as_mut().filter(|start| start.id == id) {
        start.cancelled = true;
        return finish(app, id, JobStatus::Cancelled, String::new());
    }
    if app.state.interop.launches.contains_key(id) {
        return finish(app, id, JobStatus::Cancelled, String::new());
    }
    let id = id.to_owned();
    app.defer(move |app| async move {
        let result = match app.request_close(&id) {
            Ok(close) => close.finish(false, true).await,
            Err(error) => Err(error),
        };
        if let Err(error) = result { app.orchestration_notice(error.to_string()); }
    })
}

impl Runtime<'_> {
    pub fn steerable(&self, id: &str) -> bool {
        self.handle.binding(id).and_then(|harness| self.handle.adapter(harness.harness()))
            .is_some_and(|adapter| adapter.capabilities().queue_mid_turn)
    }

    pub fn notice_blocked(&self, id: &str) -> bool {
        self.state.waiting_notice.contains(id) || self.session(id).is_none_or(|session|
            session.binding_send_block().is_some()
                || session.with_journal(|dom| dom.waiting_decisions().any(|node| omgui_session::plan::is_app_plan(dom, node.id))))
    }

    pub fn reserve_notice(&mut self, id: &str) -> Option<NoticeSender> {
        if self.notice_blocked(id) { return None; }
        let harness = self.handle.binding(id).filter(|harness| harness.state() != SessionState::Closed)?;
        match harness.reserve_notice() {
            NoticeAdmission::Ready(send) => Some(send),
            NoticeAdmission::Wait(ready) => {
                let id = id.to_string();
                self.state.waiting_notice.insert(id.clone());
                self.defer(move |app| async move {
                    ready.await;
                    app.with_orchestration(|ctx| { ctx.state.waiting_notice.remove(&id); });
                    app.release_orchestration(&id);
                });
                None
            }
        }
    }

    pub fn mark_sent(&mut self, id: &str) {
        let turn = self.writer(id).and_then(|writer| writer.with_dom(|dom| turns(dom).next_back().map(|turn| turn.id)));
        self.state.sent.insert(id.to_owned(), turn);
    }

    pub fn send(&mut self, id: &str, mut prompt: Prompt, send: Dispatch) {
        self.mark_sent(id);
        if matches!(send, Dispatch::Notice(_)) && !self.state.interop.extensions.enabled(&prompt.by) {
            crate::extensions::prepare_send(self, id, &mut prompt);
        }
        let delegated = super::begin_send(self, id);
        let id = id.to_owned();
        self.defer(move |app| async move { dispatch(&app, id, prompt, send, delegated).await })
    }
}

pub(crate) enum Dispatch {
    Bound(Arc<dyn HarnessSession>),
    Notice(NoticeSender),
}

async fn dispatch(app: &Application, id: String, prompt: Prompt, send: Dispatch, delegated: Option<DelegatedSend>) {
    let output = match send {
        Dispatch::Notice(send) => send(prompt).await,
        Dispatch::Bound(harness) => app.send_bound(&id, &harness, prompt, None).await,
    };
    if let Err(error) = output {
        app.with_orchestration(|runtime| { runtime.state.sent.remove(&id); });
        if delegated.as_ref().is_some_and(|send| app.opens_delegated_turn(send, &id)) {
            app.finish_delegation(&id, JobStatus::Error, error.to_string());
        } else { app.orchestration_notice(error.to_string()); }
        app.release_orchestration(&id);
    }
}
