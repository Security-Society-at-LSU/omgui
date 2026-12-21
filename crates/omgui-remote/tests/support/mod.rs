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
    pub async fn start(authorized: &str, root: PathBuf) -> Self {
        Self::start_mode(authorized, root, false).await
    }

    async fn start_mode(authorized: &str, root: PathBuf, in_place: bool) -> Self {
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
        let mut name = self.local(path).into_os_string();
        name.push(".omgui-link");
        PathBuf::from(name)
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
            .filter_map(|line| {
                line.strip_prefix(prefix)
                    .map(|rest| rest.trim_start().to_owned())
            })
            .collect()
    }
}

pub struct Rig {
    pub dir: tempfile::TempDir,
    pub server: TestServer,
    pub known_hosts: PathBuf,
    pub asked: Arc<Mutex<Vec<Prompt>>>,
    pub service: Arc<RemoteService>,
    pub tools: Vec<ToolSpec>,
}

pub fn endpoint(port: u16) -> Endpoint {
    Endpoint {
        alias: "127.0.0.1".into(),
        hostname: "127.0.0.1".into(),
        port,
        user: USER.into(),
        agent: AgentSocket::Default,
    }
}

pub fn limits(paths: &[&str], read_only: bool, commands: bool, auto_approve: bool) -> RemoteHost {
    RemoteHost {
        host: "127.0.0.1".into(),
        user: None,
        port: None,
        proxy_jump: None,
        allowed_paths: paths.iter().map(|p| (*p).to_owned()).collect(),
        read_only,
        commands,
        auto_approve,
    }
}

impl Rig {
    pub async fn new(
        entry: RemoteHost,
        known: Option<&str>,
        accept_keys: bool,
        approvals: Vec<Approval>,
    ) -> Self {
        Self::new_with_mode(entry, known, accept_keys, approvals, false).await
    }

    pub async fn new_with_mode(
        entry: RemoteHost,
        known: Option<&str>,
        accept_keys: bool,
        approvals: Vec<Approval>,
        in_place: bool,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let server = TestServer::start_mode("", dir.path().join("box"), in_place).await;
        let socket = PathBuf::from(&server.started.agent);
        let known_hosts = dir.path().join("known_hosts");
        std::fs::write(&known_hosts, known.unwrap_or(&server.started.known_line)).unwrap();
        let queue = Arc::new(PromptQueue::new());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let mut changes = queue.subscribe();
        let (answering, log) = (Arc::downgrade(&queue), asked.clone());
        tokio::spawn(async move {
            let mut approvals = approvals.into_iter();
            while changes.changed().await.is_ok() {
                let Some(queue) = answering.upgrade() else { break };
                for view in queue.pending() {
                    let host_key = matches!(view.prompt, Prompt::HostKey(_));
                    log.lock().unwrap().push(view.prompt);
                    if host_key {
                        queue.answer(view.id, accept_keys);
                    } else {
                        queue.answer(view.id, approvals.next().unwrap_or(Approval::Deny { reason: None }));
                    }
                }
            }
        });
        let config = RemoteServiceConfig {
            known_hosts: vec![known_hosts.clone()],
            known_hosts_write: known_hosts.clone(),
            agent: Some(socket),
        };
        let service = Arc::new(RemoteService::new(Audit::memory(), queue, config, || {
            omgui_trust::NodeIdentity::generate().map(|id| Arc::new(id) as _)
        }));
        service.hosts().replace_all([Host {
            name: "box".into(),
            target: endpoint(server.started.port),
            jumps: Vec::new(),
            entry,
        }]);
        Self {
            dir,
            server,
            known_hosts,
            asked,
            tools: tools(service.clone()),
            service,
        }
    }

    pub async fn call(
        &self,
        session: &str,
        tool: &str,
        args: serde_json::Value,
    ) -> Result<String, String> {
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
            }
        }
        (keys, targets)
    }
}
