//! Generic types, read as one instantiation each ([`Config::instantiate`]).
//!
//! The phases after this one know no type parameter: a generic struct or
//! enum is left out, and a type with arguments has no registry key
//! ([`crate::shape::Shape::key`]). So the instantiation is made on the
//! sources, once, as they are parsed ([`instantiate`]): `Bag<T>`, listed
//! with `T = toy::Gem`, is read as if upstream had written a `Bag` with
//! `Gem` for every `T` -- its fields, its variants, its `impl<T> Bag<T>`
//! blocks and its `impl Bag<Gem>` ones -- and every `Bag<Gem>` named
//! anywhere (a field, a return, a `Deref` target) as that `Bag`. Fields,
//! methods, payload enums, data types and `Deref` chains then map as for
//! any other type, under the type's own JS name.
//!
//! The generated code still names the generic type, which needs its
//! arguments: [`spell`] adds them to every path naming an instantiated
//! definition (`toy::Bag::<toy::Gem>`), the turbofish form being valid in a
//! type, an expression and a pattern alike.
//!
//! What stays out: an `impl` for another instantiation (`impl Bag<u8>`), and
//! a member naming one (`fn map<U>(self) -> Bag<U>`): neither is the type JS
//! holds, and both keep their arguments, so nothing maps them.

use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use quote::ToTokens;
use syn::visit_mut::{self, VisitMut};
use syn::{GenericArgument, GenericParam, Item, PathArguments, Type, WherePredicate};

use crate::shape::ty_str;
use crate::{Config, Instantiate};

/// The type an entry's parameter is instantiated with, as the generated code
/// spells it (`toy::Gem`), parsed.
fn full(entry: &Instantiate, param: &str) -> Type {
    let (_, ty) = entry
        .params
        .iter()
        .find(|(p, _)| *p == param)
        .unwrap_or_else(|| panic!("Config::instantiate: {} has no `{param}`", entry.ty));
    syn::parse_str(ty)
        .unwrap_or_else(|e| panic!("Config::instantiate: {}: `{ty}` is no type: {e}", entry.ty))
}

/// The same type as upstream's own sources name it: a path by its last
/// segment (`Gem`), what the registries key it by. Anything else as written.
fn bare(ty: &Type) -> Type {
    match ty {
        Type::Path(p) if p.qself.is_none() && p.path.segments.len() > 1 => {
            let last = p.path.segments.last().expect("a path");
            syn::parse_quote!(#last)
        }
        other => other.clone(),
    }
}

/// Whether an argument written upstream is the instantiation's: as the
/// sources name it, as the generated code does, or through `crate::`.
fn same(arg: &Type, want: &Type) -> bool {
    let a = ty_str(arg);
    let a = a.strip_prefix("crate::").unwrap_or(&a);
    a == ty_str(&bare(want)) || a == ty_str(want)
}

/// The type parameters of a definition, in order.
fn type_params(g: &syn::Generics) -> Vec<String> {
    g.type_params().map(|t| t.ident.to_string()).collect()
}

/// Replaces each type named by a bare key of `with` (a type parameter).
struct Substitute<'a> {
    with: &'a BTreeMap<String, Type>,
}

impl VisitMut for Substitute<'_> {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Type::Path(p) = ty
            && p.qself.is_none()
            && let Some(id) = p.path.get_ident()
            && let Some(to) = self.with.get(&id.to_string())
        {
            *ty = to.clone();
            return;
        }
        visit_mut::visit_type_mut(self, ty);
    }
}

/// Drops a definition's instantiated parameters, and the `where` clauses
/// bounding them, after [`Substitute`] replaced them in its body.
fn drop_params(g: &mut syn::Generics, gone: &BTreeMap<String, Type>) {
    g.params = std::mem::take(&mut g.params)
        .into_iter()
        .filter(|p| !matches!(p, GenericParam::Type(t) if gone.contains_key(&t.ident.to_string())))
        .collect();
    if g.params.is_empty() {
        g.lt_token = None;
        g.gt_token = None;
    }
    if let Some(w) = &mut g.where_clause {
        w.predicates = std::mem::take(&mut w.predicates)
            .into_iter()
            .filter(|p| match p {
                WherePredicate::Type(t) => !matches!(
                    &t.bounded_ty,
                    Type::Path(p) if p.path.get_ident().is_some_and(|id| gone.contains_key(&id.to_string()))
                ),
                _ => true,
            })
            .collect();
        if w.predicates.is_empty() {
            g.where_clause = None;
        }
    }
}

