mod host;
mod mapper;

use crate::antigravity;
use crate::antigravity::policy::Policy;
use crate::kit::jsonrpc::METHOD_NOT_FOUND;
use crate::kit::rpc::{STARTUP_TIMEOUT, startup_error};
use crate::kit::{Cmd, Dialect, Engine, Frame, Fut, JsonRpc2, Out, Probe, RpcError, Start};
use host::Host;
use omgui_contracts_account::McpTransport;
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Capabilities, ContextDelivery, DelegationSupport, DeliveryError, Feature, HarnessModel, HarnessSession, ModelSwitch, Prompt, SessionConfig, unsupported};
use omgui_core::{Dom, DomWriter, SCHEMA_VERSION, attr};
use omgui_core_api::DecisionKind;
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Result};
pub(crate) use mapper::AcpMapper;
pub use mapper::latest_commands;
use mapper::{X_AGENT, select_option, select_values};
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;
use std::path::Path;
use tokio::process::Command;

pub const HARNESS: &str = "acp";
const PROTOCOL_VERSION: u64 = 1;
const ASK_MODE: &str = "default";

pub static DIALECT: Dialect<AcpMapper> = Dialect {
    harness: HARNESS,
    framing: &JsonRpc2 { header: true },
    caps,
    launch,
    setup,
    decode,
    prompt,
    command,
    approval_mode: |_, _| None,
    models: |offered| Ok(offered_models(&offered)),
    ledger: |m| &mut m.ledger,
    quit: None,
    new_mapper: |root, config| {
        let mut mapper = AcpMapper::new(root, config.model.clone(), Host::new(&config.cwd)?);
        mapper.delegated = config.delegated_access.is_some();
        mapper.delegated_access = config.delegated_access;
        mapper.policy = Policy::before_setup(config);
        Ok(mapper)
    },
    resume_mapper,
    import: None,
    export: None,
    probe: Probe::Handshake,
    delegation_access: &[],
    qualify: Some(qualify),
    support: Some(support_info),
    launch_review: |_| Ok(Vec::new()),
};

fn caps(m: Option<&AcpMapper>) -> Capabilities {
    let builder = Capabilities::builder().schema(SCHEMA_VERSION).decisions(&[DecisionKind::Approval]);
    let mut caps = builder.context(&[ContextDelivery::McpResource]).mcp_servers().build();
    if m.is_some_and(|m| m.initial_mode.is_some() && m.modes.iter().any(|mode| mode == "plan")) {
        caps.features.push(Feature::PlanMode);
    }
    if m.is_some_and(|m| m.models.is_some() || select_option(&m.config_options, "model").is_some()) {
        caps.model_switch = ModelSwitch::PerTurn;
    }
    caps.effort = m.is_some_and(|m| select_option(&m.config_options, "thought_level").is_some());
    caps
}

/// Resolve the agent from the executable that was launched and the version this handshake reports.
fn qualify(program: &Path, info: &Json) -> Option<crate::qualification::Qualification> {
    let agent = crate::registry::acp_agent(program);
    let version = info["version"].as_str().unwrap_or_default();
    Some(crate::qualification::qualify(HARNESS, agent, version))
}

#[cfg(feature = "opencode")]
fn native_caveat(agent: Option<&str>, level: AccessLevel) -> Option<(String, AccessLevel)> {
    (agent == Some("opencode")).then(|| (crate::opencode::CAVEAT.to_owned(), level))
}

#[cfg(not(feature = "opencode"))]
fn native_caveat(_: Option<&str>, _: AccessLevel) -> Option<(String, AccessLevel)> {
    None
}

/// Per-level delegation support for the launched ACP executable and reported version.
/// Only OpenCode has a native per-level mapping; other agents are unsupported.
fn support_info(program: &Path, info: &Json) -> DelegationSupport {
    let agent = crate::registry::acp_agent(program);
    let version = info["version"].as_str();
    #[cfg(feature = "opencode")]
    if agent == Some("opencode") && !isolation_capable(version.unwrap_or_default()) {
        let (major, minor, patch) = crate::opencode::owned::MIN_ISOLATION_VERSION;
        return DelegationSupport::unsupported(&format!(
            "OpenCode {} cannot isolate delegated sessions; release version {major}.{minor}.{patch} or newer is required", version.unwrap_or_default()
        ));
    }
    crate::qualification::support(crate::qualification::Os::current(), HARNESS, agent, version, |level| native_caveat(agent, level))
}

