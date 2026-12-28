use omgui_tools_api::{CallCtx, ToolOutput, ToolRun, ToolSpec};
use omgui_util_api::error::{Errc, Result, fail};
use serde::de::DeserializeOwned;
use serde_json::Value as Json;
use std::sync::Arc;

pub fn interop_tool(name: &str) -> Option<&str> {
    let Some(rest) = name.strip_prefix("mcp__") else { return Some(name) };
    if let Some(tool) = rest.strip_prefix("loa__").or_else(|| rest.strip_prefix("loa_")) { return Some(tool); }
    let (plugin, tool) = rest.strip_prefix("omgui_")?.split_once("_loa_")?;
    (plugin.len() == 8 && plugin.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then_some(tool)
}

pub fn host_tool_key(name: &str) -> &str {
    if let Some(rest) = name.strip_prefix("loa/").or_else(|| name.strip_prefix("loa__")) { return rest; }
    if let Some(rest) = name.strip_prefix("loa_").filter(|rest| !rest.is_empty() && !rest.starts_with('_')) { return rest; }
    interop_tool(name).unwrap_or(name)
}

pub fn supports_session_subagent(harness: &str) -> bool {
    !matches!(harness, "" | "omp" | "omp2")
}

pub fn typed<A, F, Fut>(name: impl Into<String>, description: impl Into<String>, run: F) -> ToolSpec
where
    A: DeserializeOwned + schemars::JsonSchema + Send + 'static,
    F: Fn(CallCtx, A) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<ToolOutput>> + Send + 'static,
{
    let name = name.into();
    let tool = name.clone();
    let run: ToolRun = Arc::new(move |ctx, args| match serde_json::from_value(args) {
        Ok(args) => Box::pin(run(ctx, args)),
        Err(e) => Box::pin(std::future::ready(fail(Errc::InvalidArgument, format!("invalid arguments for `{tool}`: {e}")))),
    });
    let input_schema = schemars::schema_for!(A).to_value();
    ToolSpec { name, description: description.into(), input_schema, read_only: false, destructive: false, run }
}

pub async fn call(tools: &[ToolSpec], ctx: CallCtx, name: &str, args: Json) -> Result<ToolOutput> {
    let Some(tool) = tools.iter().find(|t| t.name == name) else { return fail(Errc::NotFound, format!("unknown tool `{name}`")) };
    let empty = args.is_null() || args.as_str().is_some_and(|s| s.trim().is_empty());
    let args = if empty { Json::Object(Default::default()) } else { args };
    (tool.run)(ctx, args).await
}

#[cfg(test)]
mod tests;
