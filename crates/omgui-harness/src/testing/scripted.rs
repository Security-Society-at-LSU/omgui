use async_trait::async_trait;
use omgui_base_api::delegation::AccessLevel;
use omgui_core_api::{DecisionKind, DecisionStatus, Dom, Draft, ElementKind, NodeId, PatchSink, Role, SessionMode, TurnStatus, Value, answer, attr, writer::DomWriter};
use omgui_harness_api::*;
use omgui_harness_runtime::{Adapter, DelegationSupport, HarnessSession, LevelStatus, SessionConfig};
use omgui_journal::editor_files::JournalPrompt;
use omgui_util_api::{LockExt, error::{Errc, Result, err, fail}, time::now_ms};
use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};

#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub configs: Vec<SessionConfig>,
    pub prompts: Vec<String>,
    pub child_messages: Vec<(String, String)>,
    pub interrupts: usize,
    pub promoted: Vec<String>,
    pub removed: Vec<(QueueKind, String)>,
    pub steers: Vec<String>,
    pub calls: Vec<String>,
}

macro_rules! scripted_adapter {
    ($($field:ident: $ty:ty => $method:ident($($arg:ident: $input:ty)?) = $value:expr;)*) => {
        #[derive(Clone)]
        pub struct ScriptedAdapter {
            id: &'static str,
            probed: Arc<AtomicBool>,
            seen: Arc<Mutex<Seen>>,
            $($field: $ty,)*
        }

        impl ScriptedAdapter {
            pub fn new(id: &'static str) -> Self {
                Self { id, probed: Arc::default(), seen: Arc::default(), $($field: Default::default(),)* }
            }
            $(pub fn $method(self, $($arg: $input)?) -> Self {
                Self { $field: $value, ..self }
            })*
        }
    };
}

scripted_adapter! {
    hold: bool => holding() = true;
    question: bool => with_question() = true;
    effort: bool => effort() = true;
    prediction: Option<String> => predict(suffix: &str) = Some(suffix.to_owned());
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
        let approval_mode = config.approval_mode.clone();
        let plan_only = config.app_plan;
        self.seen.locked().configs.push(config);
        Box::new(ScriptedSession { adapter: self.clone(), sink, root, waiting: Mutex::new(None), approval_mode, plan_only, running: AtomicBool::new(false) })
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

    async fn ensure_capabilities(&self) { self.probed.store(true, Ordering::Release); }

    fn capabilities(&self) -> Capabilities {
        self.after_probe.as_ref().filter(|_| self.probed.load(Ordering::Acquire))
            .unwrap_or(&self.capabilities).clone()
    }

    fn delegation_access(&self) -> &'static [AccessLevel] { self.delegation_access }

    fn delegation_support(&self) -> DelegationSupport {
        if let Some(support) = &self.delegation_support { return support.clone(); }
        DelegationSupport(AccessLevel::ALL.map(|level| if self.delegation_access.contains(&level) {
            LevelStatus::Verified
        } else {
            LevelStatus::Unsupported { reason: "not supported".into() }
        }))
    }

    fn launch_review(&self, _cwd: &std::path::Path) -> Result<Vec<LaunchReviewFile>> { Ok(self.launch_review.clone()) }

    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let w = DomWriter::new(&*sink);
        let root = omgui_harness_runtime::insert_root(&w, self.id, &config)?;
        w.set(root, attr::NATIVE_ID, format!("native-{}", config.session_id))?;
        Ok(self.session(config, sink, root))
    }

    async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let root = dom.root().ok_or_else(|| err(Errc::Corrupt, "empty DOM"))?.id;
        Ok(self.session(config, sink, root))
    }
}

struct ScriptedSession {
    adapter: ScriptedAdapter,
    sink: Arc<dyn PatchSink>,
    root: NodeId,
    waiting: Mutex<Option<NodeId>>,
    approval_mode: Option<String>,
    plan_only: bool,
    running: AtomicBool,
}

impl ScriptedSession {
    fn end(&self, turn: NodeId) -> Result<()> {
        self.sink.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "ok"))?;
        self.sink.commit(Draft::set(turn, attr::ENDED, now_ms()))?;
        self.sink.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).map(drop)
    }

    fn set(&self, name: &str, value: impl Into<Value>) -> Result<()> {
        self.sink.commit(Draft::set(self.root, name, value)).map(drop)
    }
}

