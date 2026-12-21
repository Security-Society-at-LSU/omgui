use std::{fs, io, path::{Path, PathBuf}};
use omgui_ext_api::HostCall;
use serde_json::{Value, json};
use tokio::sync::broadcast;

pub(super) struct Storage {
    data: PathBuf,
    relative: PathBuf,
    watched: Vec<PathBuf>,
    changes: broadcast::Sender<String>,
}

pub(super) fn history_dir(data: &Path, manifest: &omgui_ext_api::Manifest, name: &str) -> io::Result<PathBuf> {
    let target = omgui_fs::confined(data, &Path::new("extensions").join(&manifest.id).join(name))?;
    let legacy = manifest.contributes.settings.as_ref()
        .and_then(|settings| settings.schema["x-migrate"].as_object())
        .and_then(|moves| moves.iter().find(|(_, dest)| dest.as_str() == Some(name)));
    if let Some((legacy, _)) = legacy {
        let source = omgui_fs::confined(data, Path::new(legacy))?;
        if source.try_exists()? && !occupied(&target)? { return Ok(source); }
    }
    Ok(target)
}

fn occupied(target: &Path) -> io::Result<bool> {
    Ok(target.try_exists()? && (!target.is_dir() || fs::read_dir(target)?.next().transpose()?.is_some()))
}

impl Storage {
    pub(super) fn new(data: &Path, id: &str) -> Self {
        Self {
            data: data.to_owned(), relative: Path::new("extensions").join(id),
            watched: Vec::new(), changes: broadcast::channel(64).0,
        }
    }

    pub(super) fn subscribe(&self) -> broadcast::Receiver<String> { self.changes.subscribe() }
    pub(super) fn clear(&mut self) { self.watched.clear(); }

    pub(super) fn publish(&self, path: String) { let _ = self.changes.send(path); }

    pub(super) fn mount(&self, schema: &Value) -> io::Result<Value> {
        let root = self.path(Path::new(""))?;
        if let Some(migrations) = schema["x-migrate"].as_object() {
            for (old, new) in migrations {
                let old = omgui_fs::confined(&self.data, Path::new(old))?;
                let new = self.path(Path::new(new.as_str().ok_or(io::ErrorKind::InvalidInput)?))?;
                migrate(&old, &new)?;
            }
        }
        let global = schema.pointer("/x-library/global").and_then(Value::as_str)
            .map(|dir| omgui_fs::confined(&self.data, Path::new(dir))).transpose()?;
        Ok(json!({"root":root,"global":global,"home":omgui_exec::paths::home()}))
    }

