use super::process;
use omgui_account_api::{CommandSpec, LoginControl, LoginUpdate};
use omgui_account_api::ports::{AccountFuture, LoginStrategy};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

pub struct CliLogin {
    pub command: CommandSpec,
}

impl LoginStrategy<mpsc::Receiver<LoginControl>, mpsc::Sender<LoginUpdate>> for CliLogin {
    fn run(self: Box<Self>, controls: mpsc::Receiver<LoginControl>, updates: mpsc::Sender<LoginUpdate>) -> AccountFuture<'static, ()> {
        Box::pin(self.execute(controls, updates))
    }
}

impl CliLogin {
    async fn execute(self, mut controls: mpsc::Receiver<LoginControl>, updates: mpsc::Sender<LoginUpdate>) {
        let mut child = match process::spawn(&self.command) {
            Ok(child) => child,
            Err(err) => return drop(updates.send(LoginUpdate::Failed(err.message)).await),
        };
        let (tx, mut output) = mpsc::unbounded_channel();
        tokio::spawn(pump(child.stdout.take().expect("piped stdout"), tx.clone()));
        tokio::spawn(pump(child.stderr.take().expect("piped stderr"), tx));
        let mut lines = LoginOutput::default();
        let update = loop {
            tokio::select! {
                chunk = output.recv() => {
                    for update in lines.push(chunk.as_deref().unwrap_or("\n")) {
                        if updates.send(update).await.is_err() { return; }
                    }
                    if chunk.is_none() { break lines.exit(child.wait().await); }
                }
                Some(control) = controls.recv() => match control {
                    LoginControl::SubmitInput(text) => {
                        if let Some(pipe) = &mut child.stdin {
                            let line = format!("{}\n", text.trim_end_matches(['\r', '\n']));
                            if pipe.write_all(line.as_bytes()).await.is_err() || pipe.flush().await.is_err() { child.stdin = None; }
                        }
                    }
                    LoginControl::Cancel => break match child.kill().await {
                        Ok(()) => LoginUpdate::Cancelled,
                        Err(err) => LoginUpdate::Failed(err.to_string()),
                    },
                }
            }
        };
        let _ = updates.send(update).await;
    }
}

async fn pump(mut reader: impl AsyncRead + Unpin, out: mpsc::UnboundedSender<String>) {
    let mut buf = [0u8; 4096];
    while let Ok(n @ 1..) = reader.read(&mut buf).await {
        if out.send(String::from_utf8_lossy(&buf[..n]).into_owned()).is_err() { break; }
    }
}

#[derive(Default)]
struct LoginOutput {
    partial: String,
    url_sent: bool,
    last: Option<String>,
}

impl LoginOutput {
    fn push(&mut self, chunk: &str) -> Vec<LoginUpdate> {
        let mut updates = Vec::new();
        for part in chunk.split_inclusive('\n') {
            self.partial.push_str(part);
            let text = clean(&self.partial);
            let pending = !part.ends_with('\n');
            if pending && !text.ends_with([':', '?', '>']) { continue; }
            self.partial.clear();
            if text.is_empty() { continue; }
            let update = if pending || (self.url_sent && text.ends_with("press Enter:")) {
                LoginUpdate::Prompt { message: text, placeholder: None }
            } else if !self.url_sent && let Some(url) = first_url(&text) {
                self.url_sent = true;
                LoginUpdate::Url { url: url.to_owned(), launch_url: None, instructions: None }
            } else {
                self.last = Some(text.clone());
                LoginUpdate::Progress(text)
            };
            updates.push(update);
        }
        updates
    }

    fn exit(self, status: std::io::Result<std::process::ExitStatus>) -> LoginUpdate {
        match status.map(|status| status.code()) {
            Ok(Some(0)) => LoginUpdate::Succeeded { account: None },
            Ok(Some(code)) => LoginUpdate::Failed(match self.last {
                Some(line) => format!("login exited with code {code}: {line}"),
                None => format!("login exited with code {code}"),
            }),
            Ok(None) => LoginUpdate::Failed("login was stopped".to_owned()),
            Err(err) => LoginUpdate::Failed(err.to_string()),
        }
    }
}

fn first_url(text: &str) -> Option<&str> {
    let start = text.find("https://").or_else(|| text.find("http://"))?;
    let rest = &text[start..];
    let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']')).unwrap_or(rest.len());
    Some(rest[..end].trim_end_matches(['.', ',', ';']))
}

fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => { chars.any(|c| c.is_ascii_alphabetic() || c == '~'); }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) { break; }
                    }
                }
                _ => {}
            },
            c if c.is_control() && c != '\t' => {}
            c => out.push(c),
        }
    }
    out.trim().to_owned()
}

#[cfg(test)]
#[path = "cli_tests.rs"]
mod tests;
