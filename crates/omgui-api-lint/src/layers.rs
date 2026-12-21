#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Layer<'a> {
    Unknown,
    Contract,
    Primitive,
    Internal(&'a str),
    Driver(&'a str),
    Domain(&'a str),
    Binding(&'a str),
    Root,
}

pub(super) fn layer(name: &str) -> Layer<'_> {
    use Layer::*;
    let Some(suffix) = name.strip_prefix("omgui-") else { return Unknown };
    match suffix {
        _ if name.ends_with("-api") => Contract,
        "app" | "app-node" => Root,
        "fs" | "exec" | "workload" | "id" | "task" | "time" | "tls" | "ssh" | "net"
        | "core" | "bus" | "journal" | "tools" | "harness-runtime" | "napi" => Primitive,
        "acp" | "backend" | "codec" | "engine" | "rpc" => Internal("providers"),

        "plugins" | "harness" => Domain("providers"),
        "harness-antigravity" | "harness-claude" | "harness-codex"
        | "harness-omp" | "harness-omp2" | "harness-opencode" => Driver("providers"),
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
        _ => Unknown,
    }
}

#[derive(PartialEq, Eq)]
pub(super) enum Rule {
    Allowed,
    Forbidden,
    Private,
}

pub(super) fn rule(from: Layer<'_>, to: Layer<'_>) -> Rule {
    use Layer::*;
    use Rule::*;
    match (from, to) {
        (_, Unknown) => Forbidden,
        (Root, _) => Allowed,
        (Domain(owner) | Driver(owner) | Binding(owner) | Internal(owner), Internal(target)) if owner == target => Allowed,
        (_, Internal(_)) => Private,
        (Unknown, _) => Forbidden,
        (_, Contract) => Allowed,
        (Contract, _) => Forbidden,
        (_, Primitive) => Allowed,
        (Domain("providers") | Driver(_) | Internal("providers"), Driver(_)) => Private,
        (Domain("providers"), Domain("providers")) => Forbidden,
        (Domain(owner) | Binding(owner), Domain(target)) if owner == target => Allowed,
        _ => Forbidden,
    }
}
