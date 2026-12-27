use async_trait::async_trait;
use omgui_base_api::delegation::AccessLevel;
use omgui_core_api::{DecisionKind, DecisionStatus, Dom, ElementKind, NodeId, PatchSink, Role, SessionMode, TurnStatus, Value, answer, attr, writer::DomWriter};
use omgui_harness_api::*;
use omgui_harness_runtime::{Adapter, DelegationSupport, HarnessSession, SessionConfig};
use omgui_journal::editor_files::JournalPrompt;
use omgui_util_api::{ensure, LockExt, error::{Errc, Result, err, fail}};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub starting: Vec<String>,
    pub configs: Vec<SessionConfig>,
    pub prompts: Vec<String>,
    pub interrupts: usize,
    pub steers: Vec<String>,
    pub calls: Vec<String>,
    pub probed: bool,
}

macro_rules! scripted_adapter {
    ($($field:ident: $ty:ty => $method:ident($($arg:ident: $input:ty)?) = $value:expr;)*) => {
        #[derive(Clone)]
        pub struct ScriptedAdapter {
            id: &'static str,
            seen: Arc<Mutex<Seen>>,
            $($field: $ty,)*
        }

        impl ScriptedAdapter {
            pub fn new(id: &'static str) -> Self {
                Self { id, seen: Arc::default(), $($field: Default::default(),)* }
            }
            $(pub fn $method(self, $($arg: $input)?) -> Self {
                Self { $field: $value, ..self }
            })*
        }
    };
}

scripted_adapter! {
    hold: bool => holding() = true;
    start_gate: Option<Arc<tokio::sync::Semaphore>> => with_start_gate(gate: Arc<tokio::sync::Semaphore>) = Some(gate);
    close_gate: Option<Arc<tokio::sync::Semaphore>> => with_close_gate(gate: Arc<tokio::sync::Semaphore>) = Some(gate);
    reject_plan_resume: bool => rejecting_plan_resume() = true;
    plan_close: Option<Arc<dyn Fn() + Send + Sync>> => with_plan_close(close: Arc<dyn Fn() + Send + Sync>) = Some(close);
    question: bool => with_question() = true;
    approval_call: Option<(&'static str, Option<&'static str>)> => with_approval_call(call: (&'static str, Option<&'static str>)) = Some(call);
    effort: bool => effort() = true;
    capabilities: Capabilities => capabilities(caps: Capabilities) = caps;
    after_probe: Option<Capabilities> => capabilities_after_probe(caps: Capabilities) = Some(caps);
    delegation_access: &'static [AccessLevel] => with_delegation_access(levels: &'static [AccessLevel]) = levels;
    delegation_support: Option<DelegationSupport> => with_delegation_support(support: DelegationSupport) = Some(support);
    launch_review: Vec<LaunchReviewFile> => with_launch_review(files: Vec<LaunchReviewFile>) = files;
    models: Vec<HarnessModel> => models(models: &[(&str, &[&str])]) = models.iter().map(|&(id, efforts)| HarnessModel {
        id: id.to_owned(),
        name: id.to_owned(),
        provider: id.split('/').next().unwrap_or_default().to_owned(),
        efforts: efforts.iter().copied().map(str::to_owned).collect(),
    }).collect();
}

impl ScriptedAdapter {
    pub fn seen(&self) -> Seen {
        self.seen.locked().clone()
    }

    fn session(&self, mut config: SessionConfig, sink: Arc<dyn PatchSink>, root: NodeId) -> Box<dyn HarnessSession> {
        let inert: omgui_tools_api::ToolRun = Arc::new(|_, _| Box::pin(async { fail(Errc::Closed, "a recorded tool doesn't run") }));
        for tool in &mut config.host_tools { tool.run = inert.clone(); }
        let approval_mode = config.approval_mode.clone().filter(|_| self.plan_close.is_none());
        let plan_only = config.app_plan;
        self.seen.locked().configs.push(config);
        Box::new(ScriptedSession { adapter: self.clone(), sink, root, pending: Mutex::default(), approval_mode, plan_only })
    }
}

