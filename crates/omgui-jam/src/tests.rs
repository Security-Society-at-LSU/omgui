//! Shared TOML fixtures for tests that run through the graph parser.
fn node(id: &str, field: &str, outcomes: &[&str]) -> String {
    let mut block = format!("[[node]]\nid = '{id}'\n{field}\n");
    if !outcomes.is_empty() {
        block.push_str(&format!("outcomes = {outcomes:?}\n"));
    }
    block
}

pub fn agent(id: &str, prompt: &str, outcomes: &[&str]) -> String {
    node(id, &format!("prompt = {prompt:?}"), outcomes)
}

pub fn program(id: &str, command: &str, outcomes: &[&str]) -> String {
    node(id, &format!("run = {command}"), outcomes)
}

pub fn edge(from: &str, on: &str, to: &str) -> String {
    format!("[[edge]]\nfrom = '{from}'\non = '{on}'\nto = '{to}'\n")
}
