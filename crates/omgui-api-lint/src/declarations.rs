use crate::{Package, Problems, names::Names};
use proc_macro2::Span;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Expr, ExprLit, Item, Lit, TraitItem, Visibility};

pub fn check(package: &Package, problems: &mut Problems) {
    let roots = package.dependencies.iter().filter(|dep| dep.kind.is_none())
        .map(|dep| dep.rename.as_ref().unwrap_or(&dep.name).replace('-', "_")).collect();
    let mut checker = Checker { roots, problems, scopes: Vec::new(), sources: Vec::new(), generics: Vec::new() };
    let manifest = &package.manifest_path;
    let build = manifest.with_file_name("build.rs");
    if build.exists() {
        checker.problems.report(&build, 1, "build.rs is forbidden");
    }
    for target in &package.targets {
        let path = &target.src_path;
        if target.kind.iter().any(|kind| kind == "custom-build") {
            if *path != build {
                checker.problems.report(path, 1, "custom build scripts are forbidden");
            }
            continue;
        }
        if target.kind.iter().any(|kind| kind == "proc-macro") {
            checker.problems.report(manifest, 1, "proc-macro crates are forbidden");
        }
        checker.file(path, path.parent().unwrap());
    }
}

struct Checker<'a> {
    roots: HashSet<String>,
    problems: &'a mut Problems,
    scopes: Vec<Names>,
    generics: Vec<syn::Ident>,
    sources: Vec<PathBuf>,
}

impl Checker<'_> {
    fn file(&mut self, path: &Path, directory: &Path) {
        let source = match std::fs::read_to_string(path) {
            Ok(source) => source,
            Err(error) => return self.problems.report(path, 1, error.to_string()),
        };
        let file = match syn::parse_file(&source) {
            Ok(file) => file,
            Err(error) => return self.problems.report(path, error.span().start().line, error.to_string()),
        };
        self.sources.push(path.to_owned());
        self.module(&file.items, directory, path.parent().unwrap());
        self.sources.pop();
    }

    fn module(&mut self, items: &[Item], directory: &Path, attr_dir: &Path) {
        self.scopes.push(Names::new(items));
        for item in items {
            let Item::Mod(module) = item else {
                self.visit_item(item);
                self.generics.clear();
                continue;
            };
            self.check_unsafe(module.unsafety, "unsafe is forbidden");
            let child = directory.join(module.ident.to_string().trim_start_matches("r#"));
            let custom = module.attrs.iter().find_map(|attr| {
                let value = attr.meta.require_name_value().ok()?;
                let Expr::Lit(ExprLit { lit: Lit::Str(path), .. }) = &value.value else { return None };
                value.path.is_ident("path").then(|| attr_dir.join(path.value()))
            });
            if let Some((_, items)) = &module.content {
                let dir = custom.as_ref().unwrap_or(&child);
                self.module(items, dir, dir);
            } else if let Some(path) = custom {
                self.file(&path, path.parent().unwrap());
            } else {
                let path = child.with_extension("rs");
                self.file(&if path.exists() { path } else { child.join("mod.rs") }, &child);
            }
        }
        self.scopes.pop();
    }

    fn reject(&mut self, span: Span, message: impl Into<String>) {
        self.problems.report(self.sources.last().unwrap(), span.start().line, message);
    }

    fn check_unsafe(&mut self, token: Option<syn::token::Unsafe>, message: &str) {
        if let Some(token) = token {
            self.reject(token.span, message);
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
        let message = match item {
            Item::Trait(t) if t.unsafety.is_some() => "unsafe traits are forbidden",
            Item::Use(i) if !matches!(i.vis, Visibility::Public(_)) => return,
            Item::Use(i) if i.leading_colon.is_none() && Names::local_export(&self.scopes, &i.tree) => return,
            Item::Use(_) => "pub use must re-export a declaration from this crate",
            Item::Impl(block) if block.unsafety.is_some() => "unsafe impls are forbidden",
            Item::Struct(_) | Item::Enum(_) | Item::Type(_) | Item::Const(_)
            | Item::Trait(_) | Item::Fn(_) | Item::Impl(_) => return visit::visit_item(self, item),
            Item::Static(_) => "static items are forbidden",
            Item::ForeignMod(_) | Item::ExternCrate(_) => "extern items are forbidden",
            Item::Macro(item) if item.mac.path.is_ident("include") => "include! is forbidden",
            Item::Macro(_) => return,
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
        self.check_unsafe(sig.unsafety, "unsafe functions and methods are forbidden");
        visit::visit_signature(self, sig);
    }

    fn visit_abi(&mut self, abi: &syn::Abi) {
        self.reject(abi.span(), "extern ABI is forbidden");
    }

    fn visit_type_bare_fn(&mut self, ty: &syn::TypeBareFn) {
        self.check_unsafe(ty.unsafety, "unsafe function types are forbidden");
        visit::visit_type_bare_fn(self, ty);
    }

    fn visit_expr_unsafe(&mut self, expr: &syn::ExprUnsafe) {
        self.reject(expr.span(), "unsafe blocks are forbidden");
    }
}
