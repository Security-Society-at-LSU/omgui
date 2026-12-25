use crate::{Action, HostKeyChange, Prompt, host_name};
use omgui_core_api::answer;

pub const TRUST: &str = "Trust";
pub const REJECT: &str = "Reject";
pub const APPROVAL_OPTIONS: &[&str] = &[answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY];
pub const LOCAL_APPROVAL_OPTIONS: &[&str] = &[answer::ALLOW_ONCE, answer::DENY];

pub fn options(prompt: &Prompt) -> &'static [&'static str] {
    match prompt {
        Prompt::HostKey(_) => &[TRUST, REJECT],
        Prompt::Approval(_) => APPROVAL_OPTIONS,
        Prompt::LocalApproval(_) => LOCAL_APPROVAL_OPTIONS,
    }
}

pub fn title(prompt: &Prompt) -> String {
    match prompt {
        Prompt::HostKey(p) if matches!(p.change, HostKeyChange::New) => format!("Trust the host key of {}?", p.host),
        Prompt::HostKey(p) => format!("The host key of {} CHANGED", p.host),
        Prompt::Approval(r) => match r.action {
            Action::Command => format!("Run a command on {}?", r.host),
            Action::Write => format!("Write a file on {}?", r.host),
            Action::Edit => format!("Edit a file on {}?", r.host),
            other => format!("Allow {other} on {}?", r.host),
        },
        Prompt::LocalApproval(r) => r.title.clone(),
    }
}

pub fn body(prompt: &Prompt) -> String {
    match prompt {
        Prompt::HostKey(p) => {
            let mut body = format!("{} presented {} key\n{}", host_name(&p.hostname, p.port), p.key_type, p.fingerprint);
            match &p.change {
                HostKeyChange::New => body.push_str("\nNo key is on file for it yet."),
                HostKeyChange::Changed { previous } => {
                    body.push_str("\nThis may be a man in the middle. Keys on file:");
                    for key in previous { body.push_str(&format!("\n{} {} ({}:{})", key.key_type, key.fingerprint, key.file.display(), key.line)); }
                }
            }
            body
        }
        Prompt::Approval(r) if r.detail.is_empty() => r.target.clone(),
        Prompt::Approval(r) => format!("{}\n{}", r.target, r.detail),
        Prompt::LocalApproval(r) => r.detail.clone(),
    }
}
