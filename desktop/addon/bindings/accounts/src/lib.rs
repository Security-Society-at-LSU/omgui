pub mod accounts;
mod usage;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use omgui_harness_api::quota::{LiveUsageError, QuotaLimit};
use omgui_models::service::Parts;
use std::collections::BTreeMap;
use omgui_account_api::UrlOpener;

pub type Executables = BTreeMap<String, PathBuf>;

pub type ReadQuota = for<'a> fn(&'a Path) -> futures::future::BoxFuture<'a, Result<Vec<QuotaLimit>, LiveUsageError>>;

pub struct Factory {
    pub parts: fn(&Executables, Arc<dyn UrlOpener>) -> Parts,
    pub executables: fn(&Path) -> napi::Result<Executables>,
    pub usage: fn(&Path) -> napi::Result<(Executables, bool)>,
    pub quota: ReadQuota,
}

static FACTORY: OnceLock<Factory> = OnceLock::new();

pub fn install(factory: Factory) {
    assert!(FACTORY.set(factory).is_ok(), "account services already installed");
}

#[cfg(test)]
use omgui_app_node::account_services as factory;

#[cfg(not(test))]
fn factory() -> &'static Factory {
    FACTORY.get().expect("addon must install account services before use")
}
