//! Classes and free functions of the namespaced surface, mirrored with what
//! makes them usable from JS on their own: constructors and statics, `Result`
//! errors, and the conversions Rust's traits and public fields offer (ADR
//! 0002, Q23, Q24, Q31, Q34).
//!
//! [`Classes`] is the table of every type `Config::classes` lists. Each one
//! holds its upstream value as its shape asks ([`Holding`]), and an argument
//! or a return naming a listed type, from any source, is that class. The
//! code is named as upstream names things (`Canvas`, `paint`): [`namespaced`]
//! adds the prefix and the namespace afterwards.
//!
//! Every generated function returns `Result<T, String>`: napi's `Result` with
//! a string code, so what it throws carries `code` and `message` (see
//! `napi_support::Thrown`).
//!
//! [`namespaced`]: crate::emit::namespaced

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use syn::{Fields, FnArg, ImplItem, Item, ReturnType, Type};

use crate::Config;
use crate::emit::{Site, js_conv, method_gate};
use crate::shape::{deref, segs};
use crate::sources::{derives, find_enum, inherent_impls, is_pub, self_ident};
use crate::vocab::*;

/// One source of classes and functions: its root path from the generated
/// code (`toy`, `toy::alt`), its files, and where its types are exported
/// (`ModTree::paths`).
pub struct Source<'a> {
    pub root: &'a str,
    pub files: &'a [syn::File],
    pub modules: &'a BTreeMap<String, String>,
}

/// How a class holds its upstream value, read off the type.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Holding {
    /// `Copy`: held by value. A method taking `self` takes a copy, and
    /// `&mut self` writes the class's own value.
    Value,
    /// Held by value until a method taking `self` consumes it, after which
    /// every call throws: a type with such a method, or with `&mut self`
    /// methods and no `Clone`.
    Owned,
    /// Behind an `Arc`, read-only: a type with no `&mut self` method. Shared
    /// with whatever else holds the `Arc`, never copied.
    Shared,
    /// Behind an `Arc`, its `&mut self` methods through `Arc::make_mut`:
    /// a `Clone` type with `&mut self` methods and none taking `self`.
    SharedCow,
    /// Borrowed from the value it was reached from, which it keeps alive: a
    /// `napi_support::Projection` (`Config::projections`). Read-only.
    Projected,
}

/// Whether `sig`, a member of class `name`, only converts the class to or
/// from `ty`, the type that kept it out (`reason`): a static taking one `ty`
/// and returning the class, or a method taking nothing more and returning
/// `ty`.
fn converts(name: &str, sig: &syn::Signature, reason: Reason, ty: &Type) -> bool {
    let args: Vec<&Type> = sig
        .inputs
        .iter()
        .filter_map(|i| match i {
            FnArg::Typed(t) => Some(&*t.ty),
            FnArg::Receiver(_) => None,
        })
        .collect();
    let ReturnType::Type(_, out) = &sig.output else {
        return false;
    };
    let returns_class = matches!(segs(out).as_deref(), Some([s]) if s == "Self" || s == name);
    match (reason, receiver(sig), &args[..]) {
        (Reason::Arg, Some(Recv::None), [a]) => *a == ty && returns_class,
        (Reason::Returns, Some(Recv::Ref | Recv::Value), []) => **out == *ty,
        _ => false,
    }
}

/// One listed class.
pub struct Class {
    /// Index into [`Classes::sources`].
    pub source: usize,
    /// The upstream name, which is also the class's Rust ident and JS name.
    pub name: String,
    pub holding: Holding,
    /// The public fields, when every field is public and convertible: the
    /// class then gets `fromObject`, `toObject` and a getter and a setter per
    /// field. Empty otherwise.
    pub plain: Vec<(Ident, Prim)>,
    /// Another namespace has a class of the same name. napi keeps one
    /// constructor per JS class name and builds a returned instance from it,
    /// so such a class is only ever returned by its own constructor and
    /// factories, which build from the class they are called on.
    pub shared_name: bool,
    /// The union ([`Classes::unions`]) whose variant carries it, if any.
    pub of: Option<usize>,
}

/// The table, and what was emitted from it.
pub struct Classes<'a> {
    pub sources: Vec<Source<'a>>,
    pub classes: Vec<Class>,
    /// The enums `Config::projections` lists, each a union of projections.
    pub unions: Vec<crate::project::Union>,
    /// Error enums thrown by something emitted: (source, name). Each gets a
    /// type of its codes from [`Classes::error_codes`].
    ///
    /// Filled while [`Classes::class`] and [`Classes::functions`] emit, read
    /// once they are done: one pass, local to this table. A `RefCell` because
    /// the error mapper that finds one sits deep under `&self`.
    errors: RefCell<BTreeSet<(usize, String)>>,
    /// The input forms of the data types an argument takes by value
    /// ([`Classes::data_input`]), by (source, name): `None` for one with
    /// none. Filled while members emit, as `errors` is; emitted by
    /// [`Classes::data_inputs`].
    inputs: RefCell<BTreeMap<(usize, String), Option<TokenStream>>>,
    /// The build script's config: the allowlists the table is read from.
    pub config: Config,
}

/// What a JS number, boolean or string becomes upstream, both ways.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Prim {
    F32,
    F64,
    U8,
    U16,
    U32,
    I32,
    Usize,
    Bool,
    /// An owned `String`.
    Str,
}

impl Prim {
    pub(crate) fn of(ty: &Type) -> Option<Prim> {
        let segs = segs(ty)?;
        if segs.len() != 1 {
            return None;
        }
        Some(match segs[0].as_str() {
            "f32" => Prim::F32,
            "f64" => Prim::F64,
            "u8" => Prim::U8,
            "u16" => Prim::U16,
            "u32" => Prim::U32,
            "i32" => Prim::I32,
            "usize" => Prim::Usize,
            "bool" => Prim::Bool,
            "String" => Prim::Str,
            _ => return None,
        })
    }

    /// The type napi converts a JS argument into: an integer is read as
    /// `f64` and checked by [`Prim::js_in`], since napi's own `u32` and `i32`
    /// wrap, truncate and read `NaN` as 0 first.
    pub(crate) fn js_arg(self) -> TokenStream {
        match self {
            Prim::U8 | Prim::U16 | Prim::U32 | Prim::I32 | Prim::Usize => quote!(f64),
            p => p.js(),
        }
    }

    /// The type a value goes to JS as.
    pub(crate) fn js(self) -> TokenStream {
        match self {
            Prim::F32 | Prim::F64 => quote!(f64),
            Prim::U8 | Prim::U16 | Prim::U32 | Prim::Usize => quote!(u32),
            Prim::I32 => quote!(i32),
            Prim::Bool => quote!(bool),
            Prim::Str => quote!(String),
        }
    }

