pub mod platform;
#[cfg(any(test, feature = "testing"))]
pub mod test_host;

use std::{any::{Any, TypeId}, collections::{BTreeMap, HashMap}, fmt::Display, io, path::{Path, PathBuf}};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use napi::{Error, Result, Status};
use napi_derive::napi;
use tokio::sync::{OwnedRwLockReadGuard, RwLock};

pub fn operation_error(operation: &str, error: impl Display) -> Error {
    Error::from_reason(format!("{operation}: {error}"))
}

pub trait Operation<T> {
    fn operation(self, name: &str) -> Result<T>;
}

impl<T, E: Display> Operation<T> for std::result::Result<T, E> {
    fn operation(self, name: &str) -> Result<T> {
        self.map_err(|error| operation_error(name, error))
    }
}

pub fn invalid(message: impl Into<String>) -> Error {
    Error::new(Status::InvalidArg, message.into())
}

pub fn invalid_if(condition: bool, message: &'static str) -> Result<()> {
    if condition { Err(invalid(message)) } else { Ok(()) }
}

pub fn fail_if(condition: bool, reason: &'static str) -> Result<()> {
    if condition { Err(Error::from_reason(reason)) } else { Ok(()) }
}

pub fn valid_identifier(id: &str) -> bool {
    (1..=128).contains(&id.len()) && !id.starts_with('.')
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

pub fn validate_session_id(id: &str) -> Result<()> {
    invalid_if(!valid_identifier(id) || (!platform::ALLOW_TRAILING_DOT && id.ends_with('.')), "Invalid local session id")
}

pub fn valid_hex_token(token: &str, len: usize) -> bool {
    token.len() == len && token.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn validate_owner(owner: &str) -> Result<()> {
    invalid_if(!valid_hex_token(owner, 32), "Invalid owner")
}

static EDITS: Mutex<()> = Mutex::new(());

pub fn config_edit() -> std::sync::MutexGuard<'static, ()> {
    EDITS.lock().expect("preferences edit lock poisoned")
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Shutdown {
    Plans,
    Sessions,
    Surfaces,
    Tools,
    Shells,
    Peers,
    Updates,
    Application,
}

#[async_trait::async_trait]
pub trait Resource: Any + Send + Sync {
    fn order() -> Shutdown where Self: Sized;
    async fn shutdown(&self) -> Result<()> { Ok(()) }
}

type Resources = BTreeMap<(Shutdown, TypeId), Arc<dyn Resource>>;

#[derive(Default)]
pub struct State(Mutex<Resources>);

impl State {
    pub fn resource<T: Resource + Default>(&self) -> Arc<T> {
        let mut resources = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = resources.entry((T::order(), TypeId::of::<T>())).or_insert_with(|| Arc::new(T::default()));
        Arc::downcast(slot.clone()).expect("resource keyed by its type")
    }
}

type Slot = Arc<RwLock<Option<State>>>;
static WORKSPACES: LazyLock<Mutex<HashMap<PathBuf, Slot>>> = LazyLock::new(Mutex::default);

pub struct Lease {
    data_dir: PathBuf,
    state: OwnedRwLockReadGuard<Option<State>, State>,
}

impl Lease {
    pub async fn acquire(data_dir: String) -> Result<Self> {
        Self::read(data_dir, true).await?.ok_or_else(closed)
    }

    async fn read(data_dir: String, create: bool) -> Result<Option<Self>> {
        let Some((data_dir, slot)) = workspace(data_dir, create).await? else { return Ok(None) };
        let state = OwnedRwLockReadGuard::try_map(slot.read_owned().await, Option::as_ref);
        Ok(state.ok().map(|state| Self { data_dir, state }))
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn state(&self) -> &State {
        &self.state
    }
}

pub async fn existing(data_dir: String) -> Result<Option<Lease>> {
    Lease::read(data_dir, false).await
}

fn closed() -> Error {
    Error::from_reason("The desktop workspace has shut down")
}

pub async fn exclusive<T, F: Future<Output = Result<T>>>(
    data_dir: String,
    run: impl FnOnce(PathBuf, &State) -> F,
) -> Result<T> {
    let (path, slot) = workspace(data_dir, true).await?.ok_or_else(closed)?;
    let state = slot.write().await;
    run(path, state.as_ref().ok_or_else(closed)?).await
}

#[napi]
pub async fn shutdown(data_dir: String) -> Result<()> {
    let (_, slot) = workspace(data_dir, true).await?.ok_or_else(closed)?;
    let mut state = slot.write().await;
    let Some(State(resources)) = state.take() else { return Ok(()) };
    for resource in resources.into_inner().unwrap_or_else(PoisonError::into_inner).into_values() {
        resource.shutdown().await?;
    }
    Ok(())
}

pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await.operation("Run workspace task")?
}

async fn workspace(data_dir: String, create: bool) -> Result<Option<(PathBuf, Slot)>> {
    blocking(move || {
        let path = Path::new(&data_dir);
        invalid_if(!path.is_absolute(), "The workspace data directory must be absolute")?;
        let path = canonical_dir(path).operation("Resolve workspace data directory")?;
        let mut workspaces = WORKSPACES.lock().unwrap_or_else(PoisonError::into_inner);
        if !create {
            return Ok(workspaces.get(&path).map(|slot| (path, slot.clone())));
        }
        let slot = workspaces.entry(path.clone()).or_insert_with(|| RwLock::new(Some(State::default())).into());
        Ok(Some((path, slot.clone())))
    }).await
}

fn canonical_dir(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Err(error) if error.kind() == io::ErrorKind::NotFound
            && let (Some(parent), Some(name)) = (path.parent(), path.file_name()) => Ok(canonical_dir(parent)?.join(name)),
        result => result,
    }
}