/// Takes the arguments off every path to an instantiated type that names
/// exactly its instantiation: `Bag<Gem>` is `Bag`.
struct Strip<'a> {
    /// Each instantiated type's name, with its arguments in order.
    args: &'a BTreeMap<String, Vec<Type>>,
}

impl VisitMut for Strip<'_> {
    fn visit_type_path_mut(&mut self, p: &mut syn::TypePath) {
        visit_mut::visit_type_path_mut(self, p);
        if p.qself.is_some() {
            return;
        }
        for seg in &mut p.path.segments {
            let Some(want) = self.args.get(&seg.ident.to_string()) else {
                continue;
            };
            let PathArguments::AngleBracketed(a) = &seg.arguments else {
                continue;
            };
            let got: Vec<&Type> = a
                .args
                .iter()
                .filter_map(|a| match a {
                    GenericArgument::Type(t) => Some(t),
                    _ => None,
                })
                .collect();
            if got.len() == a.args.len()
                && got.len() == want.len()
                && got.iter().zip(want).all(|(g, w)| same(g, w))
            {
                seg.arguments = PathArguments::None;
            }
        }
    }
}

/// Each entry's arguments, in the order it lists them: the definition's.
fn args(e: &Instantiate) -> Vec<Type> {
    e.params.iter().map(|(p, _)| full(e, p)).collect()
}

/// Reads every generic definition `config` lists as its instantiation, in
/// `files` (a crate's, or several read as one): see the module doc. Returns
/// the index of each file holding an instantiated definition, with the
/// definition's name: where the generated code reaches it ([`Spelled`]).
///
/// A listed type must list every type parameter, in the definition's order.
/// A generic type not listed is left as it is, and so left out. A path
/// naming an instantiation is read as the type in every file given, the
/// definition's or not: a crate may deref to another's `Bag<Gem>`.
pub fn instantiate(files: &mut [&mut syn::File], config: &Config) -> Vec<(usize, String)> {
    if config.instantiate.is_empty() {
        return Vec::new();
    }
    let entry = |name: &str| config.instantiate.iter().find(|e| e.ty == name);
    let mut found = Vec::new();
    for (i, file) in files.iter_mut().enumerate() {
        for item in &mut file.items {
            let (ident, generics) = match item {
                Item::Struct(s) => (&s.ident, &s.generics),
                Item::Enum(e) => (&e.ident, &e.generics),
                _ => continue,
            };
            let name = ident.to_string();
            let Some(e) = entry(&name) else { continue };
            let params = type_params(generics);
            if params.is_empty() {
                continue;
            }
            let listed: Vec<&str> = e.params.iter().map(|(p, _)| *p).collect();
            assert!(
                listed == params,
                "Config::instantiate: {name} takes <{}>, the entry lists <{}>: \
                 every type parameter, in order",
                params.join(", "),
                listed.join(", ")
            );
            let with: BTreeMap<String, Type> = params
                .iter()
                .map(|p| (p.clone(), bare(&full(e, p))))
                .collect();
            match item {
                Item::Struct(s) => {
                    Substitute { with: &with }.visit_fields_mut(&mut s.fields);
                    drop_params(&mut s.generics, &with);
                }
                Item::Enum(en) => {
                    for v in &mut en.variants {
                        Substitute { with: &with }.visit_variant_mut(v);
                    }
                    drop_params(&mut en.generics, &with);
                }
                _ => unreachable!("a struct or an enum"),
            }
            crate::used::mark("Config::instantiate", &name);
            found.push((i, name));
        }
    }
    // Their impls: `impl<T> Bag<T>` with `T` replaced, `impl Bag<Gem>` as it
    // is; one for another instantiation (`impl Bag<u8>`, `impl<T> Bag<Vec<T>>`)
    // goes.
    for file in files.iter_mut() {
        file.items.retain_mut(|item| {
            let Item::Impl(imp) = item else { return true };
            let Type::Path(p) = &*imp.self_ty else {
                return true;
            };
            let Some(last) = p.path.segments.last() else {
                return true;
            };
            let Some(e) = entry(&last.ident.to_string()) else {
                return true;
            };
            let PathArguments::AngleBracketed(a) = &last.arguments else {
                return true;
            };
            let own = type_params(&imp.generics);
            let mut with: BTreeMap<String, Type> = BTreeMap::new();
            for (arg, want) in a.args.iter().zip(args(e)) {
                let GenericArgument::Type(arg) = arg else {
                    return false;
                };
                let param = match arg {
                    Type::Path(t) if t.qself.is_none() => t
                        .path
                        .get_ident()
                        .map(ToString::to_string)
                        .filter(|id| own.contains(id)),
                    _ => None,
                };
                match param {
                    // `impl<T> Pair<T, T>`: one parameter for two.
                    Some(id) if with.get(&id).is_some_and(|w| !same(w, &want)) => return false,
                    Some(id) => {
                        with.insert(id, bare(&want));
                    }
                    None if same(arg, &want) => {}
                    None => return false,
                }
            }
            Substitute { with: &with }.visit_item_impl_mut(imp);
            drop_params(&mut imp.generics, &with);
            true
        });
    }
    // Every path naming one of them as instantiated: no arguments left.
    let all: BTreeMap<String, Vec<Type>> = config
        .instantiate
        .iter()
        .map(|e| (e.ty.to_string(), args(e)))
        .collect();
    for file in files.iter_mut() {
        Strip { args: &all }.visit_file_mut(file);
    }
    found
}

