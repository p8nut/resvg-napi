//! Option objects: upstream option structs as input-only plain objects
//! (`Config::option_objects`, ADR 0001, "Option structs are plain objects").
//!
//! Phase 3, beside `emit`: [`option_object`] turns one struct into its
//! `#[napi(object)]` and `to_upstream`, a field supplied by a class instance
//! (`derived_provider`, `Config::providers`), a template converter, a list
//! of input enums (`input_list`) or its own JS type (`map_field`). A struct
//! borrowing a trait object ([`has_dyn_borrows`]) gets `parts` and its
//! owners' `attach` instead of `to_upstream`.

use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use std::collections::BTreeMap;
use syn::{Fields, Item, Type};

use crate::Config;
use crate::emit::is_enum_input;
use crate::sources::{has_default, is_pub};
use crate::vocab::*;

pub struct Field {
    pub decl: TokenStream,   // the generated `pub name: Option<T>,`
    pub assign: TokenStream, // `if let Some(v) = ... { o.name = ... }`
}

pub fn field(
    ident: &syn::Ident,
    doc: &[TokenStream],
    jsty: TokenStream,
    assign: TokenStream,
) -> Field {
    Field {
        decl: quote! { #(#doc)* pub #ident: Option<#jsty>, },
        assign,
    }
}

/// `Config::index_bounded`, each suffix with the highest index its table
/// allows, read off the upstream `static` in `files`. A table that is gone
/// fails the build.
pub fn index_bounds(files: &[syn::File], config: &Config) -> Vec<(&'static str, u32)> {
    config
        .index_bounded
        .iter()
        .map(|(suffix, table)| {
            // N entries: the highest usable index is N - 1.
            let max = u32::try_from(static_array_len(files, table) - 1)
                .expect("an index-bounded table that fits u32");
            (*suffix, max)
        })
        .collect()
}

/// What [`option_object`] makes of an upstream option struct.
pub struct OptionObject {
    /// The `#[napi(object, object_to_js = false)]` struct and its
    /// `to_upstream`, named as upstream for [`namespaced`](crate::emit::namespaced) to prefix.
    pub code: TokenStream,
    /// Fields left out, with the reason: they keep the `Default` value.
    pub skipped: Vec<Skip>,
    /// The index-bound suffixes its fields matched, one per field.
    pub bounded: Vec<&'static str>,
}

/// The provider a listed class makes of an option field, with no
/// `Config::providers` entry: `Arc<T>` of a class held behind an `Arc`
/// (`Vocab::shared`), the `Arc` shared; `T` of a class held by value
/// (`Vocab::classes`), copied. Not a plain-data class: JS passes its
/// `<Name>Object` instead. The class by its upstream name, and the
/// expression of `v` giving the value.
fn derived_provider(ty: &Type, vocab: &Vocab) -> Option<(String, &'static str)> {
    let (by_value, of, provide) = match Shape::of(ty) {
        Shape::Arc(inner) => (false, inner, "v.__ref()?.clone()"),
        Shape::Path { .. } => (true, ty, "*v.__ref()?"),
        _ => return None,
    };
    let k = key(of)?;
    let name = bare(&k);
    let provides = if by_value {
        vocab.classes.contains(name) && !vocab.plain.contains(name)
    } else {
        vocab.shared.contains(name)
    };
    provides.then(|| (name.to_string(), provide))
}

/// An upstream option struct with `Default`, as an input-only plain object
/// of the namespaced surface (ADR 0001, "Option structs are plain objects").
///
/// Every field is optional. `to_upstream(&self) -> Result<Upstream, String>` starts
/// from `Default::default()` and overrides only what JS provided, so a field
/// left out keeps upstream's default, whatever it is. A field maps by its
/// type (numbers, strings, enums...), or through `Config::providers` (a class
/// instance supplies it) or `Config::converters` (a template function
/// converts it); one with none of these is left out and keeps its default.
///
/// A field borrowing a trait object (`&'a dyn Trait`, [`dyn_trait`]) is
/// supplied by its providers' `Arc<dyn Trait>`, which the upstream value
/// cannot hold: the struct then gets `parts(&self) -> Result<(Upstream<'static>,
/// <Name>Owners), String>`, the value with every other field set and the
/// `Arc`s apart, and `<Name>Owners::attach(o)` lends them to `o`. Both are
/// owned, so an async twin builds them on the main thread and attaches on
/// the worker. Panics on a struct with both such a field and a list one.
///
/// `None` when the struct has no `Default`, or a type parameter: a struct
/// without `Default` becomes a class with a constructor instead (ADR 0001),
/// which this does not emit. Lifetime parameters become `'static`.
pub fn option_object(
    files: &[syn::File],
    ty: &str,
    vocab: &Vocab,
    modules: &BTreeMap<String, String>,
    root: &TokenStream,
    bounds: &[(&'static str, u32)],
) -> Option<OptionObject> {
    // A listed struct that is gone is upstream moving, not a struct without
    // `Default`: loud, like `struct_fields`.
    let st = files
        .iter()
        .flat_map(|f| &f.items)
        .find_map(|i| match i {
            Item::Struct(s) if s.ident == ty && is_pub(&s.vis) => Some(s),
            _ => None,
        })
        .unwrap_or_else(|| panic!("upstream: option object `pub struct {ty}` not found"));
    if !has_default(files, ty) || st.generics.type_params().next().is_some() {
        return None;
    }
    // A field borrowing a list JS passes (`&'a [Family<'a>]`) ties the
    // upstream value to the lists it points into: `'s`, not `'static`.
    let lists = has_input_lists(files, ty);
    assert!(
        !(lists && has_dyn_borrows(files, ty)),
        "option object {ty}: a field borrows lists JS passes and another a trait object; \
         one value cannot both borrow its own lists and be built apart from its owners"
    );
    let life = if lists { quote!('s) } else { quote!('static) };
    let lifetimes = st.generics.lifetimes().map(|_| life.clone());
    let path = upstream_path(ty, modules, root);
    let upstream = quote!(#path<#(#lifetimes),*>);
    // What `attach` lends the trait objects for.
    let lifetimes_s = st.generics.lifetimes().map(|_| quote!('s));
    let upstream_s = quote!(#path<#(#lifetimes_s),*>);
    let (mut list_tys, mut list_inits) = (Vec::new(), Vec::new());
    let name = format_ident!("{ty}");
    let struct_doc = docs(&st.attrs);

    let mut decls = Vec::new();
    // What JS spells each field: the only keys `napi_support::Keys` lets through.
    let mut keys: Vec<String> = Vec::new();
    let mut assigns = Vec::new();
    let mut skipped = Vec::new();
    let mut bounded = Vec::new();
    // A provided field holds the instance for the call: `ClassInstance`
    // borrows it from the JS object, and that needs a lifetime.
    let mut borrows = false;
    // The `&'a dyn Trait` fields (`has_dyn_borrows`): each owner's field
    // and how `parts` fills it, and how `attach` lends it.
    let (mut owners, mut owner_inits, mut owner_names, mut attaches) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let Fields::Named(named) = &st.fields else {
        return None;
    };
    for f in &named.named {
        if !is_pub(&f.vis) {
            continue;
        }
        let ident = f.ident.clone().unwrap();
        let name = ident.to_string();
        let fty = ty_str(&f.ty);
        let doc = docs(&f.attrs);
        // Supplied by a class instance: every provider `Config::providers`
        // lists, then those derived from the listed classes. An entry with
        // no `class` only adds its doc. A field borrowing a trait object
        // (`&'a dyn Trait`) is keyed by the trait's name, and each provider
        // yields the `Arc<dyn Trait>` it lends the upstream value.
        let dyn_tr = dyn_trait(&f.ty);
        let key = dyn_tr.clone().unwrap_or_else(|| fty.clone());
        let listed: Vec<&crate::Provider> = vocab
            .config
            .providers
            .iter()
            .filter(|p| p.ty == key)
            .collect();
        for p in &listed {
            crate::used::mark("Config::providers", p.ty);
        }
        let mut found: Vec<(String, &'static str)> = listed
            .iter()
            .filter(|p| !p.class.is_empty())
            .map(|p| (p.class.to_string(), p.provide))
            .collect();
        let derived: Vec<(String, &'static str)> = match &dyn_tr {
            Some(t) => vocab
                .dyn_providers
                .get(t)
                .into_iter()
                .flatten()
                .map(|c| (c.clone(), "v.__ref()?.clone()"))
                .collect(),
            None => derived_provider(&f.ty, vocab).into_iter().collect(),
        };
        for d in derived {
            if !found.iter().any(|(c, _)| *c == d.0) {
                found.push(d);
            }
        }
        if found.is_empty()
            && let Some(p) = listed.first()
        {
            panic!(
                "Config::providers: `{}` names no class, and no listed class provides it",
                p.ty
            );
        }
        if !found.is_empty() {
            let extra: Vec<TokenStream> = listed
                .iter()
                .filter(|p| !p.doc.is_empty())
                .flat_map(|p| {
                    std::iter::once(String::new()).chain(p.doc.lines().map(|l| format!(" {l}")))
                })
                .map(|l| quote!(#[doc = #l]))
                .collect();
            let arms: Vec<(Ident, syn::Expr)> = found
                .iter()
                .map(|(class, provide)| {
                    let provide: syn::Expr =
                        syn::parse_str(provide).expect("a Config::providers expression");
                    (format_ident!("{class}"), provide)
                })
                .collect();
            borrows = true;
            let tr = dyn_tr.as_deref().map(|t| upstream_path(t, modules, root));
            let (jsty, value) = provided(&arms, tr.as_ref());
            decls.push(quote! { #(#doc)* #(#extra)* pub #ident: Option<#jsty>, });
            keys.push(lower_camel(&name));
            match (&tr, &arms[..]) {
                (Some(tr), _) => {
                    owners.push(quote! { #ident: Option<std::sync::Arc<dyn #tr>>, });
                    owner_inits.push(quote! {
                        let mut #ident = None;
                        if let Some(v) = &self.#ident { #ident = Some(#value); }
                    });
                    owner_names.push(ident.clone());
                    attaches.push(quote! { if let Some(v) = &self.#ident { o.#ident = &**v; } });
                }
                (None, [(_, provide)]) => assigns.push(
                    quote! { if let Some(v) = &self.#ident { let v = &**v; o.#ident = #provide; } },
                ),
                (None, _) => {
                    assigns.push(quote! { if let Some(v) = &self.#ident { o.#ident = #value; } })
                }
            }
            continue;
        }
        if let Some(c) = vocab.config.converters.iter().find(|c| c.ty == fty) {
            crate::used::mark("Config::converters", c.ty);
            let js: syn::Type = syn::parse_str(c.js).expect("a Config::converters type");
            let convert = format_ident!("{}", c.convert);
            let (ts, label) = (c.ts, lower_camel(&name));
            decls.push(quote! { #(#doc)* #[napi(ts_type = #ts)] pub #ident: Option<#js>, });
            keys.push(lower_camel(&name));
            assigns.push(
                quote! { if let Some(v) = &self.#ident { o.#ident = #convert(v, #label)?; } },
            );
            continue;
        }
        if let Some(e) = input_list(files, &f.ty) {
            let input = format_ident!("{}", e.ident);
            let lt = e.generics.lifetimes().map(|_| quote!('s));
            let up = upstream_path(&e.ident.to_string(), modules, root);
            let k = syn::Index::from(list_tys.len());
            decls.push(quote! { #(#doc)* pub #ident: Option<Vec<#input>>, });
            keys.push(lower_camel(&name));
            list_tys.push(quote!(Option<Vec<#up<#(#lt),*>>>));
            list_inits.push(quote! {
                self.#ident
                    .as_ref()
                    .map(|v| v.iter().map(#input::to_upstream).collect::<Result<Vec<_>, String>>())
                    .transpose()?
            });
            assigns.push(quote! { if let Some(v) = &lists.#k { o.#ident = v.as_slice(); } });
            continue;
        }
        match map_field(f, vocab, bounds, &mut bounded) {
            Some(m) => {
                decls.push(m.decl);
                keys.push(lower_camel(&name));
                assigns.push(m.assign);
            }
            None => skipped.push(Skip::new(&name, Some(&f.ty), Reason::Unprovided)),
        }
    }
    let (generics, anon) = if borrows {
        (quote!(<'a>), quote!(<'_>))
    } else {
        (TokenStream::new(), TokenStream::new())
    };
    let to_upstream = if !owner_names.is_empty() {
        let owners_id = format_ident!("{ty}Owners");
        let owners_doc = format!(
            " What a `{ty}` borrows as trait objects, owned: `parts` makes it, `attach` lends it."
        );
        quote! {
            #[doc = #owners_doc]
            pub struct #owners_id {
                #(#owners)*
            }

            impl #name #anon {
                #[doc = " The upstream value: `Default`, with what JS provided on top, but for"]
                #[doc = " the trait objects it borrows, which come apart, owned: `Send` when"]
                #[doc = " each trait is, so both can cross to a worker thread."]
                fn parts(&self) -> Result<(#upstream, #owners_id), String> {
                    let mut o = <#upstream>::default();
                    #(#assigns)*
                    #(#owner_inits)*
                    Ok((o, #owners_id { #(#owner_names,)* }))
                }
            }

            impl #owners_id {
                #[doc = " `o` borrowing the trait objects held here."]
                fn attach<'s>(&'s self, mut o: #upstream_s) -> #upstream_s {
                    #(#attaches)*
                    o
                }
            }
        }
    } else if lists {
        quote! {
            impl #name #anon {
                #[doc = " The lists the upstream value borrows, converted from JS's."]
                fn lists<'s>(&'s self) -> Result<(#(#list_tys,)*), String> {
                    Ok((#(#list_inits,)*))
                }

                #[doc = " The upstream value: `Default`, with what JS provided on top,"]
                #[doc = " borrowing `lists`."]
                fn to_upstream<'s>(&'s self, lists: &'s (#(#list_tys,)*)) -> Result<#upstream, String> {
                    let mut o = <#upstream>::default();
                    #(#assigns)*
                    Ok(o)
                }
            }
        }
    } else {
        quote! {
            impl #name #anon {
                #[doc = " The upstream value: `Default`, with what JS provided on top."]
                fn to_upstream(&self) -> Result<#upstream, String> {
                    let mut o = <#upstream>::default();
                    #(#assigns)*
                    Ok(o)
                }
            }
        }
    };
    // The keys JS may pass (`napi_support::Strict`): napi ignores any other,
    // so a misspelt key, or one a field had before upstream moved it, would
    // set nothing in silence. `Config::former_keys` says where the moved
    // ones went.
    let js_name = match vocab
        .config
        .namespace_of(&root.to_string().replace(' ', ""))
    {
        Some(ns) => format!("{ns}.{ty}"),
        None => ty.to_string(),
    };
    let former: Vec<TokenStream> = vocab
        .config
        .former_keys
        .iter()
        .filter(|(t, _, _)| *t == ty)
        .map(|(_, key, advice)| {
            assert!(
                !keys.iter().any(|k| k == key),
                "Config::former_keys: {ty}.{key} is still a key of the option object"
            );
            crate::used::mark("Config::former_keys", &format!("{ty}.{key}"));
            quote!((#key, #advice))
        })
        .collect();
    let code = quote! {
        #(#struct_doc)*
        #[doc = ""]
        #[doc = " Every field is optional: one left out keeps the `Default` value."]
        #[napi(object, object_to_js = false)]
        #[derive(Default)]
        pub struct #name #generics {
            #(#decls)*
        }

        #to_upstream

        impl napi_support::Keys for #name #anon {
            const NAME: &'static str = #js_name;
            const KEYS: &'static [&'static str] = &[#(#keys),*];
            const FORMER: &'static [(&'static str, &'static str)] = &[#(#former),*];
        }
    };
    Some(OptionObject {
        code,
        skipped,
        bounded,
    })
}

/// One option field, or `None` when its type has no JS form here. Every
/// field becomes optional so JS can pass a partial object, and is written
/// back only when JS provided it.
fn map_field(
    f: &syn::Field,
    vocab: &Vocab,
    bounds: &[(&'static str, u32)],
    clamped: &mut Vec<&'static str>,
) -> Option<Field> {
    let ident = f.ident.clone()?;
    let name = ident.to_string();
    let doc = docs(&f.attrs);
    match vocab.classify(&f.ty) {
            Some(Js::F32) => Some(field(
                &ident,
                &doc,
                quote!(f64),
                quote! { if let Some(v) = self.#ident { o.#ident = to_f32(v); } },
            )),
            Some(Js::F64) => Some(field(
                &ident,
                &doc,
                quote!(f64),
                quote! { if let Some(v) = self.#ident { o.#ident = v; } },
            )),
            Some(Js::U8) => {
                // A number that is not a u8 throws, as a u8 argument does. A
                // `Config::index_bounded` field indexes an upstream table
                // without a bounds check, so it takes any u32 and clamps it
                // to that table's last index rather than panicking upstream;
                // a negative or fractional one still throws.
                //
                // The suffix is how the field is recognised, and a rename
                // upstream would silently drop the clamp. The caller collects
                // what this matched and fails the build when a suffix matches
                // nothing.
                let label = lower_camel(&name);
                let set = match bounds.iter().find(|(suffix, _)| name.ends_with(suffix)) {
                    Some((suffix, max)) => {
                        clamped.push(*suffix);
                        quote! {
                            u8::try_from(napi_support::int::<u32>(#label, v)?.min(#max)).unwrap_or(u8::MAX)
                        }
                    }
                    None => quote!(napi_support::int::<u8>(#label, v)?),
                };
                Some(field(
                    &ident,
                    &doc,
                    quote!(f64),
                    quote! { if let Some(v) = self.#ident { o.#ident = #set; } },
                ))
            }
            Some(Js::U32) => {
                let label = lower_camel(&name);
                Some(field(
                    &ident,
                    &doc,
                    quote!(f64),
                    quote! { if let Some(v) = self.#ident { o.#ident = napi_support::int::<u32>(#label, v)?; } },
                ))
            }
            Some(Js::Bool) => Some(field(
                &ident,
                &doc,
                quote!(bool),
                quote! { if let Some(v) = self.#ident { o.#ident = v; } },
            )),
            Some(Js::Str) => Some(field(
                &ident,
                &doc,
                quote!(String),
                quote! { if let Some(v) = &self.#ident { o.#ident = v.clone(); } },
            )),
            Some(Js::OptStr) => Some(field(
                &ident,
                &doc,
                quote!(String),
                quote! { if let Some(v) = &self.#ident { o.#ident = Some(v.clone()); } },
            )),
            Some(Js::OptPath) => Some(field(
                &ident,
                &doc,
                quote!(String),
                quote! { if let Some(v) = &self.#ident { o.#ident = Some(std::path::PathBuf::from(v)); } },
            )),
            Some(Js::StrList) => Some(field(
                &ident,
                &doc,
                quote!(Vec<String>),
                quote! { if let Some(v) = &self.#ident { o.#ident = v.clone(); } },
            )),
            Some(Js::Enum) => {
                // The JS name, after `Config::enum_renames`, as every other site spells it.
                let e = enum_ident(&key(vocab.resolve(&f.ty)).expect("an enum is named by a path"));
                Some(field(
                    &ident,
                    &doc,
                    quote!(#e),
                    quote! { if let Some(v) = self.#ident { o.#ident = v.into(); } },
                ))
            }
            // `Weight(pub u16)`: a number, refused when it does not fit.
            Some(Js::IntNewtype(_)) => {
                let label = lower_camel(&name);
                Some(field(
                    &ident,
                    &doc,
                    quote!(f64),
                    quote! { if let Some(v) = self.#ident { o.#ident.0 = napi_support::int(#label, v)?; } },
                ))
            }
            // A class instance is a `Config::providers` entry, checked before
            // this; nested objects belong on methods, not in a flat config
            // object.
            Some(Js::Bytes)
            | Some(Js::Path)
            | Some(Js::Count)
            | Some(Js::TryUnit)
            | Some(Js::Class(_))
            | Some(Js::OptClass(_))
            | Some(Js::TupleList(_))
            // Unreached by any upstream option field today.
            | Some(Js::Scalar)
            // Read-only: a union describes what a document holds, never what a
            // render option sets.
            | Some(Js::U16)
            | Some(Js::I32)
            | Some(Js::I16)
            | Some(Js::PayloadEnum(_))
            | Some(Js::PayloadEnumList(_))
            | Some(Js::Iterated(..))
            | Some(Js::Tag4)
            | Some(Js::F32List)
            | Some(Js::F64List)
            | Some(Js::Handle(_))
            | Some(Js::HandleList(_))
            | Some(Js::Object(_))
            | Some(Js::ObjectList(_))
            | Some(Js::Value(_))
            | Some(Js::Owned(_))
            | Some(Js::OptOwned(_))
            | Some(Js::ValueList(_))
            | Some(Js::OptObject(_))
            | Some(Js::OptValue(_))
            | None => None,
    }
}

/// The input enum a field `&'a [E<'a>]` lists, when `E` is one
/// ([`is_enum_input`]).
pub(crate) fn input_list<'f>(files: &'f [syn::File], ty: &syn::Type) -> Option<&'f syn::ItemEnum> {
    let Shape::Ref {
        mutable: false,
        inner,
        ..
    } = Shape::of(ty)
    else {
        return None;
    };
    let Shape::Slice(elem) = Shape::of(inner) else {
        return None;
    };
    let name = Shape::of(elem).last()?.to_string();
    crate::sources::find_enum(files, &name).filter(|e| is_enum_input(e))
}

/// Whether option object `ty` has a field listing input enums: its
/// `to_upstream` then borrows what its `lists` converted.
pub fn has_input_lists(files: &[syn::File], ty: &str) -> bool {
    files.iter().flat_map(|f| &f.items).any(|i| match i {
        Item::Struct(st) if st.ident == ty && is_pub(&st.vis) => st
            .fields
            .iter()
            .any(|f| is_pub(&f.vis) && input_list(files, &f.ty).is_some()),
        _ => false,
    })
}

/// The trait a field borrows as a trait object, `&'a dyn Trait` (or
/// `&'a (dyn Trait + 'a)`), by its last segment: what `Config::providers`
/// keys such a field by. `Send`, `Sync` and lifetimes are not the trait.
pub(crate) fn dyn_trait(ty: &Type) -> Option<String> {
    let Type::Reference(r) = ty else {
        return None;
    };
    if r.mutability.is_some() {
        return None;
    }
    let mut elem = &*r.elem;
    while let Type::Paren(p) = elem {
        elem = &p.elem;
    }
    let Type::TraitObject(t) = elem else {
        return None;
    };
    t.bounds.iter().find_map(|b| match b {
        syn::TypeParamBound::Trait(t) => t
            .path
            .segments
            .last()
            .map(|s| s.ident.to_string())
            .filter(|n| n != "Send" && n != "Sync"),
        _ => None,
    })
}

/// Whether option object `ty` has a public field borrowing a trait object
/// ([`dyn_trait`]): its upstream value then comes in [`option_object`]'s
/// `parts`, the owners apart, and `attach` puts them back together.
pub fn has_dyn_borrows(files: &[syn::File], ty: &str) -> bool {
    dyn_traits(files, ty).next().is_some()
}

/// The traits option object `ty`'s public fields borrow as trait objects.
pub(crate) fn dyn_traits<'f>(
    files: &'f [syn::File],
    ty: &'f str,
) -> impl Iterator<Item = String> + 'f {
    files
        .iter()
        .flat_map(|f| &f.items)
        .filter_map(move |i| match i {
            Item::Struct(st) if st.ident == ty && is_pub(&st.vis) => Some(st),
            _ => None,
        })
        .flat_map(|st| &st.fields)
        .filter(|f| is_pub(&f.vis))
        .filter_map(|f| dyn_trait(&f.ty))
}

/// Whether trait `name`, defined in `files`, has `Send` and `Sync` among its
/// supertraits: a trait object of it may then cross to a worker thread.
/// `false` for a trait not found there.
pub(crate) fn send_sync(files: &[syn::File], name: &str) -> bool {
    files.iter().flat_map(|f| &f.items).any(|i| match i {
        Item::Trait(t) if t.ident == name => ["Send", "Sync"].iter().all(|want| {
            t.supertraits.iter().any(|b| {
                matches!(b, syn::TypeParamBound::Trait(t)
                    if t.path.segments.last().is_some_and(|s| s.ident == want))
            })
        }),
        _ => false,
    })
}

/// A provided field's JS type and the expression of `v` (a `&` to what JS
/// passed) giving its value: one class's `ClassInstance`, or napi's
/// `Either` of several (`A | B` in TypeScript), matched. For a trait object
/// (`dyn_tr`, the trait's path), each provider's value is coerced to the
/// `Arc<dyn Trait>` the owners hold.
fn provided(
    arms: &[(Ident, syn::Expr)],
    dyn_tr: Option<&TokenStream>,
) -> (TokenStream, TokenStream) {
    let value = |provide: &syn::Expr| match dyn_tr {
        Some(tr) => quote!({ let v = &**v; let __p: std::sync::Arc<dyn #tr> = #provide; __p }),
        None => quote!({ let v = &**v; #provide }),
    };
    if let [(class, provide)] = arms {
        return (quote!(ClassInstance<'a, #class>), value(provide));
    }
    assert!(
        arms.len() <= 26,
        "an option field with more providers than napi's `Either26`"
    );
    let either = match arms.len() {
        2 => format_ident!("Either"),
        n => format_ident!("Either{n}"),
    };
    let classes = arms.iter().map(|(c, _)| c);
    let matched = arms.iter().enumerate().map(|(i, (_, provide))| {
        let variant = format_ident!("{}", char::from(b'A' + i as u8));
        let value = value(provide);
        quote!(#either::#variant(v) => #value,)
    });
    (
        quote!(#either<#(ClassInstance<'a, #classes>),*>),
        quote!(match v { #(#matched)* }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "
        pub trait Speller: Send + Sync {}
        pub trait Loose {}
        pub struct Lookup<'a> {
            pub speller: &'a dyn Speller,
            pub min_len: u32,
        }
        impl Default for Lookup<'_> { fn default() -> Self { todo!() } }
        pub enum Tag<'a> { Named(&'a str), Any }
        pub struct Both<'a> {
            pub speller: &'a dyn Speller,
            pub tags: &'a [Tag<'a>],
        }
        impl Default for Both<'_> { fn default() -> Self { todo!() } }
        #[derive(Default)] pub struct Plain { pub n: u32 }
    ";

    fn files() -> Vec<syn::File> {
        vec![syn::parse_str(FIXTURE).unwrap()]
    }

    /// `Upper` and `Dictionary` implement `Speller` (`Vocab::dyn_providers`),
    /// beside whatever `config` lists.
    fn vocab(config: Config) -> Vocab {
        Vocab {
            dyn_providers: BTreeMap::from([(
                "Speller".to_string(),
                vec!["Upper".to_string(), "Dictionary".to_string()],
            )]),
            config,
            ..Vocab::default()
        }
    }

    fn emit(ty: &str, vocab: &Vocab) -> String {
        let files = files();
        let code = option_object(&files, ty, vocab, &BTreeMap::new(), &quote!(toy), &[])
            .expect("an option object")
            .code;
        flat(code)
    }

    /// `ts` with no whitespace (which `quote` puts between `>` and `>` or
    /// not) and no comma after a block or before a closing one (which
    /// rustfmt drops from the expected tokens, written in `quote!`).
    fn flat(ts: TokenStream) -> String {
        let s: String = ts.to_string().split_whitespace().collect();
        s.replace("},", "}").replace(",}", "}").replace(",)", ")")
    }

    #[test]
    fn a_trait_object_field_is_read_by_its_trait() {
        for (ty, want) in [
            ("&'a dyn Speller", Some("Speller")),
            ("&'a (dyn Speller + 'a)", Some("Speller")),
            ("&'a dyn toy::Speller", Some("Speller")),
            ("&'a (dyn Send + Speller)", Some("Speller")),
            ("&'a mut dyn Speller", None),
            ("Box<dyn Speller>", None),
            ("&'a Speller", None),
        ] {
            let ty: Type = syn::parse_str(ty).unwrap();
            assert_eq!(dyn_trait(&ty).as_deref(), want, "{}", quote!(#ty));
        }
        let files = files();
        assert!(has_dyn_borrows(&files, "Lookup"));
        assert!(!has_dyn_borrows(&files, "Plain"));
        assert!(send_sync(&files, "Speller"));
        assert!(!send_sync(&files, "Loose"));
        assert!(!send_sync(&files, "Missing"));
    }

    /// A `&'a dyn Trait` field: the upstream value comes apart from the
    /// `Arc<dyn Trait>` owners (`parts`), which lend it back (`attach`);
    /// every other field is set as `to_upstream` sets it. Two providers are
    /// napi's `Either`, matched.
    #[test]
    fn a_trait_object_field_comes_apart_from_its_owners() {
        let code = emit("Lookup", &vocab(Config::EMPTY));
        let want = [
            quote!(pub speller: Option<Either<ClassInstance<'a, Upper>, ClassInstance<'a, Dictionary>>>,),
            quote!(
                pub struct LookupOwners {
                    speller: Option<std::sync::Arc<dyn toy::Speller>>,
                }
            ),
            quote!(
                fn parts(&self) -> Result<(toy::Lookup<'static>, LookupOwners), String> {
                    let mut o = <toy::Lookup<'static>>::default();
                    if let Some(v) = self.min_len {
                        o.min_len = napi_support::int::<u32>("minLen", v)?;
                    }
                    let mut speller = None;
                    if let Some(v) = &self.speller {
                        speller = Some(match v {
                            Either::A(v) => {
                                let v = &**v;
                                let __p: std::sync::Arc<dyn toy::Speller> = v.__ref()?.clone();
                                __p
                            }
                            Either::B(v) => {
                                let v = &**v;
                                let __p: std::sync::Arc<dyn toy::Speller> = v.__ref()?.clone();
                                __p
                            }
                        });
                    }
                    Ok((o, LookupOwners { speller }))
                }
            ),
            quote!(
                fn attach<'s>(&'s self, mut o: toy::Lookup<'s>) -> toy::Lookup<'s> {
                    if let Some(v) = &self.speller {
                        o.speller = &**v;
                    }
                    o
                }
            ),
        ];
        for w in want {
            assert!(code.contains(&flat(w.clone())), "missing {w}\nin {code}");
        }
        assert!(!code.contains("to_upstream"), "{code}");
    }

    /// A listed provider comes first, the derived ones after it: three is
    /// `Either3`. One alone is its `ClassInstance`.
    #[test]
    fn a_listed_provider_joins_the_derived_ones() {
        let config = Config {
            providers: &[crate::Provider {
                ty: "Speller",
                class: "HandQuiet",
                provide: "v.speller()?",
                doc: "",
            }],
            ..Config::EMPTY
        };
        let code = emit("Lookup", &vocab(config));
        let field = quote!(pub speller: Option<Either3<ClassInstance<'a, HandQuiet>, ClassInstance<'a, Upper>, ClassInstance<'a, Dictionary>>>,);
        assert!(code.contains(&flat(field)), "{code}");
        let arm = quote!(Either3::A(v) => { let v = &**v; let __p: std::sync::Arc<dyn toy::Speller> = v.speller()?; __p });
        assert!(code.contains(&flat(arm)), "{code}");

        let one = Vocab {
            dyn_providers: BTreeMap::from([("Speller".to_string(), vec!["Upper".to_string()])]),
            ..Vocab::default()
        };
        let code = emit("Lookup", &one);
        let field = quote!(pub speller: Option<ClassInstance<'a, Upper>>,);
        assert!(code.contains(&flat(field)), "{code}");
    }

    #[test]
    #[should_panic(
        expected = "option object Both: a field borrows lists JS passes and another a trait object"
    )]
    fn lists_and_a_trait_object_in_one_struct_fail() {
        emit("Both", &vocab(Config::EMPTY));
    }
    /// Every option object lists its keys as JS spells them, for
    /// `napi_support::Strict` to refuse any other; `Config::former_keys`
    /// adds the advice for the ones it used to have. Its JS name is the
    /// namespace's.
    #[test]
    fn an_option_object_lists_its_keys_and_former_ones() {
        let config = Config {
            crates: &[crate::Crate {
                pkgs: &["toy"],
                root: "toy",
                ns: "toy",
                ..crate::Crate::EMPTY
            }],
            former_keys: &[("Lookup", "minLength", "renamed `minLen`")],
            ..Config::EMPTY
        };
        let code = emit("Lookup", &vocab(config));
        let want = quote! {
            impl napi_support::Keys for Lookup<'_> {
                const NAME: &'static str = "toy.Lookup";
                const KEYS: &'static [&'static str] = &["speller", "minLen"];
                const FORMER: &'static [(&'static str, &'static str)] =
                    &[("minLength", "renamed `minLen`")];
            }
        };
        assert!(
            code.contains(&flat(want.clone())),
            "missing {want}\nin {code}"
        );
        // No namespace, no former key: the bare name, an empty list.
        let code = emit("Plain", &vocab(Config::EMPTY));
        let want = quote! {
            impl napi_support::Keys for Plain {
                const NAME: &'static str = "Plain";
                const KEYS: &'static [&'static str] = &["n"];
                const FORMER: &'static [(&'static str, &'static str)] = &[];
            }
        };
        assert!(
            code.contains(&flat(want.clone())),
            "missing {want}\nin {code}"
        );
    }

    #[test]
    #[should_panic(
        expected = "Config::former_keys: Lookup.minLen is still a key of the option object"
    )]
    fn a_former_key_the_object_still_has_fails() {
        let config = Config {
            former_keys: &[("Lookup", "minLen", "gone")],
            ..Config::EMPTY
        };
        emit("Lookup", &vocab(config));
    }
}
