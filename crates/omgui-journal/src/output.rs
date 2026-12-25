use serde_json::Value;

pub const MAX_FULL_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;

pub fn omp_bash_spill(result: &Value) -> Option<String> {
    let info = result.pointer("/details/meta/truncation").filter(|info| info.is_object())?;
    if let Some(id) = info["artifactId"].as_str()
        && let Some(bytes @ 1..=MAX_FULL_OUTPUT_BYTES) = info["totalBytes"].as_u64()
        && id.parse::<u64>().is_ok_and(|n| n.to_string() == id)
        && info["artifactError"].is_null()
        && info.get("artifactElidedBytes").is_none_or(|value| value.as_u64() == Some(0))
    {
        Some(format!("{id}:{bytes}"))
    } else {
        Some(String::new())
    }
}
