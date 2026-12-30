use omgui_harness_runtime::usage_report::{CallTokens, UsageReporter};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;
use uuid::Uuid;

const PROVIDER: &str = "anthropic";
const MAX_TAIL_BYTES: u64 = 32 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 1024 * 1024;
const COST_STATE: &[u8] = b"cost-state";

struct PendingCall {
    id: String,
    model: Option<String>,
    tokens: CallTokens,
}

pub(super) struct Meter {
    reporter: UsageReporter,
    current: Option<PendingCall>,
    reported: BTreeMap<String, CallTokens>,
    baseline: Option<BTreeMap<String, CallTokens>>,
}

impl Meter {
    pub(super) fn with_baseline(reporter: UsageReporter, baseline: Option<BTreeMap<String, CallTokens>>) -> Self {
        Self { reporter, current: None, reported: BTreeMap::new(), baseline }
    }

    pub(super) fn on_message_start(&mut self, message: &Value) {
        let mut tokens = CallTokens::default();
        merge_stream_tokens(&mut tokens, &message["usage"]);
        self.current = Some(PendingCall {
            id: message["id"].as_str().unwrap_or_default().to_owned(),
            model: message["model"].as_str().filter(|model| !model.is_empty()).map(str::to_owned),
            tokens,
        });
    }

    pub(super) fn on_message_delta(&mut self, usage: &Value) {
        if let Some(call) = &mut self.current {
            merge_stream_tokens(&mut call.tokens, usage);
        }
    }

    pub(super) fn on_message_stop(&mut self, session: &str) {
        let Some(call) = self.current.take() else { return };
        let Some(model) = call.model.filter(|model| !model.is_empty() && model != "<synthetic>") else { return };
        if call.id.is_empty() || call.tokens == CallTokens::default() {
            return;
        }
        self.reporter.record(session, &call.id, PROVIDER, &model, call.tokens);
        add_tokens(self.reported.entry(strip_variant(&model).to_owned()).or_default(), call.tokens);
    }

    pub(super) fn on_result(&mut self, session: &str, raw: &Value) {
        let Some(cumulative) = parse_model_usage(&raw["modelUsage"]) else { return };
        if cumulative.is_empty() {
            return;
        }
        let result_id = raw["uuid"].as_str().filter(|id| !id.is_empty());
        if let Some(baseline) = &self.baseline && !any_below(&cumulative, baseline) {
            for (model, cur) in &cumulative {
                let prior = baseline.get(model).copied().unwrap_or_default();
                let reported = self.reported.get(model).copied().unwrap_or_default();
                let remainder = CallTokens {
                    input: cur.input.saturating_sub(prior.input).saturating_sub(reported.input),
                    output: cur.output.saturating_sub(prior.output).saturating_sub(reported.output),
                    cache_read: cur.cache_read.saturating_sub(prior.cache_read).saturating_sub(reported.cache_read),
                    cache_write: cur.cache_write.saturating_sub(prior.cache_write).saturating_sub(reported.cache_write),
                };
                if remainder != CallTokens::default() && let Some(id) = result_id {
                    self.reporter.record(session, &format!("{id}:{model}"), PROVIDER, model, remainder);
                }
            }
        }
        self.baseline = Some(cumulative);
        self.reported.clear();
        self.current = None;
    }

    pub(super) fn clear_current(&mut self) {
        self.current = None;
    }

    pub(super) fn reset(&mut self) {
        self.current = None;
        self.reported.clear();
        self.baseline = Some(BTreeMap::new());
    }
}

pub(super) fn resume_source(args: &[String]) -> Option<Option<Uuid>> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(id) = arg.strip_prefix("--resume=") {
            return Some(Uuid::parse_str(id).ok());
        }
        if arg == "--resume" {
            return Some(iter.next().and_then(|id| Uuid::parse_str(id).ok()));
        }
    }
    None
}