/// Whether an OpenCode identity is a release at or above the isolation floor. Malformed identities are left to qualification.
#[cfg(feature = "opencode")]
fn isolation_capable(version: &str) -> bool {
    let Some(found) = omgui_util::exec::parse_version(version).and_then(|parsed| semver::Version::parse(&parsed).ok()) else {
        return true;
    };
    found.pre.is_empty() && (found.major, found.minor, found.patch) >= crate::opencode::owned::MIN_ISOLATION_VERSION
}

/// Launch checks shared by generic ACP and the Antigravity dialect.
pub(crate) fn check_launch(config: &SessionConfig, start: &Start<'_>) -> Result<()> {
    match start {
        _ if !config.host_tools.is_empty() => Err(unsupported(HARNESS, "host tools")),
        Start::Fork(_) => Err(unsupported(HARNESS, "fork")),
        _ => Ok(()),
    }
}

fn launch(command: &mut Command, config: &SessionConfig, start: &Start<'_>) -> Result<()> {
    check_launch(config, start)?;
    let Some(access) = config.delegated_access else { return Ok(()) };
    if config.executable.as_deref().and_then(crate::registry::acp_agent) != Some("opencode") {
        return fail(Errc::Unsupported, "target_access_unsupported: only the OpenCode ACP agent can run delegated sessions");
    }
    #[cfg(feature = "opencode")]
    {
        crate::opencode::owned::refuse_startup_files(&config.cwd)?;
        crate::opencode::owned::configure_isolated(command, config)?;
        let _ = access;
        Ok(())
    }
    #[cfg(not(feature = "opencode"))]
    {
        let _ = (command, access);
        fail(Errc::Unsupported, "target_access_unsupported")
    }
}

fn resume_mapper(dom: &Dom, config: &SessionConfig) -> Result<AcpMapper> {
    let root = dom.root().ok_or_else(|| omgui_util::error::err(Errc::Parse, "the session DOM is empty"))?;
    let mut mapper = (DIALECT.new_mapper)(root.id, config)?;
    if mapper.model.is_none() {
        mapper.model = root.str_attr(attr::MODEL).map(str::to_owned);
    }
    mapper.adopt(dom);
    Ok(mapper)
}

pub(crate) fn initialize_params(capabilities: Json) -> Json {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "clientCapabilities": capabilities,
        "clientInfo": { "name": "omgui", "version": env!("CARGO_PKG_VERSION") },
    })
}