/// Where the generated code reaches an instantiated definition, with its
/// arguments: what [`spell`] matches.
pub struct Spelled {
    /// The path's segments (`["toy", "Bag"]`).
    pub path: Vec<String>,
    /// Its arguments, as the generated code spells them.
    pub args: Vec<Type>,
}

impl Spelled {
    /// The listed type `name`, reached at `root` and the module path `ns`
    /// (`""` the root).
    pub fn new(config: &Config, root: &str, ns: &str, name: &str) -> Spelled {
        let e = config
            .instantiate
            .iter()
            .find(|e| e.ty == name)
            .expect("a listed type");
        let mut path: Vec<String> = root.split("::").map(str::to_string).collect();
        path.extend(ns.split("::").filter(|s| !s.is_empty()).map(str::to_string));
        path.push(name.to_string());
        Spelled {
            path,
            args: args(e),
        }
    }
}

/// Adds the arguments to every path in `code` naming an instantiated
/// definition without them (`toy::Bag::new` is `toy::Bag::<toy::Gem>::new`).
/// `code` unchanged when `defs` is empty.
pub fn spell(code: TokenStream, defs: &[&Spelled]) -> TokenStream {
    if defs.is_empty() {
        return code;
    }
    struct Add<'a>(&'a [&'a Spelled]);
    impl VisitMut for Add<'_> {
        fn visit_path_mut(&mut self, p: &mut syn::Path) {
            visit_mut::visit_path_mut(self, p);
            for d in self.0 {
                let n = d.path.len();
                if p.segments.len() < n
                    || !p.segments.iter().zip(&d.path).all(|(s, w)| s.ident == w)
                {
                    continue;
                }
                let seg = &mut p.segments[n - 1];
                if seg.arguments.is_none() {
                    let args = &d.args;
                    seg.arguments =
                        PathArguments::AngleBracketed(syn::parse_quote!(::<#(#args),*>));
                }
            }
        }
    }
    let mut file: syn::File = syn::parse2(code).expect("generated items that parse");
    Add(defs).visit_file_mut(&mut file);
    file.into_token_stream()
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;

    const CONFIG: Config = Config {
        instantiate: &[
            Instantiate {
                ty: "Bag",
                params: &[("T", "toy::Gem")],
            },
            Instantiate {
                ty: "Piece",
                params: &[("T", "toy::Gem")],
            },
        ],
        ..Config::EMPTY
    };

    fn file(ts: TokenStream) -> syn::File {
        syn::parse2(ts).expect("a file")
    }

    fn run(files: &mut [syn::File], config: &Config) -> Vec<(usize, String)> {
        instantiate(&mut files.iter_mut().collect::<Vec<_>>(), config)
    }

    #[test]
    fn a_generic_type_reads_as_its_instantiation() {
        let mut files = [
            file(quote! {
                pub struct Bag<T> where T: Clone { pub items: Vec<Piece<T>>, pub first: Option<T> }
                pub enum Piece<T> { Pebble(u32), Held(T) }
                impl<T: Clone> Bag<T> {
                    pub fn pieces(&self) -> &[Piece<T>] { &self.items }
                    pub fn map<U>(self) -> Bag<U> { todo!() }
                }
                impl<J> Piece<J> { pub fn held(&self) -> Option<&J> { None } }
                impl Bag<Gem> { pub fn carats(&self) -> u32 { 0 } }
                impl Bag<u8> { pub fn bytes(&self) -> u32 { 0 } }
                impl<T> Bag<Vec<T>> { pub fn nested(&self) {} }
                pub struct Plain<T>(T);
            }),
            file(quote! {
                impl Deref for Pouch { type Target = crate::Bag<Gem>; }
                pub struct Pair { pub bag: Bag<toy::Gem>, pub other: Bag<u8> }
            }),
        ];
        let record = crate::used::Record::start();
        let found = run(&mut files, &CONFIG);
        let used = record.finish();
        assert_eq!(found, [(0, "Bag".to_string()), (0, "Piece".to_string())]);
        assert!(used.contains(&("Config::instantiate", "Bag".to_string())));
        assert!(used.contains(&("Config::instantiate", "Piece".to_string())));
        let got = quote!(#(#files)*).to_string();
        let want = quote! {
            pub struct Bag { pub items: Vec<Piece>, pub first: Option<Gem> }
            pub enum Piece { Pebble(u32), Held(Gem) }
            impl Bag {
                pub fn pieces(&self) -> &[Piece] { &self.items }
                pub fn map<U>(self) -> Bag<U> { todo!() }
            }
            impl Piece { pub fn held(&self) -> Option<&Gem> { None } }
            impl Bag { pub fn carats(&self) -> u32 { 0 } }
            pub struct Plain<T>(T);
            impl Deref for Pouch { type Target = crate::Bag; }
            pub struct Pair { pub bag: Bag, pub other: Bag<u8> }
        }
        .to_string();
        assert_eq!(got, want);
    }

    #[test]
    fn nothing_listed_leaves_the_sources_alone() {
        let src = quote!(
            pub struct Bag<T>(T);
            impl<T> Bag<T> {}
            pub struct X(Bag<Gem>);
        );
        let mut files = [file(src.clone())];
        assert!(run(&mut files, &Config::EMPTY).is_empty());
        assert_eq!(quote!(#(#files)*).to_string(), src.to_string());
    }

    #[test]
    #[should_panic(expected = "Config::instantiate: Bag takes <K, T>, the entry lists <T>")]
    fn every_parameter_must_be_listed_in_order() {
        run(
            &mut [file(quote!(
                pub struct Bag<K, T>(K, T);
            ))],
            &CONFIG,
        );
    }

    #[test]
    fn the_generated_code_names_it_with_its_arguments() {
        let bag = Spelled::new(&CONFIG, "toy", "", "Bag");
        let piece = Spelled::new(&CONFIG, "toy", "bag", "Piece");
        assert_eq!(bag.path, ["toy", "Bag"]);
        assert_eq!(piece.path, ["toy", "bag", "Piece"]);
        let code = quote! {
            pub struct ToyBag { inner: Slot<toy::Bag> }
            fn new() -> toy::Bag { toy::Bag::new() }
            fn held(v: &toy::bag::Piece) -> u32 {
                match v { toy::bag::Piece::Held(_) => 1, _ => 0 }
            }
            fn kept(a: toy::alt::Bag, b: toy::BagOf, c: toy::Bag::<u8>, d: toy::bag::Bag) {}
        };
        let got = spell(code, &[&bag, &piece]).to_string();
        let want = quote! {
            pub struct ToyBag { inner: Slot<toy::Bag::<toy::Gem> > }
            fn new() -> toy::Bag::<toy::Gem> { toy::Bag::<toy::Gem>::new() }
            fn held(v: &toy::bag::Piece::<toy::Gem>) -> u32 {
                match v { toy::bag::Piece::<toy::Gem>::Held(_) => 1, _ => 0 }
            }
            fn kept(a: toy::alt::Bag, b: toy::BagOf, c: toy::Bag::<u8>, d: toy::bag::Bag) {}
        };
        assert_eq!(got, file(want).into_token_stream().to_string());
    }

    #[test]
    fn nothing_instantiated_leaves_the_code_alone() {
        let code = quote!(
            fn f() -> toy::Bag {
                toy::Bag::new()
            }
        );
        assert_eq!(spell(code.clone(), &[]).to_string(), code.to_string());
    }
}
