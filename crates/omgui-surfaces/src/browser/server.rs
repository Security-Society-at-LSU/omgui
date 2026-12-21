use super::platform::{self, Instance};
use crate::browser::{BrowserConfig, SERVER_NAME, Tab};
use crate::feed::InputLog;
use omgui_base_api::surface::SurfaceUri;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Error, Result, err};
use std::collections::{BTreeMap, btree_map::Entry};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

fn closed() -> Error {
    err(Errc::Closed, "the browser is shut down")
}

pub struct BrowserServer {
    config: BrowserConfig,
    shared: Option<Arc<Instance>>,
    tabs: Mutex<BTreeMap<u64, Arc<Tab>>>,
    next: AtomicU64,
    closed: AtomicBool,
}

impl BrowserServer {
    pub async fn launch(config: BrowserConfig) -> Result<Self> {
        Self::start(config, false).await
    }

    pub(super) async fn launch_app(mut config: BrowserConfig) -> Result<Self> {
        config.xvfb = None;
        config.sandbox = true;
        Self::start(config, true).await
    }

    async fn start(config: BrowserConfig, app: bool) -> Result<Self> {
        let shared = match config.xvfb {
            None => Some(platform::launch(&config, None, app).await?),
            Some(_) => None,
        };
        Ok(Self { config, shared, tabs: Mutex::default(), next: AtomicU64::new(0), closed: AtomicBool::new(false) })
    }

    pub fn config(&self) -> &BrowserConfig {
        &self.config
    }

    pub async fn open_tab(&self, url: &str) -> Result<Arc<Tab>> {
        if self.closed.load(Ordering::Acquire) {
            return Err(closed());
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let uri = SurfaceUri::new(SERVER_NAME, &format!("tab{id}"))?;
        let log = Arc::new(Mutex::new(InputLog::default()));
        let (page, capture) = match &self.shared {
            Some(instance) => instance.open_screencast(log.clone()).await?,
            None => platform::open_display_tab(&self.config, log.clone()).await?,
        };
        let label = Mutex::new(uri.name().to_owned());
        let input_slots = tokio::sync::Semaphore::new(super::tab::WHEEL_WINDOW as usize);
        let tab = Arc::new(Tab { uri, page, log, mapper: Default::default(), input_slots, label, capture });
        let opened = tab.navigate(url).await.and_then(|_| {
            let mut tabs = self.tabs.locked();
            if self.closed.load(Ordering::Acquire) {
                return Err(closed());
            }
            tabs.insert(id, tab.clone());
            Ok(())
        });
        if opened.is_err() {
            tab.close().await;
        }
        opened.map(|_| tab)
    }

    pub(crate) fn has_tabs(&self) -> bool {
        !self.tabs.locked().is_empty()
    }

    fn lookup(&self, uri: &SurfaceUri, remove: bool) -> Result<Arc<Tab>> {
        let mut tabs = self.tabs.locked();
        let missing = || err(Errc::NotFound, format!("no tab {uri}"));
        let id = uri.name().strip_prefix("tab").and_then(|n| n.parse::<u64>().ok()).ok_or_else(missing)?;
        let Entry::Occupied(tab) = tabs.entry(id) else { return Err(missing()) };
        if tab.get().uri() != uri { return Err(missing()); }
        Ok(if remove { tab.remove() } else { tab.get().clone() })
    }

    pub fn tab(&self, uri: &SurfaceUri) -> Result<Arc<Tab>> {
        self.lookup(uri, false)
    }

    pub fn tabs(&self) -> Vec<Arc<Tab>> {
        self.tabs.locked().values().cloned().collect()
    }

    pub async fn close_tab(&self, uri: &SurfaceUri) -> Result<()> {
        self.lookup(uri, true)?.close().await;
        Ok(())
    }

    pub async fn shutdown(&self) -> Result<()> {
        self.closed.store(true, Ordering::Release);
        let tabs = std::mem::take(&mut *self.tabs.locked());
        for tab in tabs.values() {
            tab.shutdown(false).await?;
        }
        if let Some(shared) = &self.shared {
            shared.shutdown().await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
