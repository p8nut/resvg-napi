//! What a Rust type means on the JavaScript side.
//!
//! Phase 2. Nothing here emits code -- it answers questions. What shape does
//! this type map to? Is it a newtype over `f32`? An alias? An `Arc`-held
//! definition with an `id()` to name it by? An enum whose variants carry
//! payloads?
//!
//! Recognition is by *shape* wherever it can be: a newtype is a type with a
//! `get(&self) -> f32` and no other argument, not a name on a list. The few
//! places that do name a type say why, and each is an API choice rather than a
//! description of upstream.

use convert_case::{Case, Casing};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::{BTreeMap, BTreeSet};
use syn::{Fields, ImplItem, Item, ReturnType, Type};

pub use crate::shape::{Shape, key, peel, peeled, unref};

use crate::Config;
use crate::sources::{is_pub, self_ident};

pub use crate::shape::ty_str;

/// What a Rust type becomes on the JS side.
///
/// Recognition of Rust types lives here, once. The field mapper and the method
/// mapper then each decide how to *emit* a given `Js` -- an assignment in one
/// case, a wrapper body in the other.
#[derive(Clone, PartialEq, Debug)]
pub enum Js {
    F32,
    // `f64`, which a JS number is.
    F64,
    U32,
    U8,
    Bool,
    Count,
    Str,
    OptStr,
    OptPath,
    // `PathBuf` / `&Path`: a string on the JS side, lossy where the OS
    // path is not UTF-8.
    Path,
    StrList,
    Bytes,
    TryUnit,
    Enum,
    // A listed class held by value (`Copy`), by its upstream name: what the
    // class's `__from` wraps. A plain-data one is its `<Name>Object` where a
    // class cannot go (an object field, a union's payload).
    Class(String),
    OptClass(String),
    // A listed class not held by value, whose upstream type is `Clone`: a
    // copy of the borrowed value, given to the class's `__from`; or, for a
    // projected class reached from a projection (the `Scene` an album
    // embeds, the `Layer` a frame draws), the value borrowed in place
    // (`Vocab::steps_into`). Never an object field: a class is not `Clone`.
    Owned(String),
    // `Option<&T>` of an `Owned` class that is not projected: a copy, or
    // `null`.
    OptOwned(String),
    // `Vec<(A, B)>` or `&[(A, B)]`: an `Array<[A, B]>`, each element mapped
    // as a union's payload is.
    TupleList(Vec<(Type, Js)>),
    // A newtype over f32 with a `get(&self) -> f32`, e.g. `Weight`.
    Scalar,
    // `Arc<T>`: shareable, so a wrapper class can own one.
    Handle(String),
    // `&[Arc<T>]`
    HandleList(String),
    // A plain data type: all of its members map, so it becomes #[napi(object)].
    Object(String),
    ObjectList(String),
    // A data type that maps only partially: read-only class, never rebuilt.
    Value(String),
    ValueList(String),
    OptObject(String),
    OptValue(String),
    // A tuple newtype over an integer, e.g. `Weight(pub u16)`.
    IntNewtype(String),
    // `&[f32]` / `Vec<f32>`, e.g. a dash pattern.
    F32List,
    // `&[f64]` / `Vec<f64>`, read as they are.
    F64List,
    // `i32`, which napi maps to a JS number directly. A turbulence seed.
    I32,
    // `i8` / `i16`, widened to i32 on the JS side.
    I16,
    // `u16`, widened to u32 on the JS side: a font weight, an axis count.
    U16,
    // `[u8; 4]`: an OpenType axis tag, four ASCII bytes -- `b"wght"`. A string
    // on the JS side, which is how every font tool spells it.
    Tag4,
    // `Config::iterated`: the list a method iterates, each item mapped as
    // its type is. (The item's type, the method.)
    Iterated(Box<Js>, String),
    // An upstream enum carrying payloads, emitted as a discriminated union.
    PayloadEnum(String),
    PayloadEnumList(String),
}

/// What one variant of a payload enum carries.
#[derive(Clone)]
pub enum Payload {
    /// `Identity` -- nothing but its discriminant.
    None,
    /// `Table(Vec<f32>)` -- one unnamed field, exposed as `value`.
    Value(Box<Type>),
    /// `Linear { slope: f32, intercept: f32 }` -- named fields, exposed under
    /// their own names, which is a better shape than wrapping them in `value`.
    Fields(Vec<(String, Type)>),
    /// `Line(Point, Point)` -- unnamed fields, exposed as `value`, an array
    /// of them: a tuple, as `Vec<(A, B)>` is one.
    Tuple(Vec<Type>),
}

impl Payload {
    /// Whether it carries bytes: the variant is then a read-only class, a
    /// getter being the one place a `Buffer` can go (`payload_enum_code`).
    pub fn carries_bytes(&self, vocab: &Vocab) -> bool {
        self.carried()
            .iter()
            .any(|t| matches!(vocab.classify(t), Some(Js::Bytes)))
    }

    /// The types it carries.
    pub fn carried(&self) -> Vec<&Type> {
        match self {
            Payload::None => Vec::new(),
            Payload::Value(t) => vec![&**t],
            Payload::Fields(f) => f.iter().map(|(_, t)| t).collect(),
            Payload::Tuple(ts) => ts.iter().collect(),
        }
    }
}

/// One upstream enum whose variants carry payloads. A crate may have dozens; a rule
/// cannot invent their JS shape, but it can apply one convention to all of
/// them, which is what this describes: a discriminated union, tagged `type`,
/// one struct per payload variant plus one shared struct for the unit ones.
///
/// Everything here is syntactic, so it is known before the object registry is:
/// the payload *types* are classified later, when the structs are emitted.
#[derive(Clone)]
pub struct PayloadEnum {
    /// Variant name and what it carries.
    pub variants: Vec<(String, Payload)>,
    /// The Rust path its crate is reached by, `toy` or a re-export such as
    /// `a::b`. Carried on the type because the emitter used to assume the
    /// first crate, which stops being true at the next one.
    pub root: String,
    /// The `#[cfg]`s of the variants that carry any: a variant upstream builds
    /// only under one of its features has its arm built under the same cfg
    /// (`cfg::of`), or the match names a variant that is not there.
    pub cfgs: BTreeMap<String, Vec<syn::Attribute>>,
    /// The docs of the variants, by `Variant`, and of their fields, by
    /// `Variant.field` (`Variant.0` for one unnamed field, JS's `value`):
    /// what each variant's object and its fields say. One upstream left
    /// undocumented has none.
    pub docs: BTreeMap<String, Vec<TokenStream>>,
}

impl PayloadEnum {
    /// Whether a variant carries a value its union's object can borrow from
    /// the enum (`Vocab::steps_into`): the union is then made from a
    /// projection of the enum, not a reference to it (`payload_enum_code`).
    pub fn projects(&self, vocab: &Vocab) -> bool {
        self.variants.iter().any(|(_, p)| match p {
            Payload::Value(ty) => vocab.classify(ty).is_some_and(|js| vocab.steps_into(&js)),
            _ => false,
        })
    }

    /// Whether a variant is emitted as a class (bytes, see `payload_enum_code`)
    /// or holds one (a class or handle carried alone). A class is not `Clone`,
    /// so no `#[napi(object)]` field can hold the union: its holder has to stay
    /// a read-only class.
    pub fn holds_class(&self, vocab: &Vocab) -> bool {
        self.variants.iter().any(|(_, p)| match p {
            Payload::Value(ty) => matches!(
                vocab.classify(ty),
                Some(Js::Bytes | Js::Owned(_) | Js::Value(_) | Js::Handle(_))
            ),
            Payload::Tuple(_) => p.carries_bytes(vocab),
            _ => false,
        })
    }

