use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use napi::{Error, Result};
use napi_derive::napi;
use omgui_remote::{HostKeyChange, HostKeyPrompt, Prompt, PromptView, ShellRead, ShellWriter};
use omgui_settings::app::ConfigStore;
use omgui_settings_api::RemoteHost;
use omgui_util_api::LockExt;
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;

use crate::runtime::Lease;
use omgui_napi::{Operation, blocking, fail_if, invalid, validate_owner};

const SCROLLBACK: usize = 64 * 1024;
const MAX_SHELLS: usize = 8;
const MAX_INPUT: usize = 16 * 1024;
const DEFAULT_COLS: u16 = 120;
const DEFAULT_ROWS: u16 = 32;
const CLOSED: &str = "This remote shell is closed";

type HostSnapshot = (BTreeMap<String, RemoteHost>, Vec<String>);

#[async_trait::async_trait]
impl omgui_napi::Resource for Slot {
    fn order() -> omgui_napi::Shutdown { omgui_napi::Shutdown::Shells }

    async fn shutdown(&self) -> napi::Result<()> {
        let open = std::mem::take(&mut self.shells.locked().open);
        for shell in open.into_values() { shell.close().await; }
        Ok(())
    }
}

#[derive(Default)]
struct Slot {
    shells: Mutex<Shells>,
    hosts: Mutex<Option<HostSnapshot>>,
}

#[derive(Default)]
struct Shells {
    next: u64,
    open: BTreeMap<(String, u64), Shell>,
    released: HashSet<String>,
}

struct Shell {
    entry: Arc<Entry>,
    task: JoinHandle<()>,
}

#[derive(Default)]
struct Entry {
    host: String,
    output: Mutex<Output>,
    writer: AsyncMutex<Option<ShellWriter>>,
}

#[derive(Default)]
enum State {
    #[default]
    Connecting,
    Running,
    Exited(Option<u32>),
    Failed(String),
}

#[derive(Default)]
struct Output {
    state: State,
    bytes: VecDeque<u8>,
    base: u64,
}

impl Output {
    fn end(&self) -> u64 { self.base + self.bytes.len() as u64 }

    fn push(&mut self, data: &[u8]) {
        let data = &data[data.len().saturating_sub(SCROLLBACK)..];
        let overflow = (self.bytes.len() + data.len()).saturating_sub(SCROLLBACK);
        self.bytes.drain(..overflow);
        self.base += overflow as u64;
        self.bytes.extend(data);
    }

    fn read(&self, cursor: u64) -> (String, u64, bool) {
        let truncated = cursor < self.base;
        let start = cursor.clamp(self.base, self.end());
        let skip = (start - self.base) as usize;
        let (front, back) = self.bytes.as_slices();
        let tail = if skip >= front.len() {
            Cow::Borrowed(&back[skip - front.len()..])
        } else if back.is_empty() {
            Cow::Borrowed(&front[skip..])
        } else {
            Cow::Owned([&front[skip..], back].concat())
        };
        let lead = if truncated { tail.iter().take(3).take_while(|byte| *byte & 0xC0 == 0x80).count() } else { 0 };
        let end = complete_prefix(&tail);
        let text = String::from_utf8_lossy(&tail[lead.min(end)..end]).into_owned();
        (text, start + end as u64, truncated)
    }
}

fn complete_prefix(bytes: &[u8]) -> usize {
    for back in 1..=bytes.len().min(3) {
        let byte = bytes[bytes.len() - back];
        if byte & 0xC0 == 0x80 { continue; }
        let width = match byte { 0xF0..=0xF7 => 4, 0xE0..=0xEF => 3, 0xC0..=0xDF => 2, _ => 1 };
        return if width > back { bytes.len() - back } else { bytes.len() };
    }
    bytes.len()
}

impl Entry {
    fn set(&self, state: State) {
        let mut output = self.output.locked();
        if !matches!(output.state, State::Exited(_) | State::Failed(_)) { output.state = state; }
    }
}