#[async_trait]
impl Adapter for ScriptedAdapter {
    fn harness(&self) -> &'static str {
        self.id
    }

    async fn availability(&self) -> Availability {
        Availability::ready(None, Some("1.0".into()))
    }

    async fn ensure_capabilities(&self) { self.seen.locked().probed = true; }

    fn capabilities(&self) -> Capabilities {
        self.after_probe.as_ref().filter(|_| self.seen.locked().probed)
            .unwrap_or(&self.capabilities).clone()
    }

    fn delegation_access(&self) -> &'static [AccessLevel] { self.delegation_access }

    fn delegation_support(&self) -> DelegationSupport {
        self.delegation_support.clone().unwrap_or_else(|| DelegationSupport::from_levels(self.delegation_access))
    }

    fn launch_review(&self, _cwd: &std::path::Path) -> Result<Vec<LaunchReviewFile>> { Ok(self.launch_review.clone()) }

    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        if let Some(gate) = &self.start_gate {
            self.seen.locked().starting.push(config.session_id.clone());
            gate.acquire().await.map_err(|_| err(Errc::Closed, "the start gate closed"))?.forget();
        }
        let w = DomWriter::new(&*sink);
        let root = omgui_harness_runtime::insert_root(&w, self.id, &config)?;
        w.set(root, attr::NATIVE_ID, format!("native-{}", config.session_id))?;
        Ok(self.session(config, sink, root))
    }

    async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        if self.reject_plan_resume && config.app_plan {
            return fail(Errc::Unsupported, "no verified read-only roster");
        }
        let root = dom.root().ok_or_else(|| err(Errc::Corrupt, "empty DOM"))?.id;
        Ok(self.session(config, sink, root))
    }
}

struct ScriptedSession {
    adapter: ScriptedAdapter,
    sink: Arc<dyn PatchSink>,
    root: NodeId,
    pending: Mutex<Option<NodeId>>,
    approval_mode: Option<String>,
    plan_only: bool,
}

impl ScriptedSession {
    fn end(w: DomWriter<'_>, turn: NodeId) -> Result<()> {
        w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "ok")?;
        w.set(turn, attr::ENDED, w.now())?;
        w.set(turn, attr::STATUS, TurnStatus::Done)
    }

    fn record_setting(&self, name: &str, value: String) -> Result<()> {
        self.adapter.seen.locked().calls.push(format!("{name}:{value}"));
        DomWriter::new(&*self.sink).set(self.root, name, value)
    }
}

#[async_trait]
impl HarnessSession for ScriptedSession {
    fn delegation_approval_mode(&self) -> Option<String> { self.approval_mode.clone() }

    fn effective_approval_mode(&self) -> Option<String> {
        if !self.plan_only && let Some(close) = &self.adapter.plan_close {
            close();
        }
        None
    }

    async fn send(&self, prompt: Prompt) -> Result<()> {
        self.adapter.seen.locked().prompts.push(prompt.model_text().into_owned());
        let w = DomWriter::new(&*self.sink);
        let started = [(attr::STATUS, Value::from(TurnStatus::Running)), (attr::STARTED, w.now().into())];
        let turn = w.insert(self.root, ElementKind::Turn, started, "")?;
        w.commit(prompt.journal_message(turn, [(attr::ROLE, Role::User.as_str()), (attr::BY, prompt.by.as_str())])?)?;
        if !self.adapter.hold {
            let (kind, title, body, options) = if self.adapter.question {
                (DecisionKind::Question, "Color", "Which color should I use?", vec!["Red", "Blue"])
            } else if prompt.text == "ask" {
                (DecisionKind::Approval, "Run ls", "ls", vec![answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY])
            } else {
                return Self::end(w, turn);
            };
            let decision = w.at(w.now());
            let parent = match (kind, self.adapter.approval_call) {
                (DecisionKind::Approval, Some((tool, Some(input)))) => {
                    let call = decision.insert(turn, ElementKind::Call, [(attr::TOOL, tool), (attr::STATUS, "running")], "")?;
                    decision.insert(call, ElementKind::Input, [(attr::FORMAT, "json")], input)?;
                    call
                }
                (DecisionKind::Approval, Some((tool, None))) => decision.insert(turn, ElementKind::Call, [(attr::TOOL, tool)], "")?,
                _ => turn,
            };
            decision.insert(parent, ElementKind::Decision, [
                (attr::OPTIONS, Value::List(options.into_iter().map(Value::from).collect())),
                (attr::KIND, kind.into()),
                (attr::STATUS, DecisionStatus::Waiting.into()),
                (attr::TITLE, title.into()),
                (attr::REQUEST_ID, format!("scripted:{}", turn.0).into()),
            ], body)?;
            w.set(turn, attr::STATUS, TurnStatus::Waiting)?;
        }
        *self.pending.locked() = Some(turn);
        Ok(())
    }

