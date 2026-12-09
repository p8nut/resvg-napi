//! A discovered crate the primary re-exports as a module, read as that
//! module where its names clash with another crate's.
//!
//! The registries key a type by its bare name, which is right as long as one
//! crate defines it. A crate the primary re-exports (`toy::dep`, listed with
//! root `toy::dep`) may define a `Color` of its own beside the primary's, or
//! a `Rect` beside a listed class's: one bare key cannot hold both. So the
//! clashing types of such a crate are keyed as the primary's own sources
//! name them, by the module it is re-exported as (`dep::Color`), the key a
//! module of the primary's gets: every reference to them in the crate's own
//! sources is rewritten to that path ([`qualify`]), and the crate's files
//! are that module's ([`crate::generate`]'s `by_module`). The definitions and
//! their `impl` blocks keep their names: a lookup reads a key's last segment.
//!
//! Their code goes in the crate's namespace, under their own JS names
//! (`dep.Color`): the generated item is named with the namespace's prefix
//! already (`DepColor`, [`crate::vocab::data_ident`]), which
//! [`crate::emit::namespaced`] keeps.

use std::collections::BTreeSet;

use syn::visit_mut::{self, VisitMut};
use syn::{Item, Type};

use crate::sources::item_ident;

/// The public types `files` define whose names `others` holds too.
pub fn clashes(files: &[syn::File], others: &BTreeSet<String>) -> BTreeSet<String> {
    files
        .iter()
        .flat_map(|f| &f.items)
        .filter(|i| matches!(i, Item::Struct(_)))
        .filter_map(item_ident)
        .map(ToString::to_string)
        .filter(|n| others.contains(n))
        .collect()
}

/// Every reference to one of `names` in `files`, a bare path (`Color`, with
/// its arguments if any), as `module::Color`. Definitions and the types of
/// `impl` blocks are left as they are.
pub fn qualify(files: &mut [syn::File], module: &str, names: &BTreeSet<String>) {
    if names.is_empty() {
        return;
    }
    let module: syn::Path =
        syn::parse_str(module).unwrap_or_else(|e| panic!("`{module}`: not a module path: {e}"));
    let mut q = Qualify { module, names };
    for f in files {
        q.visit_file_mut(f);
    }
}

struct Qualify<'a> {
    module: syn::Path,
    names: &'a BTreeSet<String>,
}

impl VisitMut for Qualify<'_> {
    fn visit_item_impl_mut(&mut self, imp: &mut syn::ItemImpl) {
        // The impl's own type is what a lookup finds it by: its bare name.
        let own = std::mem::replace(&mut *imp.self_ty, Type::Verbatim(Default::default()));
        visit_mut::visit_item_impl_mut(self, imp);
        *imp.self_ty = own;
    }

    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Type::Path(p) = ty
            && p.qself.is_none()
            && p.path.leading_colon.is_none()
            && p.path.segments.len() == 1
            && self.names.contains(&p.path.segments[0].ident.to_string())
        {
            let mut path = self.module.clone();
            path.segments.push(p.path.segments[0].clone());
            p.path = path;
            // Its arguments are types too.
        }
        visit_mut::visit_type_mut(self, ty);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::ToTokens;

    fn names(n: &[&str]) -> BTreeSet<String> {
        n.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_clash_is_a_struct_another_crate_names() {
        let f: syn::File = syn::parse_quote! {
            pub struct Color { pub r: f32 }
            pub struct Ink { pub c: Color }
            pub enum Mode { A }
            struct Hidden;
        };
        let got = clashes(&[f], &names(&["Color", "Mode", "Hidden", "Other"]));
        assert_eq!(got, names(&["Color"]));
    }

    #[test]
    fn references_are_qualified_definitions_and_impls_are_not() {
        let mut f: [syn::File; 1] = [syn::parse_quote! {
            pub struct Color { pub r: f32 }
            pub struct Ink { pub c: Color, pub all: Vec<Color>, pub at: Spot<Color> }
            impl Color { pub fn mix(&self, o: &Color) -> Color { *self } }
            impl Deref for Ink { type Target = Color; }
            pub enum Paint { Solid(Color), Other(other::Color) }
        }];
        qualify(&mut f, "dep", &names(&["Color"]));
        let out = f[0].to_token_stream().to_string();
        assert!(out.contains("pub struct Color"), "{out}");
        assert!(out.contains("pub c : dep :: Color"), "{out}");
        assert!(out.contains("Vec < dep :: Color >"), "{out}");
        assert!(out.contains("Spot < dep :: Color >"), "{out}");
        assert!(out.contains("impl Color"), "{out}");
        assert!(out.contains("o : & dep :: Color) -> dep :: Color"), "{out}");
        assert!(out.contains("type Target = dep :: Color"), "{out}");
        assert!(out.contains("Solid (dep :: Color)"), "{out}");
        assert!(out.contains("Other (other :: Color)"), "{out}");
    }

    #[test]
    fn nothing_to_qualify_leaves_the_files_alone() {
        let mut f: [syn::File; 1] = [syn::parse_quote! { pub struct Ink { pub c: Color } }];
        let before = f[0].to_token_stream().to_string();
        qualify(&mut f, "dep", &BTreeSet::new());
        assert_eq!(f[0].to_token_stream().to_string(), before);
    }
}