    /// `e`, an upstream value, as JS. A `usize` saturates.
    fn js_out(self, e: &TokenStream) -> TokenStream {
        match self {
            Prim::F32 => quote!(f64::from(#e)),
            Prim::U8 | Prim::U16 => quote!(u32::from(#e)),
            Prim::Usize => quote!(u32::try_from(#e).unwrap_or(u32::MAX)),
            Prim::Str => quote!(#e.clone()),
            Prim::F64 | Prim::U32 | Prim::I32 | Prim::Bool => quote!(#e),
        }
    }

    /// `e`, a JS value of type [`Prim::js_arg`], as upstream: an expression
    /// that may `?` on a number that is not an integer of the type. `name` is
    /// what the error calls it.
    pub(crate) fn js_in(self, e: &TokenStream, name: &str) -> TokenStream {
        let int = |t: TokenStream| quote!(napi_support::int::<#t>(#name, #e)?);
        match self {
            Prim::F32 => quote!(to_f32(#e)),
            Prim::U8 => int(quote!(u8)),
            Prim::U16 => int(quote!(u16)),
            Prim::U32 => int(quote!(u32)),
            Prim::I32 => int(quote!(i32)),
            Prim::Usize => int(quote!(usize)),
            Prim::F64 | Prim::Bool | Prim::Str => quote!(#e),
        }
    }
}

/// The small-vector types over an array (`X<[T; N]>`), by name: they
/// iterate by value, as a `Vec` does.
const INLINE_VECTORS: &[&str] = &["TinyVec", "SmallVec", "ArrayVec"];

/// What a method's receiver is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Recv {
    None,
    Ref,
    Mut,
    Value,
}

pub(crate) fn receiver(sig: &syn::Signature) -> Option<Recv> {
    match sig.inputs.first() {
        Some(FnArg::Receiver(r)) => match &r.kind {
            syn::ReceiverKind::Reference(_, _, m) => {
                Some(if m.is_some() { Recv::Mut } else { Recv::Ref })
            }
            syn::ReceiverKind::Value => Some(Recv::Value),
            // `self: Box<Self>` and the like.
            _ => None,
        },
        _ => Some(Recv::None),
    }
}

pub(crate) fn find_struct<'f>(files: &'f [syn::File], name: &str) -> Option<&'f syn::ItemStruct> {
    files.iter().flat_map(|f| &f.items).find_map(|i| match i {
        Item::Struct(s) if s.ident == name && is_pub(&s.vis) => Some(s),
        _ => None,
    })
}

/// A function's callback parameters, by name: `P` bounded by
/// `FnOnce(&[u8], u32) -> T` (inline or in the `where` clause) whose result
/// is another type parameter, with its inputs and that parameter's name.
fn callbacks(sig: &syn::Signature) -> BTreeMap<String, (Vec<Type>, String)> {
    let params: BTreeSet<String> = sig
        .generics
        .type_params()
        .map(|p| p.ident.to_string())
        .collect();
    let inline = sig
        .generics
        .type_params()
        .map(|p| (p.ident.to_string(), &p.bounds));
    let clause = sig
        .generics
        .where_clause
        .iter()
        .flat_map(|w| &w.predicates)
        .filter_map(|p| match p {
            syn::WherePredicate::Type(t) => Some((key(&t.bounded_ty)?, &t.bounds)),
            _ => None,
        });
    let mut out = BTreeMap::new();
    for (name, bounds) in inline.chain(clause) {
        for b in bounds {
            let syn::TypeParamBound::Trait(t) = b else {
                continue;
            };
            let Some(last) = t.path.segments.last() else {
                continue;
            };
            let syn::PathArguments::Parenthesized(f) = &last.arguments else {
                continue;
            };
            if !["FnOnce", "FnMut", "Fn"].contains(&last.ident.to_string().as_str()) {
                continue;
            }
            if let ReturnType::Type(_, r) = &f.output
                && let Some([result]) = segs(r).as_deref()
                && params.contains(result)
            {
                out.insert(
                    name.clone(),
                    (
                        f.inputs.iter().map(|a| a.ty.clone()).collect(),
                        result.clone(),
                    ),
                );
            }
        }
    }
    out
}

/// What JS passes for a zero-input `impl FnOnce() -> R` argument (`+ Send`,
/// `'static` and the like aside): `R`, or `X` when `R` is a type parameter
/// of `sig` bounded `Into<X>`, inline or in the `where` clause. The closure
/// then returns that value. Not a callback ([`callbacks`]): that is a named
/// type parameter, and JS passes nothing for it.
fn thunk(sig: &syn::Signature, ty: &Type) -> Option<Type> {
    let Type::ImplTrait(it) = ty else {
        return None;
    };
    let r = it.bounds.iter().find_map(|b| {
        let syn::TypeParamBound::Trait(t) = b else {
            return None;
        };
        let last = t.path.segments.last()?;
        let syn::PathArguments::Parenthesized(f) = &last.arguments else {
            return None;
        };
        if last.ident != "FnOnce" || !f.inputs.is_empty() {
            return None;
        }
        match &f.output {
            ReturnType::Type(_, r) => Some((**r).clone()),
            ReturnType::Default => None,
        }
    })?;
    let param = match segs(&r).as_deref() {
        Some([p]) if sig.generics.type_params().any(|t| t.ident == p) => p.clone(),
        _ => return Some(r),
    };
    // `Into<X>`: the one type argument of the bound's last segment.
    let into = |b: &syn::TypeParamBound| {
        let syn::TypeParamBound::Trait(t) = b else {
            return None;
        };
        let last = t.path.segments.last()?;
        let syn::PathArguments::AngleBracketed(a) = &last.arguments else {
            return None;
        };
        match (last.ident == "Into", a.args.first(), a.args.len()) {
            (true, Some(syn::GenericArgument::Type(x)), 1) => Some(x.clone()),
            _ => None,
        }
    };
    let inline = sig
        .generics
        .type_params()
        .filter(|t| t.ident == param)
        .flat_map(|t| &t.bounds);
    let clause = sig
        .generics
        .where_clause
        .iter()
        .flat_map(|w| &w.predicates)
        .filter_map(|p| match p {
            syn::WherePredicate::Type(t) if key(&t.bounded_ty).as_deref() == Some(&param) => {
                Some(&t.bounds)
            }
            _ => None,
        })
        .flatten();
    inline.chain(clause).find_map(into)
}

/// The doc of a function whose closure arguments `thunks` JS passes the
/// value of ([`thunk`], Q41): upstream's, without the paragraphs naming one
/// of them, which describe the closure (when it runs, what it may do), and
/// then what JS passes instead. A value of a copy-on-write class is shared
/// as it is at the call, which those paragraphs could not say.
///
/// When the summary (the first paragraph) goes, a constructor or factory
/// keeps one: `made` is its class's JS name, and the doc opens on what it
/// creates from the arguments.
fn thunk_docs(
    attrs: &[syn::Attribute],
    thunks: &[(Ident, bool)],
    made: Option<&str>,
) -> Vec<TokenStream> {
    let lines: Vec<String> = attrs
        .iter()
        .filter(|a| a.path().is_ident("doc"))
        .filter_map(|a| match &a.meta {
            syn::Meta::NameValue(syn::MetaNameValue {
                value:
                    syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(s),
                        ..
                    }),
                ..
            }) => Some(s.value()),
            _ => None,
        })
        .collect();
    let named = |p: &[String]| {
        thunks
            .iter()
            .any(|(t, _)| p.iter().any(|l| l.contains(&format!("`{t}`"))))
    };
    let mut kept: Vec<String> = Vec::new();
    let mut first = true;
    for p in lines.split(|l| l.trim().is_empty()) {
        if p.is_empty() {
            continue;
        }
        let summary = std::mem::take(&mut first);
        if named(p) {
            if summary && let Some(class) = made {
                let from: Vec<String> = thunks
                    .iter()
                    .map(|(t, _)| format!("`{}`", lower_camel(&t.to_string())))
                    .collect();
                kept.push(format!(" Creates a `{class}` from {}.", from.join(" and ")));
            }
            continue;
        }
        if !kept.is_empty() {
            kept.push(String::new());
        }
        kept.extend(p.iter().cloned());
    }
    for (t, cow) in thunks {
        let js = lower_camel(&t.to_string());
        if !kept.is_empty() {
            kept.push(String::new());
        }
        kept.push(format!(
            " `{js}` is the value itself: upstream takes a closure that returns it,"
        ));
        kept.push(" and JS passes the value, built before the call.".into());
        if *cow {
            kept.push(format!(
                " It is shared as it is now: a change made to `{js}` later copies it"
            ));
            kept.push(" first, and is not seen here.".into());
        }
    }
    kept.iter().map(|l| quote!(#[doc = #l])).collect()
}

/// The closure a callback gets, copying out each input it is handed (bytes,
/// a string, a number), and the type it returns: the value, or a tuple of
/// them. `None` when an input has no owned copy here.
fn copy_out(inputs: &[Type]) -> Option<(TokenStream, Type)> {
    let mut pats = Vec::new();
    let (mut vals, mut tys): (Vec<TokenStream>, Vec<TokenStream>) = (Vec::new(), Vec::new());
    for (i, ty) in inputs.iter().enumerate() {
        let a = format_ident!("__a{i}");
        let (r, inner) = deref(ty);
        let (val, owned) = match (r, inner) {
            (Some(false), Type::Slice(s)) if Prim::of(&s.elem) == Some(Prim::U8) => {
                (quote!(#a.to_vec()), quote!(Vec<u8>))
            }
            (Some(false), _) if matches!(segs(inner).as_deref(), Some([s]) if s == "str") => {
                (quote!(#a.to_string()), quote!(String))
            }
            (None, _) if Prim::of(inner).is_some() => (quote!(#a), quote!(#inner)),
            _ => return None,
        };
        pats.push(quote!(#a: #ty));
        vals.push(val);
        tys.push(owned);
    }
    let (body, ty) = match (vals.as_slice(), tys.as_slice()) {
        ([v], [t]) => (v.clone(), t.clone()),
        _ => (quote!((#(#vals),*)), quote!((#(#tys),*))),
    };
    Some((quote!(|#(#pats),*| #body), syn::parse2(ty).ok()?))
}

/// `conv`, an expression of `v`, applied to `value`: `value` itself when
/// `conv` is `v` alone.
fn bind(value: TokenStream, conv: TokenStream) -> TokenStream {
    if conv.to_string() == "v" {
        value
    } else {
        quote!({ let v = #value; #conv })
    }
}

/// Whether `files` define a public type called `name`, of any kind.
fn defines(files: &[syn::File], name: &str) -> bool {
    files
        .iter()
        .flat_map(|f| &f.items)
        .filter_map(crate::sources::item_ident)
        .any(|i| i == name)
}

/// `impl <Trait> for <ty>`: the impl, found by the trait's last segment.
fn trait_impl<'f>(files: &'f [syn::File], ty: &str, tr: &str) -> Option<&'f syn::ItemImpl> {
    files.iter().flat_map(|f| &f.items).find_map(|i| match i {
        Item::Impl(imp)
            if imp
                .trait_
                .as_ref()
                .is_some_and(|(p, _)| p.segments.last().is_some_and(|s| s.ident == tr))
                && self_ident(imp).is_some_and(|id| id == ty) =>
        {
            Some(imp)
        }
        _ => None,
    })
}

/// The traits `ty` implements (`impl <Trait> for <ty>`), by last segment, as
/// [`trait_impl`] matches them.
fn trait_impls<'f>(files: &'f [syn::File], ty: &'f str) -> impl Iterator<Item = String> + 'f {
    files
        .iter()
        .flat_map(|f| &f.items)
        .filter_map(move |i| match i {
            Item::Impl(imp) if self_ident(imp).is_some_and(|id| id == ty) => imp
                .trait_
                .as_ref()
                .and_then(|(p, _)| p.segments.last())
                .map(|s| s.ident.to_string()),
            _ => None,
        })
}

fn holding(files: &[syn::File], name: &str) -> Holding {
    if derives(files, name, "Copy") {
        return Holding::Value;
    }
    let (mut consumes, mut mutates) = (false, false);
    for imp in inherent_impls(files, name) {
        for it in &imp.items {
            let ImplItem::Fn(f) = it else { continue };
            if !is_pub(&f.vis) {
                continue;
            }
            match receiver(&f.sig) {
                Some(Recv::Value) => consumes = true,
                Some(Recv::Mut) => mutates = true,
                _ => {}
            }
        }
    }
    match (consumes, mutates) {
        (true, _) => Holding::Owned,
        (false, true) if derives(files, name, "Clone") => Holding::SharedCow,
        (false, true) => Holding::Owned,
        (false, false) => Holding::Shared,
    }
}

/// The views a type's methods borrow: each public `&mut self` method taking
/// nothing else and returning a type with a lifetime (`V<'_>`), as the
/// view's name and the method's.
fn view_methods(files: &[syn::File], name: &str) -> Vec<(String, String)> {
    inherent_impls(files, name)
        .flat_map(|imp| &imp.items)
        .filter_map(|it| match it {
            ImplItem::Fn(f)
                if is_pub(&f.vis)
                    && receiver(&f.sig) == Some(Recv::Mut)
                    && f.sig.inputs.len() == 1 =>
            {
                let ReturnType::Type(_, t) = &f.sig.output else {
                    return None;
                };
                let Shape::Path { segs, args } = Shape::of(t) else {
                    return None;
                };
                let borrows = args
                    .iter()
                    .any(|a| matches!(a, syn::GenericArgument::Lifetime(_)));
                let view = segs.last().filter(|_| borrows)?;
                Some((view.clone(), f.sig.ident.to_string()))
            }
            _ => None,
        })
        .collect()
}

/// The public fields, when every field is public and of a [`Prim`] type and
/// the struct can be built from them (not `#[non_exhaustive]`).
fn plain_fields(st: &syn::ItemStruct) -> Vec<(Ident, Prim)> {
    let Fields::Named(named) = &st.fields else {
        return Vec::new();
    };
    if st.attrs.iter().any(|a| a.path().is_ident("non_exhaustive")) {
        return Vec::new();
    }
    let fields: Option<Vec<_>> = named
        .named
        .iter()
        .map(|f| {
            (is_pub(&f.vis))
                .then(|| Prim::of(&f.ty).map(|p| (f.ident.clone().unwrap(), p)))
                .flatten()
        })
        .collect();
    fields.unwrap_or_default()
}

/// What one generated function hands napi: its parameters, the statements
/// before the call, and the call's arguments.
pub(crate) struct Args {
    pub(crate) params: Vec<TokenStream>,
    pub(crate) pre: Vec<TokenStream>,
    pub(crate) fwd: Vec<TokenStream>,
}

/// How a returned value becomes JS: its JS type, and the expression that
/// converts `__v`.
pub(crate) struct Ret {
    pub(crate) ty: TokenStream,
    pub(crate) conv: TokenStream,
}

/// Why a function or method was left out.
pub(crate) type Why = (Reason, Option<Box<Type>>);

impl<'a> Classes<'a> {
    /// The table of `Config::classes`, over `sources`.
    pub fn new(sources: Vec<Source<'a>>, config: Config) -> Self {
        let mut classes = Vec::new();
        for (root, name) in config.classes {
            let source = sources
                .iter()
                .position(|s| s.root == *root)
                .unwrap_or_else(|| panic!("Config::classes: no source with root {root}"));
            let files = sources[source].files;
            let st = find_struct(files, name)
                .unwrap_or_else(|| panic!("upstream: `pub struct {name}` not found in {root}"));
            assert!(
                st.generics.params.is_empty(),
                "{root}::{name}: a class cannot have generic parameters"
            );
            let holding = holding(files, name);
            let plain = match holding {
                Holding::Value | Holding::Owned => plain_fields(st),
                Holding::Shared | Holding::SharedCow | Holding::Projected => Vec::new(),
            };
            classes.push(Class {
                source,
                name: name.to_string(),
                holding,
                plain,
                shared_name: false,
                of: None,
            });
        }
        let unions = crate::project::projections(&sources, &mut classes, &config);
        let ns = |c: &Class| config.namespace_of(sources[c.source].root);
        for i in 0..classes.len() {
            classes[i].shared_name = classes
                .iter()
                .any(|o| o.name == classes[i].name && ns(o) != ns(&classes[i]));
        }
        Classes {
            sources,
            classes,
            unions,
            errors: RefCell::new(BTreeSet::new()),
            inputs: RefCell::new(BTreeMap::new()),
            config,
        }
    }

    /// The JS names more than one namespace gives a class: [`namespaced`]
    /// lets them be, because every instance of them is built by the class it
    /// is called on (see [`Class::shared_name`]).
    ///
    /// [`namespaced`]: crate::emit::namespaced
    pub fn shared_names(&self) -> BTreeSet<String> {
        self.classes
            .iter()
            .filter(|c| c.shared_name)
            .map(|c| c.name.clone())
            .collect()
    }

    /// The classes held by value (`Copy`), by upstream name, each with
    /// whether it is plain data and the root of its source: what
    /// `Vocab::classes` and `Vocab::plain` start from.
    pub fn by_value(&self) -> impl Iterator<Item = (&str, bool, &str)> {
        self.classes
            .iter()
            .filter(|c| c.holding == Holding::Value)
            .map(|c| {
                (
                    c.name.as_str(),
                    !c.plain.is_empty(),
                    self.sources[c.source].root,
                )
            })
    }

    /// The classes held behind an `Arc` (`Shared`, `SharedCow`), by upstream
    /// name, each with the root of its source: what `Vocab::shared` starts
    /// from.
    pub fn behind_arc(&self) -> impl Iterator<Item = (&str, &str)> {
        self.classes
            .iter()
            .filter(|c| matches!(c.holding, Holding::Shared | Holding::SharedCow))
            .map(|c| (c.name.as_str(), self.sources[c.source].root))
    }

    /// The classes held behind an `Arc`, read-only (`Shared`), by upstream
    /// name, each with the root of its source and the traits its type
    /// implements: what `Vocab::dyn_providers` starts from.
    pub fn shared_impls(&self) -> impl Iterator<Item = (&str, &str, Vec<String>)> {
        self.classes
            .iter()
            .filter(|c| c.holding == Holding::Shared)
            .map(|c| {
                let files = self.sources[c.source].files;
                (
                    c.name.as_str(),
                    self.sources[c.source].root,
                    trait_impls(files, &c.name).collect(),
                )
            })
    }

    /// The classes not held by value whose upstream type is `Clone`, by
    /// upstream name, each with the root of its source: what `Vocab::owned`
    /// starts from (`Js::Owned`).
    pub fn by_clone(&self) -> impl Iterator<Item = (&str, &str)> {
        self.classes
            .iter()
            .filter(|c| {
                c.holding != Holding::Value
                    && derives(self.sources[c.source].files, &c.name, "Clone")
            })
            .map(|c| (c.name.as_str(), self.sources[c.source].root))
    }

    /// Those of [`Classes::by_clone`] held as a projection: what
    /// `Vocab::projected` starts from.
    pub fn by_projection(&self) -> impl Iterator<Item = (&str, &str)> {
        self.by_clone().filter(|(name, root)| {
            self.classes.iter().any(|c| {
                c.holding == Holding::Projected
                    && c.name == *name
                    && self.sources[c.source].root == *root
            })
        })
    }

    /// Whether `ty` (an upstream root-relative key such as `a::Ty` or `Ty`)
    /// is a listed class of the source at `root`.
    pub fn lists(&self, root: &str, ty: &str) -> bool {
        self.classes
            .iter()
            .any(|c| self.sources[c.source].root == root && c.name == bare(ty))
    }

    /// The source a type named by `segs` in source `ctx` is in, among those
    /// `has` accepts: `ctx` itself for a bare name, the source whose root
    /// ends with the qualifier for a qualified one (`alt::Color` is in
    /// `toy::alt`), and otherwise the only one that has it.
    pub(crate) fn resolve(
        &self,
        ctx: usize,
        segs: &[String],
        has: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        let (name, quals) = segs.split_last()?;
        let n = self.sources.len();
        let local = quals.is_empty() || matches!(quals, [q] if q == "crate" || q == "self");
        if local {
            if has(ctx) {
                return Some(ctx);
            }
            // `crate::Ty` from a module of the same crate.
            let krate = |s: usize| self.sources[s].root.split("::").next();
            let same: Vec<usize> = (0..n)
                .filter(|&s| krate(s) == krate(ctx) && has(s))
                .collect();
            if let [s] = same[..] {
                return Some(s);
            }
            // A bare name `ctx` defines itself is its own, listed or not.
            if defines(self.sources[ctx].files, name) {
                return None;
            }
        } else {
            let q = quals.join("::");
            if let Some(s) = (0..n).find(|&s| {
                let root = self.sources[s].root;
                (root == q || root.ends_with(&format!("::{q}"))) && has(s)
            }) {
                return Some(s);
            }
        }
        // A re-export, reached by another crate's name: the only one.
        let all: Vec<usize> = (0..n).filter(|&s| has(s)).collect();
        match all[..] {
            [s] => Some(s),
            _ => None,
        }
    }

    /// The class `ty` names from source `ctx`, `this` being `Self`.
    pub(crate) fn class_of(&self, ctx: usize, this: Option<usize>, ty: &Type) -> Option<usize> {
        let segs = segs(ty)?;
        if segs == ["Self"] {
            return this;
        }
        // A class has no generic parameter (`Classes::new`), so a type with
        // arguments is another of the same name: `std::cell::Cell<T>` is not
        // a listed `Cell`, which the re-export fallback below would take it
        // for.
        if matches!(Shape::of(ty), Shape::Path { args, .. } if !args.is_empty()) {
            return None;
        }
        let name = segs.last()?;
        let s = self.resolve(ctx, &segs, |s| {
            self.classes
                .iter()
                .any(|c| c.source == s && c.name == *name)
        })?;
        let c = self
            .classes
            .iter()
            .position(|c| c.source == s && c.name == *name)?;
        // A re-export reaches a class by another crate's name, but another
        // crate's type of the same name is never a projection
        // (`other::Path` is not a projected `Path`).
        let quals = &segs[..segs.len() - 1];
        let foreign = !quals.is_empty()
            && !matches!(quals, [q] if q == "crate" || q == "self")
            && !self.sources[s].root.ends_with(&quals.join("::"));
        (!foreign || self.classes[c].holding != Holding::Projected).then_some(c)
    }

    /// The class an argument `&mut <segs>` is a view of, and its method
    /// borrowing the view: `Config::views` lists it, or exactly one `&mut
    /// self` method of a listed class, taking nothing else, returns it with a
    /// lifetime (`as_view(&mut self) -> CanvasView<'_>`). Two such methods
    /// are ambiguous, and an entry settles which.
    pub(crate) fn view_of(
        &self,
        ctx: usize,
        this: Option<usize>,
        segs: &[String],
    ) -> Option<(usize, Ident)> {
        let last = segs.last()?;
        let (class, via, derived) = match self.config.views.iter().find(|v| v.ty == last) {
            Some(v) => {
                crate::used::mark("Config::views", v.ty);
                (v.class.to_string(), v.via.to_string(), None)
            }
            None => {
                let mut found = self.classes.iter().enumerate().flat_map(|(i, c)| {
                    view_methods(self.sources[c.source].files, &c.name)
                        .into_iter()
                        .filter(|(ty, _)| ty == last)
                        .map(move |(_, via)| (i, via))
                });
                let (i, via) = found.next()?;
                if found.next().is_some() {
                    return None;
                }
                (self.classes[i].name.clone(), via, Some(i))
            }
        };
        // Resolved where the view is named: the class of that crate.
        let mut class_segs = segs.to_vec();
        *class_segs.last_mut()? = class;
        let fake: Type = syn::parse_str(&class_segs.join("::")).ok()?;
        let c = self.class_of(ctx, this, &fake)?;
        derived
            .is_none_or(|i| i == c)
            .then(|| (c, format_ident!("{via}")))
    }

    pub(crate) fn ident(&self, c: usize) -> Ident {
        format_ident!("{}", self.classes[c].name)
    }

    /// The upstream path of a type of source `s`.
    pub(crate) fn path(&self, s: usize, name: &str) -> TokenStream {
        let src = &self.sources[s];
        let root: TokenStream = src.root.parse().expect("a source root that is a path");
        upstream_path(name, src.modules, &root)
    }

    /// Wraps an upstream value `v` of class `c`, by value.
    fn wrapped(&self, c: usize, v: &TokenStream) -> TokenStream {
        let id = self.ident(c);
        quote!(#id::__from(#v))
    }

    /// `&[T]` or `&mut [T]` of a plain-data class `T` held by value: the
    /// class, and whether the slice is `&mut`.
    fn plain_slice(&self, ctx: usize, this: Option<usize>, ty: &Type) -> Option<(usize, bool)> {
        let (Some(mutable), Type::Slice(s)) = deref(ty) else {
            return None;
        };
        let c = self.class_of(ctx, this, &s.elem)?;
        let class = &self.classes[c];
        (class.holding == Holding::Value && !class.plain.is_empty()).then_some((c, mutable))
    }

    /// The class `C` of an argument `Arc<C>` taken by value (`r` none),
    /// when `C` is held behind an `Arc` (`Shared`, `SharedCow`): the
    /// instance's `Arc` is what the call takes, shared.
    pub(crate) fn arc_class(
        &self,
        ctx: usize,
        this: Option<usize>,
        r: Option<bool>,
        ty: &Type,
    ) -> Option<usize> {
        let Shape::Arc(held) = Shape::of(ty) else {
            return None;
        };
        let c = self.class_of(ctx, this, held).filter(|_| r.is_none())?;
        matches!(
            self.classes[c].holding,
            Holding::Shared | Holding::SharedCow
        )
        .then_some(c)
    }

    /// One argument, or why it has no JS form.
    fn arg(
        &self,
        ctx: usize,
        this: Option<usize>,
        pat: &Ident,
        ty: &Type,
        bounds: &BTreeMap<String, Option<Bound>>,
        vocab: &Vocab,
    ) -> Option<(TokenStream, Option<TokenStream>, TokenStream)> {
        let name = lower_camel(&pat.to_string());
        let (r, inner) = deref(ty);
        let segs = segs(inner);
        // A generic parameter, through its bound.
        if let Some([p]) = segs.as_deref()
            && let Some(b) = bounds.get(p)
        {
            let ok = r.is_none() && b.is_some();
            return ok.then(|| (quote!(#pat: String), None, quote!(#pat)));
        }
        if let (Some(false), Type::Slice(s)) = (r, inner)
            && Prim::of(&s.elem) == Some(Prim::U8)
        {
            return Some((quote!(#pat: Uint8Array), None, quote!(&#pat)));
        }
        if r == Some(false) && matches!(segs.as_deref(), Some([s]) if s == "str") {
            return Some((quote!(#pat: String), None, quote!(&#pat)));
        }
        if r.is_none() && matches!(Shape::of(inner), Shape::Vec(e) if Prim::of(e) == Some(Prim::U8))
        {
            return Some((quote!(#pat: Uint8Array), None, quote!(#pat.to_vec())));
        }
        if r.is_none()
            && let Some(p) = Prim::of(inner)
        {
            let js = p.js_arg();
            let same = quote!(#pat);
            let conv = p.js_in(&same, &name);
            let pre = (conv.to_string() != same.to_string()).then(|| quote!(let #pat = #conv;));
            return Some((quote!(#pat: #js), pre, quote!(#pat)));
        }
        // A slice of a plain-data class: an array of its `<Name>Object`,
        // converted into a vector for the call. A `&mut` one is lent and
        // the function returns it (`Classes::function`).
        if let Some((c, mutable)) = self.plain_slice(ctx, this, ty) {
            let obj = format_ident!("{}Object", self.classes[c].name);
            let tmp = format_ident!("__{pat}");
            let (bind, lend) = if mutable {
                (quote!(let mut #tmp), quote!(&mut #tmp))
            } else {
                (quote!(let #tmp), quote!(&#tmp))
            };
            return Some((
                quote!(#pat: Vec<#obj>),
                Some(quote! {
                    #bind = #pat
                        .into_iter()
                        .map(#obj::__upstream)
                        .collect::<Result<Vec<_>, String>>()?;
                }),
                lend,
            ));
        }
        // `Arc<C>` by value, `C` a class behind an `Arc`: its `Arc`, shared.
        if let Some(c) = self.arc_class(ctx, this, r, inner) {
            let id = self.ident(c);
            let tmp = format_ident!("__{pat}");
            return Some((
                quote!(#pat: &#id),
                Some(quote!(let #tmp = #pat.__ref()?.clone();)),
                quote!(#tmp),
            ));
        }
        if let Some(c) = self.class_of(ctx, this, inner) {
            let id = self.ident(c);
            use Holding::*;
            let fwd = match (r, self.classes[c].holding) {
                (None, Value) => quote!(*#pat.__ref()?),
                (Some(false), Value | Owned | Shared | SharedCow) => quote!(#pat.__ref()?),
                (Some(false), Projected) => quote!(#pat.__ref()?.get()),
                (Some(true), Value | Owned) => quote!(#pat.__mut()?),
                (Some(true), SharedCow) => quote!(std::sync::Arc::make_mut(#pat.__mut()?)),
                _ => return None,
            };
            let param = if r == Some(true) {
                quote!(#pat: &mut #id)
            } else {
                quote!(#pat: &#id)
            };
            // Resolved before the call: `?` cannot run inside it.
            let tmp = format_ident!("__{pat}");
            return Some((param, Some(quote!(let #tmp = #fwd;)), quote!(#tmp)));
        }
        if r == Some(false)
            && let Some(u) = self.union_of(ctx, inner)
        {
            return Some(self.union_arg(u, pat));
        }
        let segs = segs?;
        let last = segs.last()?;
        // A view (`Classes::view_of`): borrowed from its class for the call.
        if r == Some(true)
            && let Some((c, via)) = self.view_of(ctx, this, &segs)
        {
            let id = self.ident(c);
            let from = match self.classes[c].holding {
                Holding::Owned | Holding::Value => quote!(#pat.__mut()?),
                Holding::SharedCow => quote!(std::sync::Arc::make_mut(#pat.__mut()?)),
                Holding::Shared | Holding::Projected => return None,
            };
            let tmp = format_ident!("__{pat}");
            return Some((
                quote!(#pat: &mut #id),
                Some(quote!(let mut #tmp = #from.#via();)),
                quote!(&mut #tmp),
            ));
        }
        // An option object (`Config::option_objects`): optional, `Default`
        // under what JS provided.
        if r == Some(false) && self.config.option_objects.contains(&last.as_str()) {
            let s = self.resolve(ctx, &segs, |s| {
                crate::sources::has_default(self.sources[s].files, last)
            })?;
            let o = format_ident!("{last}");
            let tmp = format_ident!("__{pat}");
            // One borrowing lists JS passed converts them first, and keeps
            // both alive for the call.
            let pre = if crate::option::has_input_lists(self.sources[s].files, last) {
                let (own, lists) = (format_ident!("__{pat}_o"), format_ident!("__{pat}_l"));
                quote! {
                    let #own = #pat.unwrap_or_default();
                    let #lists = #own.lists()?;
                    let #tmp = #own.to_upstream(&#lists)?;
                }
            } else if crate::option::has_dyn_borrows(self.sources[s].files, last) {
                // One borrowing trait objects: built apart from their
                // owners, then lent them for the call.
                let (own, owners) = (format_ident!("__{pat}_o"), format_ident!("__{pat}_w"));
                quote! {
                    let (#own, #owners) = #pat.unwrap_or_default().parts()?;
                    let #tmp = #owners.attach(#own);
                }
            } else {
                quote! {
                    let #tmp = #pat.unwrap_or_default().to_upstream()?;
                }
            };
            // Taken strictly (`napi_support::Strict`): a key it does not
            // read throws instead of setting nothing.
            let ts = format!(
                "{} | undefined | null",
                self.config.js_name(self.sources[s].root, last)
            );
            let pre = quote! {
                let #pat = #pat.map(napi_support::Strict::into_inner);
                #pre
            };
            return Some((
                quote!(#[napi(ts_arg_type = #ts)] #pat: Option<napi_support::Strict<#o>>),
                Some(pre),
                quote!(&#tmp),
            ));
        }
        // An input enum (`emit::is_input`), converted for the call from
        // the `{ type, value }` JS passed: lent where upstream borrows it,
        // given where it takes it.
        if r != Some(true)
            && self
                .resolve(ctx, &segs, |s| {
                    crate::emit::is_input(self.sources[s].files, last, &self.config)
                })
                .is_some()
        {
            let e = format_ident!("{last}");
            let tmp = format_ident!("__{pat}");
            return Some((
                quote!(#pat: #e),
                Some(quote!(let #tmp = #pat.to_upstream()?;)),
                if r.is_some() {
                    quote!(&#tmp)
                } else {
                    quote!(#tmp)
                },
            ));
        }
        // A data type taken by value: its `<Name>Object`, built for the call
        // from the fields' input forms (`Classes::data_input`).
        if r.is_none()
            && let Some(obj) = self.data_input(ctx, &segs, vocab)
        {
            let tmp = format_ident!("__{pat}");
            return Some((
                quote!(#pat: #obj),
                Some(quote!(let #tmp = #pat.into_upstream()?;)),
                quote!(#tmp),
            ));
        }
        None
    }

    /// The input form of the data type `segs` names from source `ctx`
    /// (`Vocab::objects`, `Vocab::values`), its ident: `<Name>Object`, a
    /// plain object of the struct's fields, each in its input form, and an
    /// `into_upstream(self)` that builds the struct from them. The reverse of
    /// the output form, through the paths an argument already has: a class
    /// held by value is its instance, copied; an input enum its `{ type,
    /// value }` (one some member takes, `emit::input_enums`), its bytes
    /// copied into a fresh `Arc`; an enum, a number, a string, a boolean, a
    /// number newtype, or a list of pairs of those as they are. A number
    /// that does not fit throws, as an argument does, and so does an empty
    /// list `Config::non_empty` names.
    ///
    /// `None` when the struct has a private field, a generic parameter or
    /// `#[non_exhaustive]` (JS could not build every value), or a field with
    /// no input form.
    fn data_input(&self, ctx: usize, segs: &[String], vocab: &Vocab) -> Option<Ident> {
        let name = segs.last()?;
        if !vocab.objects.contains(name) && !vocab.values.contains(name) {
            return None;
        }
        let s = self.resolve(ctx, segs, |s| {
            crate::vocab::struct_fields_opt(self.sources[s].files, name).is_some()
        })?;
        let key = (s, name.clone());
        if !self.inputs.borrow().contains_key(&key) {
            let code = self.data_input_code(s, name, vocab);
            self.inputs.borrow_mut().insert(key.clone(), code);
        }
        self.inputs.borrow()[&key]
            .is_some()
            .then(|| format_ident!("{name}Object"))
    }

    /// [`Classes::data_input`]'s code for struct `name` of source `s`.
    fn data_input_code(&self, s: usize, name: &str, vocab: &Vocab) -> Option<TokenStream> {
        let st = self.sources[s]
            .files
            .iter()
            .flat_map(|f| &f.items)
            .find_map(|i| match i {
                Item::Struct(st) if st.ident == name && is_pub(&st.vis) => Some(st),
                _ => None,
            })?;
        let open = !st.attrs.iter().any(|a| a.path().is_ident("non_exhaustive"));
        if !open || st.generics.params.iter().next().is_some() {
            return None;
        }
        let Fields::Named(named) = &st.fields else {
            return None;
        };
        let (mut decls, mut inits, mut borrows) = (Vec::new(), Vec::new(), false);
        // The `Config::non_empty` fields checked: matched once the form is
        // emitted, which a later field without one forbids.
        let mut non_empty = Vec::new();
        for f in &named.named {
            if !is_pub(&f.vis) {
                return None;
            }
            let id = f.ident.clone()?;
            let label = format!("{name}.{}", lower_camel(&id.to_string()));
            let (ty, conv, borrowed) = self.input_field(s, &f.ty, &label, vocab)?;
            borrows |= borrowed;
            let check = self
                .config
                .non_empty
                .contains(&(name, id.to_string().as_str()))
                .then(|| {
                    non_empty.push(format!("{name}.{id}"));
                    let why = format!("{label} may not be empty");
                    quote! {
                        if v.is_empty() {
                            return Err(napi_support::thrown("InvalidArg", #why));
                        }
                    }
                });
            let doc = docs(&f.attrs);
            decls.push(quote! { #(#doc)* pub #id: #ty, });
            let value = bind(quote!(self.#id), conv);
            inits.push(match check {
                Some(check) => quote! { #id: { let v = #value; #check v }, },
                None => quote! { #id: #value, },
            });
        }
        let obj = format_ident!("{name}Object");
        let up = self.path(s, name);
        let (generics, anon) = if borrows {
            (quote!(<'a>), quote!(<'_>))
        } else {
            (TokenStream::new(), TokenStream::new())
        };
        let doc = format!(
            " Every public field of `{name}`, as a plain object: what a member taking one by value reads."
        );
        for e in non_empty {
            crate::used::mark("Config::non_empty", &e);
        }
        Some(quote! {
            #[doc = #doc]
            #[napi(object, object_to_js = false)]
            pub struct #obj #generics {
                #(#decls)*
            }

            impl #obj #anon {
                #[doc = " The upstream value, built from the fields."]
                fn into_upstream(self) -> Result<#up, String> {
                    Ok(#up { #(#inits)* })
                }
            }
        })
    }

    /// One field of a data type's input form ([`Classes::data_input`]), of
    /// source `s`: its JS type, the expression converting `v` (the JS
    /// value, owned) for upstream, and whether it borrows an instance.
    fn input_field(
        &self,
        s: usize,
        ty: &Type,
        label: &str,
        vocab: &Vocab,
    ) -> Option<(TokenStream, TokenStream, bool)> {
        // A class held by value: its instance, copied.
        if let Some(c) = self.class_of(s, None, ty) {
            if self.classes[c].holding != Holding::Value {
                return None;
            }
            let id = self.ident(c);
            return Some((quote!(ClassInstance<'a, #id>), quote!(*v.__ref()?), true));
        }
        let segs = segs(ty);
        // An input enum: its `{ type, value }`.
        if let Some(segs) = &segs
            && let Some(last) = segs.last()
            && self
                .resolve(s, segs, |s| {
                    crate::emit::is_input(self.sources[s].files, last, &self.config)
                })
                .is_some()
        {
            let e = format_ident!("{last}");
            return Some((quote!(#e), quote!(v.to_upstream()?), false));
        }
        let js = vocab.classify(ty)?;
        // A list of pairs (`Vec<(String, Lang)>`): each element as a field.
        if let Js::TupleList(elems) = &js {
            let (mut tys, mut convs, mut pats) = (Vec::new(), Vec::new(), Vec::new());
            for (i, (t, j)) in elems.iter().enumerate() {
                let (ty, conv) = self.input_scalar(s, t, j, label, vocab)?;
                let x = format_ident!("x{i}");
                convs.push(bind(quote!(#x), conv));
                tys.push(ty);
                pats.push(x);
            }
            return Some((
                quote!(Vec<(#(#tys),*)>),
                quote! {
                    v.into_iter()
                        .map(|(#(#pats),*)| Ok((#(#convs),*)))
                        .collect::<Result<Vec<_>, String>>()?
                },
                false,
            ));
        }
        self.input_scalar(s, ty, &js, label, vocab)
            .map(|(t, c)| (t, c, false))
    }

    /// A value of type `ty` of source `s`, mapped as `js`, in its input form
    /// ([`Classes::input_field`]): its JS type and the expression converting
    /// `v`. A number, a string, a boolean, an enum or a number newtype.
    fn input_scalar(
        &self,
        s: usize,
        ty: &Type,
        js: &Js,
        label: &str,
        vocab: &Vocab,
    ) -> Option<(TokenStream, TokenStream)> {
        Some(match js {
            Js::Bool => (quote!(bool), quote!(v)),
            Js::Str => (quote!(String), quote!(v)),
            Js::StrList => (quote!(Vec<String>), quote!(v)),
            Js::Path => (quote!(String), quote!(v.into())),
            Js::F64 => (quote!(f64), quote!(v)),
            Js::F32 => (quote!(f64), quote!(to_f32(v))),
            Js::U8 | Js::U16 | Js::U32 | Js::I16 | Js::I32 => {
                (quote!(f64), quote!(napi_support::int(#label, v)?))
            }
            Js::Enum => {
                let e = enum_ident(&key(vocab.resolve(ty))?);
                (quote!(#e), quote!(v.into()))
            }
            // `Weight(pub u16)`: built from the number, which must fit.
            Js::IntNewtype(k) => {
                let at = self.resolve(s, std::slice::from_ref(k), |s| {
                    defines(self.sources[s].files, k)
                })?;
                let path = self.path(at, k);
                (quote!(f64), quote!(#path(napi_support::int(#label, v)?)))
            }
            _ => return None,
        })
    }

    /// The expression turning an error `e` of type `ty` into what is thrown:
    /// an upstream enum's variant name as `code`; `GenericFailure` for an
    /// error type no source defines.
    pub(crate) fn thrown(&self, ctx: usize, ty: Option<&Type>) -> TokenStream {
        let found = ty.and_then(|ty| {
            let segs = segs(ty)?;
            let name = segs.last()?.clone();
            let s = self.resolve(ctx, &segs, |s| {
                find_enum(self.sources[s].files, &name)
                    .is_some_and(|e| !e.attrs.iter().any(|a| a.path().is_ident("non_exhaustive")))
            })?;
            Some((s, name))
        });
        let Some((s, name)) = found else {
            return quote!(|e| napi_support::thrown("GenericFailure", e));
        };
        let e = find_enum(self.sources[s].files, &name).expect("resolved above");
        let path = self.path(s, &name);
        let arms = e.variants.iter().map(|v| {
            let (id, code) = (&v.ident, v.ident.to_string());
            let rest = match &v.fields {
                Fields::Unit => quote!(),
                Fields::Unnamed(_) => quote!((..)),
                Fields::Named(_) => quote!({ .. }),
            };
            quote!(#path::#id #rest => #code,)
        });
        self.errors.borrow_mut().insert((s, name));
        quote!(|e| {
            let code = match &e { #(#arms)* };
            napi_support::thrown(code, &e)
        })
    }

    /// How a returned upstream `ty` becomes JS, or why it cannot. `own` is
    /// whether this is the class's own constructor or factory, the only
    /// place a class with a shared name may be returned; `with_self` whether
    /// the expression may use `self` (a method, not a static).
    pub(crate) fn ret(
        &self,
        ctx: usize,
        this: Option<usize>,
        ty: &Type,
        own: bool,
        with_self: bool,
        vocab: &Vocab,
    ) -> Result<Ret, Reason> {
        let v = quote!(__v);
        if Shape::of(ty).is_unit() {
            return Ok(Ret {
                ty: quote!(()),
                conv: v,
            });
        }
        let (r, inner) = deref(ty);
        if let Type::Slice(s) = inner
            && r == Some(false)
            && Prim::of(&s.elem) == Some(Prim::U8)
        {
            return Ok(Ret {
                ty: quote!(Buffer),
                conv: quote!(#v.to_vec().into()),
            });
        }
        if r.is_none() && matches!(Shape::of(inner), Shape::Vec(e) if Prim::of(e) == Some(Prim::U8))
        {
            return Ok(Ret {
                ty: quote!(Buffer),
                conv: quote!(#v.into()),
            });
        }
        if r == Some(false) && matches!(segs(inner).as_deref(), Some([s]) if s == "str") {
            return Ok(Ret {
                ty: quote!(String),
                conv: quote!(#v.to_string()),
            });
        }
        if r.is_none()
            && let Some(p) = Prim::of(inner)
        {
            let conv = match p {
                Prim::Str => v,
                _ => p.js_out(&v),
            };
            return Ok(Ret { ty: p.js(), conv });
        }
        // A tuple of numbers, booleans, strings or bytes: an array, `[A, B]`.
        if let (None, Type::Tuple(t)) = (r, inner)
            && t.elems.len() > 1
            && let Some(elems) = t
                .elems
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    let i = syn::Index::from(i);
                    let at = quote!(#v.#i);
                    if matches!(Shape::of(e), Shape::Vec(b) if Prim::of(b) == Some(Prim::U8)) {
                        return Some((quote!(Buffer), quote!(#at.into())));
                    }
                    if let Some(p) = Prim::of(e) {
                        return Some((p.js(), p.js_out(&at)));
                    }
                    // Anything else the vocabulary maps for a getter: a
                    // union, a class held by value.
                    let js = vocab.classify(e)?;
                    js_conv(&js, e, vocab, &at, Site::Getter)
                        .filter(|c| !c.is_result)
                        .map(|c| (c.ty, c.expr))
                })
                .collect::<Option<Vec<_>>>()
        {
            let (tys, convs): (Vec<_>, Vec<_>) = elems.into_iter().unzip();
            return Ok(Ret {
                ty: quote!((#(#tys),*)),
                conv: quote!((#(#convs),*)),
            });
        }
        // `Arc<T>` of a class holding an `Arc`.
        if let Shape::Arc(held) = Shape::of(inner)
            && let Some(c) = self.class_of(ctx, this, held)
            && matches!(
                self.classes[c].holding,
                Holding::Shared | Holding::SharedCow
            )
        {
            if self.classes[c].shared_name && !own {
                return Err(Reason::SharedName);
            }
            let id = self.ident(c);
            let arc = match r {
                Some(_) => quote!(std::sync::Arc::clone(#v)),
                None => v,
            };
            return Ok(Ret {
                ty: quote!(#id),
                conv: quote!(#id::wrap(#arc)),
            });
        }
        // Several values of a class held by value: a `Vec<T>`, or an inline
        // vector over an array (`TinyVec<[T; N]>`). Either iterates by value;
        // another generic over an array (`Box`, `Cell`) need not.
        if r.is_none()
            && let Some(item) = match Shape::of(inner) {
                Shape::Vec(elem) => Some(elem),
                s if s.last().is_some_and(|l| INLINE_VECTORS.contains(&l)) => {
                    match s.type_args()[..] {
                        [Type::Array(a)] => Some(&*a.elem),
                        _ => None,
                    }
                }
                _ => None,
            }
            && let Some(c) = self.class_of(ctx, this, item)
            && self.classes[c].holding == Holding::Value
        {
            if self.classes[c].shared_name && !own {
                return Err(Reason::SharedName);
            }
            let id = self.ident(c);
            let each = self.wrapped(c, &quote!(x));
            return Ok(Ret {
                ty: quote!(Vec<#id>),
                conv: quote!(#v.into_iter().map(|x| #each).collect()),
            });
        }
        if let Some(c) = self.class_of(ctx, this, inner) {
            if self.classes[c].shared_name && !own {
                return Err(Reason::SharedName);
            }
            let id = self.ident(c);
            let conv = match (r, self.classes[c].holding) {
                (None, _) => self.wrapped(c, &v),
                (Some(false), Holding::Value) => self.wrapped(c, &quote!(*#v)),
                // A borrow of a class whose value is `Clone`, out of a
                // receiver it is not projected from: a copy of it (`Classes::
                // by_clone`), as a getter hands one out.
                (Some(false), Holding::Shared | Holding::SharedCow)
                    if derives(
                        self.sources[self.classes[c].source].files,
                        &self.classes[c].name,
                        "Clone",
                    ) =>
                {
                    self.wrapped(c, &quote!((#v).clone()))
                }
                _ => return Err(Reason::Returns),
            };
            return Ok(Ret {
                ty: quote!(#id),
                conv,
            });
        }
        // What the vocabulary maps, for a method: a handle class hands out
        // the handles and data it reaches.
        if with_self {
            // A getter's conversion where a method has none (a payload
            // enum, a list of numbers): the call is the same.
            if let Some(js) = vocab.classify(ty)
                && let Some(c) = js_conv(&js, ty, vocab, &v, Site::Method)
                    .or_else(|| js_conv(&js, ty, vocab, &v, Site::Getter))
                && !c.is_result
            {
                return Ok(Ret {
                    ty: c.ty,
                    conv: c.expr,
                });
            }
        }
        Err(Reason::Returns)
    }

    /// One function: a method of class `this` (`recv` set), a static of it,
    /// or a free function (`this` None). `call` is what the arguments are
    /// applied to. Returns the `#[napi]` item, or why it was left out.
    #[allow(clippy::too_many_arguments)]
    fn function(
        &self,
        ctx: usize,
        this: Option<usize>,
        sig: &syn::Signature,
        attrs: &[syn::Attribute],
        gate: Option<(TokenStream, TokenStream)>,
        // What its `#[napi(..)]` says, `js_name` and the like: nothing for a
        // method.
        mut napi: Vec<TokenStream>,
        vocab: &Vocab,
    ) -> Result<TokenStream, Why> {
        let name = sig.ident.to_string();
        let skip = |r: Reason, t: Option<Box<Type>>| Err((r, t));
        if matches!(sig.safety, syn::Safety::Unsafe(_)) {
            return skip(Reason::Unsafe, None);
        }
        let recv = receiver(sig).ok_or((Reason::NoReceiver, None))?;
        let holding = this.map(|c| self.classes[c].holding);
        let ident = &sig.ident;
        let is_new = this.is_some() && recv == Recv::None && name == "new";
        // The receiver, resolved before the call.
        let me = match (recv, holding) {
            (Recv::None, _) => None,
            (Recv::Ref, Some(Holding::Projected)) => {
                Some((quote!(&self), quote!(let __self = self.__ref()?.get();)))
            }
            (Recv::Ref, Some(_)) => Some((quote!(&self), quote!(let __self = self.__ref()?;))),
            (Recv::Mut, Some(Holding::Value | Holding::Owned)) => {
                Some((quote!(&mut self), quote!(let __self = self.__mut()?;)))
            }
            (Recv::Mut, Some(Holding::SharedCow)) => Some((
                quote!(&mut self),
                quote!(let __self = std::sync::Arc::make_mut(self.__mut()?);),
            )),
            (Recv::Mut, _) => return skip(Reason::NeedsMut, None),
            // A copy: the class keeps its own.
            (Recv::Value, Some(Holding::Value)) => {
                Some((quote!(&self), quote!(let __self = *self.__ref()?;)))
            }
            // Taken out: the class is spent.
            (Recv::Value, Some(Holding::Owned)) => {
                Some((quote!(&mut self), quote!(let __self = self.__take()?;)))
            }
            (Recv::Value, _) => return skip(Reason::ConsumesSelf, None),
            (_, None) => return skip(Reason::NoReceiver, None),
        };

        let bounds = bound_kinds(&sig.generics);
        let mut a = Args {
            params: Vec::new(),
            pre: Vec::new(),
            fwd: Vec::new(),
        };
        let callbacks = callbacks(sig);
        // The type a callback's result stands for: what its closure returns.
        let mut copied: Option<(String, Type)> = None;
        // The `&mut` slice the function returns, written by the call
        // (`Classes::plain_slice`): its vector, its class, its type.
        let mut written: Option<(Ident, usize, Box<Type>)> = None;
        // The closure arguments JS passes the value of (Q41): their name,
        // and whether that value is a copy-on-write class, shared as it is.
        let mut thunks: Vec<(Ident, bool)> = Vec::new();
        for input in sig.inputs.iter().skip(usize::from(recv != Recv::None)) {
            let FnArg::Typed(t) = input else { continue };
            let syn::Pat::Ident(p) = &*t.pat else {
                return skip(Reason::Arg, Some(t.ty.clone()));
            };
            // A zero-input `impl FnOnce() -> R`: JS passes the value the
            // closure returns, converted before the call and moved in.
            if let Some(x) = thunk(sig, &t.ty) {
                let made = self.arg(ctx, this, &p.ident, &x, &bounds, vocab);
                let Some((param, pre, fwd)) = made.filter(|_| deref(&x).0.is_none()) else {
                    return skip(Reason::Arg, Some(t.ty.clone()));
                };
                let v = format_ident!("__{}_v", p.ident);
                a.params.push(param);
                a.pre.extend(pre);
                a.pre.push(quote!(let #v = #fwd;));
                a.fwd.push(quote!(move || #v));
                let cow = self
                    .arc_class(ctx, this, None, &x)
                    .or_else(|| self.class_of(ctx, this, &x))
                    .is_some_and(|c| self.classes[c].holding == Holding::SharedCow);
                thunks.push((p.ident.clone(), cow));
                continue;
            }
            // A callback whose result the function returns (`with_data(id,
            // |data, index| ..)`): no JS argument; the closure copies out what
            // it is handed, and that is what JS gets back.
            if let Some([seg]) = segs(&t.ty).as_deref()
                && let Some((inputs, result)) = callbacks.get(seg)
            {
                let Some((closure, ty)) = copy_out(inputs) else {
                    return skip(Reason::Arg, Some(t.ty.clone()));
                };
                a.fwd.push(closure);
                copied = Some((result.clone(), ty));
                continue;
            }
            let Some((param, pre, fwd)) = self.arg(ctx, this, &p.ident, &t.ty, &bounds, vocab)
            else {
                return skip(Reason::Arg, Some(t.ty.clone()));
            };
            // A `&mut` slice of a plain-data class: JS passed a copy, which
            // the call cannot write through, so what it wrote is returned.
            // One such slice, and nothing else returned: there is no other
            // place for it.
            if let Some((c, true)) = self.plain_slice(ctx, this, &t.ty) {
                if written.is_some() {
                    return skip(Reason::Arg, Some(t.ty.clone()));
                }
                written = Some((format_ident!("__{}", p.ident), c, t.ty.clone()));
            }
            a.params.push(param);
            a.pre.extend(pre);
            a.fwd.push(fwd);
        }

        // Result<T, E>, then Option<T>, then T.
        let out = match &sig.output {
            ReturnType::Default => syn::parse_quote!(()),
            ReturnType::Type(_, t) => (**t).clone(),
        };
        let (out, err) = match Shape::of(&out) {
            Shape::Result { ok, err } => (ok.clone(), Some(err.cloned())),
            _ => (out.clone(), None),
        };
        let (out, optional) = match Shape::of(&out) {
            Shape::Option(inner) => (inner.clone(), true),
            _ => (out.clone(), false),
        };
        let out = match &copied {
            Some((result, ty)) if matches!(segs(&out).as_deref(), Some([s]) if s == result) => {
                ty.clone()
            }
            Some(_) => return skip(Reason::Returns, Some(Box::new(out.clone()))),
            None => out,
        };
        // Only a class's own constructor and factories build it from the
        // class they are called on.
        let target = match Shape::of(&out) {
            Shape::Arc(held) => held,
            _ => deref(&out).1,
        };
        let returns_this = this.is_some() && self.class_of(ctx, this, target) == this;
        let factory = recv == Recv::None && returns_this && !optional;
        let label = match this {
            Some(c) => format!("{}::{name}", self.classes[c].name),
            None => name.clone(),
        };
        let self_pre = me.as_ref().map(|(_, p)| p);
        // A borrow out of a projection or an `Arc`: a projection again.
        let projected = match (&err, holding) {
            (None, Some(h)) if me.is_some() && written.is_none() => {
                self.projected(h, ctx, ident, &out, optional, &a, vocab)
            }
            _ => None,
        };
        let (body, ret_ty) = match projected {
            Some(p) => {
                let (ty, bind, value) = p.map_err(|r| (r, Some(Box::new(out.clone()))))?;
                let pre = &a.pre;
                let body = quote! {
                    #(#pre)*
                    #self_pre
                    #bind
                    napi_support::contained(#label, || #value).map_err(napi_support::coded)
                };
                (body, ty)
            }
            None => {
                // `Option<()>` says whether it did anything: `true` or `null`,
                // which napi would print as `boolean | null`.
                let ret = if let Some((tmp, c, ty)) = &written {
                    if !Shape::of(&out).is_unit() || optional {
                        return skip(Reason::Arg, Some(ty.clone()));
                    }
                    let obj = format_ident!("{}Object", self.classes[*c].name);
                    Ret {
                        ty: quote!(Vec<#obj>),
                        conv: quote!(#tmp.iter().map(#obj::from).collect()),
                    }
                } else if Shape::of(&out).is_unit() && optional {
                    napi.push(quote!(ts_return_type = "true | null"));
                    Ret {
                        ty: quote!(bool),
                        conv: quote!(true),
                    }
                } else {
                    self.ret(ctx, this, &out, factory || is_new, me.is_some(), vocab)
                        .map_err(|r| (r, Some(Box::new(out.clone()))))?
                };
                if is_new && !returns_this {
                    return skip(Reason::Returns, Some(Box::new(out.clone())));
                }

                let path = match this {
                    Some(c) => {
                        let p = self.path(self.classes[c].source, &self.classes[c].name);
                        quote!(<#p>)
                    }
                    None => {
                        let root: TokenStream =
                            self.sources[ctx].root.parse().expect("a root path");
                        root
                    }
                };
                let call = match me {
                    Some(_) => quote!(__self.#ident),
                    None => quote!(#path::#ident),
                };
                let fwd = &a.fwd;
                let pre = &a.pre;
                // A function of no argument is the closure itself.
                let run = if me.is_none() && fwd.is_empty() {
                    call
                } else {
                    quote!(|| #call(#(#fwd),*))
                };
                let mut value =
                    quote!(napi_support::contained(#label, #run).map_err(napi_support::coded)?);
                if let Some(e) = &err {
                    let thrown = self.thrown(ctx, e.as_ref());
                    value = quote!(#value.map_err(#thrown)?);
                }
                // The receiver last: a method taking `self` takes the value only
                // once every argument converted.
                let mut body = quote! {
                    #(#pre)*
                    #self_pre
                };
                let (js_ty, value) = if Shape::of(&out).is_unit() && !optional {
                    body.extend(quote!(#value;));
                    // Nothing, or the slice the call wrote.
                    match written {
                        Some(_) => (&ret.ty, &ret.conv),
                        None => (&ret.ty, &quote!(())),
                    }
                } else {
                    body.extend(quote!(let __v = #value;));
                    (&ret.ty, &ret.conv)
                };
                let ret_ty = if is_new {
                    if optional {
                        let why = format!("{label} returned None: no value for these arguments");
                        body.extend(quote! {
                            let __v = __v.ok_or_else(|| napi_support::thrown("InvalidArg", #why))?;
                        });
                    }
                    body.extend(quote!(Ok(#value)));
                    quote!(Self)
                } else if optional {
                    body.extend(quote!(Ok(__v.map(|__v| #value))));
                    quote!(Option<#js_ty>)
                } else {
                    body.extend(quote!(Ok(#value)));
                    if factory {
                        quote!(Self)
                    } else {
                        quote!(#js_ty)
                    }
                };
                (body, ret_ty)
            }
        };
        let (cfg_attr, body) = match gate {
            None => (None, body),
            Some((p, n)) => {
                let missing = format!(
                    "{} is not available on this target: its upstream feature is off here",
                    lower_camel(&name)
                );
                (
                    Some(quote!(#[cfg_attr(#n, allow(unused_variables))])),
                    quote! {
                        #[cfg(#p)]
                        { #body }
                        #[cfg(#n)]
                        { Err(napi_support::thrown("GenericFailure", #missing)) }
                    },
                )
            }
        };
        let napi = if is_new {
            quote!(#[napi(constructor)])
        } else if factory && self.classes[this.expect("a factory's class")].shared_name {
            quote!(#[napi(factory)])
        } else if napi.is_empty() {
            quote!(#[napi])
        } else {
            quote!(#[napi(#(#napi),*)])
        };
        let recv = me.map(|(r, _)| r);
        let params = recv.into_iter().chain(a.params);
        let mut doc = if thunks.is_empty() {
            docs(attrs)
        } else {
            // A constructor or factory names the class it creates.
            let made = this.filter(|_| is_new || factory).map(|c| {
                let class = &self.classes[c];
                self.config
                    .js_name(self.sources[class.source].root, &class.name)
            });
            thunk_docs(attrs, &thunks, made.as_deref())
        };
        if let Some((tmp, ..)) = &written {
            let arg = lower_camel(tmp.to_string().trim_start_matches("__"));
            let note =
                format!(" In JS, `{arg}` is a copy the call cannot write through: it returns the");
            if !doc.is_empty() {
                doc.push(quote!(#[doc = ""]));
            }
            doc.push(quote!(#[doc = #note]));
            doc.push(
                quote!(#[doc = " array as the call left it, and the one passed is unchanged."]),
            );
        }
        Ok(quote! {
            #(#doc)*
            #napi
            #cfg_attr
            // `.map(|v| Class::__from(v))` is the one conversion table at
            // work, whatever the conversion.
            #[allow(clippy::redundant_closure)]
            pub fn #ident(#(#params),*) -> Result<#ret_ty, String> {
                #body
            }
        })
    }

    /// The class `c`: its struct, its helpers, and a `#[napi] impl` of
    /// everything that maps, with what did not.
    pub fn class(&self, c: usize, vocab: &Vocab) -> (TokenStream, Vec<Skip>) {
        let class = &self.classes[c];
        let src = &self.sources[class.source];
        let files = src.files;
        let name = &class.name;
        let id = self.ident(c);
        let up = self.path(class.source, name);
        let st = find_struct(files, name).expect("checked by Classes::new");
        let mut skipped = Vec::new();
        let mut methods = TokenStream::new();
        // Rust idents taken in the `#[napi] impl`.
        let mut taken: BTreeSet<String> = BTreeSet::new();
        // The members given an async twin (`Config::asynchronous`).
        let mut twins: Vec<String> = Vec::new();

        for imp in inherent_impls(files, name) {
            for it in &imp.items {
                let ImplItem::Fn(f) = it else { continue };
                if !is_pub(&f.vis) || !taken.insert(f.sig.ident.to_string()) {
                    continue;
                }
                let gate = method_gate(imp, f, &self.config);
                let member = format!("{name}::{}", f.sig.ident);
                match self.function(
                    class.source,
                    Some(c),
                    &f.sig,
                    &f.attrs,
                    gate.clone(),
                    Vec::new(),
                    vocab,
                ) {
                    Ok(code) => {
                        methods.extend(code);
                        if self.listed(src.root, &member) {
                            let twin = format!("{}_async", f.sig.ident);
                            assert!(
                                taken.insert(twin),
                                "{member}: its async twin's name is taken"
                            );
                            methods.extend(self.twin(
                                class.source,
                                Some(c),
                                &f.sig,
                                gate,
                                None,
                                vocab,
                            ));
                            twins.push(member);
                        }
                    }
                    Err((reason, ty)) => {
                        taken.remove(&f.sig.ident.to_string());
                        if !class.plain.is_empty()
                            && ty
                                .as_deref()
                                .is_some_and(|t| converts(name, &f.sig, reason, t))
                        {
                            // Not a gap: the class's fields, `fromObject` and
                            // `toObject` already carry all of its data, and
                            // the other side of the conversion is a type
                            // nothing maps, a representation JS has no value
                            // of.
                            continue;
                        }
                        skipped.push(Skip::new(&f.sig.ident.to_string(), ty.as_deref(), reason));
                    }
                }
            }
        }
        for (r, member) in self.config.asynchronous {
            assert!(
                *r != src.root
                    || member.split_once("::").is_none_or(|(t, _)| t != name)
                    || twins.iter().any(|m| m == member),
                "Config::asynchronous lists {r}::{member}, which has no JS form to make async"
            );
        }

        // Conversions a Rust trait offers, one direction each (Q34).
        let factory = if class.shared_name {
            quote!(#[napi(factory)])
        } else {
            quote!(#[napi])
        };
        // The value: a reference to it, and the place itself.
        let (read, place_mut) = match class.holding {
            Holding::Projected => (quote!(self.__ref()?.get()), quote!(self.__ref()?.get())),
            _ => (quote!(self.__ref()?), quote!(self.__mut()?)),
        };
        if let Some(imp) = trait_impl(files, name, "FromStr")
            && taken.insert("from_str".into())
        {
            let err = imp.items.iter().find_map(|i| match i {
                ImplItem::Type(t) if t.ident == "Err" => Some(&t.ty),
                _ => None,
            });
            let thrown = self.thrown(class.source, err);
            let doc = format!(
                " Parses a `{name}`, as Rust's `FromStr` does. Throws when it does not parse."
            );
            methods.extend(quote! {
                #[doc = #doc]
                #factory
                #[allow(clippy::should_implement_trait)]
                pub fn from_str(s: String) -> Result<Self, String> {
                    let __v = s.parse::<#up>().map_err(#thrown)?;
                    Ok(Self::__from(__v))
                }
            });
        }
        if trait_impl(files, name, "Display").is_some() && taken.insert("to_string".into()) {
            let doc = format!(" The `{name}` as Rust's `Display` writes it.");
            methods.extend(quote! {
                #[doc = #doc]
                #[napi]
                pub fn to_string(&self) -> Result<String, String> {
                    Ok(#read.to_string())
                }
            });
        }

        // Plain data: a field getter and setter each, and the pair of
        // conversions to and from a plain object, which always come together.
        let mut extra = TokenStream::new();
        if !class.plain.is_empty() {
            let obj = format_ident!("{name}Object");
            let fields: Vec<&Ident> = class.plain.iter().map(|(f, _)| f).collect();
            // The object goes both ways: an integer field is an `f64`, checked
            // on the way in like an argument.
            let js: Vec<TokenStream> = class.plain.iter().map(|(_, p)| p.js_arg()).collect();
            let mut to_js = Vec::new();
            let mut from_js = Vec::new();
            for (f, p) in &class.plain {
                let label = lower_camel(&f.to_string());
                let (get, set) = (format_ident!("field_{f}"), format_ident!("set_field_{f}"));
                let (jt, jt_in, read_f) = (p.js(), p.js_arg(), p.js_out(&quote!(__v.#f)));
                let write_f = match p.js_in(&quote!(value), &label) {
                    same if same.to_string() == "value" => None,
                    conv => Some(quote!(let value = #conv;)),
                };
                to_js.push(if jt.to_string() == jt_in.to_string() {
                    read_f.clone()
                } else {
                    quote!(f64::from(#read_f))
                });
                from_js.push(p.js_in(&quote!(obj.#f), &label));
                methods.extend(quote! {
                    #[napi(getter, js_name = #label)]
                    pub fn #get(&self) -> Result<#jt, String> {
                        let __v = #read;
                        Ok(#read_f)
                    }
                    #[napi(setter, js_name = #label)]
                    pub fn #set(&mut self, value: #jt_in) -> Result<(), String> {
                        #write_f
                        #place_mut.#f = value;
                        Ok(())
                    }
                });
            }
            let obj_doc = format!(" A `{name}`'s public fields, as a plain object.");
            extra.extend(quote! {
                #[doc = #obj_doc]
                #[napi(object)]
                #[derive(Clone)]
                pub struct #obj {
                    #(pub #fields: #js,)*
                }

                // Where a class cannot go (an object field, a union's
                // payload), the value is this object (`Js::Class`).
                impl From<&#up> for #obj {
                    fn from(__v: &#up) -> Self {
                        Self { #(#fields: #to_js,)* }
                    }
                }

                // Back, checked as an argument is: what `fromObject` and a
                // slice argument of the class convert (`Classes::arg`).
                impl #obj {
                    fn __upstream(self) -> Result<#up, String> {
                        let obj = self;
                        Ok(#up { #(#fields: #from_js,)* })
                    }
                }
            });
            if taken.insert("from_object".into()) && taken.insert("to_object".into()) {
                let doc = format!(" A `{name}` from a plain object of its fields.");
                methods.extend(quote! {
                    #[doc = #doc]
                    #factory
                    pub fn from_object(obj: #obj) -> Result<Self, String> {
                        Ok(Self::__from(obj.__upstream()?))
                    }
                    #[doc = " Its fields, as a plain object `fromObject` takes back."]
                    #[napi]
                    pub fn to_object(&self) -> Result<#obj, String> {
                        let __v = #read;
                        Ok(#obj { #(#fields: #to_js,)* })
                    }
                });
            }
        }
        // A shared, read-only value: a getter per public field of a [`Prim`]
        // type, read through the `Arc` (no setter: the value is shared).
        if matches!(class.holding, Holding::Shared | Holding::SharedCow)
            && let Fields::Named(named) = &st.fields
        {
            for f in named.named.iter().filter(|f| is_pub(&f.vis)) {
                let (Some(id), Some(p)) = (&f.ident, Prim::of(&f.ty)) else {
                    continue;
                };
                let get = format_ident!("field_{id}");
                if !taken.insert(id.to_string()) || !taken.insert(get.to_string()) {
                    continue;
                }
                let (label, jt, read_f) = (
                    lower_camel(&id.to_string()),
                    p.js(),
                    p.js_out(&quote!(__v.#id)),
                );
                let doc = docs(&f.attrs);
                methods.extend(quote! {
                    #(#doc)*
                    #[napi(getter, js_name = #label)]
                    pub fn #get(&self) -> Result<#jt, String> {
                        let __v = #read;
                        Ok(#read_f)
                    }
                });
            }
        }

        let root = src.root;
        let mut doc = docs(&st.attrs);
        let note = match class.holding {
            Holding::Value => format!(" A `{root}::{name}`, held by value."),
            Holding::Owned => format!(
                " A `{root}::{name}`, owned. A method that consumes it in Rust leaves this\n instance spent: every later call throws."
            ),
            Holding::Shared => format!(" A shared, read-only `{root}::{name}`."),
            Holding::SharedCow => {
                format!(" A shared `{root}::{name}`, copied on the first write while shared.")
            }
            Holding::Projected => format!(
                " A `{root}::{name}` of its own, or borrowed from what it was reached from,\n which it keeps alive. Each call finds it there again."
            ),
        };
        if !doc.is_empty() {
            doc.push(quote!(#[doc = ""]));
        }
        for line in note.lines() {
            doc.push(quote!(#[doc = #line]));
        }
        // Every holding sits in a `napi_support::Slot`: `dispose()` empties
        // it, as a method taking `self` does, and every call after throws.
        let label = name.as_str();
        let (held, def, from) = match class.holding {
            Holding::Value | Holding::Owned => (
                up.clone(),
                quote!(pub struct #id { inner: napi_support::Slot<#up> }),
                quote! {
                    fn __from(inner: #up) -> Self { Self { inner: napi_support::Slot::new(inner) } }
                },
            ),
            Holding::Shared | Holding::SharedCow => (
                quote!(std::sync::Arc<#up>),
                quote!(pub struct #id { inner: napi_support::Slot<std::sync::Arc<#up>> }),
                quote! {
                    // Called only where a member hands the class out: the
                    // allow is on it alone, not on the generated crate.
                    #[allow(dead_code)]
                    fn wrap(inner: std::sync::Arc<#up>) -> Self { Self { inner: napi_support::Slot::new(inner) } }
                    fn __from(inner: #up) -> Self { Self::wrap(std::sync::Arc::new(inner)) }
                },
            ),
            Holding::Projected => {
                let (def, from) = self.projected_class(c, &up);
                (quote!(napi_support::Projection<#up>), def, from)
            }
        };
        let mut helpers = quote! {
            #from
            fn __ref(&self) -> Result<&#held, String> { self.inner.get(#label) }
            fn __mut(&mut self) -> Result<&mut #held, String> { self.inner.get_mut(#label) }
        };
        if class.holding == Holding::Owned {
            helpers.extend(quote! {
                fn __take(&mut self) -> Result<#up, String> { self.inner.take(#label) }
            });
        }
        // Lent to an async twin (`crate::twin`): what it cannot clone.
        if matches!(
            class.holding,
            Holding::Value | Holding::Owned | Holding::SharedCow
        ) {
            helpers.extend(quote! {
                fn __lease(&mut self) -> Result<napi_support::Lease<#held>, String> {
                    self.inner.lease(#label)
                }
            });
        }
        // A union's value also holds the projection it was reached through.
        let of = class.of.is_some().then(|| quote!(self.of = None;));
        for m in ["dispose", "disposed"] {
            assert!(
                taken.insert(m.to_string()),
                "{name}: `{m}` is the generated dispose()"
            );
        }
        let what = match class.holding {
            Holding::Value => {
                " Ends this instance: every later call throws `Disposed`. It holds a copy,\n so nothing is freed: this is for uniformity."
            }
            Holding::Owned => {
                " Frees the value now, not at garbage collection: every later call throws\n `Disposed`."
            }
            Holding::Shared | Holding::SharedCow | Holding::Projected => {
                " Drops this instance's reference now, not at garbage collection: every\n later call throws `Disposed`. The value lives on while another instance\n holds it."
            }
        };
        let using = " Also `[Symbol.dispose]` where the runtime has the symbol, for `using`.\n Harmless twice.";
        // Only a value an async twin can lease can be in use.
        let leased = matches!(
            class.holding,
            Holding::Value | Holding::Owned | Holding::SharedCow
        )
        .then_some(" Throws `Leased` while an async call is using it.");
        let dispose_doc = what
            .lines()
            .chain(leased)
            .chain(using.lines())
            .map(|l| quote!(#[doc = #l]));
        methods.extend(quote! {
            #(#dispose_doc)*
            #[napi]
            pub fn dispose(&mut self) -> Result<(), String> {
                self.inner.dispose(#label)?;
                #of
                Ok(())
            }
            #[doc = " Whether `dispose()` has been called."]
            #[napi(getter)]
            pub fn disposed(&self) -> bool {
                self.inner.disposed()
            }
        });
        let code = quote! {
            #(#doc)*
            #[napi]
            #def

            impl #id {
                #helpers
            }

            #[napi]
            impl #id {
                #methods
            }

            #extra
        };
        (code, skipped)
    }

    /// The free functions `Config::functions` lists for the source at
    /// `root`, found among `files` (the crate root's), with what did not map.
    pub fn functions(
        &self,
        root: &str,
        files: &[syn::File],
        vocab: &Vocab,
    ) -> (TokenStream, Vec<Skip>) {
        let ctx = self
            .sources
            .iter()
            .position(|s| s.root == root)
            .unwrap_or_else(|| panic!("Config::functions: no source with root {root}"));
        let ns = self
            .config
            .namespace_of(root)
            .unwrap_or_else(|| panic!("no Config::crates namespace for {root}"));
        let mut code = TokenStream::new();
        let mut skipped = Vec::new();
        for (r, name) in self.config.functions.iter().filter(|(r, _)| *r == root) {
            let f = files
                .iter()
                .flat_map(|f| &f.items)
                .find_map(|i| match i {
                    Item::Fn(f) if f.sig.ident == name && is_pub(&f.vis) => Some(f),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("upstream: `pub fn {name}` not found in {r}"));
            let gate = match crate::cfg::gate(&crate::cfg::of(&self.config, &f.attrs)) {
                crate::cfg::Gate::Always => None,
                crate::cfg::Gate::When(p, n) => Some((p, n)),
            };
            let js = lower_camel(name);
            let napi = vec![quote!(js_name = #js), quote!(namespace = #ns)];
            let twin = self.listed(root, name);
            match self.function(ctx, None, &f.sig, &f.attrs, gate.clone(), napi, vocab) {
                Ok(c) => code.extend(c),
                Err((reason, ty)) => {
                    assert!(
                        !twin,
                        "Config::asynchronous lists {root}::{name}, which has no JS form to make async"
                    );
                    skipped.push(Skip::new(name, ty.as_deref(), reason));
                }
            }
            if twin {
                let js = format!("{js}Async");
                code.extend(self.twin(ctx, None, &f.sig, gate, Some((&js, ns)), vocab));
            }
        }
        (code, skipped)
    }

    /// Whether error enum `name` is thrown by something emitted, so it has
    /// a JS form (its `code`) of its own. Read once emission is done.
    pub fn throws(&self, name: &str) -> bool {
        self.errors.borrow().iter().any(|(_, n)| n == name)
    }

    /// The input forms of the data types an argument took by value
    /// ([`Classes::data_input`]), by source and name. One with none is left
    /// to the member's own report line.
    pub fn data_inputs(&self) -> Vec<(usize, String, TokenStream)> {
        self.inputs
            .borrow()
            .iter()
            .filter_map(|((s, name), code)| Some((*s, name.clone(), code.clone()?)))
            .collect()
    }

    /// The type of codes each thrown error enum gets (Q23), by source:
    /// `<Enum>Code`, the variant names as a string enum.
    pub fn error_codes(&self) -> Vec<(usize, TokenStream)> {
        self.errors
            .borrow()
            .iter()
            .map(|(s, name)| {
                let e = find_enum(self.sources[*s].files, name).expect("an error enum found before");
                let id = format_ident!("{name}Code");
                let variants = e.variants.iter().map(|v| &v.ident);
                let doc = format!(
                    " The `code` a thrown `{}::{name}` carries: the variant's name. The message is its `Display`.",
                    self.sources[*s].root
                );
                (
                    *s,
                    quote! {
                        #[doc = #doc]
                        #[napi(string_enum)]
                        pub enum #id { #(#variants,)* }
                    },
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(src: &str) -> Vec<syn::File> {
        vec![syn::parse_str(src).expect("a fixture that parses")]
    }

    #[test]
    fn a_receiver_is_read_off_the_first_input() {
        for (sig, want) in [
            ("fn f()", Some(Recv::None)),
            ("fn f(x: u32)", Some(Recv::None)),
            ("fn f(&self)", Some(Recv::Ref)),
            ("fn f(&'a self, x: u32)", Some(Recv::Ref)),
            ("fn f(&mut self)", Some(Recv::Mut)),
            ("fn f(self)", Some(Recv::Value)),
            ("fn f(mut self)", Some(Recv::Value)),
            // No JS form for these.
            ("fn f(self: Box<Self>)", None),
            ("fn f(self: std::sync::Arc<Self>)", None),
        ] {
            let parsed: syn::Signature = syn::parse_str(sig).unwrap();
            assert_eq!(receiver(&parsed), want, "{sig}");
        }
    }

    #[test]
    fn holding_follows_copy_then_what_the_methods_take() {
        for (src, want) in [
            // `Copy` wins, whatever the methods take.
            (
                "#[derive(Clone, Copy)] pub struct Dot; impl Dot { pub fn spend(self) {} }",
                Holding::Value,
            ),
            (
                "#[derive(Clone, Copy)] pub struct Dot; impl Dot { pub fn nudge(&mut self) {} }",
                Holding::Value,
            ),
            // A method taking `self` consumes it, `Clone` or not.
            (
                "#[derive(Clone)] pub struct Frame; \
                 impl Frame { pub fn close(self) {} pub fn grow(&mut self) {} }",
                Holding::Owned,
            ),
            // `&mut self` and `Clone`: copy-on-write behind the `Arc`.
            (
                "#[derive(Clone)] pub struct Tally; impl Tally { pub fn push(&mut self) {} }",
                Holding::SharedCow,
            ),
            // `&mut self` and no `Clone`: held by value.
            (
                "pub struct Grid; impl Grid { pub fn set(&mut self) {} }",
                Holding::Owned,
            ),
            // Read-only: shared.
            (
                "pub struct Scene; impl Scene { pub fn width(&self) -> u32 { 0 } }",
                Holding::Shared,
            ),
            ("pub struct Album;", Holding::Shared),
            // A private method is not one a class calls.
            (
                "pub struct Album; impl Album { fn reset(&mut self) {} fn burn(self) {} }",
                Holding::Shared,
            ),
            // Only the type's own impls count.
            (
                "pub struct Album; pub struct Trail; impl Trail { pub fn end(self) {} }",
                Holding::Shared,
            ),
            // Nor does a trait impl.
            (
                "pub struct Album; impl Drop for Album { fn drop(&mut self) {} }",
                Holding::Shared,
            ),
        ] {
            let files = file(src);
            let name = files[0]
                .items
                .iter()
                .find_map(|i| match i {
                    Item::Struct(s) => Some(s.ident.to_string()),
                    _ => None,
                })
                .unwrap();
            assert_eq!(holding(&files, &name), want, "{src}");
        }
    }

    /// What JS passes for a zero-input `impl FnOnce() -> R` argument: `R`,
    /// or `X` for `R` a type parameter bounded `Into<X>`. Anything else is
    /// no such argument.
    #[test]
    fn a_zero_input_closure_takes_its_value() {
        let at = |sig: &str| {
            let sig: syn::Signature = syn::parse_str(sig).unwrap();
            let Some(FnArg::Typed(t)) = sig.inputs.last() else {
                unreachable!()
            };
            thunk(&sig, &t.ty).map(|x| crate::shape::ty_str(&x))
        };
        for (sig, want) in [
            ("fn f(p: impl FnOnce() -> String)", Some("String")),
            (
                "fn f(p: impl FnOnce() -> String + Send + 'static)",
                Some("String"),
            ),
            (
                "fn f<W: Into<Arc<Words>>>(p: impl FnOnce() -> W + Send)",
                Some("Arc<Words>"),
            ),
            (
                "fn f<W>(p: impl FnOnce() -> W) where W: Into<Arc<Words>>",
                Some("Arc<Words>"),
            ),
            // A type parameter JS has nothing for.
            ("fn f<W: Clone>(p: impl FnOnce() -> W)", None),
            // An input, another closure trait, no result: not one.
            ("fn f(p: impl FnOnce(u32) -> String)", None),
            ("fn f(p: impl Fn() -> String)", None),
            ("fn f(p: impl FnOnce())", None),
            // A callback (`callbacks`) is a named parameter, not this.
            ("fn f<P: FnOnce() -> T, T>(p: P)", None),
        ] {
            assert_eq!(at(sig).as_deref(), want, "{sig}");
        }
    }

    /// An argument `Arc<C>` by value is the instance's `Arc`, shared, for a
    /// class held behind one; a class held otherwise has no `Arc` to share.
    #[test]
    fn an_arc_argument_shares_the_instance() {
        let files = file(
            "pub struct Scene; impl Scene { pub fn width(&self) -> u32 { 0 } }
             #[derive(Clone, Copy)] pub struct Dot;",
        );
        let modules = BTreeMap::new();
        let classes = Classes::new(
            vec![Source {
                root: "toy",
                files: &files,
                modules: &modules,
            }],
            Config {
                classes: &[("toy", "Scene"), ("toy", "Dot")],
                ..Config::EMPTY
            },
        );
        let vocab = Vocab::default();
        let pat = format_ident!("scene");
        let arg = |ty: &str| {
            let ty: Type = syn::parse_str(ty).unwrap();
            classes
                .arg(0, None, &pat, &ty, &BTreeMap::new(), &vocab)
                .map(|(p, pre, f)| (p.to_string(), pre.map(|t| t.to_string()), f.to_string()))
        };
        assert_eq!(
            arg("Arc<Scene>"),
            Some((
                quote!(scene: &Scene).to_string(),
                Some(quote!(let __scene = scene.__ref()?.clone();).to_string()),
                quote!(__scene).to_string(),
            ))
        );
        assert_eq!(arg("Arc<Dot>"), None);
        assert_eq!(arg("&Arc<Scene>"), None);
    }

    /// A closure argument JS passes the value of (Q41): upstream's
    /// paragraphs naming it describe the closure, and go; what JS passes is
    /// said instead, and for a copy-on-write class that it is shared as it
    /// is at the call.
    #[test]
    fn a_closure_argument_s_doc_says_what_js_passes() {
        let f: syn::ItemFn = syn::parse_quote! {
            /// A dictionary.
            ///
            /// Loads its words with `load`, the first time it spells.
            /// If `load` panics, so does every later use.
            ///
            /// Respells known words.
            fn f() {}
        };
        let doc = |thunks: &[(Ident, bool)], made: Option<&str>| -> Vec<String> {
            thunk_docs(&f.attrs, thunks, made)
                .iter()
                .map(|t| {
                    let a: syn::Attribute = syn::parse_quote!(#t);
                    let syn::Meta::NameValue(nv) = a.meta else {
                        panic!("a doc attribute")
                    };
                    let syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(s),
                        ..
                    }) = nv.value
                    else {
                        panic!("a doc string")
                    };
                    s.value()
                })
                .collect()
        };
        let load = format_ident!("load");
        assert_eq!(
            doc(&[(load.clone(), false)], None),
            [
                " A dictionary.",
                "",
                " Respells known words.",
                "",
                " `load` is the value itself: upstream takes a closure that returns it,",
                " and JS passes the value, built before the call.",
            ]
        );
        let shared = doc(&[(format_ident!("word_list"), true)], None);
        assert_eq!(
            shared[shared.len() - 4..],
            [
                " `wordList` is the value itself: upstream takes a closure that returns it,",
                " and JS passes the value, built before the call.",
                " It is shared as it is now: a change made to `wordList` later copies it",
                " first, and is not seen here.",
            ]
        );
        // No paragraph names `word_list`: upstream's are kept.
        assert_eq!(shared[0], " A dictionary.");
        assert_eq!(shared.len(), 6 + 1 + 4);
        // A constructor whose summary names the argument keeps a summary:
        // what it creates, from what.
        let g: syn::ItemFn = syn::parse_quote! {
            /// Creates one whose words `load` makes when first needed.
            ///
            /// Respells known words.
            fn g() {}
        };
        let lines: Vec<String> = thunk_docs(&g.attrs, &[(load, false)], Some("toy.Dictionary"))
            .iter()
            .map(|t| t.to_string())
            .collect();
        assert_eq!(
            lines[..3],
            [
                quote!(#[doc = " Creates a `toy.Dictionary` from `load`."]).to_string(),
                quote!(#[doc = ""]).to_string(),
                quote!(#[doc = " Respells known words."]).to_string(),
            ]
        );
    }

    /// An option object argument is taken strictly: `napi_support::Strict`
    /// refuses a key it does not read, and the call gets what it wraps.
    /// TypeScript still sees the option object.
    #[test]
    fn an_option_object_argument_is_taken_strictly() {
        let files = file("#[derive(Default)] pub struct Options { pub n: u32 }");
        let modules = BTreeMap::new();
        let classes = Classes::new(
            vec![Source {
                root: "toy",
                files: &files,
                modules: &modules,
            }],
            Config {
                crates: &[crate::Crate {
                    pkgs: &["toy"],
                    root: "toy",
                    ns: "toy",
                    ..crate::Crate::EMPTY
                }],
                option_objects: &["Options"],
                ..Config::EMPTY
            },
        );
        let vocab = Vocab::default();
        let pat = format_ident!("opt");
        let ty: Type = syn::parse_str("&Options").unwrap();
        let (param, pre, fwd) = classes
            .arg(0, None, &pat, &ty, &BTreeMap::new(), &vocab)
            .expect("an option object argument");
        assert_eq!(
            (param.to_string(), pre.map(|t| t.to_string()), fwd.to_string()),
            (
                quote!(#[napi(ts_arg_type = "toy.Options | undefined | null")] opt: Option<napi_support::Strict<Options>>)
                    .to_string(),
                Some(
                    quote! {
                        let opt = opt.map(napi_support::Strict::into_inner);
                        let __opt = opt.unwrap_or_default().to_upstream()?;
                    }
                    .to_string()
                ),
                quote!(&__opt).to_string(),
            )
        );
    }

    /// A source with no namespace names its option object bare in
    /// TypeScript, not `.Options`.
    #[test]
    fn an_option_object_of_no_namespace_is_named_bare() {
        let files = file("#[derive(Default)] pub struct Options { pub n: u32 }");
        let modules = BTreeMap::new();
        let classes = Classes::new(
            vec![Source {
                root: "toy",
                files: &files,
                modules: &modules,
            }],
            Config {
                option_objects: &["Options"],
                ..Config::EMPTY
            },
        );
        let ty: Type = syn::parse_str("&Options").unwrap();
        let (param, ..) = classes
            .arg(
                0,
                None,
                &format_ident!("opt"),
                &ty,
                &BTreeMap::new(),
                &Vocab::default(),
            )
            .expect("an option object argument");
        assert!(
            param.to_string().contains("\"Options | undefined | null\""),
            "{param}"
        );
    }

    /// The traits a type implements, by last segment: what makes a shared
    /// class a provider of a `&dyn Trait` option field.
    #[test]
    fn a_type_s_trait_impls_are_read_by_name() {
        let files = file(
            "pub struct Upper; impl toy::Speller for Upper {} impl Speller for Other {}
             impl Upper { pub fn new() -> Self { Upper } } impl Clone for Upper {}",
        );
        let got: Vec<String> = trait_impls(&files, "Upper").collect();
        assert_eq!(got, ["Speller", "Clone"]);
    }
}
