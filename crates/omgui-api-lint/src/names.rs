use std::collections::{HashMap, HashSet};
use syn::{Item, Path, UseTree};

#[derive(Default)]
pub struct Names {
    pub local: HashSet<String>,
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
            _ if path.leading_colon.is_some() => first,
            _ if self.local.contains(&first) => return None,
            Some(import) if import.split_once("::").is_some_and(|(root, _)| self.local.contains(root)) => return None,
            Some(import) => import.clone(),
            None => first,
        };
        let root = match head.split_once("::") {
            Some((root, _)) => root,
            None if path.segments.len() == 1 => return None,
            None => head.as_str(),
        };
        if roots.contains(root) || matches!(root, "crate" | "self" | "super" | "Self" | "std" | "core" | "alloc") {
            return None;
        }
        Some(std::iter::once(head).chain(segments).collect::<Vec<_>>().join("::"))
    }
}