impl Shell {
    async fn close(self) {
        self.task.abort();
        if let Some(mut writer) = self.entry.writer.lock().await.take() {
            let _ = writer.close().await;
        }
        self.entry.set(State::Exited(None));
    }
}

impl Slot {
    fn get(&self, owner: &str, id: &str) -> Result<Arc<Entry>> {
        let id = parse_id(id)?;
        let shells = self.shells.locked();
        fail_if(shells.released.contains(owner), CLOSED)?;
        shells.open.get(&(owner.to_owned(), id)).map(|shell| shell.entry.clone()).ok_or_else(|| Error::from_reason(CLOSED))
    }
}

fn parse_id(id: &str) -> Result<u64> {
    id.parse().ok().filter(|id| *id > 0).ok_or_else(|| invalid("Invalid remote shell id"))
}

fn configured_hosts(data: &std::path::Path) -> Result<BTreeMap<String, RemoteHost>> {
    ConfigStore::in_dir(data).into_config().map(|config| config.remote_hosts).operation("Read remote hosts")
}

async fn refresh_hosts(lease: &Lease, force: bool) -> Result<()> {
    let data = lease.data_dir().to_path_buf();
    let runtime = lease.tools();
    let slot = lease.state().resource::<Slot>();
    blocking(move || {
        let entries = configured_hosts(&data)?;
        if !force && slot.hosts.locked().as_ref().is_some_and(|(cached, _)| cached == &entries) {
            return Ok(());
        }
        let problems = runtime.refresh_hosts(&data, &entries, true);
        *slot.hosts.locked() = Some((entries, problems));
        Ok(())
    }).await
}

fn state_json(host: &str, state: &State) -> Value {
    let (state, message) = match state {
        State::Connecting => ("connecting", None),
        State::Running => ("running", None),
        State::Exited(Some(code)) => ("exited", Some(format!("The shell on {host} exited with code {code}."))),
        State::Exited(None) => ("exited", Some(format!("The shell on {host} closed."))),
        State::Failed(error) => ("failed", Some(error.clone())),
    };
    json!({ "state": state, "message": message })
}

fn filter_host_keys(prompts: Vec<PromptView>, owner: &str, operator: bool) -> impl Iterator<Item = (u64, HostKeyPrompt)> {
    let owner = owner.to_owned();
    prompts.into_iter().filter_map(move |view| match view.prompt {
        Prompt::HostKey(prompt) if operator || view.owner.as_deref() == Some(owner.as_str()) => Some((view.id, prompt)),
        Prompt::HostKey(_) | Prompt::Approval(_) | Prompt::LocalApproval(_) => None,
    })
}

fn host_keys(app: &omgui_app::Application, owner: &str, operator: bool) -> impl Iterator<Item = (u64, HostKeyPrompt)> {
    filter_host_keys(app.pending_host_prompts(), owner, operator)
}

fn to_json(value: &Value) -> Result<String> {
    serde_json::to_string(value).operation("Serialize remote shells")
}

#[napi]
async fn remote_shell_state(data_dir: String, owner: String, operator: bool) -> Result<String> {
    validate_owner(&owner)?;
    let lease = Lease::acquire(data_dir).await?;
    let slot = lease.state().resource::<Slot>();
    fail_if(slot.shells.locked().released.contains(&owner), CLOSED)?;
    let app = lease.load().await?;
    fail_if(slot.shells.locked().released.contains(&owner), CLOSED)?;
    let data = lease.data_dir().to_path_buf();
    let configured = blocking(move || configured_hosts(&data)).await?;
    let problems = slot.hosts.locked().as_ref().filter(|(cached, _)| cached == &configured)
        .map_or_else(Vec::new, |(_, problems)| problems.clone());
    let hosts: Vec<_> = configured.into_keys().collect();
    let mut view = json!({ "hosts": hosts, "problems": problems, "shells": [], "hostKeys": [] });
    {
        let shells = slot.shells.locked();
        fail_if(shells.released.contains(&owner), CLOSED)?;
        view["shells"] = shells.open.iter().filter(|((shell_owner, _), _)| shell_owner == &owner).map(|((_, id), shell)| {
            let entry = &shell.entry;
            let mut row = state_json(&entry.host, &entry.output.locked().state);
            row["id"] = Value::String(id.to_string());
            row["host"] = Value::String(entry.host.clone());
            row
        }).collect();
    }
    view["hostKeys"] = host_keys(app, &owner, operator).map(|(id, prompt)| json!({
        "id": id.to_string(),
        "host": prompt.host,
        "hostname": prompt.hostname,
        "port": prompt.port,
        "keyType": prompt.key_type,
        "fingerprint": prompt.fingerprint,
        "changed": matches!(prompt.change, HostKeyChange::Changed { .. }),
    })).collect();
    to_json(&view)
}