#[async_trait]
impl HarnessSession for ScriptedSession {
    fn delegation_approval_mode(&self) -> Option<String> { self.approval_mode.clone() }

    async fn send(&self, prompt: Prompt) -> Result<()> {
        self.adapter.seen.locked().prompts.push(prompt.model_text().into_owned());
        let started: [(&str, Value); 2] = [(attr::STATUS, TurnStatus::Running.into()), (attr::STARTED, now_ms().into())];
        let turn = self.sink.commit(Draft::insert(self.root, ElementKind::Turn, started, ""))?.node;
        self.sink.commit(prompt.journal_message(turn, [(attr::ROLE, Role::User.as_str()), (attr::BY, prompt.by.as_str())])?)?;
        if self.adapter.hold {
            self.running.store(true, Ordering::Release);
            return Ok(());
        }
        let (kind, title, body, options) = if self.adapter.question {
            (DecisionKind::Question, "Color", "Which color should I use?", vec!["Red", "Blue"])
        } else if prompt.text == "ask" {
            (DecisionKind::Approval, "Run ls", "ls", vec![answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY])
        } else {
            return self.end(turn);
        };
        let attrs: [(&str, Value); 5] = [
            (attr::OPTIONS, Value::List(options.into_iter().map(Value::from).collect())),
            (attr::KIND, kind.into()),
            (attr::STATUS, DecisionStatus::Waiting.into()),
            (attr::TITLE, title.into()),
            (attr::REQUEST_ID, format!("scripted:{}", turn.0).into()),
        ];
        self.sink.commit(Draft::insert(turn, ElementKind::Decision, attrs, body))?;
        self.sink.commit(Draft::set(turn, attr::STATUS, TurnStatus::Waiting))?;
        *self.waiting.locked() = Some(turn);
        Ok(())
    }

    async fn subagent_transcript(&self, _: &str) -> Result<SubagentTranscript> {
        Ok(SubagentTranscript { dom: Dom::new(), addressable: true })
    }

    async fn message_subagent(&self, id: &str, text: String) -> Result<()> {
        self.adapter.seen.locked().child_messages.push((id.to_owned(), text));
        Ok(())
    }

    async fn promote_queued(&self, message: String) -> Result<bool> {
        self.adapter.seen.locked().promoted.push(message);
        Ok(true)
    }

    async fn remove_queued(&self, message: String, queue: QueueKind) -> Result<bool> {
        self.adapter.seen.locked().removed.push((queue, message));
        Ok(true)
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
        let turn = self.waiting.locked().take().ok_or_else(|| err(Errc::NotFound, format!("unknown decision {decision}")))?;
        DomWriter::new(self.sink.as_ref()).answer(decision, answer.values, &answer.by, answer.reason.as_deref())?;
        self.sink.commit(Draft::set(turn, attr::STATUS, TurnStatus::Running))?;
        self.end(turn)
    }

    async fn set_model(&self, selection: ModelSelection) -> Result<()> {
        if !self.adapter.models.iter().any(|model| model.id == selection.model) {
            return fail(Errc::Protocol, format!("unknown model {}", selection.model));
        }
        self.adapter.seen.locked().calls.push(format!("model:{}", selection.model));
        self.set(attr::MODEL, selection.model)
    }

    async fn set_mode(&self, mode: SessionMode) -> Result<()> {
        self.set(attr::MODE, mode.as_str())
    }

    async fn models(&self) -> Result<Vec<HarnessModel>> {
        (!self.adapter.models.is_empty()).then(|| self.adapter.models.clone())
            .ok_or_else(|| unsupported(self.adapter.id, "listing models"))
    }

    async fn set_effort(&self, effort: String) -> Result<()> {
        if !self.adapter.effort {
            return Err(unsupported(self.adapter.id, "set_effort"));
        }
        self.adapter.seen.locked().calls.push(format!("effort:{effort}"));
        self.set(attr::EFFORT, effort)
    }

    async fn compact(&self, _: Option<String>) -> Result<()> {
        Ok(())
    }

    async fn predict_word(&self, _: String, _: u32) -> Result<Option<String>> {
        Ok(self.adapter.prediction.clone())
    }

    fn harness(&self) -> &'static str {
        self.adapter.id
    }

    fn plan_only(&self) -> bool { self.plan_only }

    fn state(&self) -> SessionState {
        if self.running.load(Ordering::Acquire) { SessionState::Running } else { SessionState::Idle }
    }

    async fn wait_idle(&self) -> Result<()> {
        Ok(())
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}
