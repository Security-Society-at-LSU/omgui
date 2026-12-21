pub mod agents;
pub mod config;
pub mod keys;
pub mod models_yml;
pub mod settings;
pub mod workflows;
pub mod yaml;

fn lines_with_offsets(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0;
    text.split_inclusive('\n').map(move |raw| {
        let start = offset;
        offset += raw.len();
        (start, raw.strip_suffix("\r\n").or_else(|| raw.strip_suffix('\n')).unwrap_or(raw))
    })
}
