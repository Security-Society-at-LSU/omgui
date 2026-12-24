use std::fs;
use std::path::{Path, PathBuf};

use omgui_util_api::error::{Context, Errc, Result};
use semver::Version;
use serde::Deserialize;

#[derive(Deserialize)]
struct Package {
    version: Version,
    main: String,
}

fn invalid(version: &Version, reason: &str) -> omgui_util_api::error::Error {
    omgui_util_api::error::err(Errc::Corrupt, format!("Electron release {version}: {reason}"))
}

fn file(payload: &Path, version: &Version, name: &str, executable: bool) -> Result<PathBuf> {
    let path = omgui_exec::paths::confine(payload, Path::new(name)).context(name)?;
    let meta = fs::symlink_metadata(payload.join(name)).context(name)?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(invalid(version, &format!("{name} is not a nonempty regular file")));
    }
    if executable && !crate::platform::owner_can_execute(&meta) {
        return Err(invalid(version, &format!("{name} is not executable")));
    }
    Ok(path)
}

fn manifest(payload: &Path, version: &Version, name: &str) -> Result<()> {
    let manifest = file(payload, version, name, false)
        .map_err(|err| invalid(version, &format!("no Electron package manifest ({err})")))?;
    let package: Package = omgui_fs::read_json(&manifest)?.ok_or_else(|| invalid(version, "missing Electron package manifest"))?;
    if package.version != *version || package.main != "dist/main.cjs" {
        return Err(invalid(version, "package version or entry point does not match the release"));
    }
    Ok(())
}

pub(crate) fn executable(payload: &Path, version: &Version) -> Result<PathBuf> {
    if crate::platform::DARWIN_BUNDLE { darwin_executable(payload, version) } else { flat_executable(payload, version) }
}

fn flat_executable(payload: &Path, version: &Version) -> Result<PathBuf> {
    let suffix = std::env::consts::EXE_SUFFIX;
    manifest(payload, version, "resources/app/package.json")?;
    for name in ["omgui-bridge", "omgui-netd", "omgui-sandbox-stub"] {
        file(payload, version, &format!("{name}{suffix}"), true)?;
    }
    for name in [
        "icudtl.dat", "resources.pak", "locales/en-US.pak",
        "resources/app/dist/main.cjs", "resources/app/dist/preload.cjs", "resources/app/dist/renderer/index.html",
        "resources/app/dist/renderer/index.js",
        "resources/app/dist/web/index.html", "resources/app/dist/web/index.js", "resources/app/dist/web/index.css",
        "resources/app/dist/web/manifest.webmanifest", "resources/app/dist/web/icon-192.png", "resources/app/dist/web/icon-512.png",
        "resources/app/native/omgui_app.node",
    ] {
        file(payload, version, name, false)?;
    }
    for name in crate::platform::ELECTRON_HELPERS {
        file(payload, version, name, true)?;
    }
    file(payload, version, &format!("omgui{suffix}"), true)
}

#[derive(Deserialize)]
pub(crate) struct DarwinLayout {
    pub(crate) bundle: String,
    pub(crate) executables: Vec<String>,
    pub(crate) libraries: Vec<String>,
    pub(crate) files: Vec<String>,
    pub(crate) links: std::collections::BTreeMap<String, String>,
}

fn darwin_layout() -> DarwinLayout {
    serde_json::from_str(include_str!("darwin-layout.json")).expect("darwin-layout.json is valid")
}

fn darwin_executable(payload: &Path, version: &Version) -> Result<PathBuf> {
    let layout = darwin_layout();
    let entries = fs::read_dir(payload).context(payload.display())?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<std::io::Result<Vec<_>>>().context(payload.display())?;
    if entries.len() != 1 || entries[0] != *layout.bundle {
        return Err(invalid(version, &format!("the archive must contain only {}", layout.bundle)));
    }
    let at = |rel: &str| format!("{}/{rel}", layout.bundle);
    manifest(payload, version, &at("Contents/Resources/app/package.json"))?;
    for rel in layout.files.iter().chain(&layout.libraries) {
        file(payload, version, &at(rel), false)?;
    }
    for rel in &layout.executables {
        file(payload, version, &at(rel), true)?;
    }
    for (rel, target) in &layout.links {
        let path = payload.join(at(rel));
        let points = fs::symlink_metadata(&path).ok().filter(|meta| meta.file_type().is_symlink())
            .and_then(|_| fs::read_link(&path).ok());
        if points.as_ref().map(|points| points.as_os_str()) != Some(std::ffi::OsStr::new(target)) {
            return Err(invalid(version, &format!("{} is not a symlink to {target}", at(rel))));
        }
    }
    file(payload, version, &at("Contents/MacOS/omgui"), true)
}

#[cfg(test)]
mod tests;
