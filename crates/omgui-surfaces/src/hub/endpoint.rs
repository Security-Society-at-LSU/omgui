use crate::docker::{self, Approve, Authorize};
use crate::hub::{SurfaceHub, tools, visible_to};
use crate::not_found;
use bytes::Bytes;
use omgui_account_api::McpServerSpec;
use omgui_base_api::surface::{SurfaceInfo, SurfaceUri};
use omgui_core_api::SurfaceMode;
use omgui_tools_api::CallCtx;
use omgui_tools_api::ToolSpec;
use omgui_tools_api::mcp::{McpHost, McpServer, Reply, Route, SurfaceResources};
use omgui_util_api::LockExt;
use omgui_util_api::error::Result;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub const SERVER_PREFIX: &str = "surface-";

const SERVERS: [&str; 3] = [crate::browser::SERVER_NAME, crate::docs::SERVER_NAME, crate::vnc::SERVER_NAME];

struct Scoped {
    hub: Arc<SurfaceHub>,
    scope: &'static str,
}

impl SurfaceResources for Scoped {
    fn list<'a>(&'a self, owner: Option<&'a str>) -> Reply<'a, Vec<SurfaceInfo>> {
        Box::pin(async move {
            self.hub.visible(Some(self.scope), owner).await.map(|l| l.info).collect()
        })
    }

    fn read<'a>(&'a self, uri: SurfaceUri, owner: Option<&'a str>) -> Reply<'a, Result<(String, Bytes)>> {
        Box::pin(async move {
            if uri.server() != self.scope {
                return Err(not_found(&uri));
            }
            let opened = self.hub.open(&uri, owner.map(str::to_owned)).await.map_err(|_| not_found(&uri))?;
            if !visible_to(opened.owner.as_deref(), owner) {
                return Err(not_found(&uri));
            }
            match opened.info.mode {
                SurfaceMode::Document => {
                    let document = opened.surface.document().await?;
                    Ok((document.mime, document.data))
                }
                SurfaceMode::Pixel => Ok(("image/png".to_owned(), opened.surface.screenshot().await?)),
            }
        })
    }
}

struct DockerScoped {
    hub: Arc<SurfaceHub>,
    approval: Option<Approve>,
    authorize: Authorize,
}

impl DockerScoped {
    async fn check_access(&self, owner: Option<&str>, tool: &str) -> Result<()> {
        self.hub.check_docker_owner(owner)?;
        (self.authorize)(owner.unwrap_or_default().to_owned(), tool.to_owned()).await
    }
}

impl SurfaceResources for DockerScoped {
    fn list<'a>(&'a self, owner: Option<&'a str>) -> Reply<'a, Vec<SurfaceInfo>> {
        Box::pin(async move {
            if self.check_access(owner, "surface_list").await.is_err() {
                return Vec::new();
            }
            self.hub.refresh_docker().await;
            self.hub.visible(Some(docker::SERVER_NAME), owner).await.map(|l| l.info).collect()
        })
    }

    fn read<'a>(&'a self, uri: SurfaceUri, owner: Option<&'a str>) -> Reply<'a, Result<(String, Bytes)>> {
        Box::pin(async move {
            if uri.server() != docker::SERVER_NAME {
                return Err(not_found(&uri));
            }
            self.check_access(owner, "surface_screenshot").await?;
            self.hub.docker.approve_read(self.approval.as_ref(), owner.unwrap_or_default(), &uri).await?;
            self.hub.check_docker_owner(owner)?;
            let opened = self.hub.open(&uri, owner.map(str::to_owned)).await.map_err(|_| not_found(&uri))?;
            if !visible_to(opened.owner.as_deref(), owner) {
                return Err(not_found(&uri));
            }
            match opened.info.mode {
                SurfaceMode::Document => {
                    let document = opened.surface.document().await?;
                    Ok((document.mime, document.data))
                }
                SurfaceMode::Pixel => Ok(("image/png".to_owned(), opened.surface.screenshot().await?)),
            }
        })
    }
}

