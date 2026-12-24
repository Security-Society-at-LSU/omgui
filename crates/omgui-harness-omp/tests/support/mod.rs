use super::{OmpAdapter, OmpAdapterConfig};
use omgui_harness::testing::{FakeProcess, handshake_v2, reply};

pub fn failure(command: &str, error: &str) -> String {
    format!("< {command} {command}\n> {{\"type\":\"response\",\"id\":\"{{{{{command}}}}}\",\"command\":\"{command}\",\"success\":false,\"error\":\"{error}\"}}\n")
}

pub fn setup_script() -> String {
    let mut script = handshake_v2();
    for command in ["set_event_filter", "set_subagent_subscription", "set_ask_dialog"] {
        script.push_str(&reply(command, "{}"));
    }
    script
}

pub fn session_script(state: &str) -> String {
    ready_script(setup_script(), state, false)
}

pub fn ready_script(mut script: String, state: &str, audio: bool) -> String {
    script.push_str(&reply("get_state", state));
    let stop = if audio { reply("live_stop", "null") } else { failure("live_stop", "Unknown command: live_stop") };
    script + &stop
}

pub fn adapter_for(fake: &FakeProcess, node: &str) -> OmpAdapter {
    OmpAdapter::new(OmpAdapterConfig { executable: fake.executable().to_owned(), ..OmpAdapterConfig::new(node, fake.dir().join("state")) })
}

pub fn fake_adapter(script: &str, help: &str, node: &str, version: &str) -> (OmpAdapter, FakeProcess) {
    let fake = FakeProcess::scripted(script);
    std::fs::write(fake.dir().join("help"), help).unwrap();
    std::fs::write(fake.dir().join("version"), format!("{version}\n")).unwrap();
    (adapter_for(&fake, node), fake)
}
