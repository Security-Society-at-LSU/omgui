use omgui_core_api::{Dom, ElementKind, NodeId, attr};
use serde_json::{Value as Json, json};

pub const COMMANDS: &str = "available_commands_update";
pub const COMMANDS_SINCE: &str = "x-omgui-host-omp-commands-since";

pub fn commands_key(raw: &Json) -> &'static str {
    if raw.get("commands").is_some() { "commands" } else { "availableCommands" }
}

fn latest_commands(dom: &Dom, since: NodeId, protocol: &str) -> Option<Vec<Json>> {
    let listed = dom.iter().filter(|node| node.id >= since && node.kind == ElementKind::Ext
        && node.str_attr(attr::TYPE) == Some(COMMANDS)).max_by_key(|node| node.id)?;
    if listed.str_attr(attr::HARNESS) != Some(protocol) { return None; }
    let mut raw: Json = serde_json::from_str(&listed.text).ok()?;
    let key = commands_key(&raw);
    raw.get_mut(key)?.as_array_mut().map(std::mem::take)
}

pub fn latest_omp_commands(dom: &Dom, since: NodeId) -> Option<Vec<Json>> {
    latest_commands(dom, since, "omp")
}

pub fn latest_acp_commands(dom: &Dom) -> Option<Vec<Json>> {
    Some(latest_commands(dom, omgui_core_api::DOCUMENT, "acp")?.into_iter().filter_map(command).collect())
}

fn command(raw: Json) -> Option<Json> {
    let mut command = json!({ "name": raw["name"].as_str()? });
    if let Some(description) = raw["description"].as_str() {
        command["description"] = description.into();
    }
    if let Some(hint) = raw["input"]["hint"].as_str() {
        command["input"] = json!({ "hint": hint });
    }
    Some(command)
}