fn authorize_tools(hub: &Arc<SurfaceHub>, authorize: Authorize, specs: Vec<ToolSpec>) -> Vec<ToolSpec> {
    specs.into_iter().map(|mut spec| {
        let inner = spec.run.clone();
        let name = spec.name.clone();
        let hub = hub.clone();
        let authorize = authorize.clone();
        spec.run = Arc::new(move |ctx, args| {
            let inner = inner.clone();
            let name = name.clone();
            let hub = hub.clone();
            let authorize = authorize.clone();
            let owner = (!ctx.session_id.is_empty()).then_some(ctx.session_id.clone());
            Box::pin(async move {
                hub.check_docker_owner(owner.as_deref())?;
                authorize(owner.unwrap_or_default(), name).await?;
                inner(ctx, args).await
            })
        });
        spec
    }).collect()
}

pub struct McpEndpoint {
    host: Box<dyn McpHost>,
    token: String,
    tokens: Mutex<HashMap<String, String>>,
    docker_only: bool,
}

impl McpEndpoint {
    pub async fn start(hub: Arc<SurfaceHub>, server: impl McpServer) -> Result<Self> {
        let routes = SERVERS.into_iter().map(|scope| Route {
            path: scope,
            name: format!("{SERVER_PREFIX}{scope}"),
            instructions: None,
            tools: tools::scoped(&hub, Some(scope)),
            resources: Some(Arc::new(Scoped { hub: hub.clone(), scope })),
        });
        let host = server.start(routes.collect()).await?;
        let token = host.token(CallCtx::default());
        Ok(Self { host, token, tokens: Mutex::default(), docker_only: false })
    }

    pub async fn start_docker(hub: Arc<SurfaceHub>, server: impl McpServer, approval: Approve, authorize: Authorize) -> Result<Option<Self>> {
        hub.refresh_docker().await;
        let weak = Arc::downgrade(&hub);
        let guarded: Approve = Arc::new(move |owner, title, detail| {
            let weak = weak.clone();
            let approval = approval.clone();
            Box::pin(async move {
                let hub = weak.upgrade().ok_or_else(docker::not_approved)?;
                hub.check_docker_owner(Some(&owner))?;
                approval(owner.clone(), title, detail).await?;
                hub.check_docker_owner(Some(&owner))
            })
        });
        let Some(specs) = hub.docker_tools(guarded.clone()) else { return Ok(None) };
        let specs = authorize_tools(&hub, authorize.clone(), specs);
        let resources = Arc::new(DockerScoped { hub: hub.clone(), approval: Some(guarded), authorize });
        let route = Route {
            path: docker::SERVER_NAME,
            name: docker::MCP_NAME.to_owned(),
            instructions: None,
            tools: specs,
            resources: Some(resources),
        };
        let host = server.start(vec![route]).await?;
        Ok(Some(Self { host, token: String::new(), tokens: Mutex::default(), docker_only: true }))
    }

    pub fn forget(&self, owner: &str) {
        let mut tokens = self.tokens.locked();
        tokens.remove(owner);
        self.host.forget(owner);
    }

    pub fn url(&self, server: &str) -> String {
        self.host.url(server)
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn specs(&self, owner: Option<&str>) -> Vec<McpServerSpec> {
        if self.docker_only && owner.is_none_or(str::is_empty) {
            return Vec::new();
        }
        let token = match owner.filter(|s| !s.is_empty()) {
            None => self.token.clone(),
            Some(owner) => self
                .tokens
                .locked()
                .entry(owner.to_owned())
                .or_insert_with(|| self.host.token(CallCtx { session_id: owner.to_owned(), ..Default::default() }))
                .clone(),
        };
        if self.docker_only {
            return vec![self.host.spec(docker::MCP_NAME, docker::SERVER_NAME, &token)];
        }
        SERVERS.iter().map(|server| self.host.spec(&format!("{SERVER_PREFIX}{server}"), server, &token)).collect()
    }
}