    /// `Kind` -> `KindBlend`, the struct for one payload variant.
    pub fn variant_ident(&self, enum_name: &str, variant: &str) -> proc_macro2::Ident {
        // `SVG` becomes `Svg`, because napi normalises a type name to PascalCase
        // on the way out and the union type here has to match what it wrote.
        // It aliases the original spelling back for classes -- `export type
        // ContentPNG = ContentPng` -- but not for objects, so `ContentSVG`
        // named a type that did not exist.
        let v = if variant.len() > 1
            && variant
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            variant.to_case(Case::Pascal)
        } else {
            variant.to_string()
        };
        format_ident!("{enum_name}{v}")
    }

    /// The struct the unit variants share, or None when there are none.
    pub fn unit_ident(&self, enum_name: &str) -> Option<proc_macro2::Ident> {
        self.variants
            .iter()
            .any(|(_, p)| matches!(p, Payload::None))
            .then(|| format_ident!("{enum_name}Plain"))
    }
}

impl PayloadEnum {
    /// The structs of the union, in declaration order, unit ones first.
    pub fn parts(&self, name: &str) -> Vec<proc_macro2::Ident> {
        let mut v: Vec<_> = self.unit_ident(name).into_iter().collect();
        v.extend(
            self.variants
                .iter()
                .filter(|(_, p)| !matches!(p, Payload::None))
                .map(|(n, _)| self.variant_ident(name, n)),
        );
        v
    }

