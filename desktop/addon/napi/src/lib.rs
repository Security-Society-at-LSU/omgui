pub mod platform;
#[cfg(any(test, feature = "testing"))]
pub mod test_host;

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap, hash_map::Entry};
use std::fmt::Display;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use napi::{Error, Result, Status};
use napi_derive::napi;
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

pub fn operation_error(operation: &str, error: impl Display) -> Error {
    Error::from_reason(format!("{operation}: {error}"))
}

pub fn validate_session_id(id: &str) -> Result<()> {
    ((1..=128).contains(&id.len())
        && !id.starts_with('.')
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && platform::valid_suffix(id))
        .then_some(())
        .ok_or_else(|| Error::new(Status::InvalidArg, "Invalid local session id"))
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
    async fn shutdown(&self) -> Result<()>;
}

type Resources = BTreeMap<(Shutdown, TypeId), Arc<dyn Resource>>;

#[derive(Default)]
pub struct State(Mutex<Resources>);

impl State {
    pub fn resource<T: Resource + Default>(&self) -> Arc<T> {
        let mut resources = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = resources.entry((T::order(), TypeId::of::<T>())).or_insert_with(|| Arc::new(T::default()));
        let value: Arc<dyn Any + Send + Sync> = slot.clone();
        value.downcast().expect("resource keyed by its type")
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

async fn write(data_dir: String) -> Result<(PathBuf, OwnedRwLockWriteGuard<Option<State>>)> {
    let (path, slot) = workspace(data_dir, true).await?.ok_or_else(closed)?;
    Ok((path, slot.write_owned().await))
}

fn closed() -> Error {
    Error::from_reason("The desktop workspace has shut down")
}

pub async fn exclusive<T, F: Future<Output = Result<T>>>(
    data_dir: String,
    run: impl FnOnce(PathBuf, &State) -> F,
) -> Result<T> {
    let (path, state) = write(data_dir).await?;
    run(path, state.as_ref().ok_or_else(closed)?).await
}

#[napi]
pub async fn shutdown(data_dir: String) -> Result<()> {
    let (_, mut state) = write(data_dir).await?;
    let Some(State(resources)) = state.take() else { return Ok(()) };
    for resource in resources.into_inner().unwrap_or_else(PoisonError::into_inner).into_values() {
        resource.shutdown().await?;
    }
    Ok(())
}

pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(|error| operation_error("Run workspace task", error))?
}

async fn workspace(data_dir: String, create: bool) -> Result<Option<(PathBuf, Slot)>> {
    blocking(move || {
        let path = Path::new(&data_dir);
        if !path.is_absolute() {
            return Err(Error::new(Status::InvalidArg, "The workspace data directory must be absolute"));
        }
        let path = canonical_dir(path).map_err(|error| operation_error("Resolve workspace data directory", error))?;
        let mut workspaces = WORKSPACES.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = match workspaces.entry(path.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) if create => entry.insert(RwLock::new(Some(State::default())).into()),
            Entry::Vacant(_) => return Ok(None),
        };
        Ok(Some((path, slot.clone())))
    }).await
}

fn canonical_dir(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return Err(error); };
            Ok(canonical_dir(parent)?.join(name))
        }
        result => result,
    }
}
