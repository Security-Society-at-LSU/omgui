use std::path::PathBuf;
use std::sync::Arc;

use omgui_bus::{JournalOptions, Store};
use omgui_bus_api::NodeKey;
use omgui_base_api::Summarize;
use omgui_harness_omp::OneShot;
use omgui_harness_runtime::registry::HarnessEnv;
use crate::HARNESSES;
use omgui_session::{hooks::SMALL_MODEL, library::Library};
use omgui_util_api::error::Result;
use omgui_util_api::LockExt;

use crate::Application;

impl Application {
    pub fn load(data: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&data)?;
        let (identity, _) = omgui_trust::load_app_identity(&data)?;
        let key = identity.public_key();
        let application = Self::open_local(data, key.into(), key.to_string())?;
        application.refresh_harnesses()?;
        let delegated = application.data_dir().join("delegated-harness");
        let _ = std::thread::Builder::new().name("omgui-antigravity-usage-sweep".into())
            .spawn(move || omgui_harness_antigravity::usage::sweep_delegated(&delegated));
        Ok(application)
    }

    pub fn refresh_harnesses(&self) -> Result<String> {
        Ok(self.refresh_harness_config(false)?.harness.default.clone())
    }

    pub fn refresh_harness_config(&self, recheck: bool) -> Result<Arc<omgui_settings::app::Config>> {
        let mut registered = self.0.configured_executables.locked();
        let config = self.config().read_shared(recheck)?;
        let mut executables = config.harness.executables.clone();
        let mut detect = |id: &str, find: fn() -> Option<PathBuf>| {
            if !executables.contains_key(id) && let Some(program) = find() {
                executables.insert(id.to_owned(), program);
            }
        };
        detect(crate::acp::BACKEND.id, crate::acp::detected_acp_executable);
        detect(omgui_harness_opencode::HARNESS, || omgui_exec::program::which("opencode"));
        if registered.as_ref() != Some(&executables) {
            let env = HarnessEnv {
                node: self.node().to_owned(),
                omp_dir: self.data_dir().join("omp"),
                agy_rate_dir: omgui_harness_antigravity::default_dir(),
            };
            for harness in HARNESSES.entries {
                let executable = executables.get(harness.id);
                if registered.as_ref().is_none_or(|previous| previous.get(harness.id) != executable) {
                    self.register_adapter((harness.build)(&env, executable.cloned()), harness.traits.approval_modes);
                }
            }
            *registered = Some(executables);
        }
        Ok(config)
    }

    pub fn open_local(data: PathBuf, key: NodeKey, node: String) -> Result<Self> {
        let peer = omgui_p2p::NodeSlot::default();
        let store = Store::new(data.join("sessions"), JournalOptions::default())?;
        let library = Arc::new(Library::new(store, key, Arc::new(peer.authorizer())));
        Ok(Self::with_peer_slot(library, data, node, peer))
    }

    pub(super) fn small_model(&self) -> Summarize {
        let config = self.config().load_shared().ok();
        let executable = config.and_then(|cfg| cfg.harness.executables.get(omgui_harness_omp::HARNESS).cloned());
        let launch = crate::accounts::omp_launch(executable);
        small_model(OneShot::with_program(launch.executable, self.data_dir().to_owned()))
    }
}

pub(super) fn small_model(oneshot: OneShot) -> Summarize {
    oneshot.with_model(SMALL_MODEL).with_thinking("low").summarize()
}
