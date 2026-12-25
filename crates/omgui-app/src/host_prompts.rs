use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use omgui_session::services::Sessions as _;
use omgui_bus::SessionWriter;
use omgui_harness_api::Answer;
use omgui_harness_runtime::HarnessSession;
use omgui_core_api::writer::DomWriter;
use omgui_core_api::{DecisionStatus, ElementKind, Node, Value, attr};
use omgui_core_api::NodeId;
use omgui_core_api::{DecisionKind, answer};
use omgui_remote::{Approval, Audit, LocalApproval, Prompt, PromptQueue, PromptView, RemoteService, RemoteServiceConfig};
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Error, Result};
use omgui_task::OwnedTask;

use crate::{Application, TIMEOUT_BY};

const REQUEST_PREFIX: &str = "remote:";
const UNAVAILABLE: &str = "This host question is no longer waiting";
use omgui_remote::host_prompts::{LOCAL_APPROVAL_OPTIONS, REJECT, TRUST, body, options, title};

#[derive(Default)]
pub(crate) struct HostPrompts {
    queue: Arc<PromptQueue>,
    service: OnceLock<Arc<RemoteService>>,
    cards: Mutex<HashMap<u64, Card>>,
    task: OnceLock<OwnedTask>,
}

struct Card {
    session: String,
    binding: Weak<dyn HarnessSession>,
    writer: Weak<SessionWriter>,
    decision: NodeId,
    local_only: bool,
}

impl Card {
    fn matches(&self, session: &str, writer: &Arc<SessionWriter>, decision: NodeId) -> bool {
        self.session == session && self.decision == decision && self.writer.as_ptr() == Arc::as_ptr(writer)
    }

    fn cancel(&self) {
        if let Some(writer) = self.writer.upgrade()
            && let Err(error) = cancel(&writer, self.decision)
        {
            tracing::warn!(session = self.session, decision = self.decision.0, %error, "could not cancel host decision");
        }
    }
}

impl Application {
    pub fn configure_ssh(&self, audit: Audit, config: RemoteServiceConfig, netd: Option<(omgui_p2p::NetdSlot, Arc<dyn omgui_bus_api::trust::TlsVerifySigner>)>) -> Arc<RemoteService> {
        let prompts = &self.0.host_prompts;
        prompts.service.get_or_init(|| {
            let service = Arc::new(match netd {
                Some((slot, identity)) => RemoteService::with_netd(audit, prompts.queue.clone(), config, slot, identity),
                None => RemoteService::new(audit, prompts.queue.clone(), config, || {
                    omgui_trust::NodeIdentity::generate().map(|id| Arc::new(id) as _)
                }),
            });
            service.set_peer_authority(self.peer_remote_guard());
            service
        }).clone()
    }

    pub async fn confirm_local_operation(&self, session_id: String, title: String, detail: String) -> bool {
        self.start_host_prompts();
        self.0.host_prompts.queue.confirm_local(LocalApproval { session_id, title, detail }).await
    }

    pub fn pending_host_prompts(&self) -> Vec<PromptView> { self.0.host_prompts.queue.pending() }

    pub fn start_host_prompts(&self) {
        self.0.host_prompts.task.get_or_init(|| {
            let weak = Arc::downgrade(&self.0);
            let mut changes = self.0.host_prompts.queue.subscribe();
            OwnedTask::new(tokio::spawn(async move {
                loop {
                    let Some(inner) = weak.upgrade() else { return };
                    Application(inner).sync_host_prompts();
                    if changes.changed().await.is_err() { return; }
                }
            }))
        });
    }

    pub fn local_operator_only(&self, session: &str, decision: NodeId) -> bool {
        self.0.host_prompts.cards.locked().values().any(|card| card.local_only && card.session == session && card.decision == decision)
    }

    pub(crate) fn refuses_host_answer(&self, session: &str, decision: NodeId, reply: &Answer) -> bool {
        if !self.local_operator_only(session, decision) { return false; }
        let by = if reply.by.is_empty() { self.node() } else { reply.by.as_str() };
        !local_approval_answer(self.node(), &Answer { by: by.to_owned(), ..reply.clone() })
    }

    pub async fn answer_host_prompt(&self, prompt: u64, value: &str) -> Result<()> {
        let prompts = &self.0.host_prompts;
        if matches!(value, TRUST | REJECT) && prompts.queue.answer(prompt, value == TRUST) {
            return Ok(());
        }
        let target = || {
            let cards = prompts.cards.locked();
            let card = cards.get(&prompt)?;
            Some((card.session.clone(), card.binding.upgrade()?, card.writer.upgrade()?, card.decision))
        };
        let (session, binding, writer, decision) = target().or_else(|| {
            self.sync_host_prompts();
            target()
        }).ok_or_else(unavailable)?;
        self.answer_for(&session, Some(&binding), Some(&writer), decision,
            Answer { values: vec![value.to_owned()], by: self.node().to_owned(), reason: None }).await
    }

    fn sync_host_prompts(&self) {
        let prompts = &self.0.host_prompts;
        let mut cards = prompts.cards.locked();
        let pending = prompts.queue.pending();
        for (_, card) in cards.extract_if(|id, _| pending.binary_search_by_key(id, |entry| entry.id).is_err()) {
            card.cancel();
        }
        for entry in pending {
            let Some(session) = entry.prompt.approval_session() else { continue };
            let std::collections::hash_map::Entry::Vacant(slot) = cards.entry(entry.id) else { continue };
            if let Some((binding, writer)) = self.binding_and_writer(session) {
                match raise(&writer, &entry) {
                    Ok(decision) => {
                        let local_only = matches!(entry.prompt, Prompt::LocalApproval(_));
                        slot.insert(Card { session: session.to_owned(), binding: Arc::downgrade(&binding), writer: Arc::downgrade(&writer), decision, local_only });
                        continue;
                    }
                    Err(error) => tracing::warn!(session, %error, "could not raise a host decision"),
                }
            }
            prompts.queue.answer(entry.id, Approval::Deny { reason: Some("the requesting session is not available for approval".into()) });
        }
    }