    /// The union's type: the alias naming it (`crate::emit::union_alias`),
    /// or the bare struct when there is one.
    pub fn either_ty(&self, name: &str) -> TokenStream {
        let parts = self.parts(name);
        match parts.len() {
            1 => quote!(#(#parts)*),
            _ => {
                let a = crate::emit::alias_ident(name);
                quote!(#a)
            }
        }
    }

    /// `value` as the nth arm of the union: `Either::A(value)` /
    /// `Either17::C(value)`, or `value` itself when the union is one struct.
    pub fn either_arm(&self, name: &str, i: usize, value: TokenStream) -> TokenStream {
        let letter = format_ident!(
            "{}",
            char::from(b'A' + u8::try_from(i).expect("fewer than 26 letters"))
        );
        let n = self.parts(name).len();
        let e = if n == 2 {
            format_ident!("Either")
        } else {
            format_ident!("Either{n}")
        };
        if n == 1 {
            value
        } else {
            quote!(#e::#letter(#value))
        }
    }

    /// The first payload that stops the union being built, and why. Reported
    /// rather than silently dropped: an upstream upgrade adding a mappable payload
    /// should show up as a union appearing, not as a mystery.
    ///
    /// The generator's match is the authority on *how*; this answers
    /// *whether*, so a union that cannot be built whole is never classified in
    /// the first place and its member is reported unexposed instead.
    pub fn payload_blocker(&self, vocab: &Vocab) -> Option<String> {
        /// Whether one carried type can be a field of an `#[napi(object)]`.
        /// `sole` says the variant carries this and nothing else, which is the
        /// only shape `payload_enum_code` turns into a read-only class. A named
        /// field beside others has to be an object field, and bytes cannot be
        /// one.
        fn field_of(vocab: &Vocab, p: &Type, sole: bool) -> Result<(), String> {
            // An `Arc`-held definition carried alone: the variant is an
            // output-only object holding its handle class, as the toy's `Ink`
            // holds `Arc<Stamp>` (`payload_enum_code`). Only one with an
            // `id()`: that is a method its class surely has, so the class is
            // there to hold, and it is the kind of definition the document
            // names (`url(#id)`), shared by every element using it.
            if let Some(Js::Handle(t)) = vocab.classify(p) {
                return if !vocab.with_id.contains(&t) {
                    Err(format!(
                        "{t} has no id(), so no handle class is sure to exist"
                    ))
                } else if !sole {
                    Err(format!(
                        "{t} is a handle class, which can only be carried alone"
                    ))
                } else {
                    Ok(())
                };
            }
            // A payload that is itself a payload enum is its union, as an
            // object field (`Paint::Solid(Shade)`, the shade's union): one
            // level deep, so the check cannot recurse through `classify`
            // forever, and holding no class, which no object field can.
            if let Some(inner) = key(vocab.resolve(p)).and_then(|k| vocab.payload.get(&k)) {
                let deeper = inner
                    .variants
                    .iter()
                    .flat_map(|(_, q)| q.carried())
                    .any(|t| key(vocab.resolve(t)).is_some_and(|k| vocab.payload.contains_key(&k)));
                if deeper {
                    return Err("it is a payload enum carrying another".into());
                }
                return match vocab.classify(p) {
                    Some(Js::PayloadEnum(_)) if !inner.holds_class(vocab) => Ok(()),
                    Some(Js::PayloadEnum(_)) => Err("it is a payload enum holding a class".into()),
                    _ => Err(format!(
                        "it is a payload enum with no union ({})",
                        inner.payload_blocker(vocab).unwrap_or_default()
                    )),
                };
            }
            // A payload naming a public struct the registry dropped carries nothing
            // mappable: `alt::Frame` has one method, `root() -> &Layer`, and a
            // Layer is a handle question. The variant keeps its discriminant and
            // loses its value, because there is no value to give it.
            if vocab.classify(p).is_none()
                && key(p).is_some_and(|k| vocab.structs.contains(bare(&k)))
            {
                return Ok(());
            }
            if let Some(Js::Class(t)) = vocab.classify(p) {
                return if vocab.plain.contains(&t) {
                    Ok(())
                } else {
                    Err(format!("{t} is a class that is not plain data"))
                };
            }
            match vocab.classify(p) {
                Some(
                    Js::Str
                    | Js::F32
                    | Js::F64
                    | Js::U32
                    | Js::U8
                    | Js::U16
                    | Js::I32
                    | Js::I16
                    | Js::F32List
                    | Js::Count
                    | Js::F64List
                    | Js::Scalar
                    | Js::Bool
                    | Js::Enum
                    | Js::Path
                    | Js::Object(_),
                ) => Ok(()),
                // A class carried alone: the variant is an output-only
                // object holding it (`payload_enum_code`). Beside other
                // fields it would be an object field, which napi requires to
                // be Clone and a class is not.
                Some(Js::Value(_) | Js::Owned(_)) if sole => Ok(()),
                Some(Js::Value(t) | Js::Owned(t)) => {
                    Err(format!("{t} is a class, which can only be carried alone"))
                }
                // Bytes cannot be an object *field* -- neither `Buffer` nor
                // `Uint8Array` is `Clone`, and napi requires that of every
                // field. They can be a getter, so the variant carrying them is
                // emitted as a read-only class instead. See
                // `payload_enum_code`.
                //
                // Bytes alone become a read-only class with a getter. Bytes
                // beside other named fields have nowhere to go, and saying
                // otherwise here left `classify` committed to a union that
                // `payload_enum_code` then refused to emit: a dangling
                // `*_to_js` call and a crate that does not compile, with the
                // report line explaining why never printed because `napi build`
                // failed first.
                Some(Js::Bytes) if sole => Ok(()),
                Some(Js::Bytes) => Err(
                    "being bytes, it can only be carried alone: a variant with named fields \
                     is an object, and napi requires Clone of every field"
                        .into(),
                ),
                other => Err(format!("it maps to {other:?}")),
            }
        }

        self.variants.iter().find_map(|(n, p)| {
            let carried: Vec<(Option<&str>, &Type)> = match p {
                Payload::Fields(f) => f.iter().map(|(k, t)| (Some(k.as_str()), t)).collect(),
                p => p.carried().into_iter().map(|t| (None, t)).collect(),
            };
            // A tuple holding bytes is one getter too (`value`), so a class
            // may sit beside them. One without bytes is an object, whose
            // fields napi requires to be Clone.
            let sole = match p {
                Payload::Value(_) => true,
                Payload::Tuple(_) => p.carries_bytes(vocab),
                _ => false,
            };
            carried.into_iter().find_map(|(field, t)| {
                field_of(vocab, t, sole).err().map(|why| {
                    let t = ty_str(t);
                    match field {
                        Some(f) => format!("{n}.{f} carries {t}, and {why}"),
                        None => format!("{n} carries {t}, and {why}"),
                    }
                })
            })
        })
    }

    /// `#[cfg(..)]` for the arm of variant `n`, translated (`cfg::of`), or
    /// nothing when it is built wherever the enum is.
    pub fn gate(&self, n: &str, config: &Config) -> TokenStream {
        self.cfgs
            .get(n)
            .map(|a| crate::cfg::attr(config, a))
            .unwrap_or_default()
    }

    pub fn conv_ident(&self, name: &str) -> proc_macro2::Ident {
        format_ident!("{}_to_js", name.to_case(Case::Snake))
    }
}

/// Types with an `id(&self) -> &str`, directly or through a Deref the sources
/// declare. An `Arc<T>` payload of one is a definition the document names --
/// the way it refers to a paint server with `url(#id)` -- shared by every
/// element using it, so it is carried as its handle class, never copied; and
/// the `id()` it has is a method that class is sure to wrap.
pub fn types_with_id(files: &[syn::File]) -> BTreeSet<String> {
    let mut direct = BTreeSet::new();
    let mut derefs: BTreeMap<String, String> = BTreeMap::new();
    for item in files.iter().flat_map(|f| &f.items) {
        let Item::Impl(imp) = item else { continue };
        let target = ty_str(&imp.self_ty);
        if let Some(tr) = &imp.trait_ {
            if tr.0.segments.last().is_some_and(|seg| seg.ident == "Deref") {
                for it in &imp.items {
                    if let ImplItem::Type(t) = it {
                        derefs.insert(target.clone(), ty_str(&t.ty));
                    }
                }
            }
            continue;
        }
        if imp.items.iter().any(|it| {
            matches!(it, ImplItem::Fn(f)
                if is_pub(&f.vis) && f.sig.ident == "id" && f.sig.inputs.len() == 1)
        }) {
            direct.insert(target);
        }
    }
    // one hop is enough: Stamp -> BaseStamp -> id()
    let mut out = direct.clone();
    for (from, to) in derefs {
        if direct.contains(&to) {
            out.insert(from);
        }
    }
    out
}

/// An enum's variants as payloads, or why they cannot be read as one. Shared
/// by the payload registry and by `map_enums`, so an enum neither can use is
/// refused for one stated reason rather than dropped by both in silence.
pub fn payload_shape(
    e: &syn::ItemEnum,
    qualify: &dyn Fn(&Type) -> Type,
) -> Result<Vec<(String, Payload)>, String> {
    let mut out = Vec::new();
    for v in &e.variants {
        let name = v.ident.to_string();
        let payload = match &v.fields {
            Fields::Unit => Payload::None,
            Fields::Unnamed(f) if f.unnamed.len() == 1 => {
                Payload::Value(Box::new(qualify(&f.unnamed[0].ty)))
            }
            Fields::Unnamed(f) if f.unnamed.is_empty() => {
                return Err(format!(
                    "{name}() has empty parens, which no JS shape mirrors"
                ));
            }
            // Several unnamed fields: a tuple, `value: [a, b]`.
            Fields::Unnamed(f) => {
                Payload::Tuple(f.unnamed.iter().map(|x| qualify(&x.ty)).collect())
            }
            Fields::Named(f) => Payload::Fields(
                f.named
                    .iter()
                    .filter_map(|x| x.ident.as_ref().map(|i| (i.to_string(), qualify(&x.ty))))
                    .collect(),
            ),
        };
        out.push((name, payload));
    }
    Ok(out)
}

/// Payload enums, found by shape: an enum with a variant that carries
/// something.
pub fn payload_enums(
    files: &[syn::File],
    // The module these files contribute to, and the names upstream defines twice.
    // `alt::Kind::Frame(Frame)` means `alt::Frame`, and nothing in the
    // type says so -- the variant is written unqualified because it is
    // in the same module.
    module: &str,
    dups: &BTreeSet<String>,
    // The crate these files belong to, recorded on every enum found.
    root: &str,
    config: &Config,
) -> BTreeMap<String, PayloadEnum> {
    let mut out = BTreeMap::new();
    for item in files.iter().flat_map(|f| &f.items) {
        let Item::Enum(e) = item else { continue };
        // A converter is that type's JS form (`Config::converters`): no
        // union of its own beside it, so none to classify a member as.
        if !is_pub(&e.vis) || config.converters.iter().any(|c| e.ident == c.ty) {
            continue;
        }
        let qualify = |t: &Type| match key(t) {
            Some(k) if !module.is_empty() && dups.contains(&k) => {
                syn::parse_str(&format!("{module}::{k}")).expect("a module path")
            }
            _ => t.clone(),
        };
        // Unit variants alone are a plain enum, not a payload one.
        let Ok(variants) = payload_shape(e, &qualify) else {
            continue;
        };
        let usable = variants.iter().any(|(_, p)| !matches!(p, Payload::None));
        if usable {
            let cfgs = e
                .variants
                .iter()
                .filter_map(|v| {
                    let c: Vec<syn::Attribute> = v
                        .attrs
                        .iter()
                        .filter(|a| a.path().is_ident("cfg"))
                        .cloned()
                        .collect();
                    (!c.is_empty()).then(|| (v.ident.to_string(), c))
                })
                .collect();
            let docs = e
                .variants
                .iter()
                .flat_map(|v| {
                    let fields = v.fields.iter().enumerate().map(move |(i, f)| {
                        let field = match &f.ident {
                            Some(id) => id.to_string(),
                            None => i.to_string(),
                        };
                        (format!("{}.{field}", v.ident), docs(&f.attrs))
                    });
                    std::iter::once((v.ident.to_string(), docs(&v.attrs))).chain(fields)
                })
                .filter(|(_, d)| !d.is_empty())
                .collect();
            out.insert(
                e.ident.to_string(),
                PayloadEnum {
                    variants,
                    root: root.to_string(),
                    cfgs,
                    docs,
                },
            );
        }
    }
    out
}

/// What JS can hand a generic parameter, by its bound: a string either way.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bound {
    /// `P: AsRef<Path>`, by any spelling of `Path`.
    Path,
    /// `S: Into<String>`.
    Str,
}

/// Every generic type parameter of `g`, with what JS can hand it (`None`:
/// nothing). Bounds are read inline and from the `where` clause, and matched
/// by path, not by text: `AsRef<Path>` and `AsRef<std::path::Path>` both, and
/// not `MyAsRef<PathBuf>`. One bound JS satisfies settles the parameter.
pub fn bound_kinds(g: &syn::Generics) -> BTreeMap<String, Option<Bound>> {
    let path_is = |p: &syn::Path, want: &[&[&str]]| {
        let got: Vec<String> = p.segments.iter().map(|s| s.ident.to_string()).collect();
        want.iter()
            .any(|w| got.iter().map(String::as_str).eq(w.iter().copied()))
    };
    // The one type argument of the last segment, when it is a path.
    let arg = |p: &syn::Path| match &p.segments.last()?.arguments {
        syn::PathArguments::AngleBracketed(a) if a.args.len() == 1 => match &a.args[0] {
            syn::GenericArgument::Type(Type::Path(t)) if t.qself.is_none() => Some(t.path.clone()),
            _ => None,
        },
        _ => None,
    };
    let kind = |b: &syn::TypeParamBound| {
        let syn::TypeParamBound::Trait(t) = b else {
            return None;
        };
        let target = arg(&t.path)?;
        if path_is(&t.path, &[&["AsRef"], &["std", "convert", "AsRef"]])
            && path_is(&target, &[&["Path"], &["std", "path", "Path"]])
        {
            Some(Bound::Path)
        } else if path_is(&t.path, &[&["Into"], &["std", "convert", "Into"]])
            && path_is(&target, &[&["String"], &["std", "string", "String"]])
        {
            Some(Bound::Str)
        } else {
            None
        }
    };
    let mut out: BTreeMap<String, Option<Bound>> = g
        .type_params()
        .map(|p| (p.ident.to_string(), p.bounds.iter().find_map(kind)))
        .collect();
    for p in g.where_clause.iter().flat_map(|w| &w.predicates) {
        if let syn::WherePredicate::Type(t) = p
            && let Some(slot) = key(&t.bounded_ty).and_then(|k| out.get_mut(&k))
            && slot.is_none()
        {
            *slot = t.bounds.iter().find_map(kind);
        }
    }
    out
}

/// Why a member or method was left out, as a record rather than a sentence:
/// the discovery fixpoint reads the type off it, the report reads the name,
/// and neither has to split a formatted string to get them back.
pub struct Skip {
    pub name: String,
    /// The upstream type the decision was about, when there is one.
    pub ty: Option<Type>,
    pub reason: Reason,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// A data member whose type has no JS form.
    Member,
    /// A data member left out by `Config::not_data` (a conversion such as
    /// a `to_<other crate>` method), whatever its type.
    NotData,
    /// A data member holding a tree node (`Config::node_types`): the node's
    /// handle class is how JS reaches one, not a data member.
    NodeType,
    /// A union member some of whose variants are classes: no plain value.
    UnionWithClasses,
    /// An options field the template wires itself.
    HandWired,
    /// An options field with no JS form.
    Dropped,
    /// An option object's field with no JS form and no `Config::providers`
    /// entry: left out, so it keeps the `Default` value.
    Unprovided,
    NoReceiver,
    ConsumesSelf,
    Arg,
    Returns,
    NeedsMut,
    /// An `unsafe fn`: JS cannot uphold its contract.
    Unsafe,
    /// Returns a class whose JS name another namespace has, outside that
    /// class's own constructor and factories (`class::Class::shared_name`).
    SharedName,
}

impl Reason {
    /// Left out by a config list rather than for want of a JS form: such a
    /// member keeps no type from being an object, and leads discovery
    /// nowhere.
    pub fn by_config(self) -> bool {
        matches!(self, Reason::NotData | Reason::NodeType)
    }
}

impl Skip {
    pub fn new(name: &str, ty: Option<&Type>, reason: Reason) -> Skip {
        Skip {
            name: name.to_string(),
            ty: ty.cloned(),
            reason,
        }
    }
}

/// The report's wording, unchanged from when these were built as strings.
impl std::fmt::Display for Skip {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let (n, t) = (&self.name, self.ty.as_ref().map(ty_str).unwrap_or_default());
        match self.reason {
            Reason::Member => write!(f, "{n}: {t}"),
            Reason::NotData => write!(f, "{n}: {t} (Config::not_data)"),
            Reason::NodeType => write!(f, "{n}: {t} (a tree node, Config::node_types)"),
            Reason::UnionWithClasses => write!(f, "{n}: {t} (a union with class variants)"),
            Reason::HandWired => write!(f, "{n}: {t} (handled manually by the template)"),
            Reason::Dropped => write!(f, "{n}: {t} (dropped)"),
            Reason::Unprovided => write!(f, "{n}: {t} (no provider: keeps the default)"),
            Reason::NoReceiver => write!(f, "{n} (no receiver)"),
            Reason::ConsumesSelf => write!(f, "{n} (consumes self)"),
            Reason::Arg => write!(f, "{n} (arg: {t})"),
            Reason::Returns => write!(f, "{n} (returns {t})"),
            Reason::NeedsMut => write!(f, "{n} (needs &mut self)"),
            Reason::Unsafe => write!(f, "{n} (unsafe)"),
            Reason::SharedName => write!(
                f,
                "{n} (returns {t}, a class whose JS name another namespace has: \
                 only its constructor and factories may)"
            ),
        }
    }
}

#[derive(Default)]
pub struct Vocab {
    /// Every public struct name upstream, so a payload that names one the
    /// registry dropped can be told from a payload that is not a struct at all.
    pub structs: BTreeSet<String>,
    /// Types with an `id()`: an `Arc<T>` payload of one is carried as its
    /// handle class, which that method guarantees has something on it.
    pub with_id: BTreeSet<String>,
    /// Upstream enums carrying payloads, by name. Syntactic, so populated with
    /// the rest of the vocabulary rather than after the object registry.
    pub payload: BTreeMap<String, PayloadEnum>,
    pub enums: BTreeSet<String>,
    pub scalars: BTreeSet<String>,
    /// Those of them whose `get` is a `const fn`: a constant of one has a
    /// constant JS value (`emit::constants`).
    pub const_scalars: BTreeSet<String>,
    /// `pub type X = Y;`, by name: what [`Vocab::resolve`] follows.
    pub aliases: BTreeMap<String, Type>,
    pub ints: BTreeSet<String>,
    pub objects: BTreeSet<String>,
    /// Those of them whose upstream struct derives `Copy`: a field of one is
    /// read by value, as `clippy::clone_on_copy` wants.
    pub copy_objects: BTreeSet<String>,
    pub values: BTreeSet<String>,
    /// The listed classes held by value (`Copy`) that a member may name by
    /// their upstream name: no discovery source defines that name itself
    /// (`Js::Class`).
    pub classes: BTreeSet<String>,
    /// Those of them that are plain data, with a `<Name>Object`.
    pub plain: BTreeSet<String>,
    /// The listed classes held behind an `Arc` (`Holding::Shared`,
    /// `Holding::SharedCow`), under the same naming rule: an option field
    /// `Arc<T>` of one is supplied by an instance, its `Arc` shared.
    pub shared: BTreeSet<String>,
    /// The listed classes not held by value whose upstream type is `Clone`
    /// (`Js::Owned`): a member borrowing one hands out a copy.
    pub owned: BTreeSet<String>,
    /// Those of them that hold a projection (`Holding::Projected`): a member
    /// reached from a projection borrows one rather than copying it.
    pub projected: BTreeSet<String>,
    /// The classes held behind an `Arc`, read-only (`Holding::Shared`), by
    /// each trait their upstream type implements (`impl Trait for X`), under
    /// the same naming rule: an option field `&'a dyn Trait` is supplied by
    /// an instance of any of them, its `Arc` shared as an `Arc<dyn Trait>`.
    pub dyn_providers: BTreeMap<String, Vec<String>>,
    /// The build script's config: what [`Vocab::classify`] reads of it
    /// (`Config::iterated`, `Config::tag4_types`), and what the phases taking
    /// a `Vocab` read of it.
    pub config: Config,
}

impl Vocab {
    /// Whether a value of this kind, reached from a projection, is handed out
    /// as a projection one step further instead of a copy: a projected class,
    /// a read-only class (which holds a projection), and a union carrying
    /// either. Not a class JS can write (`Canvas`): a write would reach the
    /// owner, which a projection never writes.
    pub fn steps_into(&self, js: &Js) -> bool {
        match js {
            Js::Owned(t) => self.projected.contains(t),
            Js::Value(_) => true,
            Js::PayloadEnum(t) => self.payload[t].projects(self),
            _ => false,
        }
    }

