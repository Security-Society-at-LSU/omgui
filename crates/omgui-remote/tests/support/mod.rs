use std::path::PathBuf;
use std::time::Duration;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use omgui_tools_api::{CallCtx, ToolSpec};
use omgui_tools::call;
use omgui_remote::{
    AgentSocket, Approval, Audit, AuditRecord, Endpoint, Host, Prompt, PromptQueue, RemoteService,
    RemoteServiceConfig, tools,
};
use omgui_settings_api::RemoteHost;
use omgui_workload::process::NoWindow;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

pub const USER: &str = "tester";

pub enum Node {
    Dir,
    File(&'static str),
    Link(&'static str),
}

#[derive(Deserialize)]
pub struct Started {
    pub port: u16,
    pub known_line: String,
    pub authorized: String,
    agent: String,
}

pub struct TestServer {
    pub started: Started,
    root: PathBuf,
    _child: Child,
}

impl TestServer {
    pub async fn start(authorized: &str, root: PathBuf, in_place: bool) -> Self {
        std::fs::create_dir_all(root.join("srv")).unwrap();
        let exe = omgui_net::find_netd()
            .expect("Set OMGUI_NETD to a daemon built with -tags omgui_netd_test");
        let mut child = Command::new(exe)
            .no_window()
            .arg("test-ssh")
            .arg(&root)
            .arg(authorized)
            .arg(if in_place { "in_place" } else { "atomic" })
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut line = String::new();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        stdout.read_line(&mut line).await.unwrap();
        let started = serde_json::from_str(&line)
            .expect("SSH fixture did not start. Build netd with -tags omgui_netd_test");
        Self { started, root, _child: child }
    }

    pub fn host(&self, name: &str, entry: RemoteHost) -> Host {
        let target = Endpoint {
            alias: "127.0.0.1".into(),
            hostname: "127.0.0.1".into(),
            port: self.started.port,
            user: USER.into(),
            agent: AgentSocket::Default,
        };
        Host { name: name.into(), target, jumps: Vec::new(), entry }
    }

    pub async fn wait_for(&self, prefix: &str, value: &str) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !self.seen(prefix).iter().any(|item| item == value) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap_or_else(|_| panic!("SSH fixture did not receive {prefix} {value}"));
    }

    pub fn local(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }

    fn link_file(&self, path: &str) -> PathBuf {
        self.local(path).with_added_extension("omgui-link")
    }

    pub fn put(&self, path: &str, node: Node) {
        match node {
            Node::Dir => std::fs::create_dir(self.local(path)).unwrap(),
            Node::File(text) => std::fs::write(self.local(path), text).unwrap(),
            Node::Link(to) => std::fs::write(self.link_file(path), to).unwrap(),
        }
    }

    pub fn read_link(&self, path: &str) -> String {
        assert!(!self.local(path).exists(), "the symlink was overwritten");
        std::fs::read_to_string(self.link_file(path)).unwrap()
    }

    pub fn seen(&self, prefix: &str) -> Vec<String> {
        std::fs::read_to_string(self.root.join(".ssh-test-log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.strip_prefix(prefix))
            .map(|rest| rest.trim_start().to_owned())
            .collect()
    }
}

pub type ToolRequest = (&'static str, serde_json::Value);

pub struct Rig {
    pub dir: tempfile::TempDir,
    pub server: TestServer,
    pub known_hosts: PathBuf,
    pub asked: Arc<Mutex<Vec<Prompt>>>,
    pub service: Arc<RemoteService>,
    pub tools: Vec<ToolSpec>,
}

#[derive(Default)]
pub struct Setup {
    pub unknown_key: bool,
    pub accept_keys: bool,
    pub approvals: Vec<Approval>,
    pub in_place: bool,
}

impl Rig {
    pub async fn new(entry: RemoteHost, setup: Setup) -> Self {
        let Setup { unknown_key, accept_keys, approvals, in_place } = setup;
        let (dir, root) = omgui_fs::testing::temporary_path("box");
        let server = TestServer::start("", root, in_place).await;
        let known_hosts = omgui_fs::testing::fixture_file(dir.path().join("known_hosts"), if unknown_key { "" } else { &server.started.known_line });
        let queue = Arc::new(PromptQueue::new());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let mut changes = queue.subscribe();
        let (answering, log) = (Arc::downgrade(&queue), asked.clone());
        tokio::spawn(async move {
            let mut approvals = approvals.into_iter();
            while changes.changed().await.is_ok() {
                let Some(queue) = answering.upgrade() else { break };
                for view in queue.pending() {
                    log.lock().unwrap().push(view.prompt.clone());
                    match view.prompt {
                        Prompt::HostKey(_) => { queue.answer(view.id, accept_keys); }
                        Prompt::Approval(_) => { queue.answer(view.id, approvals.next().unwrap_or(Approval::Deny { reason: None })); }
                        Prompt::LocalApproval(_) => { queue.answer(view.id, Approval::Deny { reason: None }); }
                    }
                }
            }
        });
        let config = RemoteServiceConfig {
            known_hosts: vec![known_hosts.clone()],
            known_hosts_write: known_hosts.clone(),
            agent: Some(PathBuf::from(&server.started.agent)),
        };
        let service = Arc::new(RemoteService::new(Audit::memory(), queue, config, || {
            omgui_trust::NodeIdentity::generate().map(|id| Arc::new(id) as _)
        }));
        service.hosts().replace_all([server.host("box", entry)]);
        let tools = tools(service.clone());
        Self { dir, server, known_hosts, asked, tools, service }
    }

    pub async fn call(&self, session: &str, (tool, args): ToolRequest) -> Result<String, String> {
        let ctx = CallCtx { session_id: session.into(), ..Default::default() };
        let out = call(&self.tools, ctx, tool, args).await.map_err(|e| e.message)?;
        if out.is_error { Err(out.joined_text()) } else { Ok(out.joined_text()) }
    }

    pub fn last(&self) -> AuditRecord {
        self.service.audit().query(None, 1).unwrap().remove(0)
    }

    pub fn asked(&self) -> (Vec<u16>, Vec<String>) {
        let asked = self.asked.lock().unwrap();
        let (mut keys, mut targets) = (Vec::new(), Vec::new());
        for prompt in asked.iter() {
            match prompt {
                Prompt::HostKey(k) => keys.push(k.port),
                Prompt::Approval(r) => targets.push(r.target.clone()),
                Prompt::LocalApproval(_) => {}
            }
        }
        (keys, targets)
    }
}