    pub(crate) fn answer_host_card(&self, session: &str, binding: &Arc<dyn HarnessSession>, writer: &Arc<SessionWriter>, decision: NodeId, reply: &Answer) -> Option<Result<()>> {
        let prompts = &self.0.host_prompts;
        let mut cards = prompts.cards.locked();
        let card = cards.iter().find(|(_, card)| card.matches(session, writer, decision));
        let expected = card.map(|(id, _)| format!("{REQUEST_PREFIX}{id}"));
        let marker = writer.with_dom(|dom| {
            let node = dom.get(decision).filter(|node| node.is_waiting_decision() && is_host_card(node))?;
            Some(node.str_attr(attr::REQUEST_ID) == expected.as_deref())
        });
        let Some((&id, card)) = card else {
            return marker.map(|_| cancel(writer, decision).and(Err(unavailable())));
        };
        if marker != Some(true) || !std::ptr::addr_eq(card.binding.as_ptr(), Arc::as_ptr(binding)) {
            return Some(Err(unavailable()));
        }
        if card.local_only && !local_approval_answer(self.node(), reply) {
            return Some(Err(omgui_util_api::error::err(Errc::PermissionDenied, "Only the local operator can answer this question, once")));
        }
        let (value, approval) = match reply.values.as_slice() {
            [value] if reply.by != TIMEOUT_BY => Approval::from_answer(value, reply.reason.clone()).map(|approval| (value.as_str(), approval)),
            _ => None,
        }.unwrap_or_else(|| (answer::DENY, Approval::Deny { reason: reply.reason.clone() }));
        cards.remove(&id);
        Some(if prompts.queue.answer(id, approval) {
            DomWriter::new(writer.as_ref()).answer(decision, vec![value.to_owned()], &reply.by, reply.reason.as_deref())
        } else {
            cancel(writer, decision).and(Err(unavailable()))
        })
    }

    pub(crate) fn forget_host_prompts(&self, session: &str) {
        let prompts = &self.0.host_prompts;
        let mut cards = prompts.cards.locked();
        prompts.queue.deny_session(session);
        for (_, card) in cards.extract_if(|_, card| card.session == session) {
            card.cancel();
        }
        if let Some(service) = prompts.service.get() { service.end_session(session); }
    }

    pub(crate) fn cancel_stale_host_prompts(&self, session: &str, writer: &Arc<SessionWriter>) -> Result<()> {
        let cards = self.0.host_prompts.cards.locked();
        let stale = writer.with_dom(|dom| dom.waiting_decisions().filter(|node| is_host_card(node))
            .filter_map(|node| (!cards.values().any(|card| card.matches(session, writer, node.id))).then_some(node.id)).collect::<Vec<_>>());
        for decision in stale { cancel(writer, decision)?; }
        Ok(())
    }
}

pub(crate) fn is_host_card(node: &Node) -> bool {
    node.kind == ElementKind::Decision && node.str_attr(attr::REQUEST_ID).is_some_and(|id| id.starts_with(REQUEST_PREFIX))
}

fn unavailable() -> Error { omgui_util_api::error::err(Errc::Rejected, UNAVAILABLE) }

fn local_approval_answer(node: &str, reply: &Answer) -> bool {
    reply.by == TIMEOUT_BY || (reply.by == node
        && matches!(reply.values.as_slice(), [value] if LOCAL_APPROVAL_OPTIONS.contains(&value.as_str())))
}

fn raise(writer: &SessionWriter, prompt: &PromptView) -> Result<NodeId> {
    let parent = writer.with_dom(|dom| dom.turns().next_back().or_else(|| dom.root()).map(|node| node.id))
        .ok_or_else(unavailable)?;
    let attrs = [
        (attr::KIND, DecisionKind::Approval.into()),
        (attr::STATUS, DecisionStatus::Waiting.into()),
        (attr::TITLE, title(&prompt.prompt).into()),
        (attr::OPTIONS, Value::List(options(&prompt.prompt).iter().map(|option| (*option).into()).collect())),
        (attr::REQUEST_ID, format!("{REQUEST_PREFIX}{}", prompt.id).into()),
        (attr::CREATED, Value::Int(omgui_util_api::time::now_ms())),
    ];
    DomWriter::new(writer).insert(parent, ElementKind::Decision, attrs, body(&prompt.prompt))
}

fn cancel(writer: &SessionWriter, decision: NodeId) -> Result<()> {
    if writer.with_dom(|dom| dom.get(decision).is_some_and(Node::is_waiting_decision)) {
        DomWriter::new(writer).close(decision, DecisionStatus::Cancelled)?;
    }
    Ok(())
}

#[cfg(test)]
mod local_approval_tests {
    use super::*;

    #[test]
    fn docker_confirmation_never_grants_a_peer_or_an_allow_session_answer() {
        let reply = |by: &str, value: &str| Answer { values: vec![value.into()], by: by.into(), reason: None };
        assert!(!local_approval_answer("owner", &reply("peer", answer::ALLOW_ONCE)));
        assert!(!local_approval_answer("owner", &reply("owner", answer::ALLOW_SESSION)));
        assert!(local_approval_answer("owner", &reply("owner", answer::ALLOW_ONCE)));
        assert!(local_approval_answer("owner", &reply("owner", answer::DENY)));
    }
}
