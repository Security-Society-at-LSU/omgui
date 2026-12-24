use omgui_core_api::{Dom, attr};
use omgui_core_api::projects::ProjectSessions;
use omgui_util_api::error::{Errc, Error, Result};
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

pub type LiveSessions = Arc<dyn ProjectSessions>;

pub(crate) fn require_session(sessions: &LiveSessions, id: &str) -> Result<Arc<Dom>> {
    sessions.load(id).map_err(|error| match error.code {
        Errc::NotFound | Errc::InvalidArgument => not_found(id),
        _ => error,
    })
}