fn setup<'a>(e: Engine<AcpMapper>, config: &'a SessionConfig, start: &'a Start<'a>) -> Fut<'a, Option<String>> {
    Box::pin(async move {
        let agy = e.harness() == antigravity::HARNESS;
        let read_only = config.delegated_access == Some(AccessLevel::ReadOnly);
        let label = if agy { "Antigravity" } else { "ACP" };
        let boot = async {
            if read_only {
                e.with(|m, w| w.set(m.root(), attr::DELEGATED_ACCESS, AccessLevel::ReadOnly.as_str()))?;
            }
            let capabilities = if config.delegated_access.is_some() {
                json!({ "fs": { "readTextFile": !read_only, "writeTextFile": false }, "terminal": false })
            } else {
                json!({ "fs": { "readTextFile": true, "writeTextFile": true }, "terminal": true })
            };
            let params = initialize_params(capabilities);
            let failed = |stage: &str, error: RpcError| {
                if agy && error.code() == Some(antigravity::AUTH_REQUIRED) {
                    antigravity::sign_in_error()
                } else {
                    startup_error(label, stage, error)
                }
            };
            let mut init = e.request_raw("initialize", params).await.map_err(|error| failed("initialize", error))?;
            let version = init["protocolVersion"].as_u64();
            if version != Some(PROTOCOL_VERSION) {
                return fail(Errc::Unsupported, match version {
                    Some(version) => format!("the agent speaks ACP version {version}, this client speaks {PROTOCOL_VERSION}"),
                    None => format!("the agent didn't report a numeric ACP version; this client speaks {PROTOCOL_VERSION}"),
                });
            }
            let info = &init["agentInfo"];
            let support = e.record_support(info).unwrap_or_else(|| DelegationSupport::unsupported("not supported"));
            let qualified = e.record_qualification(info);
            if agy {
                antigravity::check_version(info["version"].as_str(), config.delegated_access.is_some())?;
            }
            let (verified, unverified) = match config.delegated_access {
                Some(access) => {
                    let caveat = support.admit(access, config.allow_unverified)
                        .map_err(|reason| omgui_util::error::err(Errc::Unsupported, format!("target_access_unsupported: {reason}")))?;
                    if caveat != config.delegated_caveat {
                        return fail(Errc::Unsupported, "target_access_unsupported: delegated access status changed");
                    }
                    (caveat.is_none(), caveat.is_some())
                }
                None => (false, false),
            };
            if unverified {
                e.with(|m, _| {
                    m.unverified = true;
                    Ok(())
                })?;
            }
            let profile = match qualified {
                crate::qualification::Qualification::Available(profile) => Some(profile),
                crate::qualification::Qualification::Unavailable(_) => None,
            };
            // Arm OMGUI's automatic approvals only for a verified profile with observed auto-approval evidence.
            let policy_armed = config.delegated_access.is_some() && verified && profile.as_ref().is_some_and(|profile| profile.auto_approval);
            if policy_armed && !agy {
                e.with(|m, _| {
                    m.policy = Policy::for_config(config);
                    Ok(())
                })?;
            }
            if agy {
                e.with(|m, _| {
                    if let Some(usage) = &mut m.usage {
                        usage.set_version(info["version"].as_str());
                    }
                    Ok(())
                })?;
            }
            let name = info["name"].as_str().map(|name| info["version"].as_str().map_or_else(|| name.to_owned(), |version| format!("{name} {version}")));
            if let Start::Probe = start {
                return Ok(Some(name.unwrap_or_else(|| "ACP agent".to_owned())));
            }
            let agent = init["agentCapabilities"].take();
            let cwd = e.with(|m, w| {
                if let Some(name) = name {
                    w.set(m.root(), X_AGENT, name)?;
                }
                Ok(m.host.root().to_string_lossy().into_owned())
            })?;
            let delegated = config.delegated_access.is_some();
            // Session tools are only injected into a verified Antigravity delegation outside Read-only.
            let servers = if delegated && (read_only || !agy || !verified) { Vec::new() } else { mcp_servers(config, &agent, true)? };
            if read_only && agy { antigravity::check_read_only_startup(&config.cwd)?; }
            let mut params = json!({ "cwd": cwd, "mcpServers": servers });
            let (offered, native) = match start.native() {
                Some(_) if agent["loadSession"] != true => return Err(unsupported(HARNESS, "resume")),
                Some(native) => {
                    params["sessionId"] = native.into();
                    e.with(|m, _| {
                        let _: () = m.load(native);
                        Ok(())
                    })?;
                    (e.request_raw("session/load", params).await.map_err(|error| failed("session/load", error))?, None)
                }
                None => {
                    let created = e.request_raw("session/new", params).await.map_err(|error| failed("session/new", error))?;
                    let id = created["sessionId"].as_str().ok_or_else(|| omgui_util::error::err(Errc::Protocol, "session/new returned no sessionId"))?.to_owned();
                    e.with(|m, _| {
                        let _: () = m.native = Some(id.clone());
                        Ok(())
                    })?;
                    (created, Some(id))
                }
            };
            adopt(&e, config, &offered, unverified).await.map_err(|error| omgui_util::error::err(error.code, format!("Could not start {label} (config): {}", error.message)))?;
            if agy && let Some(access) = config.delegated_access {
                // Every delegated Antigravity session must start in the requested native mode and stay there.
                let wanted = antigravity_target_mode(access, unverified);
                if e.with(|m, _| Ok(m.mode_id() == Some(wanted)))? {
                    if policy_armed {
                        e.with(|m, _| {
                            m.policy = Policy::for_config(config);
                            Ok(())
                        })?;
                    }
                    e.with(|m, _| {
                        m.required_mode = Some(wanted.to_owned());
                        Ok(())
                    })?;
                } else if read_only {
                    return fail(Errc::Unsupported, "target_access_unsupported: could not establish default mode for a read-only Antigravity session");
                } else {
                    return fail(Errc::Unsupported, format!("target_access_unsupported: Antigravity did not establish {wanted} mode for delegated access"));
                }
            }
            Ok(native)
        };
        match tokio::time::timeout(STARTUP_TIMEOUT, boot).await {
            Ok(result) => result,
            Err(_) => Err(startup_error(label, "startup", RpcError::StartTimeout(STARTUP_TIMEOUT))),
        }
    })
}

