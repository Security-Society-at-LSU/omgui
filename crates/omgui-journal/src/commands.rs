use omgui_core_api::{Dom, ElementKind, Node, NodeId, attr};
use serde_json::{Value as Json, json};

pub const COMMANDS: &str = "available_commands_update";
pub const COMMANDS_SINCE: &str = "x-omgui-host-omp-commands-since";

pub fn commands_key(raw: &Json) -> &'static str {
    if raw.get("commands").is_some() { "commands" } else { "availableCommands" }
}

pub fn newest_advertisement<'a>(latest: Option<&'a Node>, node: &'a Node) -> Option<&'a Node> {
    (node.kind == ElementKind::Ext && node.str_attr(attr::TYPE) == Some(COMMANDS)
        && latest.is_none_or(|previous| node.id > previous.id)).then_some(node).or(latest)
}

pub fn read_advertisement(listed: &Node, protocol: &str) -> Option<Vec<Json>> {
    if listed.str_attr(attr::HARNESS) != Some(protocol) { return None; }
    let mut raw: Json = serde_json::from_str(&listed.text).ok()?;
    let key = commands_key(&raw);
    raw.get_mut(key)?.as_array_mut().map(std::mem::take)
}

pub fn latest_omp_commands(dom: &Dom, since: NodeId) -> Option<Vec<Json>> {
    read_advertisement(dom.iter().fold(None, newest_advertisement).filter(|node| node.id >= since)?, "omp")
}

pub fn latest_acp_commands(dom: &Dom) -> Option<Vec<Json>> {
    Some(read_advertisement(dom.iter().fold(None, newest_advertisement)?, "acp")?.into_iter().filter_map(command).collect())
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
