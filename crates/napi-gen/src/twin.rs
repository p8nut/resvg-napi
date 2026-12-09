//! Async twins (ADR 0001; ADR 0002, Q28): for each member
//! `Config::asynchronous` lists, `<name>Async(...args, signal?)`, which
//! converts its arguments on the main thread, runs the call on a worker
//! thread and returns a promise (`napi_support::spawn`).
//!
//! What crosses to the worker is owned and `Send`: bytes and strings are
//! copied, an option object becomes its upstream struct, a class behind an
//! `Arc` or a projection is cloned, a `Copy` class copied. A class held by
//! value and borrowed (`&T` of an owned class, `&mut T` of any, a `&mut`
//! view) is leased (`napi_support::Slot::lease`): its value goes with the
//! call, every use of the instance meanwhile throws `Leased`, and it is back
//! however the call ends. The result is made JS back on the main thread,
//! and an error rejects with the `code` and `message` the sync call throws.

use std::collections::BTreeMap;

use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use syn::{FnArg, ReturnType, Type};

use crate::class::{Classes, Holding, Prim, Recv, receiver};
use crate::shape::{Shape, deref, segs, ty_str};
use crate::vocab::{Bound, Vocab, bound_kinds, lower_camel};

impl Classes<'_> {
    /// Whether `Config::asynchronous` lists `name` (`Type::name` for a member)
    /// of the source at `root`.
    pub fn listed(&self, root: &str, name: &str) -> bool {
        let hit = self
            .config
            .asynchronous
            .iter()
            .any(|(r, n)| *r == root && *n == name);
        if hit {
            crate::used::mark("Config::asynchronous", &format!("{root}::{name}"));
        }
        hit
    }

    /// One argument of a twin: its parameter, the statement converting it
    /// on the main thread into an owned `Send` value, the expression the
    /// worker passes, and whether that statement leases the argument. An
    /// `Err` says why it cannot cross.
    fn twin_arg(
        &self,
        ctx: usize,
        this: Option<usize>,
        pat: &Ident,
        ty: &Type,
        bounds: &BTreeMap<String, Option<Bound>>,
    ) -> Result<(TokenStream, Option<TokenStream>, TokenStream, bool), String> {
        let name = lower_camel(&pat.to_string());
        let tmp = format_ident!("__{pat}");
        let (r, inner) = deref(ty);
        let segs = segs(inner);
        if let Some([p]) = segs.as_deref()
            && let Some(b) = bounds.get(p)
        {
            // A path or a string, as the sync call takes it: owned already.
            return match (r, b) {
                (None, Some(_)) => Ok((quote!(#pat: String), None, quote!(#pat), false)),
                _ => Err(format!("`{name}`: its generic bound has no JS form")),
            };
        }
        if let (Some(false), Type::Slice(s)) = (r, inner)
            && Prim::of(&s.elem) == Some(Prim::U8)
        {
            return Ok((
                quote!(#pat: Uint8Array),
                Some(quote!(let #tmp = #pat.to_vec();)),
                quote!(&#tmp),
                false,
            ));
        }
        if r == Some(false) && matches!(segs.as_deref(), Some([s]) if s == "str") {
            return Ok((quote!(#pat: String), None, quote!(&#pat), false));
        }
        if r.is_none() && matches!(Shape::of(inner), Shape::Vec(e) if Prim::of(e) == Some(Prim::U8))
        {
            return Ok((
                quote!(#pat: Uint8Array),
                Some(quote!(let #tmp = #pat.to_vec();)),
                quote!(#tmp),
                false,
            ));
        }
        if r.is_none()
            && let Some(p) = Prim::of(inner)
        {
            let js = p.js_arg();
            let same = quote!(#pat);
            let conv = p.js_in(&same, &name);
            let pre = (conv.to_string() != same.to_string()).then(|| quote!(let #pat = #conv;));
            return Ok((quote!(#pat: #js), pre, quote!(#pat), false));
        }
        if let Some(c) = self.class_of(ctx, this, inner) {
            let id = self.ident(c);
            use Holding::*;
            let (mutable, pre, fwd) = match (r, self.classes[c].holding) {
                (None, Value) => (false, quote!(let #tmp = *#pat.__ref()?;), quote!(#tmp)),
                (Some(false), Value) => (false, quote!(let #tmp = *#pat.__ref()?;), quote!(&#tmp)),
                (Some(false), Shared | SharedCow) => (
                    false,
                    quote!(let #tmp = #pat.__ref()?.clone();),
                    quote!(&#tmp),
                ),
                (Some(false), Projected) => (
                    false,
                    quote!(let #tmp = #pat.__ref()?.clone();),
                    quote!(#tmp.get()),
                ),
                // Held by value and borrowed: lent to the call.
                (Some(false), Owned) => (true, quote!(let #tmp = #pat.__lease()?;), quote!(&#tmp)),
                (Some(true), Value | Owned) => (
                    true,
                    quote!(let mut #tmp = #pat.__lease()?;),
                    quote!(&mut *#tmp),
                ),
                (Some(true), SharedCow) => (
                    true,
                    quote!(let mut #tmp = #pat.__lease()?;),
                    quote!(std::sync::Arc::make_mut(&mut *#tmp)),
                ),
                _ => return Err(format!("argument `{pat}` cannot cross to a worker thread")),
            };
            let param = if mutable {
                quote!(#pat: &mut #id)
            } else {
                quote!(#pat: &#id)
            };
            // Every `&mut` here is a lease, and only those are.
            return Ok((param, Some(pre), fwd, mutable));
        }
        if r == Some(false)
            && let Some(u) = self.union_of(ctx, inner)
        {
            // A projection of its own: owned already.
            let (param, pre, fwd) = self.union_arg(u, pat);
            return Ok((param, pre, fwd, false));
        }
        let missing = || format!("argument `{pat}` has no JS form");
        let segs = segs.ok_or_else(missing)?;
        let last = segs.last().ok_or_else(missing)?;
        if r == Some(true)
            && let Some((c, via)) = self.view_of(ctx, this, &segs)
        {
            let id = self.ident(c);
            let place = match self.classes[c].holding {
                Holding::Owned | Holding::Value => quote!((*#tmp)),
                Holding::SharedCow => quote!(std::sync::Arc::make_mut(&mut *#tmp)),
                Holding::Shared | Holding::Projected => return Err(missing()),
            };
            return Ok((
                quote!(#pat: &mut #id),
                Some(quote!(let mut #tmp = #pat.__lease()?;)),
                quote!(&mut #place.#via()),
                true,
            ));
        }
        if r == Some(false) && self.config.option_objects.contains(&last.as_str()) {
            let o = format_ident!("{last}");
            return Ok((
                quote!(#pat: Option<#o>),
                Some(quote!(let #tmp = #pat.unwrap_or_default().to_upstream()?;)),
                quote!(&#tmp),
                false,
            ));
        }
        Err(missing())
    }

    /// The async twin of a method of class `this` (`recv` set), a static of
    /// it, or a free function (`this` None), named `<name>_async`. `free` is
    /// a free function's JS name and namespace. Panics when no twin can be made: listing one
    /// is a decision, and a silent miss would hide it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn twin(
        &self,
        ctx: usize,
        this: Option<usize>,
        sig: &syn::Signature,
        gate: Option<(TokenStream, TokenStream)>,
        free: Option<(&str, &str)>,
        vocab: &Vocab,
    ) -> TokenStream {
        let name = sig.ident.to_string();
        let label = match this {
            Some(c) => format!("{}::{name}", self.classes[c].name),
            None => name.clone(),
        };
        fn fail_at(label: &str, why: &str) -> ! {
            panic!("Config::asynchronous lists {label}, which gets no async twin: {why}")
        }
        let fail = |why: &str| -> ! { fail_at(&label, why) };
        let recv = receiver(sig).unwrap_or_else(|| fail("its receiver has no JS form"));
        if this.is_some() && recv == Recv::None && name == "new" {
            fail("a constructor cannot be async: list a factory");
        }
        let holding = this.map(|c| self.classes[c].holding);
        let ident = &sig.ident;
        // The receiver, made `Send` on the main thread, the call on it, and
        // whether it is leased.
        let (me, self_pre, call, self_leased) = match (recv, holding) {
            (Recv::None, _) => {
                let path = match this {
                    Some(c) => {
                        let p = self.path(self.classes[c].source, &self.classes[c].name);
                        quote!(<#p>)
                    }
                    None => self.sources[ctx].root.parse().expect("a root path"),
                };
                (None, None, quote!(#path::#ident), false)
            }
            (Recv::Ref, Some(Holding::Projected)) => (
                Some(quote!(&self)),
                Some(quote!(let __self = self.__ref()?.clone();)),
                quote!(__self.get().#ident),
                false,
            ),
            (Recv::Ref, Some(Holding::Shared | Holding::SharedCow)) => (
                Some(quote!(&self)),
                Some(quote!(let __self = self.__ref()?.clone();)),
                quote!(__self.#ident),
                false,
            ),
            (Recv::Ref | Recv::Value, Some(Holding::Value)) => (
                Some(quote!(&self)),
                Some(quote!(let __self = *self.__ref()?;)),
                quote!(__self.#ident),
                false,
            ),
            (Recv::Ref, Some(Holding::Owned)) => (
                Some(quote!(&mut self)),
                Some(quote!(let __self = self.__lease()?;)),
                quote!(__self.#ident),
                true,
            ),
            (Recv::Mut, Some(Holding::Value | Holding::Owned)) => (
                Some(quote!(&mut self)),
                Some(quote!(let mut __self = self.__lease()?;)),
                quote!(__self.#ident),
                true,
            ),
            (Recv::Mut, Some(Holding::SharedCow)) => (
                Some(quote!(&mut self)),
                Some(quote!(let mut __self = self.__lease()?;)),
                quote!(std::sync::Arc::make_mut(&mut *__self).#ident),
                true,
            ),
            (Recv::Value, Some(Holding::Owned)) => (
                Some(quote!(&mut self)),
                Some(quote!(let __self = self.__take()?;)),
                quote!(__self.#ident),
                false,
            ),
            _ => fail("its receiver cannot cross to a worker thread"),
        };

        let bounds = bound_kinds(&sig.generics);
        let (mut params, mut pre, mut fwd) = (Vec::new(), Vec::new(), Vec::new());
        // What the call leases: what the doc names, and the locals holding
        // them, which `spawn` keeps a hold on.
        let (mut lent, mut held) = (Vec::new(), Vec::new());
        for input in sig.inputs.iter().skip(usize::from(recv != Recv::None)) {
            let FnArg::Typed(t) = input else { continue };
            let syn::Pat::Ident(p) = &*t.pat else {
                fail("an argument is a pattern")
            };
            let pat = &p.ident;
            let (param, p, f, leased) = self
                .twin_arg(ctx, this, pat, &t.ty, &bounds)
                .unwrap_or_else(|why| fail(&why));
            if leased {
                lent.push(format!("`{}`", lower_camel(&pat.to_string())));
                held.push(format_ident!("__{pat}"));
            }
            params.push(param);
            pre.extend(p);
            fwd.push(f);
        }
        if self_leased {
            lent.insert(0, "this instance".to_string());
            held.push(format_ident!("__self"));
        }

        // Result<T, E>, then Option<T>, then T, as the sync call reads them.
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
        if deref(&out).0.is_some() {
            fail("it returns a borrow, which cannot leave the worker thread");
        }
        let (js_ty, conv) = if Shape::of(&out).is_unit() {
            if optional {
                (quote!(Option<bool>), quote!(__v.map(|_| true)))
            } else {
                (quote!(()), quote!(__v))
            }
        } else {
            // Never the class's own factory: napi builds a class with a
            // shared name from the constructor it registered, which only
            // the sync factory is called on.
            let ret = self
                .ret(ctx, this, &out, false, false, vocab)
                .unwrap_or_else(|_| fail(&format!("it returns {}", ty_str(&out))));
            let (ty, conv) = (ret.ty, ret.conv);
            if optional {
                (quote!(Option<#ty>), quote!(__v.map(|__v| #conv)))
            } else {
                (ty, conv)
            }
        };
        let mut run = quote!(napi_support::contained(#label, || #call(#(#fwd),*)).map_err(napi_support::coded));
        if let Some(e) = &err {
            let thrown = self.thrown(ctx, e.as_ref());
            run = quote!(#run?.map_err(#thrown));
        }
        // The receiver last, as in the sync call: a lease is taken only once
        // every argument converted.
        let mut body = quote! {
            #(#pre)*
            #self_pre
            napi_support::spawn(env, vec![#(#held.hold()),*], move || #run, |__v| Ok(#conv), signal)
        };
        let mut cfg_attr = None;
        if let Some((p, n)) = gate {
            let missing = format!(
                "{}Async is not available on this target: its upstream feature is off here",
                lower_camel(&name)
            );
            cfg_attr = Some(quote!(#[cfg_attr(#n, allow(unused_variables, unused_mut))]));
            body = quote! {
                #[cfg(#p)]
                { #body }
                #[cfg(#n)]
                { Err(napi_support::thrown("GenericFailure", #missing)) }
            };
        }
        let twin = format_ident!("{name}_async");
        let js = lower_camel(&name);
        let mut doc = vec![
            format!(" `{js}` on a worker thread. The arguments are read now, the call runs"),
            " off the main thread, and the promise resolves with its result or rejects".into(),
            format!(" as `{js}` throws. `signal` drops the call while it is still queued."),
        ];
        if !lent.is_empty() {
            doc.push(format!(
                " Until it settles, {} is in use: any other use throws `Leased`.",
                lent.join(" and ")
            ));
        }
        let doc = doc.iter().map(|l| quote!(#[doc = #l]));
        // `Promise<void>`, where napi would say `Promise<undefined>`, and the
        // sync call's `true | null` for `Option<()>`.
        let ts = match (Shape::of(&out).is_unit(), optional) {
            (true, false) => Some(quote!(ts_return_type = "Promise<void>")),
            (true, true) => Some(quote!(ts_return_type = "Promise<true | null>")),
            _ => None,
        };
        let napi = match free {
            Some((js, ns)) => {
                let ts = ts.map(|t| quote!(, #t));
                quote!(#[napi(js_name = #js, namespace = #ns #ts)])
            }
            None => match ts {
                Some(ts) => quote!(#[napi(#ts)]),
                None => quote!(#[napi]),
            },
        };
        let params = me.into_iter().chain(params);
        quote! {
            #(#doc)*
            #napi
            #cfg_attr
            #[allow(clippy::redundant_closure)]
            pub fn #twin(
                #(#params,)*
                env: Env,
                #[napi(ts_arg_type = "AbortSignal | undefined | null")]
                signal: Option<napi_support::Signal>,
            ) -> Result<PromiseRaw<'static, #js_ty>, String> {
                #body
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    use crate::class::Source;

    const FIXTURE: &str = "
        #[derive(Clone, Copy)] pub struct Dot;
        pub struct Frame; impl Frame { pub fn close(self) {} }
        pub struct Scene; impl Scene { pub fn width(&self) -> u32 { 0 } }
        #[derive(Clone)] pub struct Tally; impl Tally { pub fn push(&mut self) {} }
        #[derive(Default)] pub struct Options;
    ";

    /// What crossing to the worker makes of each argument type: whether it
    /// is leased, or why it cannot cross.
    #[test]
    fn an_argument_crosses_copied_cloned_or_leased() {
        let files: Vec<syn::File> = vec![syn::parse_str(FIXTURE).unwrap()];
        let modules = BTreeMap::new();
        let config = Config {
            classes: &[
                ("toy", "Dot"),
                ("toy", "Frame"),
                ("toy", "Scene"),
                ("toy", "Tally"),
            ],
            option_objects: &["Options"],
            ..Config::EMPTY
        };
        let classes = Classes::new(
            vec![Source {
                root: "toy",
                files: &files,
                modules: &modules,
            }],
            config,
        );
        let pat = format_ident!("arg");
        let lease = |ty: &str| {
            let ty: Type = syn::parse_str(ty).unwrap();
            classes
                .twin_arg(0, None, &pat, &ty, &BTreeMap::new())
                .map(|(_, _, _, leased)| leased)
                .map_err(|_| ())
        };
        for (ty, want) in [
            // Copied on the main thread.
            ("&[u8]", Ok(false)),
            ("Vec<u8>", Ok(false)),
            ("&str", Ok(false)),
            ("u32", Ok(false)),
            ("f32", Ok(false)),
            // `Copy`: copied, unless borrowed mutably.
            ("Dot", Ok(false)),
            ("&Dot", Ok(false)),
            ("&mut Dot", Ok(true)),
            // Held by value: lent to the call when borrowed, not taken.
            ("&Frame", Ok(true)),
            ("&mut Frame", Ok(true)),
            ("Frame", Err(())),
            // Behind an `Arc`: cloned; mutable only copy-on-write.
            ("&Scene", Ok(false)),
            ("&mut Scene", Err(())),
            ("&Tally", Ok(false)),
            ("&mut Tally", Ok(true)),
            // An option object becomes its upstream struct.
            ("&Options", Ok(false)),
            // Nothing maps it.
            ("Grid", Err(())),
            ("&mut [u8]", Err(())),
        ] {
            assert_eq!(lease(ty), want, "{ty}");
        }
    }
}
