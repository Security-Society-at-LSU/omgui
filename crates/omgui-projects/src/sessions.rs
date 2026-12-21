use omgui_core_api::{Dom, attr};
use omgui_core_api::projects::ProjectSessions;
use omgui_util_api::error::{Errc, Error, Result};
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) fn session_project(dom: &Dom) -> Option<&str> {
    dom.root()?.str_attr(attr::PROJECT).map(str::trim).filter(|name| !name.is_empty())
}

pub(crate) fn is_excluded(dom: &Dom) -> bool {
    dom.root().and_then(|r| r.bool_attr(attr::EXCLUDED)) == Some(true)
}

pub(crate) fn not_found(session: &str) -> Error {
    omgui_util_api::error::err(Errc::NotFound, format!("session {session} not found"))
}

pub(crate) async fn blocking<S: Send + 'static, T: Send + 'static>(source: S, work: impl FnOnce(&S) -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(move || work(&source)).await.map_err(omgui_task::join_error)?
}

#[derive(Clone)]
pub struct LiveSessions {
    pub(crate) library: Arc<dyn ProjectSessions>,
}

impl LiveSessions {
    pub fn new(library: Arc<impl ProjectSessions + 'static>) -> Self {
        Self { library }
    }

    pub async fn native_sessions(&self, harness: &'static str) -> Result<HashMap<String, String>> {
        blocking(self.clone(), move |s| s.library.native_sessions(harness)).await
    }

    pub(crate) fn load(&self, session: &str) -> Result<Option<Arc<Dom>>> {
        match self.library.load(session) {
            Ok(dom) => Ok(Some(dom)),
            Err(e) if matches!(e.code, Errc::NotFound | Errc::InvalidArgument) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(crate) fn get(&self, session: &str) -> Result<Arc<Dom>> {
        self.load(session)?.ok_or_else(|| not_found(session))
    }
}
