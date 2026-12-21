use std::collections::{HashMap, HashSet};
use syn::{Item, Path, UseTree};

#[derive(Default)]
pub struct Names {
    local: HashSet<String>,
    imports: HashMap<String, String>,
}

impl Names {
    pub fn new(items: &[Item]) -> Self {
        let mut names = Self::default();
        for item in items {
            let ident = match item {
                Item::Struct(i) => &i.ident,
                Item::Enum(i) => &i.ident,
                Item::Mod(i) => &i.ident,
                Item::Trait(i) => &i.ident,
                Item::Type(i) => &i.ident,
                Item::Const(i) => &i.ident,
                Item::Fn(i) => &i.sig.ident,
                Item::Use(i) => {
                    names.collect("", &i.tree);
                    continue;
                }
                _ => continue,
            };
            names.local.insert(ident.to_string());
        }
        names
    }

    pub fn local_export(scopes: &[Self], tree: &UseTree) -> bool {
        let Some((scope, parents)) = scopes.split_last() else { return false };
        match tree {
            UseTree::Group(group) => group.items.iter().all(|item| Self::local_export(scopes, item)),
            UseTree::Path(path) if path.ident == "crate" => Self::local_export(&scopes[..1], &path.tree),
            UseTree::Path(path) if path.ident == "self" => Self::local_export(scopes, &path.tree),
            UseTree::Path(path) if path.ident == "super" => Self::local_export(parents, &path.tree),
            UseTree::Path(path) => scope.local.contains(&path.ident.to_string()),
            UseTree::Name(name) => scope.local.contains(&name.ident.to_string()),
            UseTree::Rename(rename) => scope.local.contains(&rename.ident.to_string()),
            UseTree::Glob(_) => true,
        }
    }

    fn collect(&mut self, prefix: &str, tree: &UseTree) {
        let (name, alias) = match tree {
            UseTree::Group(group) => {
                for tree in &group.items {
                    self.collect(prefix, tree);
                }
                return;
            }
            UseTree::Path(path) => return self.collect(&format!("{prefix}{}::", path.ident), &path.tree),
            UseTree::Name(name) => (&name.ident, &name.ident),
            UseTree::Rename(rename) => (&rename.ident, &rename.rename),
            UseTree::Glob(_) => return,
        };
        let path = if name == "self" { prefix.trim_end_matches("::").to_owned() } else { format!("{prefix}{name}") };
        let local = if alias == "self" { path.rsplit("::").next().unwrap().to_owned() } else { alias.to_string() };
        self.imports.insert(local, path);
    }

    pub fn unknown_path(&self, path: &Path, roots: &HashSet<String>) -> Option<String> {
        let mut segments = path.segments.iter().map(|segment| segment.ident.to_string());
        let first = segments.next()?;
        let head = match self.imports.get(&first) {
            _ if path.leading_colon.is_some() => &first,
            _ if self.local.contains(&first) => return None,
            import => import.unwrap_or(&first),
        };
        let root = match head.split_once("::") {
            Some((root, _)) if self.local.contains(root) => return None,
            Some((root, _)) => root,
            None if path.segments.len() == 1 => return None,
            None => head.as_str(),
        };
        if roots.contains(root) || matches!(root, "crate" | "self" | "super" | "Self" | "std" | "core" | "alloc") {
            return None;
        }
        Some(std::iter::once(head.clone()).chain(segments).collect::<Vec<_>>().join("::"))
    }
}