#[napi]
async fn remote_shell_open(data_dir: String, owner: String, host: String) -> Result<String> {
    validate_owner(&owner)?;
    let lease = Lease::acquire(data_dir).await?;
    let slot = lease.state().resource::<Slot>();
    fail_if(slot.shells.locked().released.contains(&owner), CLOSED)?;
    let app = lease.load().await?;
    let service = lease.tools().remote_service(&lease, app).await?;
    refresh_hosts(&lease, false).await?;
    if !service.hosts().contains(&host) {
        refresh_hosts(&lease, true).await?;
        omgui_napi::invalid_if(!service.hosts().contains(&host),
            "Choose a configured remote host")?;
    }
    let mut shells = slot.shells.locked();
    fail_if(shells.released.contains(&owner), CLOSED)?;
    fail_if(shells.open.len() >= MAX_SHELLS, "Close a remote shell before opening another")?;
    let entry = Arc::new(Entry { host, ..Default::default() });
    let running = Arc::clone(&entry);
    let task_owner = owner.clone();
    let task = tokio::spawn(async move {
        let host = &running.host;
        let shell = match service.open_shell(host, DEFAULT_COLS, DEFAULT_ROWS, Some(task_owner)).await {
            Ok(shell) => shell,
            Err(error) => return running.set(State::Failed(format!("Remote host {host}: {}", error.message))),
        };
        let mut reader = shell.reader;
        *running.writer.lock().await = Some(shell.writer);
        running.set(State::Running);
        loop {
            match reader.read().await {
                ShellRead::Data(bytes) => running.output.locked().push(&bytes),
                ShellRead::Closed { exit_status } => return running.set(State::Exited(exit_status)),
            }
        }
    });
    shells.next += 1;
    let id = shells.next;
    shells.open.insert((owner, id), Shell { entry, task });
    Ok(id.to_string())
}

#[napi]
async fn remote_shell_read(data_dir: String, owner: String, id: String, cursor: i64) -> Result<String> {
    validate_owner(&owner)?;
    let lease = Lease::acquire(data_dir).await?;
    let entry = lease.state().resource::<Slot>().get(&owner, &id)?;
    let cursor = u64::try_from(cursor).map_err(|_| invalid("Invalid remote shell cursor"))?;
    let (mut row, (output, next, truncated)) = {
        let output = entry.output.locked();
        (state_json(&entry.host, &output.state), output.read(cursor))
    };
    row["output"] = Value::String(output);
    row["cursor"] = json!(next);
    row["truncated"] = Value::Bool(truncated);
    to_json(&row)
}

#[napi]
async fn remote_shell_write(data_dir: String, owner: String, id: String, input: String) -> Result<()> {
    validate_owner(&owner)?;
    omgui_napi::invalid_if(input.is_empty() || input.len() > MAX_INPUT,
        "Remote shell input must be between 1 byte and 16 KiB")?;
    let lease = Lease::acquire(data_dir).await?;
    let slot = lease.state().resource::<Slot>();
    let entry = slot.get(&owner, &id)?;
    let mut writer = entry.writer.lock().await;
    fail_if(slot.shells.locked().released.contains(&owner), CLOSED)?;
    let writer = writer.as_mut().ok_or_else(|| Error::from_reason("The remote shell isn't connected"))?;
    writer.write(Bytes::from(input)).await.operation("Send to remote shell")
}

