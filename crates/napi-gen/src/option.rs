//! Option objects: upstream option structs as input-only plain objects
//! (`Config::option_objects`, ADR 0001, "Option structs are plain objects").
//!
//! Phase 3, beside `emit`: [`option_object`] turns one struct into its
//! `#[napi(object)]` and `to_upstream`, a field supplied by a class instance
//! (`derived_provider`, `Config::providers`), a template converter, a list
//! of input enums (`input_list`) or its own JS type (`map_field`).

use proc_macro2::TokenStream;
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
    let life = if lists { quote!('s) } else { quote!('static) };
    let lifetimes = st.generics.lifetimes().map(|_| life.clone());
    let upstream = upstream_path(ty, modules, root);
    let upstream = quote!(#upstream<#(#lifetimes),*>);
    let (mut list_tys, mut list_inits) = (Vec::new(), Vec::new());
    let name = format_ident!("{ty}");
    let struct_doc = docs(&st.attrs);

    let mut decls = Vec::new();
    let mut assigns = Vec::new();
    let mut skipped = Vec::new();
    let mut bounded = Vec::new();
    // A provided field holds the instance for the call: `ClassInstance`
    // borrows it from the JS object, and that needs a lifetime.
    let mut borrows = false;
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
        // Supplied by a class instance: a provider `Config::providers`
        // lists, or one derived from the listed classes. An entry with no
        // `class` only adds its doc to the derived one.
        let listed = vocab.config.providers.iter().find(|p| p.ty == fty);
        if let Some(p) = listed {
            crate::used::mark("Config::providers", p.ty);
        }
        let provider = match listed {
            Some(p) if !p.class.is_empty() => Some((p.class.to_string(), p.provide)),
            Some(p) => Some(derived_provider(&f.ty, vocab).unwrap_or_else(|| {
                panic!(
                    "Config::providers: `{}` names no class, and no listed class provides it",
                    p.ty
                )
            })),
            None => derived_provider(&f.ty, vocab),
        };
        if let Some((class, provide)) = provider {
            let doc_extra = listed.map_or("", |p| p.doc);
            let class = format_ident!("{class}");
            let provide: syn::Expr =
                syn::parse_str(provide).expect("a Config::providers expression");
            borrows = true;
            let extra: Vec<TokenStream> = if doc_extra.is_empty() {
                Vec::new()
            } else {
                std::iter::once(String::new())
                    .chain(doc_extra.lines().map(|l| format!(" {l}")))
                    .map(|l| quote!(#[doc = #l]))
                    .collect()
            };
            decls.push(
                quote! { #(#doc)* #(#extra)* pub #ident: Option<ClassInstance<'a, #class>>, },
            );
            assigns.push(
                quote! { if let Some(v) = &self.#ident { let v = &**v; o.#ident = #provide; } },
            );
            continue;
        }
        if let Some(c) = vocab.config.converters.iter().find(|c| c.ty == fty) {
            crate::used::mark("Config::converters", c.ty);
            let js: syn::Type = syn::parse_str(c.js).expect("a Config::converters type");
            let convert = format_ident!("{}", c.convert);
            let (ts, label) = (c.ts, lower_camel(&name));
            decls.push(quote! { #(#doc)* #[napi(ts_type = #ts)] pub #ident: Option<#js>, });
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
    let to_upstream = if lists {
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