/// Native mode for a delegated Antigravity access level. Verified releases always use default mode
/// with OMGUI's policy; unverified releases map to the closest native mode.
fn antigravity_target_mode(access: AccessLevel, unverified: bool) -> &'static str {
    if !unverified {
        return ASK_MODE;
    }
    match access {
        AccessLevel::ReadOnly | AccessLevel::Ask => ASK_MODE,
        AccessLevel::Edits => "accept-edits",
        AccessLevel::Full => "auto",
    }
}

async fn adopt(e: &Engine<AcpMapper>, config: &SessionConfig, offered: &Json, unverified: bool) -> Result<()> {
    let (models, modes) = (&offered["models"], &offered["modes"]);
    if let Some(current) = models["currentModelId"].as_str() {
        let wanted = config.model.as_deref().filter(|wanted| *wanted != current);
        match wanted {
            Some(model) if legacy_model_values(models).any(|m| m["modelId"] == model) => {
                switch(e, "model", model).await?;
                e.with(|m, w| m.model_changed(w, model))?;
            }
            Some(model) => return fail(Errc::Protocol, format!("the agent doesn't offer model {model}")),
            None => e.with(|m, w| m.model_changed(w, current))?,
        }
    }
    let model = config.model.as_deref().filter(|_| models.is_null());
    for (category, value) in [("model", model), ("thought_level", config.effort.as_deref())] {
        let Some(value) = value else { continue };
        if e.with(|m, _| Ok(select_option(&m.config_options, category).is_some()))? {
            set_config_option(e, category, value).await?;
        } else if category == "model" {
            return fail(Errc::Unsupported, format!("the agent offers no way to select model {value}"));
        }
    }
    let delegated = config.delegated_access.is_some();
    let agy = e.harness() == antigravity::HARNESS;
    let Some(current) = modes["currentModeId"].as_str() else {
        return if delegated && agy { e.with(|_, _| mode_unsupported(&[], config.delegated_access.unwrap_or(AccessLevel::ReadOnly), unverified)) } else { Ok(()) };
    };
    let approval = config.approval_mode.as_deref().filter(|mode| {
        !delegated && e.harness() == antigravity::HARNESS && antigravity::APPROVAL_MODES.contains(mode)
    });
    let available = modes["availableModes"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(str::to_owned));
    let (target, explicit) = e.with(|m, w| {
        m.modes = available.collect();
        m.initial_mode = Some(current.to_owned());
        m.mode_changed(w, current)?;
        if delegated && agy {
            let wanted = antigravity_target_mode(config.delegated_access.unwrap_or(AccessLevel::ReadOnly), unverified);
            return Ok((Some(m.modes.iter().any(|mode| mode == wanted).then(|| wanted.to_owned())), m.policy.is_read_only() && !unverified));
        }
        if delegated {
            return Ok((None, false));
        }
        if config.mode != Some(omgui_core::SessionMode::Plan)
            && let Some(approval) = approval.filter(|mode| m.modes.iter().any(|offered| offered == mode))
        {
            m.caller_mode = Some(approval.to_owned());
            return Ok((Some(Some(approval.to_owned())), true));
        }
        Ok((config.mode.map(|mode| m.native_mode(mode)), false))
    })?;
    match target {
        Some(None) if delegated && agy => e.with(|m, _| mode_unsupported(&m.modes, config.delegated_access.unwrap_or(AccessLevel::ReadOnly), unverified)),
        Some(None) if delegated => Ok(()),
        Some(None) => Err(unsupported(HARNESS, "the configured mode")),
        Some(Some(target)) if explicit || target != current => switch_mode(e, &target).await,
        _ => Ok(()),
    }
}