#[napi]
async fn remote_shell_close(data_dir: String, owner: String, id: String) -> Result<()> {
    validate_owner(&owner)?;
    let id = parse_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let slot = lease.state().resource::<Slot>();
    let entry = {
        let mut shells = slot.shells.locked();
        fail_if(shells.released.contains(&owner), CLOSED)?;
        shells.open.remove(&(owner, id)).ok_or_else(|| Error::from_reason(CLOSED))?
    };
    entry.close().await;
    Ok(())
}

#[napi]
async fn remote_shell_answer_host_key(data_dir: String, owner: String, prompt: String, trust: bool) -> Result<()> {
    validate_owner(&owner)?;
    let prompt: u64 = prompt.parse().map_err(|_| invalid("Invalid host key prompt"))?;
    let lease = Lease::acquire(data_dir).await?;
    let slot = lease.state().resource::<Slot>();
    fail_if(slot.shells.locked().released.contains(&owner), CLOSED)?;
    let app = lease.load().await?;
    fail_if(slot.shells.locked().released.contains(&owner), CLOSED)?;
    fail_if(!host_keys(app, &owner, true).any(|(id, _)| id == prompt), "This host key question is no longer waiting")?;
    let value = if trust { omgui_remote::host_prompts::TRUST } else { omgui_remote::host_prompts::REJECT };
    app.answer_host_prompt(prompt, value).await.operation("Answer host key")
}

