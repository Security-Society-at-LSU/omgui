use omgui_util_api::LockExt;
use serde::Deserialize;
use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Mutex;

use tokio::sync::{oneshot, watch};

use crate::audit::Action;
use crate::netd::KnownKey;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "Vec<KnownKey>")]
pub enum HostKeyChange {
    New,
    Changed { previous: Vec<KnownKey> },
}

impl From<Vec<KnownKey>> for HostKeyChange {
    fn from(previous: Vec<KnownKey>) -> Self {
        if previous.is_empty() { Self::New } else { Self::Changed { previous } }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct HostKeyPrompt {
    pub host: String,
    pub hostname: String,
    pub port: u16,
    pub key_type: String,
    pub fingerprint: String,
    #[serde(rename = "previous")]
    pub change: HostKeyChange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub session_id: String,
    pub host: String,
    pub action: Action,
    pub target: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalApproval {
    pub session_id: String,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    AllowOnce,
    AllowSession,
    Deny { reason: Option<String> },
}

impl Approval {
    pub fn from_answer(answer: &str, reason: Option<String>) -> Option<Self> {
        match answer {
            omgui_core_api::answer::ALLOW_ONCE => Some(Approval::AllowOnce),
            omgui_core_api::answer::ALLOW_SESSION => Some(Approval::AllowSession),
            omgui_core_api::answer::DENY => Some(Approval::Deny { reason }),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prompt {
    HostKey(HostKeyPrompt),
    Approval(ApprovalRequest),
    LocalApproval(LocalApproval),
}

impl Prompt {
    pub fn approval_session(&self) -> Option<&str> {
        match self {
            Self::HostKey(_) => None,
            Self::Approval(request) => Some(&request.session_id),
            Self::LocalApproval(request) => Some(&request.session_id),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptView {
    pub id: u64,
    pub prompt: Prompt,
}

#[derive(Default)]
struct Queue {
    next: u64,
    pending: BTreeMap<u64, (Prompt, Box<dyn Any + Send>)>,
}

#[derive(Default)]
pub struct PromptQueue {
    queue: Mutex<Queue>,
    changed: watch::Sender<u64>,
}

impl PromptQueue {
    pub fn new() -> Self {
        Self::default()
    }

    fn bump(&self) {
        self.changed.send_modify(|generation| *generation += 1);
    }

    async fn ask<R: Send + 'static>(&self, prompt: Prompt) -> Option<R> {
        let (tx, rx) = oneshot::channel::<R>();
        let id = {
            let mut queue = self.queue.locked();
            queue.next += 1;
            let id = queue.next;
            queue.pending.insert(id, (prompt, Box::new(tx)));
            id
        };
        self.bump();
        let _parked = scopeguard::guard(id, |id| {
            if self.queue.locked().pending.remove(&id).is_some() {
                self.bump();
            }
        });
        rx.await.ok()
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub fn pending(&self) -> Vec<PromptView> {
        self.queue.locked().pending.iter().map(|(id, (prompt, _))| PromptView { id: *id, prompt: prompt.clone() }).collect()
    }

    pub fn answer<R: Send + 'static>(&self, id: u64, reply: R) -> bool {
        let answer = self.queue.locked().pending.extract_if(id..=id, |_, (_, tx)| tx.is::<oneshot::Sender<R>>()).next();
        let Some((_, (_, tx))) = answer else {
            return false;
        };
        self.bump();
        tx.downcast::<oneshot::Sender<R>>().is_ok_and(|tx| tx.send(reply).is_ok())
    }

    pub fn deny_session(&self, session_id: &str) {
        let ids: Vec<_> = self.queue.locked().pending.iter().filter_map(|(&id, (prompt, _))| {
            (prompt.approval_session() == Some(session_id)).then_some(id)
        }).collect();
        for id in ids {
            self.answer(id, Approval::Deny { reason: Some("the session ended".into()) });
        }
    }

    pub(crate) async fn decide(&self, prompt: HostKeyPrompt) -> bool {
        self.ask(Prompt::HostKey(prompt)).await.unwrap_or(false)
    }

    pub(crate) async fn approve(&self, request: ApprovalRequest) -> Approval {
        self.ask(Prompt::Approval(request)).await.unwrap_or(Approval::Deny { reason: Some("no answer".into()) })
    }

    pub async fn confirm_local(&self, request: LocalApproval) -> bool {
        matches!(self.ask(Prompt::LocalApproval(request)).await, Some(Approval::AllowOnce))
    }
}