async fn switch_mode(e: &Engine<AcpMapper>, target: &str) -> Result<()> {
    let agy = e.harness() == antigravity::HARNESS;
    let unverified = e.with(|m, _| Ok(agy && m.unverified))?;
    let updates = e.with(|m, _| {
        if agy && m.policy.is_read_only() && target != ASK_MODE {
            return fail(Errc::Unsupported, "read-only Antigravity cannot run outside default mode");
        }
        Ok(m.mode_updates)
    })?;
    switch(e, "mode", target).await?;
    e.with(|m, w| {
        if agy && m.policy.is_read_only() && m.mode_updates != updates && m.mode_id() != Some(target) {
            return fail(Errc::Unsupported, "Antigravity did not stay in default mode for read-only delegation");
        }
        // Unverified releases must confirm the switched mode with a fresh current_mode_update.
        if unverified && (m.mode_updates == updates || m.mode_id() != Some(target)) {
            return fail(Errc::Unsupported, format!("target_access_unsupported: Antigravity did not confirm the `{target}` mode for delegated access"));
        }
        m.clamp_caller_mode(Some(target));
        m.mode_changed(w, target)
    })
}

fn client_action_refused(method: &str) -> bool {
    method == "fs/write_text_file" || method.starts_with("terminal/")
}

fn mode_unsupported(modes: &[String], access: AccessLevel, unverified: bool) -> Result<()> {
    let offered = if modes.is_empty() { "none".to_owned() } else { modes.join(", ") };
    let wanted = antigravity_target_mode(access, unverified);
    fail(Errc::Unsupported, format!("target_access_unsupported: the agent offers no `{wanted}` mode for delegated {} access (it offers {offered})", access.as_str()))
}

async fn switch(e: &Engine<AcpMapper>, what: &str, id: &str) -> Result<Json> {
    let native = e.with(|m, _| Ok(m.native().to_owned()))?;
    let key = if what == "model" { "modelId" } else { "modeId" };
    e.request(&format!("session/set_{what}"), json!({ "sessionId": native, key: id })).await
}

async fn set_config_option(e: &Engine<AcpMapper>, category: &str, wanted: &str) -> Result<Json> {
    let (command, label) = if category == "model" { ("set_model", "model") } else { ("set_effort", "effort") };
    let (value, params) = e.with(|m, _| {
        let option = select_option(&m.config_options, category).ok_or_else(|| unsupported(HARNESS, command))?;
        let value = resolve_choice(option, label, wanted)?;
        let params = (option["currentValue"] != value.as_str()).then(|| json!({ "sessionId": m.native(), "configId": option["id"], "value": value }));
        Ok((value, params))
    })?;
    if let Some(params) = params {
        e.request("session/set_config_option", params).await?;
    }
    let current = e.with(|m, _| Ok(select_option(&m.config_options, category).and_then(|option| option["currentValue"].as_str().map(str::to_owned))))?;
    if current.as_deref() == Some(value.as_str()) {
        return Ok(Json::String(value));
    }
    let still = current.map_or_else(String::new, |current| format!(" (it is still {current})"));
    fail(Errc::Protocol, format!("the agent didn't apply {label} {wanted}{still}"))
}

fn resolve_choice(option: &Json, label: &str, wanted: &str) -> Result<String> {
    let choices: Vec<(&str, &str)> = select_values(option).filter_map(|choice| {
        let value = choice["value"].as_str()?;
        Some((value, choice["name"].as_str().filter(|name| !name.is_empty() && *name != value).unwrap_or("")))
    }).collect();
    let list = |choices: &mut dyn Iterator<Item = &(&str, &str)>| {
        choices.map(|&(value, name)| if name.is_empty() { value.to_owned() } else { format!("{value} ({name})") }).collect::<Vec<_>>().join(", ")
    };
    if let Some(&(value, _)) = choices.iter().find(|(value, _)| *value == wanted) {
        return Ok(value.to_owned());
    }
    let key = normalized(wanted);
    let mut matches = choices.iter().filter(|(value, name)| !key.is_empty() && (normalized(value) == key || normalized(name) == key));
    match (matches.next(), matches.next()) {
        (Some(&(value, _)), None) => Ok(value.to_owned()),
        (Some(first), Some(second)) => {
            let candidates = list(&mut [first, second].into_iter().chain(matches));
            fail(Errc::Protocol, format!("{label} {wanted} is ambiguous, the agent offers {candidates}"))
        }
        _ if choices.is_empty() => fail(Errc::Protocol, format!("the agent doesn't offer {label} {wanted}; it offers no choices")),
        _ => fail(Errc::Protocol, format!("the agent doesn't offer {label} {wanted}; available: {}", list(&mut choices.iter()))),
    }
}