    /// `Weight` -> `UnitF32` -> ... until it stops being an alias.
    ///
    /// A whole type only: `&Weight` is not followed. `crate::Weight` and
    /// `Weight` are the same name ([`Shape::key`]).
    pub fn resolve<'a>(&'a self, ty: &'a Type) -> &'a Type {
        let mut t = ty;
        for _ in 0..8 {
            let k = key(t);
            match k.as_ref().and_then(|k| self.aliases.get(k)) {
                Some(next) if key(next) != k => t = next,
                _ => break,
            }
        }
        t
    }

    pub fn classify(&self, ty: &Type) -> Option<Js> {
        let t = self.resolve(ty);
        // A plain `&` aside: `&Ink` and `Ink` are the same value, and
        // the registries are keyed bare.
        let u = unref(t);
        let uk = key(u);
        if let Some(k) = &uk
            && self.classes.contains(k)
        {
            return Some(Js::Class(k.clone()));
        }
        if let Shape::Option(inner) = Shape::of(u)
            && let Some(k) = key(unref(inner))
            && self.classes.contains(&k)
        {
            return Some(Js::OptClass(k));
        }
        if let Some(k) = &uk
            && self.owned.contains(k)
        {
            return Some(Js::Owned(k.clone()));
        }
        // `Option<&T>` of a class copied: a copy, or `null`. Not a projected
        // class, which a projection hands out borrowed instead.
        if let Shape::Option(inner) = Shape::of(u)
            && let Some(k) = key(unref(inner))
            && self.owned.contains(&k)
            && !self.projected.contains(&k)
        {
            return Some(Js::OptOwned(k));
        }
        if let Some(k) = &uk
            && let Some(it) = self.config.iterated.iter().find(|i| i.ty == k)
        {
            crate::used::mark("Config::iterated", it.ty);
            let item: Type = syn::parse_str(it.item).expect("a Config::iterated item type");
            return self
                .classify(&item)
                .map(|item| Js::Iterated(Box::new(item), it.via.to_string()));
        }
        // `Vec<(A, B)>`, `&[(A, B)]`: every element must map.
        if let Shape::Vec(inner) | Shape::Slice(inner) = Shape::of(u)
            && let Shape::Tuple(elems) = Shape::of(inner)
            && elems.len() > 1
        {
            let mapped: Option<Vec<(Type, Js)>> = elems
                .into_iter()
                .map(|e| self.classify(e).map(|j| (e.clone(), j)))
                .collect();
            return mapped.map(Js::TupleList);
        }
        if let Some(js) = classify(t, &self.enums, &self.scalars, self.config.tag4_types) {
            return Some(js);
        }
        if let Some(k) = key(t)
            && self.ints.contains(&k)
        {
            return Some(Js::IntNewtype(k));
        }
        if let Some(k) = uk
            && let Some(p) = self.payload.get(&k)
        {
            return p
                .payload_blocker(self)
                .is_none()
                .then_some(Js::PayloadEnum(k));
        }
        // `&[BaselineShift]` or `Vec<BaselineShift>`: a list of one, which
        // reads the same way.
        if let Shape::Slice(inner) | Shape::Vec(inner) = Shape::of(u)
            && let Some(k) = key(self.resolve(unref(inner)))
            && let Some(p) = self.payload.get(&k)
        {
            return p
                .payload_blocker(self)
                .is_none()
                .then_some(Js::PayloadEnumList(k));
        }
        classify_object(t, &self.objects).or_else(|| match classify_object(t, &self.values) {
            Some(Js::Object(x)) => Some(Js::Value(x)),
            Some(Js::ObjectList(x)) => Some(Js::ValueList(x)),
            Some(Js::OptObject(x)) => Some(Js::OptValue(x)),
            _ => None,
        })
    }
}

/// `pub type X = Y;` pairs, so an alias can be followed to the real type.
pub fn type_aliases(files: &[syn::File]) -> BTreeMap<String, Type> {
    files
        .iter()
        .flat_map(|f| &f.items)
        .filter_map(|i| match i {
            Item::Type(t) if is_pub(&t.vis) => Some((t.ident.to_string(), (*t.ty).clone())),
            _ => None,
        })
        .collect()
}

pub fn classify(
    ty: &Type,
    known_enums: &BTreeSet<String>,
    scalars: &BTreeSet<String>,
    // `Config::tag4_types`, as `ty_str` spells them.
    tag4_types: &[&str],
) -> Option<Js> {
    let is = |t: &Type, name: &str| key(t).as_deref() == Some(name);
    // An `Arc` (or a plain `&` to one). An Arc around bytes is shared *data*,
    // not a shared entity: it has no identity to name it by, and treating it
    // as a handle is what made `Content`'s byte payloads unmappable.
    // `Arc<dyn AsRef<[u8]> + Send + Sync>` is bytes a crate shares without
    // saying what holds them, read through `AsRef` as any bytes are.
    let arc = |inner: &Type| match Shape::of(inner) {
        Shape::Vec(e) if is(e, "u8") => Some(Js::Bytes),
        Shape::DynBytes => Some(Js::Bytes),
        // Arc-held definitions can be owned by a wrapper class.
        s => s.key().map(Js::Handle),
    };
    let list = |e: &Type| match key(e).as_deref() {
        Some("f32") => Some(Js::F32List),
        Some("f64") => Some(Js::F64List),
        _ => None,
    };
    let path = |t: &Type| matches!(key(t).as_deref(), Some("std::path::PathBuf" | "PathBuf"));
    let shape = Shape::of(ty);
    if let Some(k) = shape.key() {
        return Some(match k.as_str() {
            // No matrix arm: `Vocab::matrices` answers that one by shape,
            // before this function is reached.
            "f32" => Js::F32,
            "f64" => Js::F64,
            "u32" => Js::U32,
            "u8" => Js::U8,
            "u16" => Js::U16,
            "i32" => Js::I32,
            "i8" | "i16" => Js::I16,
            // No `i64` / `u64` arm: neither fits a JS number, so such a member is
            // left out and reported, as such a constant is (`emit::constants`).
            "bool" => Js::Bool,
            "usize" => Js::Count,
            "String" => Js::Str,
            "std::path::PathBuf" | "PathBuf" => Js::Path,
            k if crate::used::contains("Config::tag4_types", tag4_types, k) => Js::Tag4,
            k if known_enums.contains(k) => Js::Enum,
            // Payload enums are classified by name here and given their union
            // further down; `map_enums` only mirrors the unit ones.
            k if scalars.contains(k) => Js::Scalar,
            _ => return None,
        });
    }
    if crate::used::contains("Config::tag4_types", tag4_types, &ty_str(ty)) {
        return Some(Js::Tag4);
    }
    match shape {
        Shape::Ref {
            mutable: false,
            lifetime: false,
            inner,
        } => match Shape::of(inner) {
            _ if is(inner, "str") => Some(Js::Str),
            _ if matches!(key(inner).as_deref(), Some("std::path::Path" | "Path")) => {
                Some(Js::Path)
            }
            Shape::Slice(e) if is(e, "u8") => Some(Js::Bytes),
            Shape::Slice(e) => match Shape::of(e) {
                Shape::Arc(h) => key(h).map(Js::HandleList),
                _ => list(e),
            },
            Shape::Arc(h) => arc(h),
            _ => None,
        },
        Shape::Option(i) if is(i, "String") => Some(Js::OptStr),
        Shape::Option(i) if path(i) => Some(Js::OptPath),
        Shape::Vec(e) if is(e, "String") => Some(Js::StrList),
        Shape::Vec(e) if is(e, "u8") => Some(Js::Bytes),
        // A fixed-size array of numbers reads as their list (a color
        // matrix's twenty): its length is upstream's to keep.
        Shape::Vec(e) | Shape::Slice(e) | Shape::Array(e) => list(e),
        Shape::Arc(h) => arc(h),
        Shape::Result { ok, err: Some(_) } if Shape::of(ok).is_unit() => Some(Js::TryUnit),
        _ => None,
    }
}

/// `ty` with every `Arc` spelled out in full, whichever path named it: the
/// generated file imports neither `alloc` nor `std::sync`.
pub fn std_arc(ty: &Type) -> Type {
    use syn::visit_mut::VisitMut;
    struct StdArc;
    impl VisitMut for StdArc {
        fn visit_type_path_mut(&mut self, p: &mut syn::TypePath) {
            syn::visit_mut::visit_type_path_mut(self, p);
            if p.qself.is_none()
                && let Some(last) = p.path.segments.last()
                && last.ident == "Arc"
            {
                let args = last.arguments.clone();
                p.path = syn::parse_quote!(std::sync::Arc);
                if let Some(l) = p.path.segments.last_mut() {
                    l.arguments = args;
                }
            }
        }
    }
    let mut t = ty.clone();
    StdArc.visit_type_mut(&mut t);
    t
}

/// Second classification pass, for types that need the object registry: it is
/// built after the first pass, so it cannot live in `classify`.
pub fn classify_object(ty: &Type, objects: &BTreeSet<String>) -> Option<Js> {
    let bare = unref(ty);
    let known = |t: &Type| key(t).filter(|k| objects.contains(k));
    match Shape::of(bare) {
        // `&[T]`, `Vec<T>`, and `impl Iterator<Item = &Dot> + '_`.
        Shape::Slice(inner) | Shape::Vec(inner) | Shape::ImplIter(inner) => {
            if let Some(k) = known(unref(inner)) {
                return Some(Js::ObjectList(k));
            }
        }
        Shape::Option(inner) => {
            let inner = unref(inner);
            // `Option<Box<T>>`: a box is how a crate keeps a rare member small.
            let inner = match Shape::of(inner) {
                Shape::Box(b) => b,
                _ => inner,
            };
            if let Some(k) = known(inner) {
                return Some(Js::OptObject(k));
            }
        }
        _ => {}
    }
    known(bare).map(Js::Object)
}

/// Tuple newtypes over an integer, e.g. `pub struct Weight(pub u16)`.
pub fn int_newtypes(files: &[syn::File]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for item in files.iter().flat_map(|f| &f.items) {
        let Item::Struct(s) = item else { continue };
        if !is_pub(&s.vis) {
            continue;
        }
        if let Fields::Unnamed(u) = &s.fields
            && u.unnamed.len() == 1
        {
            let f = &u.unnamed[0];
            if is_pub(&f.vis)
                && matches!(
                    key(&f.ty).as_deref(),
                    Some("u8" | "u16" | "u32" | "i32" | "usize")
                )
            {
                out.insert(s.ident.to_string());
            }
        }
    }
    out
}

/// Types that are a newtype over `f32`, spotted by their `get(&self) -> f32`.
/// Derived, so `Weight`, `UnitF32`, `Width`... all come along. Each with
/// whether that `get` is a `const fn`.
pub fn f32_newtypes(files: &[syn::File]) -> BTreeMap<String, bool> {
    let mut out = BTreeMap::new();
    for item in files.iter().flat_map(|f| &f.items) {
        let Item::Impl(imp) = item else { continue };
        if imp.trait_.is_some() {
            continue;
        }
        let name = ty_str(&imp.self_ty);
        let get = imp.items.iter().find_map(|it| match it {
            ImplItem::Fn(f)
                if is_pub(&f.vis)
                    && f.sig.ident == "get"
                    // The receiver and nothing else. `ConvolveMatrixData` has
                    // `get(&self, x: u32, y: u32) -> f32` -- a matrix accessor,
                    // not a newtype unwrapping itself -- and counting it as a
                    // scalar made the whole type invisible to discovery.
                    && f.sig.inputs.len() == 1
                    && matches!(&f.sig.output, ReturnType::Type(_, t) if key(t).as_deref() == Some("f32")) =>
            {
                Some(f.sig.constness.is_some())
            }
            _ => None,
        });
        if let Some(constness) = get {
            *out.entry(name).or_default() |= constness;
        }
    }
    out
}

/// Types by their [`ty_str`]: a set of them, in the order of their text.
pub type Types = BTreeMap<String, Type>;

/// `ty` into `set`, by its text.
fn add(set: &mut Types, ty: &Type) {
    set.insert(ty_str(ty), ty.clone());
}

/// Every type named by a field of a public struct.
///
/// `returned_types` finds what methods hand back, which is how enums behind
/// accessors get discovered. An enum held by a plain public field is not:
/// `Dot.shade` never put `Shade` in the wanted set, so the enum pass
/// skipped it, leaving object discovery to report it as "not a public struct"
/// and drop the field.
pub fn field_types(files: &[syn::File]) -> Types {
    let mut out = Types::new();
    for item in files.iter().flat_map(|f| &f.items) {
        let Item::Struct(st) = item else { continue };
        if !is_pub(&st.vis) {
            continue;
        }
        for f in &st.fields {
            for t in peeled(&f.ty) {
                add(&mut out, t);
            }
        }
    }
    out
}

/// Every type named by a return of a public method, in every inherent impl.
/// Drives which enums get mirrored, so the set follows the wrapped surface
/// instead of a list -- and an accessor on a generated wrapper class gets its
/// enum mirrored too.
pub fn returned_types(files: &[syn::File]) -> Types {
    let mut out = Types::new();
    for item in files.iter().flat_map(|f| &f.items) {
        let Item::Impl(imp) = item else { continue };
        if imp.trait_.is_some() {
            continue;
        }
        for it in &imp.items {
            if let ImplItem::Fn(f) = it
                && let (true, ReturnType::Type(_, t)) = (is_pub(&f.vis), &f.sig.output)
            {
                add(&mut out, t);
            }
        }
    }
    out
}

/// Length of a `static NAME: &[T] = &[...]` array. Upstream may index such a
/// table with an option field *unchecked*, so the bound has to come from upstream
/// rather than from a magic number here.
pub fn static_array_len(files: &[syn::File], name: &str) -> usize {
    let s = files
        .iter()
        .flat_map(|f| &f.items)
        .find_map(|i| match i {
            Item::Static(s) if s.ident == name => Some(s),
            _ => None,
        })
        .unwrap_or_else(|| panic!("upstream: `static {name}` not found"));
    let expr = match &*s.expr {
        syn::Expr::Reference(r) => &*r.expr,
        other => other,
    };
    match expr {
        syn::Expr::Array(a) => a.elems.len(),
        _ => panic!("upstream: `{name}` is no longer an array literal"),
    }
}

pub fn struct_fields_opt<'a>(files: &'a [syn::File], ty: &str) -> Option<&'a Fields> {
    files.iter().flat_map(|f| &f.items).find_map(|i| match i {
        Item::Struct(s) if s.ident == ty && is_pub(&s.vis) => Some(&s.fields),
        _ => None,
    })
}