    fn path(&self, relative: &Path) -> io::Result<PathBuf> {
        if relative.has_root() || relative.components().any(|part| !matches!(part, std::path::Component::Normal(_) | std::path::Component::CurDir)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        omgui_fs::confined(&self.data, &self.relative.join(relative))
    }

    fn write(&self, relative: PathBuf, bytes: &[u8]) -> io::Result<PathBuf> {
        if relative.file_name().is_none() { return Err(io::ErrorKind::InvalidInput.into()); }
        let target = self.path(&relative)?;
        omgui_fs::write_atomic_checked(&target, bytes, Some(0o600), || self.path(&relative).map(drop))?;
        Ok(relative)
    }

    pub(super) fn call(&mut self, call: HostCall) -> io::Result<(Value, Option<String>)> {
        use HostCall::*;
        let changed = match call {
            Get { key } => {
                let bytes = omgui_fs::read_optional(&self.path(&key_path(&key)?)?)?;
                let value = bytes.as_deref().map(serde_json::from_slice).transpose()?.unwrap_or(Value::Null);
                return Ok((value, None));
            }
            Set { key, value } => Some(self.write(key_path(&key)?, &serde_json::to_vec(&value)?)?),
            Delete { key } => {
                let path = key_path(&key)?;
                match fs::remove_file(self.path(&path)?) {
                    Ok(()) => Some(path),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(error) => return Err(error),
                }
            }
            FileRead { path } => return Ok((Value::String(fs::read_to_string(self.path(Path::new(&path))?)?), None)),
            FileWrite { path, content } => Some(self.write(path.into(), content.as_bytes())?),
            FileList { path } => {
                let mut names = Vec::new();
                match fs::read_dir(self.path(Path::new(&path))?) {
                    Ok(entries) => for entry in entries {
                        let entry = entry?;
                        if !omgui_fs::is_link(&fs::symlink_metadata(entry.path())?) {
                            names.push(entry.file_name().to_string_lossy().into_owned());
                        }
                    },
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
                names.sort_unstable();
                return Ok((json!(names), None));
            }
            Watch { path } => {
                let path = if path == "." { PathBuf::new() } else { PathBuf::from(path) };
                self.path(&path)?;
                if !self.watched.contains(&path) { self.watched.push(path); }
                None
            }
            _ => unreachable!("not a storage call"),
        };
        let path = changed.filter(|relative| self.watched.iter().any(|path| relative.starts_with(path)))
            .map(|path| path.to_string_lossy().into_owned());
        if let Some(path) = &path && self.changes.receiver_count() != 0 { self.publish(path.clone()); }
        Ok((Value::Null, path))
    }
}

fn key_path(key: &str) -> io::Result<PathBuf> {
    if key.is_empty() || key.len() > 120 { return Err(io::ErrorKind::InvalidInput.into()); }
    let mut path = String::from(".kv/");
    for byte in key.bytes() {
        use std::fmt::Write as _;
        write!(path, "{byte:02x}").unwrap();
    }
    Ok(path.into())
}

#[test]
fn confines_files_and_routes_watches_only_to_matching_owners() {
    use HostCall::*;
    let tmp = tempfile::tempdir().unwrap();
    let mut one = Storage::new(tmp.path(), "one");
    let mut two = Storage::new(tmp.path(), "two");
    let mut events = one.subscribe();
    one.call(Watch { path: "runs".into() }).unwrap();
    assert!(one.call(FileWrite { path: "../two/key".into(), content: "bad".into() }).is_err());
    for (store, expected) in [(&mut two, None), (&mut one, Some("runs/task"))] {
        let (_, ignored) = store.call(FileWrite { path: "other".into(), content: "ignored".into() }).unwrap();
        assert_eq!(ignored, None);
        let (_, changed) = store.call(FileWrite { path: "runs/task".into(), content: "ok".into() }).unwrap();
        assert_eq!(changed.as_deref(), expected);
    }
    assert_eq!(events.try_recv().unwrap(), "runs/task");
    assert!(events.try_recv().is_err());
    one.call(Set { key: "../key".into(), value: json!([42]) }).unwrap();
    assert_eq!(two.call(Get { key: "../key".into() }).unwrap().0, Value::Null);
    assert_eq!(one.call(Get { key: "../key".into() }).unwrap().0, json!([42]));
    one.call(Delete { key: "../key".into() }).unwrap();
    assert_eq!(one.call(Get { key: "../key".into() }).unwrap().0, Value::Null);
}

fn migrate(source: &Path, target: &Path) -> io::Result<()> {
    if !source.try_exists()? { return Ok(()); }
    if !source.is_dir() { return Err(io::ErrorKind::NotADirectory.into()); }
    if occupied(target)? {
        tracing::warn!(?source, ?target, "extension migration skipped: destination occupied; retaining both copies");
        return Ok(());
    }
    if target.try_exists()? { fs::remove_dir(target)?; }
    fs::create_dir_all(target.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    fs::rename(source, target)
}

#[test]
fn native_journal_migration_is_idempotent_and_never_merges() {
    for target in ["absent", "empty", "partial"] {
        let dir = tempfile::tempdir().unwrap();
        let store = Storage::new(dir.path(), "fixture");
        let schema = json!({"x-migrate":{"boards":"boards","fixture-runs":"runs"}});
        store.mount(&schema).unwrap();
        assert!(!dir.path().join("extensions").exists());
        let paths = [("boards", "boards"), ("fixture-runs", "runs")].map(|(from, to)|
            (dir.path().join(from), dir.path().join("extensions/fixture").join(to)));
        for (old, new) in &paths {
            fs::create_dir(old).unwrap();
            fs::write(old.join("saved"), "original").unwrap();
            if target != "absent" { fs::create_dir_all(new).unwrap(); }
            if target == "partial" { fs::write(new.join("saved"), "other").unwrap(); }
        }
        store.mount(&schema).unwrap();
        store.mount(&schema).unwrap();
        for (old, new) in paths {
            if target == "partial" {
                assert_eq!(fs::read_to_string(old.join("saved")).unwrap(), "original");
                assert_eq!(fs::read_to_string(new.join("saved")).unwrap(), "other");
            } else {
                assert!(!old.exists());
                assert_eq!(fs::read_to_string(new.join("saved")).unwrap(), "original");
            }
        }
    }
}
