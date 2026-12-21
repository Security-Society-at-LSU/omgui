use crate::{Package, names::Names};
use proc_macro2::Span;
use std::{collections::HashSet, path::{Path, PathBuf}};
use syn::{ext::IdentExt, spanned::Spanned, visit::{self, Visit}};
use syn::{Expr, ExprLit, Item, Lit, TraitItem, Visibility};

pub fn check(package: &Package, report: &mut dyn FnMut(&Path, usize, String)) {
    let roots = package.dependencies.iter().filter(|dep| dep.kind.is_none())
        .map(|dep| dep.rename.as_ref().unwrap_or(&dep.name).replace('-', "_")).collect();
    let mut checker = Checker { roots, report, scopes: Vec::new(), sources: Vec::new(), generics: Vec::new() };
    let manifest = &package.manifest_path;
    let build = manifest.with_file_name("build.rs");
    if build.exists() {
        (checker.report)(&build, 1, "build.rs is forbidden".into());
    }
    for target in &package.targets {
        let path = &target.src_path;
        if target.kind.iter().any(|k| k == "custom-build") {
            if *path != build {
                (checker.report)(path, 1, "custom build scripts are forbidden".into());
            }
            continue;
        }
        if target.kind.iter().any(|k| k == "proc-macro") {
            (checker.report)(manifest, 1, "proc-macro crates are forbidden".into());
        }
        checker.file(path, None);
    }
}

struct Checker<'a> {
    roots: HashSet<String>,
    report: &'a mut dyn FnMut(&Path, usize, String),
    scopes: Vec<Names>,
    generics: Vec<syn::Ident>,
    sources: Vec<PathBuf>,
}

impl Checker<'_> {
    fn file(&mut self, path: &Path, directory: Option<&Path>) {
        self.sources.push(path.to_owned());
        let parent = path.parent().unwrap();
        match std::fs::read_to_string(path).map_err(|e| syn::Error::new(Span::call_site(), e))
            .and_then(|text| syn::parse_file(&text)) {
            Ok(mut file) => self.module(&mut file.items, directory.unwrap_or(parent), parent),
            Err(error) => self.reject(error.span(), error.to_string()),
        }
        self.sources.pop();
    }

    fn module(&mut self, items: &mut Vec<Item>, directory: &Path, attr_dir: &Path) {
        let mut expanded = Vec::new();
        for item in items.iter() {
            if let Item::Macro(m) = item && m.mac.path.is_ident("wire") {
                match m.mac.parse_body::<syn::File>() {
                    Ok(file) => expanded.extend(file.items),
                    Err(error) => self.reject(error.span(), error.to_string()),
                }
            }
        }
        items.extend(expanded);
        self.scopes.push(Names::new(items));
        for item in items {
            let Item::Mod(module) = item else {
                self.visit_item(item);
                self.generics.clear();
                continue;
            };
            self.reject(module.unsafety.map(|t| t.span), "unsafe is forbidden");
            let child = directory.join(module.ident.unraw().to_string());
            let custom = module.attrs.iter().find_map(|attr| {
                let value = attr.meta.require_name_value().ok()?;
                let Expr::Lit(ExprLit { lit: Lit::Str(path), .. }) = &value.value else { return None };
                value.path.is_ident("path").then(|| attr_dir.join(path.value()))
            });
            if let Some((_, items)) = &mut module.content {
                let dir = custom.as_ref().unwrap_or(&child);
                self.module(items, dir, dir);
            } else if let Some(path) = custom {
                self.file(&path, None);
            } else {
                let path = child.with_extension("rs");
                let source = if path.exists() { path } else { child.join("mod.rs") };
                self.file(&source, Some(&child));
            }
        }
        self.scopes.pop();
    }

    fn reject(&mut self, location: impl Into<Option<Span>>, message: impl Into<String>) {
        if let Some(span) = location.into() {
            (self.report)(self.sources.last().unwrap(), span.start().line, message.into());
        }
    }

    fn check_path(&mut self, path: &syn::Path) {
        let root = &path.segments[0].ident;
        if self.generics.contains(root) { return; }
        if let Some(name) = self.scopes.last().unwrap().unknown_path(path, &self.roots) {
            self.reject(root.span(), format!("type path {name} is outside this crate and its declared dependencies"));
        }
    }
}

impl Visit<'_> for Checker<'_> {
    fn visit_item(&mut self, item: &Item) {
        use Item::*;
        let message = match item {
            Trait(t) if t.unsafety.is_some() => "unsafe traits are forbidden",
            Use(i) if !matches!(i.vis, Visibility::Public(_)) => return,
            Use(i) if i.leading_colon.is_none() && Names::local_export(&self.scopes, &i.tree) => return,
            Use(_) => "pub use must re-export a declaration from this crate",
            Impl(block) if block.unsafety.is_some() => "unsafe impls are forbidden",
            Struct(_) | Enum(_) | Type(_) | Const(_)
            | Trait(_) | Fn(_) | Impl(_) => return visit::visit_item(self, item),
            Static(_) => "static items are forbidden",
            ForeignMod(_) | ExternCrate(_) => "extern items are forbidden",
            Macro(item) if item.mac.path.is_ident("include") => "include! is forbidden",
            Macro(_) => return,
            _ => "only API declarations are allowed",
        };
        self.reject(item.span(), message);
    }

    fn visit_trait_item(&mut self, item: &TraitItem) {
        match item {
            TraitItem::Fn(_) | TraitItem::Const(_) | TraitItem::Type(_) => visit::visit_trait_item(self, item),
            _ => self.reject(item.span(), "only trait declarations are allowed"),
        }
    }

    fn visit_generics(&mut self, generics: &syn::Generics) {
        self.generics.extend(generics.type_params().map(|p| p.ident.clone()));
        visit::visit_generics(self, generics);
    }

    fn visit_type_path(&mut self, ty: &syn::TypePath) {
        if ty.qself.as_ref().is_none_or(|q| q.position > 0) {
            self.check_path(&ty.path);
        }
        visit::visit_type_path(self, ty);
    }

    fn visit_trait_bound(&mut self, bound: &syn::TraitBound) {
        self.check_path(&bound.path);
        visit::visit_trait_bound(self, bound);
    }

    fn visit_signature(&mut self, sig: &syn::Signature) {
        self.reject(sig.unsafety.map(|t| t.span), "unsafe functions and methods are forbidden");
        visit::visit_signature(self, sig);
    }

    fn visit_abi(&mut self, abi: &syn::Abi) {
        self.reject(abi.span(), "extern ABI is forbidden");
    }

    fn visit_type_bare_fn(&mut self, ty: &syn::TypeBareFn) {
        self.reject(ty.unsafety.map(|t| t.span), "unsafe function types are forbidden");
        visit::visit_type_bare_fn(self, ty);
    }

    fn visit_expr_unsafe(&mut self, expr: &syn::ExprUnsafe) {
        self.reject(expr.span(), "unsafe blocks are forbidden");
    }
}
