//! Which [`Config`] entries matched something upstream.
//!
//! An entry is a decision about an upstream item, found by name: a field
//! type, a member, a feature. When upstream renames or drops that item, the
//! entry matches nothing, and nothing says so -- a provider for a field type
//! that changed, say, is simply never offered, and the build passes. So the
//! phases record each entry where it matches ([`mark`]), and [`generate`]
//! fails the build once at the end, naming every entry that matched nothing.
//!
//! The record is the one piece of state outside the [`Config`] and the
//! tables the phases pass along: a thread-local, live only inside
//! [`generate`]'s run ([`Record`]), so two configs still live in one
//! process. Outside a run, [`mark`] records nothing, and a phase called on
//! its own (a unit test) behaves as before.
//!
//! The lists checked here are those whose lookups could otherwise miss in
//! silence ([`unused`]). The others fail the build where they are read
//! (`classes`, `functions`, `projections`, `option_objects`, `hand_written`:
//! an entry naming nothing upstream panics there), or have nothing upstream
//! to match (`uses`: a `use` path the compiler checks; `crates`: Cargo.lock
//! does).
//!
//! [`generate`]: crate::generate::generate

use std::cell::RefCell;
use std::collections::BTreeSet;

use crate::Config;

/// The entries that matched: `(list, entry)`, the list as the message names
/// it (`Config::providers`) and the entry as [`unused`] spells it.
pub type Used = BTreeSet<(&'static str, String)>;

thread_local! {
    static USED: RefCell<Option<Used>> = const { RefCell::new(None) };
}

/// Records that `entry` of `list` matched. Nothing outside a [`Record`].
pub fn mark(list: &'static str, entry: &str) {
    USED.with_borrow_mut(|u| {
        if let Some(u) = u {
            u.insert((list, entry.to_string()));
        }
    });
}

/// Whether `entries` (the [`Config`] list `list`) holds `name`, recording
/// the match.
pub fn contains(list: &'static str, entries: &[&str], name: &str) -> bool {
    let hit = entries.contains(&name);
    if hit {
        mark(list, name);
    }
    hit
}

/// A run of the record: [`mark`] records from [`Record::start`] to
/// [`Record::finish`]. Dropped, it puts back the run it interrupted, if any
/// (none but in a test), on a panic too.
pub struct Record(Option<Used>);

impl Record {
    pub fn start() -> Self {
        Record(USED.with_borrow_mut(|u| u.replace(Used::new())))
    }

    /// What was marked since [`Record::start`].
    pub fn finish(self) -> Used {
        USED.with_borrow_mut(|u| u.take()).unwrap_or_default()
    }
}

impl Drop for Record {
    fn drop(&mut self) {
        let prev = self.0.take();
        USED.with_borrow_mut(|u| *u = prev);
    }
}

/// Every checked entry of `config` that is not in `used`, as
/// `Config::<list>: <entry> matched nothing`.
///
/// What matching means, per list:
///
/// - `Crate::modules`: the module has files.
/// - `index_bounded`: an option field has the suffix.
/// - `non_empty`: an emitted input form has the field.
/// - `former_keys`: an emitted option object has the type (and not the key:
///   that panics where it is read).
/// - `providers`: an option field has the type (a [`Provider::DOC`] entry
///   too: it documents that field).
/// - `converters`: an option field has the type.
/// - `tag4_types`: a member or field has the type.
/// - `iterated`: a member or field has the type.
/// - `node_types`: a member, payload, seed or option object of that type
///   was left out for it.
/// - `not_data`: a data type has a member so named.
/// - `features`: an emitted item is gated on the feature. The generator
///   reads upstream once, for every target (a gate becomes a `cfg` of the
///   binding crate), so this does not depend on the target built.
/// - `views`: an argument takes the view.
/// - `asynchronous`: a member or function with a JS form is listed.
/// - `instantiate`: a parsed crate has a generic struct or enum so named.
///
/// [`Provider::DOC`]: crate::Provider::DOC
pub fn unused(config: &Config, used: &Used) -> Vec<String> {
    let pairs = |l: &[(&str, &str)], sep: &str| -> Vec<String> {
        l.iter().map(|(a, b)| format!("{a}{sep}{b}")).collect()
    };
    let names = |l: &[&str]| -> Vec<String> { l.iter().map(|s| s.to_string()).collect() };
    let lists: [(&'static str, Vec<String>); 14] = [
        (
            "Crate::modules",
            config
                .crates
                .iter()
                .flat_map(|c| c.modules.iter().map(|(m, _)| format!("{}::{m}", c.root)))
                .collect(),
        ),
        (
            "Config::index_bounded",
            config
                .index_bounded
                .iter()
                .map(|(s, _)| s.to_string())
                .collect(),
        ),
        ("Config::non_empty", pairs(config.non_empty, ".")),
        (
            "Config::former_keys",
            config
                .former_keys
                .iter()
                .map(|(t, k, _)| format!("{t}.{k}"))
                .collect(),
        ),
        (
            "Config::providers",
            config.providers.iter().map(|p| p.ty.to_string()).collect(),
        ),
        (
            "Config::converters",
            config.converters.iter().map(|c| c.ty.to_string()).collect(),
        ),
        ("Config::tag4_types", names(config.tag4_types)),
        (
            "Config::iterated",
            config.iterated.iter().map(|i| i.ty.to_string()).collect(),
        ),
        ("Config::node_types", names(config.node_types)),
        ("Config::not_data", names(config.not_data)),
        (
            "Config::features",
            config.features.iter().map(|(f, _)| f.to_string()).collect(),
        ),
        (
            "Config::views",
            config.views.iter().map(|v| v.ty.to_string()).collect(),
        ),
        ("Config::asynchronous", pairs(config.asynchronous, "::")),
        (
            "Config::instantiate",
            config
                .instantiate
                .iter()
                .map(|i| i.ty.to_string())
                .collect(),
        ),
    ];
    lists
        .into_iter()
        .flat_map(|(list, entries)| {
            entries
                .into_iter()
                .filter(move |e| !used.contains(&(list, e.clone())))
                .map(move |e| format!("{list}: {e} matched nothing"))
        })
        .collect()
}

/// Fails the build when an entry of `config` matched nothing ([`unused`]),
/// naming every one: upstream moved, or the entry is a typo.
pub fn assert_all_used(config: &Config, used: &Used) {
    let unused = unused(config, used);
    assert!(
        unused.is_empty(),
        "{}\n(upstream renamed or dropped what each names, or the entry is a typo: \
         update or remove it)",
        unused.join("\n")
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Crate, Instantiate, Provider};

    const CONFIG: Config = Config {
        crates: &[Crate {
            pkgs: &["a"],
            root: "a",
            ns: "a",
            modules: &[("alt", "alt")],
            ..Crate::EMPTY
        }],
        providers: &[Provider {
            ty: "FontResolver<'a>",
            ..Provider::DOC
        }],
        features: &[("std", "true"), ("text", "true")],
        asynchronous: &[("a", "Tree::parse")],
        instantiate: &[Instantiate {
            ty: "Filter",
            params: &[("I", "a::Group")],
        }],
        ..Config::EMPTY
    };

    #[test]
    fn an_entry_matched_is_not_unused() {
        let run = Record::start();
        mark("Crate::modules", "a::alt");
        mark("Config::providers", "FontResolver<'a>");
        assert!(contains("Config::features", &["std", "text"], "std"));
        assert!(contains("Config::features", &["std", "text"], "text"));
        mark("Config::asynchronous", "a::Tree::parse");
        mark("Config::instantiate", "Filter");
        let used = run.finish();
        assert_eq!(unused(&CONFIG, &used), Vec::<String>::new());
    }

    #[test]
    fn an_entry_matching_nothing_is_named() {
        let run = Record::start();
        mark("Crate::modules", "a::alt");
        // A miss records nothing.
        assert!(!contains("Config::features", &["std", "text"], "fs"));
        mark("Config::features", "std");
        let used = run.finish();
        assert_eq!(
            unused(&CONFIG, &used),
            [
                "Config::providers: FontResolver<'a> matched nothing",
                "Config::features: text matched nothing",
                "Config::asynchronous: a::Tree::parse matched nothing",
                "Config::instantiate: Filter matched nothing",
            ]
        );
    }

    #[test]
    #[should_panic(expected = "Config::providers: FontResolver<'a> matched nothing")]
    fn an_unused_entry_fails_the_build() {
        assert_all_used(&CONFIG, &Used::new());
    }

    #[test]
    fn nothing_is_recorded_outside_a_run() {
        mark("Config::providers", "FontResolver<'a>");
        assert!(Record::start().finish().is_empty());
    }

    #[test]
    fn a_run_restores_the_one_around_it() {
        let outer = Record::start();
        mark("Config::not_data", "x");
        let inner = Record::start();
        mark("Config::not_data", "y");
        assert_eq!(inner.finish().len(), 1);
        mark("Config::not_data", "z");
        let outer = outer.finish();
        let names: Vec<_> = outer.iter().map(|(_, e)| e.as_str()).collect();
        assert_eq!(names, ["x", "z"]);
    }
}
