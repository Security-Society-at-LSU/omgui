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

pub fn instance(id: &str, graph: &str) -> String {
    node(id, &format!("graph = '{graph}'"), &[])
}

pub fn zip(path: &std::path::Path, entries: &[(&str, &str, u32)]) {
    use std::io::Write as _;
    let mut writer = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for &(name, text, mode) in entries {
        writer.start_file(name, zip::write::SimpleFileOptions::default().unix_permissions(mode)).unwrap();
        writer.write_all(text.as_bytes()).unwrap();
    }
    writer.finish().unwrap();
}
