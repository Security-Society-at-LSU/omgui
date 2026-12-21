mod declarations;
mod layers;
mod names;

use layers::{Layer::*, Rule, layer, rule};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

#[derive(Deserialize)]
struct Workspace {
    workspace_root: PathBuf,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    rename: Option<String>,
    kind: Option<String>,
    features: Vec<String>,
}

#[derive(Deserialize)]
struct Target {
    kind: Vec<String>,
    src_path: PathBuf,
}

impl Dependency {
    fn allowed_in_api(&self, from: &str, target: Option<layers::Layer<'_>>) -> bool {
        match (self.kind.as_deref(), self.name.as_str()) {
            (Some("dev"), _) => from != "omgui-util-api" && matches!(target, None | Some(Contract)),
            (None, "serde") => self.features.iter().all(|feature| feature == "derive"),
            (None, "serde_json") => matches!(from, "omgui-util-api" | "omgui-tools-api" | "omgui-ext-api"),
            (None, "bytes") => from == "omgui-tools-api",
            (None, _) => from != "omgui-util-api" && target == Some(Contract),
            _ => false,
        }
    }
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let output = Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .output()?;
    if !output.status.success() {
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        return Ok(ExitCode::FAILURE);
    }
    let Workspace { workspace_root: root, packages } = serde_json::from_slice(&output.stdout)?;
    let mut messages = BTreeSet::new();
    let mut report = |path: &Path, line: usize, message: String| {
        messages.insert((path.strip_prefix(&root).unwrap_or(path).to_owned(), line, message));
    };
    let members: BTreeMap<_, _> = packages.iter().map(|pkg| (pkg.name.as_str(), layer(&pkg.name))).collect();
    let mut edges = BTreeMap::new();
    let mut dev_edges = BTreeMap::new();
    let mut consumers = BTreeMap::<_, BTreeSet<_>>::new();
    for pkg in &packages {
        let from = pkg.name.as_str();
        let manifest = pkg.manifest_path.strip_prefix(&root)?;
        let source = members[from];
        let binding = manifest.starts_with("desktop/addon/bindings") || from.starts_with("omgui-node-");
        if source == Contract {
            declarations::check(pkg, &mut report);
        }
        let mut reject = |msg| report(manifest, 1, msg);
        if source == Unknown || binding && !matches!(source, Binding(_)) {
            reject(format!("unclassified workspace package: {from}"));
        }
        for dep in &pkg.dependencies {
            let to = dep.name.as_str();
            let target = members.get(to).copied();
            if source == Contract && !dep.allowed_in_api(from, target) {
                let kind = dep.kind.as_deref().unwrap_or("normal");
                reject(format!("{from}: forbidden {kind} dependency {to}"));
            }
            let Some(target) = target else { continue };
            if from == to || target == Contract { continue; }
            if dep.kind.is_none() && target == Primitive
                && let Domain(owner) | Driver(owner) | Binding(owner) | Internal(owner) = source
            {
                consumers.entry(to).or_default().insert(owner);
            }
            let dev = dep.kind.as_deref() == Some("dev");
            if !dev && source != Contract {
                edges.insert((from, to), manifest);
            }
            match (dev, rule(source, target)) {
                (true, Rule::Private) => reject(format!("forbidden private dev-edge: {from} -> {to}")),
                (_, Rule::Allowed) if !dev || target != Root => {}
                (true, _) => {
                    dev_edges.insert(format!("{from} -> {to}"), manifest);
                }
                (false, _) => reject(format!("forbidden boundary edge: {from} -> {to}")),
            }
        }
    }
    for pkg in &packages {
        let name = pkg.name.as_str();
        if members[name] == Primitive && consumers.get(name).is_none_or(|owners| owners.len() < 2) {
            report(&pkg.manifest_path, 1, format!("{name}: primitive needs normal consumers in at least two domains"));
        }
    }
    let lint = root.join("crates/omgui-api-lint");
    let path = lint.join("dev-edges.txt");
    let mut exceptions = BTreeSet::new();
    let raw = std::fs::read_to_string(&path)?;
    for (index, line) in raw.lines().enumerate() {
        let mut reject = |msg| report(&path, index + 1, msg);
        let Some((edge, reason)) = line.split_once(" # ") else {
            reject("dev-edge requires a reason after ` # `".into());
            continue;
        };
        if reason.trim().is_empty() || exceptions.last().is_some_and(|prev: &&str| edge <= *prev) {
            reject("dev-edges must be sorted, unique and justified".into());
        }
        if !dev_edges.contains_key(edge) {
            reject(format!("stale dev-edge: remove {edge}"));
        }
        exceptions.insert(edge);
    }
    for (edge, manifest) in dev_edges.into_iter().filter(|(edge, _)| !exceptions.contains(edge.as_str())) {
        report(manifest, 1, format!("forbidden dev-edge: {edge}"));
    }
    let path = lint.join("implementation-edges.txt");
    let mut allowed = BTreeSet::new();
    let mut previous = None;
    let raw = std::fs::read_to_string(&path)?;
    for (index, entry) in raw.lines().map(str::trim).enumerate().filter(|(_, entry)| !entry.is_empty()) {
        let mut reject = |msg| report(&path, index + 1, msg);
        let Some(edge @ (from, to)) = entry.split_once(" -> ") else {
            reject(format!("invalid implementation edge entry: {entry}"));
            continue;
        };
        if rule(layer(from), layer(to)) != Rule::Allowed {
            reject(format!("forbidden boundary edge: {entry}"));
        }
        if previous.replace(entry).is_some_and(|prev| entry <= prev) {
            reject(format!("implementation edges must be strictly sorted and unique: {entry}"));
        }
        if !edges.contains_key(&edge) {
            report(&path, 1, format!("stale implementation edge: remove {entry}"));
        }
        allowed.insert(edge);
    }
    println!("Implementation edges: {} (allowed: {})", edges.len(), allowed.len());
    for (edge @ (from, to), manifest) in edges {
        if !allowed.contains(&edge) {
            report(manifest, 1, format!("unexpected implementation edge: {from} -> {to}"));
        }
        println!("{from} -> {to}");
    }
    let status = if messages.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    for (path, line, message) in messages {
        eprintln!("{}:{line}: {message}", path.display());
    }
    Ok(status)
}
