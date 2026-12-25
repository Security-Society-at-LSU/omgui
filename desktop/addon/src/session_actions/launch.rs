use napi::Result;
use crate::runtime::AppHandle;
use omgui_harness_runtime::SessionConfig;
use omgui_core_api::attr;
use crate::maintenance::updates::{installation, launch};
use omgui_node_surfaces::surfaces;
use crate::tool_actions::{sandbox, session_tools, tools};

use crate::runtime::Lease;
use omgui_napi::{blocking, Operation};

async fn contribute_tools(lease: &Lease, app: &AppHandle, harness: &str, config: &mut SessionConfig) -> Option<tools::SessionToolsLaunch> {
    if config.delegated_access.is_some() || app.binding(&config.session_id).is_some() { return None; }
    let capabilities = app.adapter(harness)?.capabilities();
    let session = config.session_id.clone();
    surfaces::contribute_config(&capabilities, lease, harness, &session, config).await;
    session_tools::contribute(lease, app, harness, &capabilities, config).await
}

pub(super) async fn refresh(lease: &Lease) -> Result<&AppHandle> {
    let app = lease.load().await?;
    let loaded = app.clone();
    blocking(move || loaded.refresh_harnesses().operation("Load harness settings")).await?;
    Ok(app)
}

pub(super) async fn open(lease: &Lease, app: &AppHandle, id: &str, new: Option<(String, SessionConfig)>) -> Result<()> {
    let resume = new.is_none().then_some(id);
    let (config, target) = match new {
        Some((harness, config)) => (config, Some((harness, false))),
        None => {
            let app = app.clone();
            let session = id.to_owned();
            blocking(move || {
                let mut config = SessionConfig::default();
                let target = super::with_session_dom(app.library(), &session, |dom| {
                    let root = dom.root()?;
                    let harness = root.str_attr(attr::HARNESS)?.to_owned();
                    let delegated = root.attr(attr::DELEGATED_ACCESS).is_some();
                    if !delegated { config.project = root.str_attr(attr::PROJECT).map(str::to_owned); }
                    Some((harness, delegated))
                }).ok().flatten();
                if matches!(target, Some((_, false))) { config.session_id = session; }
                Ok((config, target))
            }).await?
        }
    };
    let managed = match &target {
        Some((harness, _)) => installation(lease, harness).await?,
        None => None,
    };
    launch(managed, config, |mut config| async move {
        let tools = if let Some((harness, false)) = &target {
            let tools = contribute_tools(lease, app, harness, &mut config).await;
            sandbox::contribute(app, harness, resume, &mut config).await;
            tools
        } else { None };
        let result = match (&target, resume) {
            (Some((harness, _)), None) => app.start(harness, config).await,
            _ => app.resume(id, config).await,
        };
        if let (Ok(_), Some(tools)) = (&result, tools) { tools.commit(); }
        result
    }).await.map(drop).operation(if resume.is_some() { "Resume session" } else { "Start session" })
}
