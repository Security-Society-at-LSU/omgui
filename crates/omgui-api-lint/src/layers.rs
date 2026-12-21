use super::api;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layer<'a> {
    Contract,
    Primitive,
    Internal(&'a str),
    Domain(&'a str),
    Binding(&'a str),
    Root,
}

fn layer(name: &str) -> Option<Layer<'_>> {
    use Layer::*;
    if api(name) {
        return Some(Contract);
    }
    Some(match name.strip_prefix("omgui-")? {
        "app" | "app-node" => Root,
        "fs" | "exec" | "workload" | "id" | "task" | "time" | "tls" | "ssh" | "net"
        | "core" | "bus" | "journal" | "tools" | "harness-runtime" | "napi" => Primitive,
        "acp" | "backend" | "codec" | "engine" | "rpc" => Internal("providers"),

        "plugins" | "harness" | "harness-antigravity" | "harness-claude" | "harness-codex"
        | "harness-omp" | "harness-omp2" | "harness-opencode" => Domain("providers"),
        "api-lint" => Domain("lint"),
        "ci-features" => Domain("ci"),
        "model-config" => Domain("models"),
        "project-files" => Domain("projects"),
        "sandbox-stub" => Domain("sandbox"),
        "session-view" => Domain("session"),
        owner @ ("jam" | "mcp" | "models" | "p2p" | "projects" | "remote" | "sandbox"
        | "session" | "settings" | "surfaces" | "theme" | "trust" | "updater") => Domain(owner),

        "node-accounts" => Binding("models"),
        "node-files" => Binding("projects"),
        "node-peers" => Binding("p2p"),
        "node-sessions" => Binding("session"),
        "node-settings" => Binding("settings"),
        "node-surfaces" => Binding("surfaces"),
        _ => return None,
    })
}

pub(super) fn classified(name: &str, manifest: &std::path::Path) -> bool {
    let Some(owner) = layer(name) else { return false };
    if manifest.starts_with("desktop/addon/bindings") || name.starts_with("omgui-node-") {
        return matches!(owner, Layer::Binding(_));
    }
    true
}

pub(super) fn root(name: &str) -> bool { matches!(layer(name), Some(Layer::Root)) }

pub(super) fn check_primitives(packages: &[super::Package], problems: &mut super::Problems) {
    use Layer::*;
    let mut consumers = std::collections::BTreeMap::<_, std::collections::BTreeSet<_>>::new();
    for package in packages {
        let Some(Domain(owner) | Binding(owner) | Internal(owner)) = layer(&package.name) else { continue };
        for dep in &package.dependencies {
            if dep.kind.is_none() && layer(&dep.name) == Some(Primitive) {
                consumers.entry(dep.name.as_str()).or_default().insert(owner);
            }
        }
    }
    for package in packages {
        if layer(&package.name) == Some(Primitive) && consumers.get(package.name.as_str()).is_none_or(|owners| owners.len() < 2) {
            problems.report(&package.manifest_path, 1, format!("{}: primitive needs normal consumers in at least two domains", package.name));
        }
    }
}

#[derive(PartialEq, Eq)]
pub(super) enum Rule {
    Allowed,
    Forbidden,
    Private,
}

pub(super) fn rule(from: &str, to: &str) -> Rule {
    use Layer::*;
    use Rule::*;
    if (from.starts_with("omgui-node-") && matches!(to, "omgui-app" | "omgui-harness"))
        || (from.starts_with("omgui-harness-") && to == "omgui-harness") {
        return Forbidden;
    }
    match (layer(from), layer(to)) {
        (Some(Root), Some(_)) => Allowed,
        (Some(Domain(owner) | Binding(owner) | Internal(owner)), Some(Internal(target))) if owner == target => Allowed,
        (_, Some(Internal(_))) => Private,
        (None, _) | (_, None) => Forbidden,
        (_, Some(Contract)) => Allowed,
        (Some(Contract), _) => Forbidden,
        (_, Some(Primitive)) => Allowed,
        (Some(Domain("providers") | Internal("providers")), Some(Domain("providers"))) => {
            if to.starts_with("omgui-harness-") { Private } else { Forbidden }
        }
        (Some(Domain(owner) | Binding(owner)), Some(Domain(target))) if owner == target => Allowed,
        _ => Forbidden,
    }
}