pub fn struct_fields<'a>(files: &'a [syn::File], ty: &str) -> &'a syn::FieldsNamed {
    match struct_fields_opt(files, ty) {
        Some(Fields::Named(named)) => named,
        Some(_) => panic!("upstream {ty} is no longer a struct with named fields"),
        None => panic!("upstream: `pub struct {ty}` not found"),
    }
}

/// Every type name a config struct mentions. Drives which enums get mirrored,
/// so the generated surface follows the struct instead of a hand-kept list.
pub fn struct_field_types(files: &[syn::File], ty: &str) -> Types {
    struct_fields(files, ty)
        .named
        .iter()
        .filter(|f| is_pub(&f.vis))
        .map(|f| (ty_str(&f.ty), f.ty.clone()))
        .collect()
}

pub fn docs(attrs: &[syn::Attribute]) -> Vec<TokenStream> {
    attrs
        .iter()
        .filter(|a| a.path().is_ident("doc"))
        .map(|a| quote!(#a))
        .collect()
}

/// `toy::Shape`, or `root::module::Name` for a type a module exports.
pub fn upstream_path(
    name: &str,
    modules: &BTreeMap<String, String>,
    root: &TokenStream,
) -> TokenStream {
    // A qualified key says its own module, and says it correctly: the map below
    // is keyed by bare name and cannot hold two `Image`s.
    if let Some((m, n)) = name.rsplit_once("::") {
        let (m, n) = (format_ident!("{}", m), format_ident!("{}", n));
        return quote!(#root::#m::#n);
    }
    let ident = format_ident!("{}", name);
    match modules.get(name) {
        Some(m) if !m.is_empty() => {
            let m = format_ident!("{}", m);
            quote!(#root::#m::#ident)
        }
        _ => quote!(#root::#ident),
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Arg {
    Str,
    PathStr,
    Bytes,
}

/// `impl Deref for X { type Target = Y }` -> Y. Upstream uses it as inheritance
/// (`Stamp` derefs to `BaseStamp`), and a per-impl scan cannot see
/// through it, so the chain has to be walked explicitly.
pub fn deref_target(files: &[syn::File], ty: &str) -> Option<String> {
    files.iter().flat_map(|f| &f.items).find_map(|i| {
        let Item::Impl(imp) = i else { return None };
        // syn 3: `trait_` is `(Path, Token![for])`; in syn 2 the path sat at `.1`
        // behind the negative-impl bang, which has moved into `modifiers`.
        let (trait_path, _) = imp.trait_.as_ref()?;
        if !trait_path
            .segments
            .last()
            .is_some_and(|s| s.ident == "Deref")
            || !self_ident(imp).is_some_and(|id| id == ty)
        {
            return None;
        }
        imp.items.iter().find_map(|it| match it {
            ImplItem::Type(t) if t.ident == "Target" => Some(ty_str(&t.ty)),
            _ => None,
        })
    })
}

/// The upstream name inside a registry key: `alt::Color` -> `Color`.
///
/// A key carries the module so that two types of the same name stay distinct;
/// every lookup into the sources wants the name alone.
pub fn bare(key: &str) -> &str {
    key.rsplit_once("::").map(|(_, n)| n).unwrap_or(key)
}

/// The JS name of a data type, whatever its registry key.
///
/// A key can be module-qualified. A crate may define `Image` twice -- in
/// `filter.rs` and in `mod.rs` -- and the two cannot share a bare key without the path
/// resolving to one and the members to the other.
pub fn data_ident(ty: &str) -> proc_macro2::Ident {
    if let Some((module, name)) = ty.rsplit_once("::") {
        let head = module.rsplit("::").next().unwrap_or(module);
        return format_ident!("{}{name}", head.to_case(Case::Pascal));
    }
    format_ident!("{}", ty)
}

/// JS name for a mapped enum: its upstream name.
pub fn enum_ident(name: &str) -> proc_macro2::Ident {
    format_ident!("{}", name)
}

/// JS class name for an Arc-held upstream type: `alt::Stamp` -> `Stamp`.
pub fn wrapper_ident(ty: &str) -> proc_macro2::Ident {
    format_ident!("{}", ty.rsplit("::").next().unwrap_or(ty))
}

/// Rust path of that definition, as reachable from our crate.
pub fn wrapper_path(
    ty: &str,
    modules: &BTreeMap<String, String>,
    root: &TokenStream,
) -> TokenStream {
    if ty.contains("::") {
        let segs: Vec<_> = ty.split("::").map(|s| format_ident!("{}", s)).collect();
        quote!(#root::#(#segs)::*)
    } else {
        upstream_path(ty, modules, root)
    }
}

/// `render_png` -> `renderPng`, the name napi gives it in JS. An all-caps
/// name is an acronym: `Content::PNG` is `png`.
pub fn lower_camel(s: &str) -> String {
    s.to_case(Case::Camel)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A type, as a test spells it.
    fn ty(s: &str) -> Type {
        syn::parse_str(s).unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    #[test]
    fn classify_object_reads_an_iterator_item_whole() {
        let objects = BTreeSet::from(["Foo".to_string()]);
        assert_eq!(
            classify_object(&ty("impl Iterator<Item = &Foo> + '_"), &objects),
            Some(Js::ObjectList("Foo".into()))
        );
    }

    #[test]
    fn bound_kinds_match_paths_inline_and_in_where() {
        let f: syn::ItemFn = syn::parse_quote! {
            fn f<A: AsRef<Path>, B: AsRef<std::path::Path> + Send, C: Into<String>, D: Copy, E, F: MyAsRef<Path>>(
                a: A, b: B, c: C, d: D, e: E, f: F,
            ) where E: AsRef<Path> {}
        };
        let got = bound_kinds(&f.sig.generics);
        let want: BTreeMap<String, Option<Bound>> = [
            ("A", Some(Bound::Path)),
            ("B", Some(Bound::Path)),
            ("C", Some(Bound::Str)),
            ("D", None),
            ("E", Some(Bound::Path)),
            ("F", None),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn f64_lists_are_f64() {
        let none = BTreeSet::new();
        let c = |s: &str| classify(&ty(s), &none, &none, &[]);
        assert_eq!(c("f64"), Some(Js::F64));
        assert_eq!(c("Vec<f64>"), Some(Js::F64List));
        assert_eq!(c("&[f64]"), Some(Js::F64List));
        assert_eq!(c("i16"), Some(Js::I16));
        // A fixed-size array of numbers is their list; of anything else,
        // nothing.
        assert_eq!(c("[f32; 20]"), Some(Js::F32List));
        assert_eq!(c("[f64; 2]"), Some(Js::F64List));
        assert_eq!(c("[String; 2]"), None);
    }

    /// `Option<&T>` of a class copied out is a copy or null; of a projected
    /// one, nothing here (a projection hands it out).
    #[test]
    fn an_optional_borrow_of_a_copied_class() {
        let v = Vocab {
            owned: BTreeSet::from(["Ledger".to_string(), "Layer".to_string()]),
            projected: BTreeSet::from(["Layer".to_string()]),
            ..Vocab::default()
        };
        let c = |s: &str| v.classify(&ty(s));
        assert_eq!(c("&Ledger"), Some(Js::Owned("Ledger".into())));
        assert_eq!(c("Option<&Ledger>"), Some(Js::OptOwned("Ledger".into())));
        assert_eq!(c("Option<&Layer>"), None);
    }

    /// A payload enum carrying another is a union holding the other's, one
    /// level deep; a list of one, owned or borrowed, is a list of unions.
    #[test]
    fn a_union_carries_a_union_one_level_deep() {
        let file: syn::File = syn::parse_quote! {
            pub enum Tone { Weights([f32; 4]), Gray }
            pub enum Input { Source, Result(usize) }
            pub enum Act { Tone(Tone), Blank }
            pub enum Deep { Act(Act), Blank }
        };
        let v = Vocab {
            payload: payload_enums(&[file], "", &BTreeSet::new(), "fx", &Config::default()),
            ..Vocab::default()
        };
        let c = |s: &str| v.classify(&ty(s));
        assert_eq!(c("Tone"), Some(Js::PayloadEnum("Tone".into())));
        assert_eq!(c("Input"), Some(Js::PayloadEnum("Input".into())));
        assert_eq!(c("Vec<Input>"), Some(Js::PayloadEnumList("Input".into())));
        assert_eq!(c("&[Input]"), Some(Js::PayloadEnumList("Input".into())));
        assert_eq!(c("Act"), Some(Js::PayloadEnum("Act".into())));
        assert_eq!(c("Deep"), None);
        assert_eq!(
            v.payload["Deep"].payload_blocker(&v).as_deref(),
            Some("Act carries Act, and it is a payload enum carrying another")
        );
    }

    /// A vocabulary over `config`: one object `Foo`, one value `Val`, one
    /// unit enum `Mode`, and the alias `Fooish = Foo`.
    fn vocab(config: Config) -> Vocab {
        let set = |n: &str| BTreeSet::from([n.to_string()]);
        Vocab {
            objects: set("Foo"),
            values: set("Val"),
            enums: set("Mode"),
            aliases: BTreeMap::from([("Fooish".to_string(), ty("Foo"))]),
            config,
            ..Vocab::default()
        }
    }

    /// The config-dependent lists set: `Tag` is a tag, `Outline` iterates `f32`s.
    fn listing() -> Config {
        Config {
            tag4_types: &["Tag"],
            iterated: &[crate::Iterated {
                ty: "Outline",
                via: "points",
                item: "f32",
            }],
            ..Config::default()
        }
    }

    /// What does not depend on the config: the same answer under both, in
    /// one test binary (which a global config ruled out).
    #[test]
    fn classify_without_the_config() {
        let s = |n: &str| n.to_string();
        let cases: &[(&str, Option<Js>)] = &[
            ("f64", Some(Js::F64)),
            ("Vec<f64>", Some(Js::F64List)),
            ("&[f64]", Some(Js::F64List)),
            ("&str", Some(Js::Str)),
            ("Option<String>", Some(Js::OptStr)),
            ("Vec<u8>", Some(Js::Bytes)),
            ("Arc<dyn AsRef<[u8]> + Send + Sync>", Some(Js::Bytes)),
            ("Arc<dyn AsRef<[u8]> + Sync + Send>", Some(Js::Bytes)),
            (
                "std::sync::Arc<dyn AsRef<[u8]> + Send + Sync>",
                Some(Js::Bytes),
            ),
            ("&Arc<dyn AsRef<[u8]> + Send + Sync>", Some(Js::Bytes)),
            ("Result<(),Error>", Some(Js::TryUnit)),
            // A `Result` of a value is peeled by the caller, not here.
            ("Result<Foo,Error>", None),
            ("Arc<Foo>", Some(Js::Handle(s("Foo")))),
            ("&Arc<Foo>", Some(Js::Handle(s("Foo")))),
            ("&[Arc<Foo>]", Some(Js::HandleList(s("Foo")))),
            ("Mode", Some(Js::Enum)),
            ("Foo", Some(Js::Object(s("Foo")))),
            ("&Foo", Some(Js::Object(s("Foo")))),
            ("Fooish", Some(Js::Object(s("Foo")))),
            ("Vec<Foo>", Some(Js::ObjectList(s("Foo")))),
            ("&[Foo]", Some(Js::ObjectList(s("Foo")))),
            ("Option<Foo>", Some(Js::OptObject(s("Foo")))),
            ("Option<Box<Foo>>", Some(Js::OptObject(s("Foo")))),
            ("Option<&Foo>", Some(Js::OptObject(s("Foo")))),
            ("Val", Some(Js::Value(s("Val")))),
            ("&[Val]", Some(Js::ValueList(s("Val")))),
            ("Option<Val>", Some(Js::OptValue(s("Val")))),
            (
                "Vec<(f32,Mode)>",
                Some(Js::TupleList(vec![
                    (ty("f32"), Js::F32),
                    (ty("Mode"), Js::Enum),
                ])),
            ),
            // One element without a JS form, and the whole list has none.
            ("Vec<(f32,Unknown)>", None),
            ("u64", None),
            ("Unknown", None),
            // What a `&'a` or a `&mut` holds is not read as the value.
            ("&'a str", None),
            ("&mut Foo", None),
        ];
        for config in [Config::default(), listing()] {
            let v = vocab(config);
            for (ty, want) in cases {
                assert_eq!(&v.classify(&super::tests::ty(ty)), want, "{ty}");
            }
        }
    }

    /// What `Config::tag4_types` and `Config::iterated` decide: listed, a
    /// type has their form; unlisted, it has none.
    #[test]
    fn classify_by_the_config() {
        let (bare, listed) = (vocab(Config::default()), vocab(listing()));
        let points = Js::Iterated(Box::new(Js::F32), "points".to_string());
        let cases: &[(&str, Option<Js>, Option<Js>)] = &[
            ("Tag", None, Some(Js::Tag4)),
            ("Outline", None, Some(points.clone())),
            ("&Outline", None, Some(points)),
        ];
        for (ty, unlisted, want) in cases {
            let t = super::tests::ty(ty);
            assert_eq!(&bare.classify(&t), unlisted, "{ty}, unlisted");
            assert_eq!(&listed.classify(&t), want, "{ty}, listed");
        }
    }

    /// `Config::converters` claims an enum: it is no payload enum then.
    #[test]
    fn payload_enums_leave_converted_enums_out() {
        let file: syn::File = syn::parse_quote! {
            pub enum Width { Auto, Px(f32) }
        };
        let files = [file];
        let converted = Config {
            converters: &[crate::Converter {
                ty: "Width",
                js: "JsWidth",
                ts: "number | 'auto'",
                convert: "width",
            }],
            ..Config::default()
        };
        let dups = BTreeSet::new();
        let found = |c: &Config| payload_enums(&files, "", &dups, "up", c);
        assert!(found(&Config::default()).contains_key("Width"));
        assert!(found(&converted).is_empty());
    }
}