#[napi]
async fn remote_shell_release(data_dir: String, owner: String) -> Result<()> {
    validate_owner(&owner)?;
    let Some(lease) = omgui_napi::existing(data_dir).await? else { return Ok(()) };
    let slot = lease.state().resource::<Slot>();
    let closing: Vec<Shell> = {
        let mut shells = slot.shells.locked();
        shells.released.insert(owner.clone());
        let keys: Vec<_> = shells.open.keys().filter(|(shell_owner, _)| shell_owner == &owner).cloned().collect();
        keys.into_iter().filter_map(|key| shells.open.remove(&key)).collect()
    };
    for shell in closing { shell.close().await; }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::{expect_invalid, expect_message, response, with_local};

    fn owner(ch: char) -> String { ch.to_string().repeat(32) }

    fn fake_shell(host: &str, text: &[u8], state: State) -> (Shell, tokio::sync::oneshot::Sender<()>) {
        let mut output = Output::default();
        output.push(text);
        output.state = state;
        let entry = Arc::new(Entry { host: host.into(), output: Mutex::new(output), ..Default::default() });
        let (stop, pending) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move { let _ = pending.await; });
        (Shell { entry, task }, stop)
    }

    #[tokio::test]
    async fn a_reattached_tile_can_finish_reading_and_dismiss_an_exited_shell() {
        with_local(async |dir, _| {
            let owner = owner('a');
            let id = (1_u64 << 53) + 1;
            let (shell, mut stop) = fake_shell("build", "first\nlast é\n".as_bytes(), State::Exited(Some(17)));
            let lease = Lease::acquire(dir.into()).await.unwrap();
            lease.state().resource::<Slot>().shells.locked().open.insert((owner.clone(), id), shell);
            drop(lease);

            let state = response(remote_shell_state(dir.into(), owner.clone(), false).await);
            let shell = &state["shells"][0];
            assert_eq!(shell["host"], "build");
            assert_eq!(shell["state"], "exited");
            assert!(shell["message"].as_str().unwrap().contains("code 17"));
            assert_eq!(shell["id"], id.to_string());
            let id = shell["id"].as_str().unwrap();
            let page = response(remote_shell_read(dir.into(), owner.clone(), id.into(), 6).await);
            assert_eq!(page["output"], "last é\n");
            assert_eq!(page["cursor"], 14);
            assert_eq!(page["truncated"], false);
            expect_invalid(remote_shell_read(dir.into(), owner.clone(), id.into(), -1).await);
            expect_message(remote_shell_write(dir.into(), owner.clone(), id.into(), "input\r".into()).await, "isn't connected");
            expect_invalid(remote_shell_write(dir.into(), owner.clone(), id.into(), "é".repeat(MAX_INPUT / 2 + 1)).await);

            remote_shell_close(dir.into(), owner.clone(), id.into()).await.unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(2), stop.closed()).await.expect("shell reader was cancelled");
            assert_eq!(response(remote_shell_state(dir.into(), owner.clone(), false).await)["shells"], json!([]));
            expect_message(remote_shell_read(dir.into(), owner.clone(), id.into(), 0).await, "closed");
            expect_message(remote_shell_answer_host_key(dir.into(), owner.clone(), "1".into(), true).await, "no longer waiting");

            omgui_napi::shutdown(dir.into()).await.unwrap();
            expect_message(remote_shell_open(dir.into(), owner, "build".into()).await, "shut down");
        }).await;
    }

    #[tokio::test]
    async fn owners_are_isolated_across_state_read_write_close_and_global_limit() {
        with_local(async |dir, _| {
            let first = owner('a');
            let second = owner('b');
            let (s1, _stop1) = fake_shell("one", b"alpha", State::Running);
            let (s2, mut stop2) = fake_shell("two", b"beta", State::Running);
            let lease = Lease::acquire(dir.into()).await.unwrap();
            let slot = lease.state().resource::<Slot>();
            {
                let mut shells = slot.shells.locked();
                shells.open.insert((first.clone(), 1), s1);
                shells.open.insert((second.clone(), 2), s2);
            }
            drop(lease);

            expect_invalid(remote_shell_state(dir.into(), "bad".into(), false).await);
            assert_eq!(response(remote_shell_state(dir.into(), first.clone(), false).await)["shells"].as_array().unwrap().len(), 1);
            assert_eq!(response(remote_shell_state(dir.into(), first.clone(), true).await)["shells"][0]["id"], "1");
            assert_eq!(response(remote_shell_state(dir.into(), second.clone(), false).await)["shells"][0]["id"], "2");

            assert_eq!(remote_shell_read(dir.into(), first.clone(), "2".into(), 0).await.unwrap_err().reason, CLOSED);
            assert_eq!(remote_shell_write(dir.into(), first.clone(), "2".into(), "x".into()).await.unwrap_err().reason, CLOSED);
            assert_eq!(remote_shell_close(dir.into(), first.clone(), "2".into()).await.unwrap_err().reason, CLOSED);
            assert_eq!(remote_shell_read(dir.into(), first.clone(), "99".into(), 0).await.unwrap_err().reason, CLOSED);

            {
                let mut shells = slot.shells.locked();
                for i in 3..=MAX_SHELLS as u64 {
                    let (shell, _stop) = fake_shell("fill", b"", State::Running);
                    shells.open.insert((second.clone(), i), shell);
                }
            }
            let third = owner('c');
            let config = omgui_settings::app::ConfigStore::in_dir(std::path::Path::new(dir));
            config.edit(|cfg| {
                cfg.remote_hosts.insert("one".into(), omgui_remote::remote_host("127.0.0.1".into()));
            }).unwrap();
            expect_message(remote_shell_open(dir.into(), third, "one".into()).await, "Close a remote shell");

            remote_shell_release(dir.into(), second.clone()).await.unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(2), stop2.closed()).await.expect("released owner shell cancelled");
            remote_shell_release(dir.into(), second.clone()).await.unwrap();
            assert_eq!(response(remote_shell_state(dir.into(), first.clone(), false).await)["shells"][0]["id"], "1");
            assert_eq!(remote_shell_state(dir.into(), second.clone(), false).await.unwrap_err().reason, CLOSED);
            assert_eq!(remote_shell_open(dir.into(), second.clone(), "one".into()).await.unwrap_err().reason, CLOSED);
            assert_eq!(remote_shell_answer_host_key(dir.into(), second, "1".into(), true).await.unwrap_err().reason, CLOSED);
        }).await;
    }

    #[tokio::test]
    async fn release_does_not_load_an_unloaded_workspace_and_blocks_racing_open() {
        omgui_napi::test_host::with_workspace(async |dir| {
            let first = owner('a');
            remote_shell_release(dir.into(), first.clone()).await.unwrap();
            assert!(omgui_napi::existing(dir.into()).await.unwrap().is_none());

            let lease = Lease::acquire(dir.into()).await.unwrap();
            let slot = lease.state().resource::<Slot>();
            drop(lease);
            remote_shell_release(dir.into(), first.clone()).await.unwrap();
            assert!(slot.shells.locked().released.contains(&first));
            assert_eq!(remote_shell_open(dir.into(), first, "one".into()).await.unwrap_err().reason, CLOSED);
            assert!(slot.shells.locked().open.is_empty());
        }).await;
    }

    #[test]
    fn host_key_prompts_filter_by_owner_and_operator() {
        let first = owner('a');
        let second = owner('b');
        let key = |host: &str| Prompt::HostKey(HostKeyPrompt {
            host: host.into(),
            hostname: "example.com".into(),
            port: 22,
            key_type: "ssh-ed25519".into(),
            fingerprint: "SHA256:abc".into(),
            change: HostKeyChange::New,
        });
        let prompts = vec![
            PromptView { id: 1, owner: Some(first.clone()), prompt: key("mine") },
            PromptView { id: 2, owner: Some(second), prompt: key("other") },
            PromptView { id: 3, owner: None, prompt: key("agent") },
            PromptView { id: 4, owner: Some(first.clone()), prompt: Prompt::LocalApproval(omgui_remote::LocalApproval {
                session_id: "s".into(),
                title: "t".into(),
                detail: "d".into(),
            }) },
        ];
        let viewer: Vec<_> = filter_host_keys(prompts.clone(), &first, false).map(|(id, _)| id).collect();
        let operator: Vec<_> = filter_host_keys(prompts, &first, true).map(|(id, _)| id).collect();
        assert_eq!(viewer, vec![1]);
        assert_eq!(operator, vec![1, 2, 3]);
    }

    #[test]
    fn scrollback_is_bounded_and_reports_dropped_output() {
        let mut output = Output::default();
        output.push(b"hello ");
        let (text, cursor, truncated) = output.read(0);
        assert_eq!((text.as_str(), cursor, truncated), ("hello ", 6, false));
        output.push(&vec![b'x'; SCROLLBACK]);
        assert_eq!(output.bytes.len(), SCROLLBACK);
        let (text, _, truncated) = output.read(6);
        assert!(!truncated);
        assert_eq!(text.len(), SCROLLBACK);
        let (text, cursor, truncated) = output.read(0);
        assert!(truncated);
        assert_eq!(text.len(), SCROLLBACK);
        assert_eq!(cursor, output.end());
        let (text, _, truncated) = output.read(cursor);
        assert!(text.is_empty() && !truncated);
    }

    #[test]
    fn reads_stop_before_a_split_character() {
        let mut output = Output::default();
        let snowman = "☃".as_bytes();
        output.push(&[b'a', snowman[0], snowman[1]]);
        let (text, cursor, _) = output.read(0);
        assert_eq!((text.as_str(), cursor), ("a", 1));
        output.push(&snowman[2..]);
        let (text, cursor, _) = output.read(cursor);
        assert_eq!((text.as_str(), cursor), ("☃", 4));
    }

    #[test]
    fn shell_ids_are_positive_integers() {
        assert_eq!(parse_id("3").unwrap(), 3);
        for bad in ["0", "-1", "", "1/../2", "x"] { assert!(parse_id(bad).is_err(), "{bad}"); }
    }
}
