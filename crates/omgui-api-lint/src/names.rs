use std::collections::{HashMap, HashSet};
use syn::{Item, UseTree, UseTree::*};

#[derive(Default)]
pub struct Names {
    local: HashSet<String>,
    imports: HashMap<String, String>,
}

impl Names {
    pub fn new(items: &[Item]) -> Self {
        let mut names = Self::default();
        for item in items {
            let mut declare = |id: &syn::Ident| { names.local.insert(id.to_string()); };
            match item {
                Item::Struct(i) => declare(&i.ident),
                Item::Enum(i) => declare(&i.ident),
                Item::Mod(i) => declare(&i.ident),
                Item::Trait(i) => declare(&i.ident),
                Item::Type(i) => declare(&i.ident),
                Item::Const(i) => declare(&i.ident),
                Item::Fn(i) => declare(&i.sig.ident),
                Item::Use(i) => names.collect("", &i.tree),
                _ => {}
            }
        }
        names
    }

    pub fn local_export(scopes: &[Self], tree: &UseTree) -> bool {
        let Some((scope, parents)) = scopes.split_last() else { return false };
        match tree {
            Group(group) => group.items.iter().all(|item| Self::local_export(scopes, item)),
            Path(path) if path.ident == "crate" => Self::local_export(&scopes[..1], &path.tree),
            Path(path) if path.ident == "self" => Self::local_export(scopes, &path.tree),
            Path(path) if path.ident == "super" => Self::local_export(parents, &path.tree),
            Path(path) => scope.local.contains(&path.ident.to_string()),
            Name(name) => scope.local.contains(&name.ident.to_string()),
            Rename(rename) => scope.local.contains(&rename.ident.to_string()),
            Glob(_) => true,
        }
    }

    fn collect(&mut self, prefix: &str, tree: &UseTree) {
        let (name, alias) = match tree {
            Group(group) => return group.items.iter().for_each(|item| self.collect(prefix, item)),
            Path(path) => return self.collect(&format!("{prefix}{}::", path.ident), &path.tree),
            Name(name) => (&name.ident, &name.ident),
            Rename(rename) => (&rename.ident, &rename.rename),
            Glob(_) => return,
        };
        let path = if name == "self" { prefix.trim_end_matches("::").to_owned() } else { format!("{prefix}{name}") };
        let local = if alias == "self" { path.rsplit("::").next().unwrap().to_owned() } else { alias.to_string() };
        self.imports.insert(local, path);
    }

    pub fn unknown_path(&self, path: &syn::Path, roots: &HashSet<String>) -> Option<String> {
        let mut segments: Vec<_> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        let first = segments.first_mut()?;
        if path.leading_colon.is_none() && self.local.contains(first) { return None; }
        if path.leading_colon.is_none() && let Some(import) = self.imports.get(first) {
            first.clone_from(import);
        }
        let name = segments.join("::");
        let (root, _) = name.split_once("::")?;
        let local = segments[0].contains("::") && self.local.contains(root);
        let builtin = matches!(root, "crate" | "self" | "super" | "Self" | "std" | "core" | "alloc");
        (!local && !builtin && !roots.contains(root)).then_some(name)
    }
}