pub(super) fn read_baseline(path: &Path) -> Option<BTreeMap<String, CallTokens>> {
    let mut file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let offset = meta.len().saturating_sub(MAX_TAIL_BYTES);
    let start = offset.saturating_sub(1);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    if offset > 0 && read_bounded_line(&mut reader, &mut line, MAX_LINE_BYTES).ok()?.is_none() {
        return None;
    }
    let mut last = None;
    while let Some(complete) = read_bounded_line(&mut reader, &mut line, MAX_LINE_BYTES).ok()? {
        if !complete || !line.windows(COST_STATE.len()).any(|window| window == COST_STATE) {
            continue;
        }
        if let Ok(row) = serde_json::from_slice::<Value>(&line)
            && row["type"] == "cost-state"
            && let Some(usage) = parse_model_usage(&row["modelUsage"])
        {
            last = Some(usage);
        }
    }
    last
}

fn read_bounded_line(reader: &mut impl BufRead, out: &mut Vec<u8>, max: usize) -> std::io::Result<Option<bool>> {
    out.clear();
    let mut oversized = false;
    loop {
        let buf = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if buf.is_empty() {
            return Ok((!out.is_empty() || oversized).then_some(!oversized));
        }
        if let Some(pos) = buf.iter().position(|&byte| byte == b'\n') {
            if !oversized && out.len() + pos <= max {
                out.extend_from_slice(&buf[..pos]);
            } else {
                oversized = true;
            }
            reader.consume(pos + 1);
            return Ok(Some(!oversized));
        }
        let len = buf.len();
        if !oversized && out.len() + len <= max {
            out.extend_from_slice(buf);
        } else {
            oversized = true;
            out.clear();
        }
        reader.consume(len);
    }
}

fn merge_stream_tokens(tokens: &mut CallTokens, usage: &Value) {
    if let Some(n) = usage["input_tokens"].as_u64() { tokens.input = n; }
    if let Some(n) = usage["output_tokens"].as_u64() { tokens.output = n; }
    if let Some(n) = usage["cache_read_input_tokens"].as_u64() { tokens.cache_read = n; }
    if let Some(n) = usage["cache_creation_input_tokens"].as_u64() { tokens.cache_write = n; }
}

fn parse_model_usage(value: &Value) -> Option<BTreeMap<String, CallTokens>> {
    let map = value.as_object()?;
    let mut totals = BTreeMap::<String, CallTokens>::new();
    for (key, entry) in map {
        if !entry.is_object() {
            continue;
        }
        let model = entry["canonicalModel"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| strip_variant(key));
        if model.is_empty() || model == "<synthetic>" {
            continue;
        }
        let tokens = CallTokens {
            input: entry["inputTokens"].as_u64().unwrap_or(0),
            output: entry["outputTokens"].as_u64().unwrap_or(0),
            cache_read: entry["cacheReadInputTokens"].as_u64().unwrap_or(0),
            cache_write: entry["cacheCreationInputTokens"].as_u64().unwrap_or(0),
        };
        add_tokens(totals.entry(model.to_owned()).or_default(), tokens);
    }
    Some(totals)
}

fn strip_variant(model: &str) -> &str {
    match model.strip_suffix(']').and_then(|rest| rest.rsplit_once('[')) {
        Some((base, suffix)) if !base.is_empty() && !suffix.is_empty() && !suffix.contains('[') => base,
        _ => model,
    }
}

fn add_tokens(total: &mut CallTokens, add: CallTokens) {
    total.input = total.input.saturating_add(add.input);
    total.output = total.output.saturating_add(add.output);
    total.cache_read = total.cache_read.saturating_add(add.cache_read);
    total.cache_write = total.cache_write.saturating_add(add.cache_write);
}

fn any_below(cumulative: &BTreeMap<String, CallTokens>, baseline: &BTreeMap<String, CallTokens>) -> bool {
    baseline.iter().any(|(model, base)| {
        let cur = cumulative.get(model).copied().unwrap_or_default();
        cur.input < base.input
            || cur.output < base.output
            || cur.cache_read < base.cache_read
            || cur.cache_write < base.cache_write
    })
}
