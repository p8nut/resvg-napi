//! The toy binding's providers, written by hand (`GEN.hand_written`): the
//! generator does not touch this file, it declares it and imports the class
//! `GEN.providers` names.
//!
//! - `hand.Shout`: supplies `toy.ReportOptions.finish`, a function pointer,
//!   which has no JS form and no class to derive a provider from.
//! - `hand.Quiet`: one of the providers of `toy.Lookup.speller`, a `&dyn
//!   toy::Speller`, beside the two derived from the toy's classes.

use napi::bindgen_prelude::*;
use napi_derive::napi;
use napi_support::Slot;
use std::sync::Arc;

/// Writes a report's finished line in capitals: the provider for
/// `toy.ReportOptions.finish`.
#[napi(namespace = "hand", js_name = "Shout")]
pub struct HandShout {
    inner: Slot<fn(String) -> String>,
}

#[napi(namespace = "hand")]
impl HandShout {
    #[allow(clippy::new_without_default)] // a JS constructor
    #[napi(constructor)]
    pub fn new() -> Self {
        Self {
            inner: Slot::new(|s| s.to_uppercase()),
        }
    }

    /// Every later call throws `Disposed`, and so does passing it to a
    /// report. Harmless twice.
    #[napi]
    pub fn dispose(&mut self) -> std::result::Result<(), Error<String>> {
        self.inner.dispose("Shout")
    }

    /// Whether `dispose()` has been called.
    #[napi(getter)]
    pub fn disposed(&self) -> bool {
        self.inner.disposed()
    }
}

impl HandShout {
    /// The function a report's `finish` takes.
    pub(crate) fn finish(&self) -> std::result::Result<fn(String) -> String, Error<String>> {
        Ok(*self.inner.get("Shout")?)
    }
}

/// Every word in lower case.
struct Quiet;

impl toy::Speller for Quiet {
    fn spell(&self, word: &str) -> Option<String> {
        Some(word.to_lowercase())
    }
}

/// Writes every word in lower case: a provider of `toy.Lookup.speller`
/// beside the toy's own spellers, which are derived.
#[napi(namespace = "hand", js_name = "Quiet")]
pub struct HandQuiet {
    inner: Slot<Arc<Quiet>>,
}

#[napi(namespace = "hand")]
impl HandQuiet {
    #[allow(clippy::new_without_default)] // a JS constructor
    #[napi(constructor)]
    pub fn new() -> Self {
        Self {
            inner: Slot::new(Arc::new(Quiet)),
        }
    }

    /// Every later call throws `Disposed`, and so does passing it to a
    /// lookup. Harmless twice.
    #[napi]
    pub fn dispose(&mut self) -> std::result::Result<(), Error<String>> {
        self.inner.dispose("Quiet")
    }

    /// Whether `dispose()` has been called.
    #[napi(getter)]
    pub fn disposed(&self) -> bool {
        self.inner.disposed()
    }
}

impl HandQuiet {
    /// The speller a lookup borrows, shared.
    pub(crate) fn speller(&self) -> std::result::Result<Arc<dyn toy::Speller>, Error<String>> {
        Ok(self.inner.get("Quiet")?.clone())
    }
}