fn normalized(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.truncate(out.trim_end_matches('-').len());
    out
}

fn legacy_model_values(models: &Json) -> impl Iterator<Item = &Json> {
    models["availableModels"].as_array().into_iter().flatten()
}

fn offered_models(offered: &Json) -> Vec<HarnessModel> {
    let (options, provider) = (&offered["configOptions"], offered["harness"].as_str().unwrap_or(HARNESS));
    let model = |m: &Json, key: &str| {
        let id = m[key].as_str()?;
        let name = m["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(id);
        let efforts = select_option(options, "thought_level").filter(|_| offered["current"] == id).into_iter().flat_map(select_values).filter_map(|o| o["value"].as_str().map(str::to_owned)).collect();
        Some(HarnessModel { name: name.to_owned(), id: id.to_owned(), provider: provider.to_owned(), efforts })
    };
    if !offered["models"].is_null() {
        return legacy_model_values(&offered["models"]).filter_map(|m| model(m, "modelId")).collect();
    }
    select_option(options, "model").into_iter().flat_map(select_values).filter_map(|m| model(m, "value")).collect()
}

fn decode(m: &mut AcpMapper, w: &DomWriter, frame: Frame<'_>) -> Result<Vec<Out>> {
    let frames = match frame {
        Frame::Note("session/update", params) => {
            let before = m.mode_id().map(str::to_owned);
            m.session_update(w, params)?;
            let drifted = m.required_mode.as_deref().is_some_and(|required| m.mode_id() != Some(required));
            if drifted && before.as_deref() != m.mode_id() { m.interrupt(w)? } else { Vec::new() }
        }
        Frame::Note(..) => Vec::new(),
        Frame::Request(id, "session/request_permission", params) => m.permission(w, id.clone(), params)?,
        Frame::Request(id, method, params) => {
            if m.delegated && (client_action_refused(method) || (m.policy.is_read_only() && method == "fs/read_text_file")) {
                let refused = RpcError::Command { command: "request".into(), message: format!("`{method}` is not available to a delegated session"), code: Some(METHOD_NOT_FOUND.to_string()), data: None };
                return Ok(vec![Out::Frame(DIALECT.framing.response(id.clone(), method, Err(refused)))]);
            }
            let (host, method, params) = (m.host.clone(), method.to_owned(), params.clone());
            return Ok(vec![Out::Answer(Box::pin(async move { host.serve(&method, params).await }))]);
        }
        Frame::Response(id, result) => m.response(w, id, result.as_ref().map_err(ToString::to_string))?,
        Frame::Closed(shutdown) => m.closed(w, shutdown)?,
    };
    Ok(frames.into_iter().map(Out::Frame).collect())
}

fn prompt(e: Engine<AcpMapper>, prompt: Prompt) -> Fut<'static, (), DeliveryError> {
    Box::pin(async move {
        let id = e.next_id();
        let agy = e.harness() == antigravity::HARNESS;
        let sent = e.with(|m, w| {
            if agy && m.policy.is_read_only() && m.mode_id() != Some(ASK_MODE) {
                return fail(Errc::Unsupported, "read-only Antigravity cannot run outside default mode");
            }
            if let Some(required) = m.required_mode.as_deref() && m.mode_id() != Some(required) {
                return fail(Errc::Unsupported, format!("Antigravity is not in its required `{required}` mode for delegated access"));
            }
            m.prompt(w, id.to_string(), &prompt)?;
            let params = json!({ "sessionId": m.native(), "prompt": prompt_blocks(&prompt) });
            Ok(e.send(&DIALECT.framing.request(&id.into(), "session/prompt", params)))
        }).map_err(DeliveryError::Rejected)?;
        if let Err(error) = sent {
            e.feed(|m, w| m.response(w, &id.to_string(), Err(error.message.clone()))).map_err(DeliveryError::Uncertain)?;
            return Err(DeliveryError::Uncertain(error));
        }
        Ok(())
    })
}

