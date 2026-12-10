//! What this generator knows about resvg in particular.
//!
//! The other phases describe *how* to map a Rust API to napi; this file names
//! the resvg/usvg/fontdb types and members those rules do not discover on their
//! own. Each list is an API decision, not a description of upstream, and each
//! says why it exists. Wrapping another crate starts by rewriting this file.
//!
//! That includes the crates themselves, their roots and namespaces
//! (`crates`), the index bounds, and the allowlists of classes, functions and
//! async twins.

use napi_gen::{Config, Converter, Crate, HandWritten, Instantiate, Iterated, Provider, Role};

/// What the generic phases (`napi-gen`) read: resvg's answers to its questions.
pub const GEN: Config = Config {
    // The env var that turns the codegen's report (`napi_gen::report!`) on.
    log_env: "RESVG_NAPI_CODEGEN_LOG",
    generated_from: "the resvg/usvg/fontdb sources",
    // The crates, in the order a bare name is resolved against them. One
    // namespace per crate (ADR 0002, Q21), each type under the crate that
    // defines it.
    crates: &[
        // The wrapped crates, discovered. usvg is the primary: the clamps
        // below are read from it. fontdb is reached through usvg's re-export,
        // and is still `fontdb` from JS.
        Crate {
            pkgs: &["usvg"],
            root: "usvg",
            ns: "usvg",
            ..Crate::EMPTY
        },
        Crate {
            pkgs: &["fontdb"],
            root: "usvg::fontdb",
            ns: "fontdb",
            ..Crate::EMPTY
        },
        // The filter graph's types, generic over what an `feImage` holds:
        // usvg re-exports the crate, and its `filter::Filter` derefs to a
        // `filtra_types::Filter<Group>` (see `instantiate`). Their own
        // namespace: `filtra_types.Filter` is not `usvg.filter.Filter`, and
        // its `Color` and `Rect` are not tiny-skia's.
        Crate {
            pkgs: &["filtra_types"],
            root: "usvg::filtra_types",
            ns: "filtra_types",
            ..Crate::EMPTY
        },
        // Parsed only for the classes and functions listed below, never for
        // discovery. tiny-skia re-exports `Transform`, `Rect` and `Size` from
        // tiny-skia-path, so the two are one source; resvg re-exports both
        // crates, and tiny-skia and resvg are reached through it.
        Crate {
            pkgs: &["tiny-skia", "tiny-skia-path"],
            root: "tiny_skia",
            ns: "tiny_skia",
            role: Role::Classes,
            modules: &[],
        },
        Crate {
            pkgs: &["svgtypes"],
            root: "svgtypes",
            ns: "svgtypes",
            role: Role::Classes,
            modules: &[],
        },
        Crate {
            pkgs: &["resvg"],
            root: "resvg",
            ns: "resvg",
            role: Role::Classes,
            modules: &[],
        },
        // Parsed for vocabulary only (newtypes, aliases), never wrapped.
        // tiny-skia re-exports what of tiny-skia-path can appear
        // (`PathSegment`), and those types are `tiny_skia.*`.
        Crate {
            pkgs: &["tiny-skia-path", "strict-num"],
            root: "tiny_skia",
            ns: "tiny_skia",
            role: Role::Vocabulary,
            modules: &[],
        },
    ],
    // The crate paths: resvg re-exports the crates read through it.
    uses: &["resvg::{tiny_skia, usvg}"],
    // The resvg-specific providers (ADR 0002, Q26), written by hand.
    hand_written: &[HandWritten {
        path: "src/guard.rs",
        doc: "The resvg-specific providers (`guard.*`), written by hand: src/guard.rs.",
    }],
    // An option field indexing an upstream table without a bounds check, by its
    // name suffix, and the table: `*_precision` indexes `POW_VEC`. Clamped to the
    // table's length; the build fails if the suffix matches nothing.
    index_bounded: &[("_precision", "POW_VEC")],
    // `FaceInfo::families`, which `fontdb.Database.pushFaceInfo` takes from
    // JS: fontdb never builds a face without a family (it refuses the font),
    // and usvg's font fallback reads `families[0]` unchecked. An empty one
    // throws at the call instead of panicking in a later parse.
    non_empty: &[("FaceInfo", "families")],
    // No option objects: the option structs mirrored as plain objects are
    // what the listed members take by `&`. `usvg.Options` and
    // `usvg.WriteOptions` (ADR 0002, Q15): what `usvg.Tree` parses with, and
    // what `toString()` writes with. Every field optional, the rest from
    // usvg's `Default` -- Times New Roman, 96 dpi. `usvg.Resolvers`, the
    // parse's third argument, the same: left out, usvg's default resolvers.
    // The raw API follows Rust (Q10, Q27).
    // `fontdb.Query` too, the same shape: `Database.query` takes one, its
    // `families` a list of `fontdb.Family` (`{ type, value }`).
    option_objects: &[],
    // Every option object refuses a key it does not read (a `TypeError`):
    // napi would ignore it. These are the keys `usvg.Options` had in 0.15,
    // before usvg 0.51 moved the resolvers and the font database out of
    // `Options` into `Resolvers`, the parse's third argument: 0.15 code
    // passing them would otherwise parse with no fonts and the default
    // image resolver, without a word.
    former_keys: &[
        (
            "Options",
            "fontdb",
            "moved to the 3rd argument, usvg.Resolvers: \
             `{ font: new usvg.FontdbResolver(db) }`",
        ),
        (
            "Options",
            "fontResolver",
            "moved to the 3rd argument, usvg.Resolvers, as `font`",
        ),
        (
            "Options",
            "imageHrefResolver",
            "moved to the 3rd argument, usvg.Resolvers, as `imageHref`",
        ),
    ],
    // Option fields with no JS form, supplied by a class instance (Q26, Q27).
    // The resolvers take the hand-written `guard` providers (src/guard.rs),
    // or for fonts a `usvg.FontdbResolver`, derived (it implements
    // `FontResolver`): left out, usvg's defaults apply, which read any path
    // and decode any image, and select no font at all, as in Rust (Q10).
    providers: &[
        Provider {
            ty: "ImageHrefResolver<'a>",
            class: "GuardImageHrefResolver",
            provide: "v.resolver()?",
            doc: "A `guard.ImageHrefResolver`: supplied images, files fenced to a\n\
                  directory, SVGZ and oversized images refused, misses recorded.\n\
                  Left out, usvg's default applies, as in Rust: it reads any path\n\
                  an `<image href>` names and decodes any image. Do not parse\n\
                  untrusted SVG without one. One instance per parse.",
        },
        // `Resolvers::font`, a `&dyn FontResolver`, keyed by the trait: the
        // hand-written `guard.FontResolver`, and `usvg.FontdbResolver`,
        // derived. The parse holds the resolver's `Arc` for its duration.
        Provider {
            ty: "FontResolver",
            class: "GuardFontResolver",
            provide: "v.resolver()?",
            doc: "A `guard.FontResolver` over a `fontdb.Database`, recording the\n\
                  named families the database lacks, or a `usvg.FontdbResolver`.\n\
                  Either keeps its database as it was when made: a font loaded\n\
                  into the database later (copy on write) is not seen by it.\n\
                  Left out, no font is selected, as in Rust: text renders nothing.",
        },
        // `Options::default_size` is a `tiny_skia.Size` (Q39), which has no
        // `fromObject` (its fields are private): JS builds one with
        // `tiny_skia.Size.fromWh(width, height)`, and the field takes it, copied
        // (derived from the class).
        Provider {
            ty: "Size",
            doc: "A `tiny_skia.Size`: `tiny_skia.Size.fromWh(width, height)`.",
            ..Provider::DOC
        },
    ],
    // `WriteOptions::indent` and `attributes_indent` are xmlwriter's `Indent`,
    // a payload enum of a crate the generator does not parse: the template's
    // `indent_from_js` reads a number of spaces, `'tabs'` or `'none'`.
    converters: &[Converter {
        ty: "Indent",
        js: "Either<f64, String>",
        ts: "number | 'tabs' | 'none'",
        convert: "indent_from_js",
    }],
    // OpenType tags (`FontVariation::tag`): four ASCII bytes, a string in JS.
    tag4_types: &["[u8;4]"],
    // `usvg.Path.data()`. A `tiny_skia_path::Path` cannot be a class:
    // `usvg.Path` has its JS name, and napi keeps one constructor per name.
    // JS gets the segments it iterates instead, `tiny_skia_path::PathSegment`
    // as a union (`{ type: 'cubicTo', value: [p1, p2, p] }`, each point a
    // `tiny_skia.PointObject`).
    iterated: &[Iterated {
        ty: "tiny_skia_path::Path",
        via: "segments",
        item: "PathSegment",
    }],
    // The tree itself. Group, Node and Tree are what a handle exists for, and
    // following one into the data registry drags every definition type behind it --
    // `Text::flattened` and `filter::Image::root` both hand back a Group, and
    // `ImageKind` carries a Tree. Filtered both as a member and as a candidate
    // seed, because either route reaches the same place.
    node_types: &["Group", "Node", "Tree"],
    // Conversions, not data: `Stroke::to_tiny_skia` hands the caller a
    // tiny-skia value to draw with. Counting it as an unmapped member would
    // demote Stroke to a read-only class, and any object holding one -- `Path`
    // -- would then carry a field napi cannot round-trip.
    not_data: &["to_tiny_skia"],
    // Upstream Cargo features an emitted method can be gated on, and what each is
    // for this crate: `"true"` (always built) or a cfg of ours it is built under.
    // Names are global across the parsed crates (fontdb's `memmap`, usvg's
    // `text`); one listed nowhere fails the build, so a new gate upstream is a
    // decision here, not a silent miss, and so does an entry gating nothing
    // emitted (`std` and `fontconfig` gate only private code). Must agree
    // with Cargo.toml,
    // which drops resvg's `memmap-fonts` -- fontdb's `memmap` -- on wasm.
    features: &[
        ("text", "true"),
        ("fs", "true"),
        // usvg's own, `FontdbResolver::system`: Cargo.toml turns it on for
        // every target.
        ("system-fonts", "true"),
        ("memmap", "not(target_family = \"wasm\")"),
        // tiny-skia's PNG codec; resvg turns it on, on every target.
        ("png-format", "true"),
    ],
    // The classes with their constructors, statics, errors and conversions.
    // An allowlist on purpose: tiny-skia alone has forty public types, and
    // these are the ones parsing, rendering, the helpers and the tree's
    // members need. `Transform` is tiny-skia's, so `tiny_skia.Transform`
    // (Q21); `NonZeroRect` is what usvg's boxes are, and `Point` what a path
    // segment holds; `svgtypes.Color` parses CSS colours (Q33).
    // Not listed, derived: the `Copy` types these members take and return
    // -- `IntRect` (`Pixmap::clone_rect`, `Rect::round`), `ColorU8`,
    // `PremultipliedColor` and `PremultipliedColorU8` (`Pixmap::pixel`) --
    // are classes held by value. `Pixmap::pixels`, a slice of them, stays
    // out: `data()` has the same bytes.
    classes: &[
        ("usvg::fontdb", "Database"),
        ("usvg::fontdb", "ID"),
        ("usvg", "FontdbResolver"),
        ("usvg", "FontKey"),
        ("usvg", "FontData"),
        ("tiny_skia", "Pixmap"),
        ("tiny_skia", "Color"),
        ("tiny_skia", "IntSize"),
        ("tiny_skia", "Transform"),
        ("tiny_skia", "Rect"),
        ("tiny_skia", "NonZeroRect"),
        ("tiny_skia", "Size"),
        ("tiny_skia", "Point"),
        ("svgtypes", "Color"),
    ],
    // `resvg.render`, and `resvg.renderNode`, which takes a `usvg.Node`.
    functions: &[("resvg", "render"), ("resvg", "render_node")],
    // No views: `resvg::render` draws on a `&mut PixmapMut`, which JS passes
    // as the `tiny_skia.Pixmap` it is borrowed from with `as_mut()` for the
    // call, `Pixmap`'s one `&mut self` method returning `PixmapMut<'_>`.
    views: &[],
    // The tree's nodes are borrowed from it (ADR 0002, Q22): `usvg.Group`,
    // `usvg.Path`, `usvg.Image` and `usvg.Text` hold the tree and the way back
    // to their node, and `usvg.Node` is a `{ kind, value }` union of them.
    // `tree.root()`, `group.children()` and `tree.nodeById()` hand them out.
    // The definitions owning content are reached the same way, from the
    // tree's tables or from what refers to them (`group.clipPath()`), and
    // their `root()` is a group of the same tree.
    // `usvg.Tree` too: one parsed holds a tree of its own, and the tree an
    // image embeds (`ImageKind::SVG`) is borrowed from the image's, as the
    // `feImage` group of a filter is, instead of copied out on each read.
    projections: &[
        ("usvg", "Tree"),
        ("usvg", "Node"),
        ("usvg", "Group"),
        ("usvg", "Path"),
        ("usvg", "Image"),
        ("usvg", "Text"),
        ("usvg", "ClipPath"),
        ("usvg", "Mask"),
        ("usvg", "Pattern"),
    ],
    // `*Async` twins (ADR 0001): what is slow enough to leave the event
    // loop. Parsing, writing back, rendering, PNG encoding and loading fonts
    // from disk. A render leases its `tiny_skia.Pixmap` (Q28): it is in use
    // until the promise settles. No render-then-encode chain (Q29): two
    // round trips, which the helpers chain.
    asynchronous: &[
        ("usvg", "Tree::from_data"),
        ("usvg", "Tree::from_str"),
        ("usvg", "Tree::to_string"),
        ("resvg", "render"),
        ("resvg", "render_node"),
        ("tiny_skia", "Pixmap::encode_png"),
        ("usvg::fontdb", "Database::load_system_fonts"),
        ("usvg::fontdb", "Database::load_fonts_dir"),
    ],
    // The filter graph of `filtra_types` is generic over what an `feImage`
    // primitive holds; usvg's is a `Group` of the same tree, so
    // `filtra_types.Primitive`'s `image` variant is a `usvg.Group` borrowed
    // from it, as the other nodes are.
    instantiate: &[
        Instantiate {
            ty: "Filter",
            params: &[("I", "usvg::Group")],
        },
        Instantiate {
            ty: "Node",
            params: &[("I", "usvg::Group")],
        },
        Instantiate {
            ty: "Primitive",
            params: &[("I", "usvg::Group")],
        },
    ],
};
