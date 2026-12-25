use std::collections::BTreeMap;

use std::sync::Arc;
use omgui_settings_api::mcp::{McpServer, McpStore};
use omgui_settings_api::ProjectTools;
use omgui_util_api::error::{Context, Result};
use rmcp::model::Tool;

use crate::{Manager, manager::{taken, unknown}};
use crate::import::{self, Found, ImportReport};
use crate::spec::ServerSpec;

pub fn session_disabled_tools(settings: &ProjectTools) -> Vec<String> {
    let mcp = settings.disabled_mcp_tools.iter().flat_map(|(server, tools)| tools.iter().map(move |tool| format!("mcp__{server}__{tool}")));
    settings.disabled_tools.iter().cloned().chain(mcp).collect()
}

fn position(specs: &[Arc<ServerSpec>], name: &str) -> Result<usize> {
    specs.iter().position(|other| other.name == name).ok_or_else(|| unknown(name))
}

pub struct Registry {
    store: Arc<dyn McpStore>,
    manager: Manager,
    specs: tokio::sync::Mutex<Vec<Arc<ServerSpec>>>,
}

impl Registry {
    pub async fn open(store: impl McpStore + 'static, manager: Manager) -> Result<Self> {
        let store = Arc::new(store);
        let loading = store.clone();
        let servers = tokio::task::spawn_blocking(move || loading.load_servers()).await.map_err(omgui_task::join_error)?.context("server config store")?;
        let specs: Vec<_> = servers.into_iter().map(|(name, server)| Arc::new(ServerSpec { name, enabled: server.enabled, transport: server.transport })).collect();
        for spec in &specs {
            if let Err(e) = manager.add(spec.clone()) {
                tracing::warn!(server = spec.name, "not starting a stored server: {e}");
            }
        }
        Ok(Self { store, manager, specs: tokio::sync::Mutex::new(specs) })
    }

    pub fn manager(&self) -> &Manager {
        &self.manager
    }

    pub async fn specs(&self) -> Vec<ServerSpec> {
        self.specs.lock().await.iter().map(|spec| (**spec).clone()).collect()
    }

    async fn commit<T>(&self, change: impl FnOnce(&mut Vec<Arc<ServerSpec>>) -> Result<T>) -> Result<T> {
        let mut specs = self.specs.lock().await;
        let mut next = specs.clone();
        let out = change(&mut next)?;
        let table: BTreeMap<_, _> = next.iter().map(|spec| (spec.name.clone(), McpServer { transport: spec.transport.clone(), enabled: spec.enabled })).collect();
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.save_servers(table)).await.map_err(omgui_task::join_error)?.context("server config store")?;
        *specs = next;
        Ok(out)
    }

    pub async fn add(&self, spec: ServerSpec) -> Result<Vec<Tool>> {
        self.save(None, spec).await
    }

    pub async fn edit(&self, name: &str, spec: ServerSpec) -> Result<Vec<Tool>> {
        self.save(Some(name), spec).await
    }

    async fn save(&self, original: Option<&str>, spec: ServerSpec) -> Result<Vec<Tool>> {
        spec.validate()?;
        let spec = Arc::new(spec);
        let target = |specs: &[Arc<ServerSpec>]| {
            let index = original.map(|name| position(specs, name)).transpose()?;
            if original != Some(spec.name.as_str()) && specs.iter().any(|other| other.name == spec.name) {
                return Err(taken(&spec.name));
            }
            Ok(index)
        };
        target(&self.specs.lock().await)?;
        let tools = self.manager.probe(&spec).await?;
        self.commit(|specs| target(specs).map(|index| match index {
            Some(index) => specs[index] = spec.clone(),
            None => specs.push(spec.clone()),
        })).await?;
        match original {
            Some(name) => self.manager.replace(name, spec).await?,
            None => self.manager.add(spec)?,
        }
        Ok(tools)
    }

    pub async fn remove(&self, name: &str) -> Result<()> {
        self.commit(|specs| position(specs, name).map(|index| drop(specs.remove(index)))).await?;
        self.manager.remove_if_present(name).await;
        Ok(())
    }

    pub async fn set_enabled(&self, name: &str, enabled: bool) -> Result<()> {
        self.commit(|specs| position(specs, name).map(|index| Arc::make_mut(&mut specs[index]).enabled = enabled)).await?;
        if enabled { self.manager.start(name) } else { self.manager.stop(name).await }
    }

    pub async fn import_found(&self, found: Vec<Found>) -> Result<ImportReport> {
        let (report, added) = self.commit(|specs| {
            let report = import::plan_found(specs.iter().map(Arc::as_ref), found);
            let added: Vec<_> = report.imported().cloned().map(Arc::new).collect();
            specs.extend(added.iter().cloned());
            Ok((report, added))
        }).await?;
        added.into_iter().try_for_each(|spec| self.manager.add(spec))?;
        Ok(report)
    }
}