fn command(e: Engine<AcpMapper>, cmd: Cmd) -> Fut<'static, Json> {
    Box::pin(async move {
        match cmd {
            Cmd::Interrupt => e.feed(|m, w| m.interrupt(w))?,
            Cmd::Answer(decision, answer) => {
                let frame = e.with(|m, w| m.answer(decision, &answer, w))?;
                e.send(&frame)?;
            }
            Cmd::SetModel(selection) => {
                let offered = e.with(|m, _| Ok(m.models.as_ref().map(|models| legacy_model_values(models).any(|m| m["modelId"] == selection.model))))?;
                match (offered, &selection.role) {
                    (_, Some(_)) => return Err(unsupported(HARNESS, "model roles")),
                    (None, None) => return set_config_option(&e, "model", &selection.model).await,
                    (Some(false), None) => return fail(Errc::Protocol, format!("the agent doesn't offer model {}", selection.model)),
                    (Some(true), None) => {
                        switch(&e, "model", &selection.model).await?;
                        e.with(|m, _| {
                            let _: () = m.model = Some(selection.model);
                            Ok(())
                        })?;
                    }
                }
            }
            Cmd::SetMode(mode) => {
                if e.harness() == HARNESS && e.with(|m, _| Ok(m.delegated))? {
                    return Err(unsupported(HARNESS, "set_mode"));
                }
                let (target, current) = e.with(|m, _| Ok((m.native_mode(mode), m.mode_id().map(str::to_owned))))?;
                let target = target.ok_or_else(|| unsupported(HARNESS, "set_mode"))?;
                if current.as_deref() != Some(target.as_str()) {
                    switch_mode(&e, &target).await?;
                }
            }
            Cmd::Models => return e.with(|m, _| {
                if m.models.is_none() && select_option(&m.config_options, "model").is_none() {
                    return Err(unsupported(HARNESS, "listing models"));
                }
                Ok(json!({ "harness": e.harness(), "current": m.model, "models": m.models, "configOptions": m.config_options }))
            }),
            Cmd::SetEffort(effort) => return set_config_option(&e, "thought_level", &effort).await,
            Cmd::Compact(_) => return Err(unsupported(HARNESS, "compact")),
        }
        Ok(Json::Null)
    })
}

fn mcp_servers(config: &SessionConfig, agent: &Json, allow_session_tools: bool) -> Result<Vec<Json>> {
    let pairs = |map: &BTreeMap<String, String>| map.iter().map(|(name, value)| json!({ "name": name, "value": value })).collect::<Vec<_>>();
    let http = agent["mcpCapabilities"]["http"] == true;
    let mut servers = Vec::new();
    for server in &config.mcp_servers {
        if !allow_session_tools && server.name == "loa" { continue; }
        let entry = match &server.transport {
            McpTransport::Stdio { command, args, env } => json!({ "name": server.name, "command": command, "args": args, "env": pairs(env) }),
            McpTransport::Http { url, headers } if http => json!({ "type": "http", "name": server.name, "url": url, "headers": pairs(headers) }),
            McpTransport::Http { url, headers } if server.name == "loa" => {
                let exe = std::env::current_exe()?;
                let bridge = exe.with_file_name(crate::platform::acp::BRIDGE);
                let authorization = headers.get("Authorization").ok_or_else(|| omgui_util::error::err(Errc::InvalidArgument, "loa needs a session token"))?;
                json!({
                    "name": server.name, "command": if bridge.is_file() { bridge } else { exe }, "args": ["mcp-bridge"],
                    "env": [{"name":"OMGUI_LOA_URL","value":url},{"name":"OMGUI_LOA_AUTH","value":authorization}]
                })
            }
            McpTransport::Http { .. } => {
                tracing::warn!(server = %server.name, "the agent doesn't support HTTP MCP servers; starting without it");
                continue;
            }
        };
        servers.push(entry);
    }
    Ok(servers)
}

fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_encoded_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => uri.push(char::from(byte)),
            other => uri.push_str(&format!("%{other:02X}")),
        }
    }
    uri
}

fn prompt_blocks(prompt: &Prompt) -> Vec<Json> {
    let mut blocks = vec![json!({ "type": "text", "text": prompt.model_text() })];
    for attachment in &prompt.attachments {
        let name = attachment.path.file_name().unwrap_or(attachment.path.as_os_str()).to_string_lossy();
        let mut block = json!({ "type": "resource_link", "name": name, "uri": file_uri(&attachment.path) });
        if let Some(mime) = &attachment.mime {
            block["mimeType"] = json!(mime);
        }
        blocks.push(block);
    }
    blocks
}

#[cfg(test)]
mod mcp_tests;