    async fn interrupt(&self) -> Result<()> {
        self.adapter.seen.locked().interrupts += 1;
        Ok(())
    }

    async fn steer_with_delivery(&self, _turn: NodeId, prompt: Prompt) -> Result<(), DeliveryError> {
        if self.state() != SessionState::Running {
            return Err(DeliveryError::Rejected(err(Errc::Unsupported,
                "This harness does not support steering a running turn. Use Queue to send after the turn ends.")));
        }
        self.adapter.seen.locked().steers.push(prompt.model_text().into_owned());
        Ok(())
    }

    async fn answer(&self, decision: NodeId, answer: Answer) -> Result<()> {
        if let Some(close) = &self.adapter.plan_close {
            assert_eq!(answer.values, [answer::DENY]);
            if answer.by == "operator" { tokio::task::yield_now().await; }
            close();
            return DomWriter::new(&*self.sink).answer(decision, answer.values, &answer.by, answer.reason.as_deref());
        }
        let turn = self.pending.locked().take_if(|_| !self.adapter.hold)
            .ok_or_else(|| err(Errc::NotFound, format!("unknown decision {decision}")))?;
        let w = DomWriter::new(&*self.sink);
        w.answer(decision, answer.values, &answer.by, answer.reason.as_deref())?;
        w.set(turn, attr::STATUS, TurnStatus::Running)?;
        Self::end(w, turn)
    }

    async fn set_model(&self, selection: ModelSelection) -> Result<()> {
        ensure!(self.adapter.models.iter().any(|model| model.id == selection.model), Errc::Protocol,
            "unknown model {}", selection.model);
        self.record_setting(attr::MODEL, selection.model)
    }

    async fn set_mode(&self, mode: SessionMode) -> Result<()> {
        DomWriter::new(&*self.sink).set(self.root, attr::MODE, mode)
    }

    async fn models(&self) -> Result<Vec<HarnessModel>> {
        (!self.adapter.models.is_empty()).then(|| self.adapter.models.clone())
            .ok_or_else(|| unsupported(self.adapter.id, "listing models"))
    }

    async fn set_effort(&self, effort: String) -> Result<()> {
        if !self.adapter.effort {
            return Err(unsupported(self.adapter.id, "set_effort"));
        }
        self.record_setting(attr::EFFORT, effort)
    }

    async fn compact(&self, _: Option<String>) -> Result<()> {
        Ok(())
    }

    fn harness(&self) -> &'static str {
        self.adapter.id
    }

    fn plan_only(&self) -> bool { self.plan_only }

    fn state(&self) -> SessionState {
        if self.adapter.hold && self.pending.locked().is_some() { SessionState::Running } else { SessionState::Idle }
    }

    async fn wait_idle(&self) -> Result<()> {
        Ok(())
    }

    async fn shutdown(&self) -> Result<()> {
        if let Some(gate) = &self.adapter.close_gate {
            let _open = gate.acquire().await.map_err(|_| err(Errc::Closed, "the close gate closed"))?;
        }
        Ok(())
    }
}
