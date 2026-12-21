use std::path::PathBuf;
use std::sync::Arc;

pub use omgui_harness_antigravity::usage::fetch_live as quota;
use omgui_harness_omp::{OmpProgram, account::{OmpLaunch, OmpService}};
use omgui_models::service::{FilesSource, Parts};
use std::collections::BTreeMap;
use omgui_account_api::UrlOpener;
use omgui_settings_api::validation::{OmpFilesResolver, SettingsValidator};

pub(super) fn omp_launch(executable: Option<PathBuf>) -> OmpLaunch {
    let Some(executable) = executable else { return OmpLaunch::default() };
    OmpLaunch { executable: executable.into(), cwd: None, env: Vec::new() }
}

pub fn files(executable: PathBuf) -> Box<dyn OmpFilesResolver> { Box::new(omp_launch(Some(executable))) }

pub fn validator(executable: PathBuf) -> Box<dyn SettingsValidator<serde_json::Value>> {
    Box::new(OmpProgram::from(executable))
}

pub fn parts(executables: &BTreeMap<String, PathBuf>, opener: Arc<dyn UrlOpener>) -> Parts {
    let launch = omp_launch(executables.get(omgui_harness_omp::HARNESS).cloned());
    let rpc = Arc::new(OmpService::new(launch.clone()));
    let harnesses: Vec<_> = crate::HARNESSES.entries
        .iter()
        .filter_map(|row| (row.account)(executables.get(row.id).cloned()))
        .collect();
    Parts {
        rpc: rpc.clone(),
        login_provider: Box::new(move |provider| rpc.login_provider(provider, opener.clone())),
        validator: Arc::new(launch.executable.clone()),
        files: FilesSource::Resolve(Arc::new(launch)),
        harnesses,
    }
}

#[cfg(test)]
mod tests;
