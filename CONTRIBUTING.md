# Contributing

Almost none of `src/lib.rs` is written by hand. Read this before changing it --
or rather, before changing the generator in `build.rs`, `build/` and
`crates/napi-gen`, which is what writes it.

Where the project is heading is recorded as decisions in [`docs/adr/`](docs/adr/).
[ADR 0001](docs/adr/0001-thin-generic-wrapper.md) makes the API a direct
mirror of the Rust crates, with JS helpers beside it and a generator kept
generic, and [ADR 0002](docs/adr/0002-api-details.md) settles the details.
Check new work against them. The steps to 0.10.0 are in
[`docs/migration-0.10.md`](docs/migration-0.10.md).

## How the bindings are generated

The generator parses the sources of `usvg`, `resvg`, `fontdb`, `tiny-skia-path`
and `strict-num` with `syn`, and emits `src/lib.rs` with `quote`. Everything that
describes upstream — types, names, signatures, doc comments, even bounds such as
the precision clamp read out of usvg's `POW_VEC` — is derived. The hand-written
part is a list of decisions in `build/config.rs` (which types are classes,
which calls get a worker-thread twin, which option fields take a class) and the
resvg-specific guards of `src/guard.rs`.

It is a handful of files, one per phase. The generic phases are a crate of
their own, `crates/napi-gen`, a build-dependency of this one, and so is the
order they run in: `build.rs` fills its `Config` and calls
`napi_gen::generate::generate`, which hands the config to the phases (inside
the `Vocab` and `Classes` most of them take, or as an argument to the few that
run before either exists) and writes the files.

| | |
|---|---|
| `crates/napi-gen/src/generate.rs` | the pipeline: the passes, their order, the fixpoints, the generic assertions, and writing `src/lib.rs` and `dts-header.d.ts`. Returns the report for a build script to assert on |
| `crates/napi-gen/src/sources.rs` | finding and parsing upstream: env override, then a workspace member (a path dependency), then the cargo registry at the version the workspace's `Cargo.lock` names |
| `crates/napi-gen/src/generic.rs` | the generic types `Config::instantiate` lists, read as their one instantiation as the sources are parsed, and their arguments added where the generated code names them |
| `crates/napi-gen/src/qualify.rs` | a re-exported crate's names that clash with another crate's, keyed by module (`fx::Color`) as its sources are read (below) |
| `crates/napi-gen/src/shape.rs` | `Shape`: a type's outermost constructor (reference, `Option`, list, `Arc`, `Result`, path...) read once from `syn`, which every phase asks instead of peeling type strings |
| `crates/napi-gen/src/vocab.rs` | what a Rust type means on the JS side — newtypes, aliases, `Deref` chains, payload enums, naming. Answers questions, emits nothing |
| `crates/napi-gen/src/emit.rs` | turning those answers into tokens napi can expand: data types, unions, input enums, the namespaces, the prelude every generated file starts with |
| `crates/napi-gen/src/option.rs` | the option objects (`Config::option_objects`): input-only plain objects with a `to_upstream`, their providers, input-enum lists and index-bounded fields |
| `crates/napi-gen/src/class.rs` | the classes and free functions of the namespaced surface: constructors, statics, `Result` errors, owned and shared values, conversions |
| `crates/napi-gen/src/project.rs` | the projections: classes over values borrowed from an owner, and `{ kind, value }` unions of them |
| `crates/napi-gen/src/statics.rs` | associated constants (`impl T { pub const X }`) as static read-only properties `T.X`, and the `.d.ts` header declaring them |
| `crates/napi-gen/src/dispose.rs` | `dispose()` for the classes `class.rs` does not make, `[Symbol.dispose]` set at load, and the `.d.ts` header declaring it |
| `crates/napi-gen/src/twin.rs` | the `*Async` twins `Config::asynchronous` lists: arguments made owned on the main thread, the call on a worker thread, leases |
| `crates/napi-gen/src/cfg.rs` | which upstream methods exist on which target: their `#[cfg(feature = ..)]`, translated through `Config::features` |
| `crates/napi-gen/src/used.rs` | which `Config` entries matched upstream: one that matched nothing fails the build |
| `crates/napi-gen/src/lib.rs` | `Config`: what the phases ask the binding crate, and the `report!` macro |
| `build/config.rs` | **everything specific to resvg**: the `napi_gen::Config` (`GEN`): the crates with their roots, roles and namespaces, the crate paths (`uses`), the hand-written `guard` module, the allowlists, the hooks and the feature gates. Wrapping another crate starts by rewriting this file and `template.rs` (see [Binding a new crate](#binding-a-new-crate)) |
| `build/template.rs` | **the resvg-specific items of the generated file, by hand**: `indent_from_js`, the one converter `GEN` names |
| `src/guard.rs` | **the resvg-specific guards, written by hand**: the `guard` providers (below) |
| `build.rs` | `napi_build::setup()`, the `rerun-if-changed` lines for `build/`, and the call to `generate` |

What the generated code needs at run time that has nothing to do with resvg
lives in its own crate, `crates/napi-support`: `contained` (a panic becomes a
JS error), the bounded `log` collector (global: `setLogLevel` and `takeLogs`,
which `napi_gen::emit::prelude` emits for every binding), capped file reads,
the checked `AbortSignal`, `Projection` (a value borrowed from an `Arc`-held
owner, below), `Slot` (a class's value until a consuming call or `dispose()`,
and the `Lease` an async call takes of it) and `spawn` (an async call on a
worker thread, as a promise). It knows no upstream type, so a binding of
another library can take it as is.

### The generic boundary

`crates/napi-gen` and `crates/napi-support` name no wrapped crate: no `usvg`,
`resvg`, `fontdb`, `tiny_skia`, `tiny-skia` or `svgtypes`, as whole words, in
code or in comments ([ADR 0002, Q35](docs/adr/0002-api-details.md)). CI greps
for them and fails on a match. Whatever the generator has to know about
resvg is a `napi_gen::Config` field that `build/config.rs` fills: the crates
and what each is read for (`crates`, below), how the generated file reaches
them (`uses`) and the modules written by hand beside it (`hand_written`), the
option-object hooks (`index_bounded`, `option_objects`, `former_keys`,
`providers`, `converters`, below), the class and function allowlists (`classes`,
`functions`, `views`, below), the types borrowed from an owner
(`projections`, below), the types seen as what they iterate (`iterated`,
below), the members given an async twin (`asynchronous`, below), and the
generic types read as one instantiation (`instantiate`, below). A
comment that needs an example uses the toy crate's names, or none.

`crates/toy` and `crates/toy-napi` show that this holds. `toy` is a tiny
library: an `Arc`-held `Counter` with a few `&self` methods, an `Options`
struct with `Default`, a unit enum, a plain `Point`, a `Clone` `Tally`, a
`ReportOptions` struct with a field of each option-object kind, and one class
of each kind `napi_gen::class` makes (below): a plain-data `Vec2` with
`FromStr`, `Display` and members taking a slice of it, an owned `Canvas` with a consuming method and a
borrowed view, two `Color`s in two modules, an error enum per fallible
function, the free functions `report` and `paint`, and a `Scene` whose
`Layer`s and `Dot`s are only ever borrowed from it, with an enum `Item` of
the two and the free functions `count` and `visit` that take one,
`spin`, slow on purpose, for the async twins to queue behind, and the tuple
rule's three shapes: `Tally::pairs` (`Vec<(String, u32)>`), `Vec2::parts`
(`(f32, f32)`) and the `Trail` a scene hands out, seen as the `Step`s it
iterates (`Config::iterated`), a union whose `Line(Vec2, Vec2)` carries a
tuple of plain-data classes, and generic types: a `Bag<T>` of `Slot<T>`s
each holding a `Piece<T>`, read as holding `Gem`s, and a `Pouch` that derefs
to a `Bag<Gem>` (`Config::instantiate`), a `Lookup` option struct whose
`&dyn Speller` field takes a listed or a derived provider, and `toy_fx`,
re-exported as `toy::fx`, whose `Color` clashes with the toy's.
`toy-napi` binds it
with the same pipeline, `napi_gen::generate::generate`, through its own
`Config` and a template a few lines long in its `build.rs`, which then asserts
on the codegen report: discovery, the fixpoints and the namespacing run on the
toy exactly as they run on resvg. Its `src/lib.rs`, `index.d.ts` and `dts-header.d.ts` are committed and
drift-checked like the root's. The linux-gnu CI job builds it and runs its
tests:

```bash
npx napi build --cwd crates/toy-napi --platform --no-js
node scripts/dts-aliases.mts crates/toy-napi/index.d.ts
node --test crates/toy-napi/toy.spec.mjs
```

The test is a `.spec.mjs` beside the crate rather than in a `test/` directory,
for the same reason the scripts' tests are: the root's `node --test` would
pick it up. Neither toy crate is published, and neither is in the npm tarball
or the third-party notices. If a change to the generator breaks the toy, the
change is resvg-shaped. Fix the generator, not the toy.

### Binding a new crate

A binding crate is a `cdylib` with `napi`, `napi-derive` and `napi-support`
as dependencies, `napi-build`, `napi-gen` and `quote` as build-dependencies,
the wrapped crate as a dependency (so it is in `Cargo.lock`), and a
`build.rs` that fills a `Config` and calls `generate`. `crates/toy-napi` is
the worked example; its `build.rs`, without the assertions, is all of it:

```rust
use napi_gen::{Config, Crate};
use quote::quote;

const GEN: Config = Config {
    log_env: "TOY_NAPI_CODEGEN_LOG",
    generated_from: "the toy crate's sources",
    // Walked for its enums, data types, handles, input enums and
    // constants; its `alt` module is a namespace of its own.
    crates: &[Crate {
        pkgs: &["toy"],
        root: "toy",
        ns: "toy",
        modules: &[("alt", "alt")],
        ..Crate::EMPTY
    }],
    // Every list is an API decision, and empty unless named.
    classes: &[("toy", "Counter"), ("toy", "Canvas")],
    functions: &[("toy", "report")],
    // `Options` and `ReportOptions` need no entry: `Counter::new` and
    // `report` take them by `&`, which makes them option objects.
    ..Config::EMPTY
};

fn main() {
    napi_build::setup();
    println!("cargo::rerun-if-changed=build.rs");
    // `head`: the template's own items (the converters `Config::converters`
    // names); `tail`: anything that must come after the generated items.
    let report = napi_gen::generate::generate(&GEN, quote!(), quote!()).report;
    assert!(report.iter().all(|l| !l.contains("function not exposed")));
}
```

`generate` locates each package (a `<PKG>_SRC_DIR` override, a workspace
member, or the registry at the locked version), writes `src/lib.rs` and
`dts-header.d.ts` beside `Cargo.toml` (point `napi.dtsHeaderFile` in
`package.json` at the latter), and returns the report, which it also prints as
cargo warnings when `log_env` is set. Then:

- `Config::crates` lists each crate with a `Role`: `Discover` (walked; the
  first is the primary, where `index_bounded` tables are read), `Classes`
  (only its listed classes and functions, for a crate another one
  re-exports), `Vocabulary` (only newtypes, aliases and payload enums).
- A crate reached through another one's re-export takes that path as its
  `root` (`usvg::fontdb`) and the generated file's `use` of it in
  `Config::uses`.
- A module of the binding crate written by hand (resvg's `src/guard.rs`) is a
  `Config::hand_written` entry: the generated file declares it, imports the
  classes of it the providers name, and gives its classes `dispose` and
  `util.inspect`.
- Run the build with `log_env` set and read the report: every type left out
  says why. Each allowlist entry is a decision recorded beside it, as in
  `build/config.rs`.
- An entry that matches nothing upstream fails the build, all of them in one
  message, each as `Config::<list>: <entry> matched nothing`: a provider for
  a field type upstream renamed, a feature gating nothing emitted, a node
  type no member returns. After an upstream bump, that is the list of
  decisions to revisit. `napi_gen::used` says what matching means for each
  list; `classes`, `functions`, `projections`, `option_objects` and
  `hand_written` fail where they are read instead, naming what is missing.

### The namespaces

The generator emits one namespace per crate, `usvg.*`, `fontdb.*`,
`tiny_skia.*`, `svgtypes.*` and `resvg.*`, under the Rust names
([ADR 0002, Q21](docs/adr/0002-api-details.md)). The root holds nothing else
but `setLogLevel` and `takeLogs` (and the hand-written `guard.*`). Three rules
make it, all generic:

- **One namespace per source.** Each `Config::crates` entry gives its root
  a namespace (`usvg::fontdb` is `fontdb`), and `Crate::modules` a module of
  it one of its own (the toy's `alt`). A type goes in the namespace
  of the source that defines it. tiny-skia, svgtypes and resvg are sources of
  the classes and functions `GEN` lists only (`Role::Classes`), never
  of discovery, and tiny-skia is read with tiny-skia-path, whose
  `Transform`, `Rect` and `Size` it re-exports: they are `tiny_skia.*`. A type
  usvg only re-exports from them is not `usvg.*`.
- **A prefix on the Rust name.** `napi_gen::emit::namespaced` places the data
  types, enums, unions and classes the passes produced. It renames each one
  with its namespace as a prefix: `FaceInfo` becomes `FontdbFaceInfo`, and a
  helper `paint_to_js` becomes `usvg_paint_to_js`. It also sets `js_name` and
  `namespace`. Two Rust items cannot share a name, so the prefix is needed,
  and JS never sees it. napi does declare a type alias for every class
  (`export type FontdbFaceInfo = FaceInfo`), unconditionally; every build
  drops those lines (`scripts/dts-aliases.mts`, run after `napi build` by
  `npm run build` and CI). References between items are renamed with them.
  Paths, fields, methods (their definitions included: `Canvas.boom` beside
  the free `boom`) and enum variants are not renamed. napi resolves a reference's TypeScript name when the item
  expands, and falls back to the Rust name for anything not seen yet. So the
  definitions are emitted in dependency order, and impls and functions after
  all of them.
- **`make_mut` for `Clone` handles.** A handle class (`emit::wrapper_class`)
  whose upstream type derives `Clone` gets its `&mut self` methods too: they
  go through `Arc::make_mut`, which copies a value shared with another handle
  on the first write. A type that does not derive `Clone` stays read-only.

napi keeps **one constructor per JS class name**, whatever the namespace
(`REGISTERED_CLASSES` in napi 3.16). It builds every instance of a class from
the constructor registered under that name. If two classes share a name, one
of the two hands out instances of the other, and every method call on them
throws. So a second namespace offering a class name is left out, with
anything that refers to it, and the report lists it as `not namespaced`,
unless both are classes only ever built by the class they are called on
(`Classes::shared_names`, below). Objects and string enums have no
constructor and are not affected. This is why `tiny_skia::Path` is no class:
`usvg.Path` has the name, and `usvg.Path.data()` would return it.

The toy shows the rules. `toy.Tally` derives `Clone` and is tested for
copy-on-write. `test/api/namespaces.mjs` checks the root's namespaces against
`index.d.ts`: every class and enum it declares exists at runtime under its
Rust name, and nothing else is at the root.

Until 0.10 a flat surface (the hand-written `Resvg` class, `FontDatabase`,
`RenderOptions`, the `BBox` / `Matrix` / `Dimensions` / `PathSegment`
shapes) sat beside the namespaces; step 13 of the migration removed it, and
the generator hooks that served only it (`shapes`, `size_new`,
`arg_standin`, `hand_wired_fields`, `hand_wrapped`, the renames, the
`#[async_twin]` marker, the template's method passes).

### Option objects

An upstream option struct is a plain object on the namespaced surface
([ADR 0001](docs/adr/0001-thin-generic-wrapper.md)): `usvg.Options`,
`usvg.Resolvers`, `usvg.WriteOptions`. A struct with `Default` that a listed member takes by
`&` is one (`Tree::from_data(&Options)`), and `Config::option_objects` lists
any other; then `napi_gen::option::option_object` makes each one an input-only
`#[napi(object, object_to_js = false)]` with every field optional, plus a
`to_upstream(&self) -> Result<Upstream>` that starts from upstream's
`Default` and overrides only the fields JS provided. A field left out, or
`undefined`, keeps the default, whatever upstream says it is: for `usvg.Options`
that is Times New Roman at 96 dpi, and for `usvg.Resolvers` usvg's default
image resolver and no font resolver at all, so text renders nothing, as in
Rust (ADR 0002, Q26, Q27). A listed struct without `Default` is reported and left
out: it is to become a class with a constructor. A key the object does not
read throws a `TypeError` naming the keys it has (ADR 0002, Q42): napi would
ignore it, and a misspelt or moved key would set nothing without a word. The
struct gets `impl napi_support::Keys` (its JS name, its keys, and the
`Config::former_keys` entries for it: a key it used to have, with where that
went), and an argument takes it as `Option<napi_support::Strict<T>>`, which
checks the keys before napi converts it. A key whose value is `undefined`
passes. A field maps by its type
(numbers, strings, string lists, enums, paths), or through one of three
hooks:

- **Providers**: "a field of type `T` is supplied by an instance of class `C`
  providing it". The field takes the instance as a `ClassInstance<'a, C>`, so
  the object gets a lifetime, and the provider's expression makes the value
  out of it. A listed class provides on its own, with no entry: an `Arc<C>`
  field of a class held behind an `Arc` shares it (the toy's `base` takes a
  `toy.Tally`), and a `C` field of a class held by value, not plain
  data, copies it (`defaultSize` takes a `tiny_skia.Size`, Q39: its fields
  are private, so no `fromObject`; JS writes `tiny_skia.Size.fromWh(w, h)`).
  `Config::providers` lists the rest, the classes the template writes:
  `usvg.Resolvers`' `imageHref` and `font` take the `guard` classes (below,
  ADR 0002, Q26), `font` a `usvg.FontdbResolver` too. An entry with no `class` (`Provider::DOC`) only adds a
  paragraph to a derived provider's field doc. Every provider of a type
  counts, the listed ones first: two or more make the field napi's
  `Either<ClassInstance<'a, A>, ClassInstance<'a, B>>` (`A | B` in
  TypeScript), and the value is matched on which one JS passed. napi checks
  the class: another class's instance, or a plain object, throws (natively by
  type tag, on WASI by the class recorded at wrap time). A field with no JS
  form and no provider is left out of the type and keeps its default, and the
  report lists it as `no provider`.
- **Trait-object fields**: a field `&'a dyn Trait` is keyed by the trait's
  name (`Provider { ty: "Speller", .. }`), and each provider's expression
  yields an `Arc<dyn Trait>` (an `Arc` of the type, coerced). A class held
  behind a read-only `Arc` whose type has `impl Trait for X` provides one
  with no entry, its `Arc` shared. The upstream value cannot borrow from the
  JS object past the call, nor be `'static` without a leak, so such a struct
  gets `parts(&self) -> (Upstream<'static>, <Name>Owners)` instead of
  `to_upstream`: the upstream value with every other field set, and the
  `Arc`s apart. `<Name>Owners::attach(o)` lends them to `o` for the call.
  Both halves are owned, and `Send` when the trait has `Send + Sync`
  supertraits, so an async twin builds them on the main thread and attaches
  on the worker. A struct with both a trait-object field and a list field
  (below) fails the build, and so does a twin over a trait that is not
  `Send + Sync`. The toy's `toy.Lookup.speller`, a `&dyn Speller`, takes a
  `hand.Quiet` (listed), a `toy.Upper` or a `toy.Dictionary` (derived).
  Why not `take()` or a leak: [ADR 0002, Q40](docs/adr/0002-api-details.md).
- **Converters** (`Config::converters`): "a field of type `T` takes the JS
  type `J`, converted by the template function `f`". For a type the generator
  cannot read, such as xmlwriter's `Indent`, a payload enum of a crate it does not
  parse: `indent: number | 'tabs' | 'none'`, read by the template's
  `indent_from_js`. A bad value throws.
- **Index-bounded fields** (`Config::index_bounded`): a `u8` field indexing an
  upstream `static` table without a bounds check, by its name suffix and the
  table (`*_precision` and `POW_VEC`). It is clamped to the table's last index,
  read off the table by `option::index_bounds`, and the build fails when the
  suffix matches nothing (`Config::index_bounded: _precision matched nothing`).

An argument `&O` of a listed option struct takes the object, optional: left
out, it is `O::default()`. The toy tests the conversion through
`toy.report(tally, options)`, its generated free function: omitted fields
equal `Default`, the provider field takes only a `toy.Tally`, the converter,
and the clamp.

### The `guard` module

`src/guard.rs` is hand-written and resvg-specific, like the template, so it
lives at the root, outside the boundary grep ([ADR 0001](docs/adr/0001-thin-generic-wrapper.md),
"Safety"). It is `GEN.hand_written`: the generated `src/lib.rs` declares it
(`mod guard;`) and imports the classes the providers name, and `generate`
reads it beside the generated file so its classes get `[Symbol.dispose]` and
`util.inspect` like the others. It holds:

- `guard.ImageHrefResolver({ images, resourcesDir, resourcesRoot })`, the
  provider of `usvg.Resolvers.imageHref`: supplied buffers first, then
  files under `resourcesDir` (its own, else the parse options') through
  `napi_support::fs::read_regular` (`O_NOFOLLOW`, regular files, 256 MiB),
  canonicalised against `resourcesRoot`; gzip data (SVGZ) and raster images
  declaring more than 2^28 px refused and logged; `misses()`.
- `guard.FontResolver(db?)`, a provider of `usvg.Resolvers.font`: it owns
  the `fontdb.Database` (an empty one left out), notes the named families it
  lacks, and delegates selection and loading to usvg's `FontdbResolver`;
  `misses()`. The font files it loads are shared through a cache keyed by
  path that holds them weakly: a file a tree uses is read once, whatever the
  database or resolver asking, and freed with the last tree using it.
- the functions both are built on (`href_resolver`, `Noting`, `Misses`,
  `image_map`).

A provider makes a fresh usvg resolver per parse (the font resolver one
`Arc<dyn FontResolver>`, lent to each parse: ADR 0002, Q40), sharing the
instance's images and misses (`Arc`s): an async twin moves it to the worker, and what
the worker notes is read on the main thread after the promise settles. One
instance per parse is the rule; one reused, even concurrently, lists the
misses of every parse it served.

**The raw default is unsafe by design.** Without a provider, `usvg.Resolvers`
keeps usvg's `Default` resolvers, as Rust does (Q10): they read any path an
`<image href>` names and decode any image. `test/api/guard.mjs` proves the
raw parse reads a file outside `resourcesDir`, and the guard does not. So
every helper that parses caller SVG passes a fresh provider: the helpers'
`parse` and everything built on it, and `guardedParse(binding, options)`.
The demo parses only through the helpers.

### The helpers

`resvg-napi/helpers` is JS on the generated API, nothing else
([ADR 0001](docs/adr/0001-thin-generic-wrapper.md), "Helpers sit beside it,
in JS"). It is written in TypeScript, strict: two sources, `helpers.browser.mts`
and `helpers.mts`, from which `npm run build:helpers` (`tsc -p
tsconfig.helpers.json`) emits the `.mjs` and `.d.mts` the package ships, beside
them. Edit the `.mts` and run it: the emitted files are committed, so that no
install compiles anything (TypeScript 7 does not run on Node 20.3, which
`engines` allows), and CI's drift check fails when they differ from the
sources. The declarations are the sources' own, with their doc comments;
`npm run typecheck` checks them against `test/helpers-types.mts`.

- `helpers.browser.mjs` (`helpers.browser.d.mts`) loads no binding.
  `createHelpers(binding)` builds the set on the binding it is given, one set
  per binding (a `WeakMap`), so the system fonts are scanned once per binding.
  It also holds the binding-free functions: `nodeExtent`, `fitTextWidths(svg,
  render)`, `findWidthConstraints`, `guardedParse` (the 0.9 `fit.mjs`, gone
  in 0.10).
- `helpers.mjs` (`helpers.d.mts`) is the Node entry: the same exports, plus
  the set bound to `./index.js`, as the default export and as named exports.

`package.json` `exports` picks one: `"./helpers"` resolves to
`helpers.browser.mjs` under the `browser` condition (a bundler), to
`helpers.mjs` otherwise. `"."` keeps `browser.js` for bundlers and `index.js`
for Node, and `"./package.json"` is readable.
Everything else is closed: a new public file needs an entry, and
`npm run check:package` fails when an `exports` target is not in the tarball.

The rules the helpers keep:

- **The guard is the default.** Every parse gets a fresh
  `guard.ImageHrefResolver` and `guard.FontResolver`, unless the caller
  passes one. There is no option that turns it off.
- **Same sizes as 0.9's `Resvg`.** `renderPng`, `renderRaw` and
  `renderNodePng` redo the 0.9 Rust `canvas()` in JS: the same f32 roundings
  (`Math.fround`), the same saturating casts, the same order of checks and the
  same messages. Until 0.10 `test/helpers/` compared their bytes with the flat
  render over every sizing path; it now holds the sizes that render computed,
  frozen (`SIZES`, and a digest of a 2400-size sweep), and compares the
  pixels with the raw API's. A change to that arithmetic moves them: say why
  in the pull request.
- **`maxPixels` before allocating.** The size is checked before
  `new tiny_skia.Pixmap`, which aborts the process on a failed allocation
  (ADR 0002, Q25).
- **`nodeExtent` is a plain box**, `{ x, y, width, height }`: the numbers of
  the `tiny_skia.NonZeroRect` usvg hands out, which `crop` takes back as it
  takes a `Rect` or a `NonZeroRect`.
- **No new Rust.** A helper moves to Rust only under ADR 0001's rule (measured
  crossings, or a `Send + Sync` callback), into the resvg-specific code, never
  the generator.

Two consumers keep both surfaces honest, one each:

- **The demo uses the helpers** (`demo/README.md`): `createHelpers(binding)`
  on the wasm module in the pages, `resvg-napi/helpers` by its package name
  in `demo/render.mjs`, and the namespaced API only where the helpers stop
  (the `fontdb.Database`, the Elements panel's tree walk, `takeLogs()`). It is
  their real-world test: something the demo needs and the helpers lack is a
  finding, not a reason to reach for the raw API around them. `npm run
  test:examples` renders the four examples with `--strict`.
- **The conformance harness uses the raw API**, call for call as upstream's
  `crates/resvg/tests/integration/main.rs`: one `fontdb.Database` of the
  corpus fonts (sorted, the five generic families set),
  `usvg.Tree.fromData(data, { resourcesDir }, { font: new
  usvg.FontdbResolver(db) })`, usvg's default image resolver, `size().toIntSize().scaleToWidth(300)`, `resvg.render` with
  `Transform.fromScale` on each axis, then `takeDemultiplied()`. No guard:
  upstream has none, and the corpus reaches only `tests/resources` through
  its `../../../resources` hrefs. `npm run conformance:fetch` gets the corpus
  at the tag `Cargo.lock` builds, and `npm run conformance` compares with
  `conformance/baseline.txt` (`-- -w` rewrites it, and the README's count).
  A moved baseline is investigated before it is rewritten.

### Classes and free functions

`napi_gen::class` mirrors the types `Config::classes` lists as classes of the
namespaced surface, and the functions `Config::functions` lists as functions
of their source's namespace. Both are allowlists by source root and name:
nothing becomes a class or a function on its own. A class gets every
associated function and method whose signature maps, with Rust's names in
camelCase ([ADR 0002](docs/adr/0002-api-details.md), Q21, Q23, Q24, Q31,
Q34):

- **`new` is the constructor**, and throws when Rust returns `None` (a JS
  `new` cannot return `null`, Q24) or `Err`. Every other associated function
  is a static. `Option<T>` is `T | null`.
- **A `Result<T, E>` throws** an `Error` whose `code` is the variant's name
  when `E` is an enum of a source, and whose `message` is `E`'s `Display`,
  unchanged (Q23). Each such enum gets a string enum of its codes,
  `<E>Code`, in its own namespace. An error type no source defines (`std::io::Error`)
  throws with the code `GenericFailure`. Every generated function returns
  `Result<T, String>`, napi's `Result` with a string code
  (`napi_support::Thrown`); a number that does not fit the upstream integer
  throws `InvalidArg` instead of wrapping.
- **How a class holds its value is read off the type** (`class::Holding`): a
  `Copy` type by value; a type with a method that consumes `self`, or with
  `&mut self` methods and no `Clone`, owned until that method takes it, after
  which every call throws `Consumed`; a `Clone` type with `&mut self` methods
  behind an `Arc`, copied on write (`fontdb.Database`); anything else behind a
  read-only `Arc`. Whatever it is, it sits in a `napi_support::Slot`, which
  `dispose()` empties (below).
- **Arguments**: numbers, booleans, strings and bytes; a listed class, by
  value (`Copy`), `&` or `&mut` as its holding allows; an option object; and a
  **view**: `&mut V` that a class's method returns for the call, so
  `paint(view: &mut CanvasView)` takes the `Canvas` and calls `as_view()` on
  it. Derived when exactly one `&mut self` method of a listed class returns
  `V<'_>`; `Config::views` settles two. A generic `P: AsRef<Path>` or `S: Into<String>` is a
  string. An `Arc<C>` taken by value, `C` a class behind an `Arc`, takes
  the instance and shares its `Arc` (`toy.Dictionary.of(words)`). A
  zero-input `impl FnOnce() -> R` takes what the closure would return: an
  `R`, or the `X` of a type parameter `R: Into<X>`, converted before the
  call and moved into `move || v` (`new toy.Dictionary(words)` for
  `Dictionary::new(load: impl FnOnce() -> W)`, `W: Into<Arc<Words>>`).
  Laziness is lost: JS built the value already, and a copy-on-write value
  is a snapshot (ADR 0002, Q41). The doc says so: upstream's paragraphs
  naming the argument describe the closure and are dropped, and a note on
  what JS passes (and, for a copy-on-write class, that it is shared as it
  is) replaces them.
- **Conversions** come from Rust's traits, one direction each and with
  nothing reported when the other is missing (Q34): `FromStr` gives a static
  `fromStr(s)` that throws, `Display` gives `toString()`. A class whose fields
  are all public and of a number, boolean or string type is **plain data**:
  it gets a getter and a setter per field, and `fromObject(obj)` and
  `toObject()` over a `<Name>Object` interface, always both (Q31). A slice
  of it (`&[Vec2]`) is an `Array<Vec2Object>`; a `&mut` one is returned, as
  the call left it, by a function that returns nothing else (`Vec2::sum`,
  `Vec2::shift_all`). A member that only converts it to or from a type
  nothing maps (`Vec2::to_array`) is left out and not reported: the object
  already carries the data.
- **A class held by value is that class wherever a member names it**
  (`Js::Class`): a getter or a method of a data type, a handle or a
  projection returning `Transform`, `NonZeroRect` or `Size` hands out the
  `tiny_skia` class, built by its `__from`. Not when a wrapped crate defines
  a type of that name itself (`usvg::Color` is not `tiny_skia.Color`). Where
  a class cannot go (an `#[napi(object)]` field, a union's payload), a
  plain-data class is its `<Name>Object`, and any other makes its holder a
  read-only class (`usvg.Primitive`, which holds a `NonZeroRect`).
- **A data type taken by value is its `<Name>Object`** (`Classes::data_input`,
  ADR 0002, Q34): a struct the data types hold (`Vocab::objects`,
  `Vocab::values`), every field public, whose every field has an input
  form, is an input-only `#[napi(object)]` whose `into_upstream(self)` builds
  the struct: a class held by value is its instance, copied; an input enum
  its `{ type, value }`; numbers (checked as an argument is), strings,
  booleans, enums, number newtypes and lists of pairs of those as they are.
  `fontdb.Database.pushFaceInfo` takes a `fontdb.FaceInfoObject`; the toy's
  `Tally::push_entry` an `EntryObject`. A list upstream indexes unchecked is
  named in `Config::non_empty` and throws when empty (a face's `families`:
  usvg's font fallback reads `families[0]`). One field with no input form
  leaves the member out, as before, with its `(arg: T)` report line.
- **An `Arc`-held definition a union carries is its handle class**: a
  variant carrying `Arc<T>` alone, `T` with an `id()`, is an output-only
  object whose `value` is the `T` class, the `Arc` cloned:
  `Paint::LinearGradient(Arc<LinearGradient>)` is
  `{ type: 'linearGradient', value: usvg.LinearGradient }`, and
  `TextFlow::Path` holds a `usvg.TextPath`, a class generated for it though
  no method returns one (the toy's `Ink::Stamped(Arc<Stamp>)`). The union
  then holds a class, so a type holding it is a read-only class too:
  `usvg.Fill`, `usvg.Stroke` and the text types that reach them.
- **Tuples are arrays** (Q38): `Vec<(A, B)>` or `&[(A, B)]` is
  `Array<[A, B]>`, each element mapped as a union's payload is (a face's
  `families`, `Array<[string, fontdb.Language]>`); a tuple of numbers,
  booleans or strings returned is `[A, B]` (`IntSize.dimensions()`); a
  payload variant with several unnamed fields carries them as `value: [a, b]`.
- **Iterated types** (`Config::iterated`): a type with no JS form of its own,
  whose content one of its methods iterates, is the array of what that
  method yields: `tiny_skia_path::Path` is its `segments()`, the
  `PathSegment` union, so `usvg.Path.data()` is
  `Array<{ type: 'moveTo', value: PointObject } | ...>`.
- Panics are contained (`napi_support::contained`), and `unsafe fn`s are left
  out. A panic throws `"<what> panicked: <payload>"`, and a leased receiver
  comes back usable (`toy.boom`, `Canvas.smash` in `toy.spec.mjs`). Native
  only: `wasm32-wasip1-threads` is `panic=abort`
  (`rustc --print cfg --target wasm32-wasip1-threads`), so under WASI a panic
  traps the instance. No resvg test panics, so `npm run test:wasi` needs no
  skip; a test that makes one must not run there.

**Constants** need no allowlist: every public `const` a wrapped crate
exports (a `Role::Discover` or `Role::Classes` crate of `GEN.crates`) is a
value of the namespace of the module that exports it, under its Rust name
(`usvg.DEFAULT_MAX_DEPTH`, `tiny_skia.BYTES_PER_PIXEL`, ADR 0002, Q21), when
its type is a number that fits a JS number, a `bool` or a string
(`napi_gen::emit::constants`). A `usize` is a `u32` the build checks it
fits, and a newtype over `f32` whose `get` is a `const fn` its `f32`
(`tiny_skia.ALPHA_OPAQUE`). A `Role::Classes` crate's constants are read
through its own type aliases (`AlphaU8`), which are no vocabulary of the
others'. Any other is left out, and the report says so. `ModTree::consts` finds them
through re-exports, as it finds types. napi registers a `#[napi] const`
under its Rust identifier, whatever its `js_name`, so the namespace prefix
cannot apply: each namespace's constants sit in a module of their own
(`usvg_consts`). The toy has one of each (`toy.NAME` and `alt.NAME`,
`MAX_LAYERS` re-exported from a private module, `toy.HALF` a newtype, a
`u64` and a struct left out, and `toy_dep`'s `dep.CELL_BYTES` and
`dep.CELL_FULL`).

**Associated constants** (`impl T { pub const X }`) are static read-only
properties `T.X`, under their Rust name (ADR 0002, Q21;
`napi_gen::statics`). On a class, a number, boolean or string constant is
that value, and a constant of type `Self` on a class held by value is a
fresh instance on each read (`tiny_skia.Color.BLACK`). A type JS reads as a
number, boolean or string has no class: its constants are a frozen object of
the type's name in its namespace (`fontdb.Weight.BOLD === 700`). napi
declares no static property, so a class's constants are hidden static
methods that a `#[napi(module_exports)]` hook turns into getters at load,
and the same hook builds the objects; both are declared in the `.d.ts`
header (`dts-header.d.ts`). Anything else is left out and reported, as is
every associated constant of a `Role::Classes` crate that is not on one of
its listed classes (the toy's `Token::SIZE`). The report has a line per static
(`... is a static: fontdb.Weight.BOLD`); the toy has one of each kind
(`toy.Color.BLACK`, `toy.Key.LAST`, the object `toy.MinLen`).

**Each union has a named type**: an enum mirrored as a union (payload enums,
`{ kind, value }` projections) gets `export type <Enum> = ...` in its
namespace, and every signature names it: `usvg.Node`, `usvg.Paint`,
`usvg.ImageKind`, `tiny_skia.PathSegment` (`emit::union_alias`). A type
cannot share its name with an interface, class or other type, so where the
namespace already has one of that name (`fontdb.Source`, whose input form is
an interface; the toy's `Origin`), the union stays spelled out
(`EitherN<..>`) and the report says `not aliased: <ns>.<Name>: ...`.

Two namespaces may each have a class of one name (`toy.Color` and
`alt.Color`, `tiny_skia.Color` and `svgtypes.Color`). napi builds an instance
it returns from the constructor registered under the class's JS name, and it
keeps one per name, so such a class (`Class::shared_name`) is only ever
returned by its own constructor and its factories (`#[napi(factory)]`, which
build from the class they are called on). Anything else that would return
one, `toy::Color::checked`'s `Option<Self>` for instance, is left out and
reported. `namespaced` lets those names through (`Classes::shared_names`).
The Rust items stay apart because `namespaced` keys them by namespace: a name
means its own namespace's item first, then the one other namespace's that
defines it.

### `dispose()` and `using`

Every class of the namespaced surface has `dispose()` and a `disposed`
getter ([ADR 0001](docs/adr/0001-thin-generic-wrapper.md), "These stay
generic"). After `dispose()` every other member throws an `Error` whose
`code` is `Disposed`, and so does passing the instance as an argument or as
an option object's provider field. A second `dispose()` does nothing.

- **One mechanism for every holding**: the value sits in a
  `napi_support::Slot`, the `Option` a consuming method already emptied
  (`Consumed`), and `dispose()` empties it too (`Disposed`, which wins over
  `Consumed`). By holding: an owned value (`tiny_skia.Pixmap`) is freed
  there and then; an `Arc` (`usvg.Tree`, `fontdb.Database`) or a projection
  (`usvg.Group`, the `value` of a `usvg.Node`) drops this instance's
  reference, and the owner lives on while another instance holds it, a
  node reached from a disposed tree included; a `Copy` value
  (`tiny_skia.Transform`) has nothing to free, and is disposable for
  uniformity: the slot is its flag.
- `class.rs` makes the slot and `dispose()` of the classes it emits.
  `napi_gen::dispose::slotted` does the same afterwards for the others,
  the read-only views and handles of the passes (`usvg.Span`,
  `usvg.LinearGradient`, `fontdb.FaceInfo`...): such a class has one field,
  which it puts in a slot, and each `#[napi]` method takes the value from
  the slot first and returns `Result<T, String>` (napi unwraps it: the
  `.d.ts` does not move).
- **`[Symbol.dispose]`** is set when the module loads, to the prototype's
  `dispose`, on every class with one, the `guard` classes included
  (`napi_gen::dispose::aliases`, a `#[napi(module_exports)]` hook). Only
  where the runtime has the symbol: napi's `well_known_symbol` would fail
  the whole module without it (Node before 20.4, iOS Safari as of 2026), so
  it is never declared to napi. `test/api/dispose.mjs` loads the module
  with a `Symbol` that lacks it.
- **The type**: napi declares no `[Symbol.dispose]`, so the build writes
  `dts-header.d.ts`, which `package.json` names as napi's `dtsHeaderFile`:
  napi copies it to the top of `index.d.ts`. It merges an interface into
  every class, under its namespace:

  ```ts
  export declare namespace usvg {
    export interface Tree {
      [Symbol.dispose](): void
    }
  }
  ```

  so `new tiny_skia.Pixmap(1, 1) satisfies Disposable` (`test/types.mts`).
  It is generated and committed like `index.d.ts`, and CI fails on a diff.
- `util.inspect` of a disposed instance prints `Name { disposed: true }`.

### Projections

Some upstream values are only ever borrowed: a tree's nodes live inside the
tree, behind `Box`es, and nothing hands out an `Arc` of one. A class cannot
hold a borrow, so `Config::projections` lists these types and
`napi_gen::project` mirrors them as projections
([ADR 0002, Q22](docs/adr/0002-api-details.md)):

- **A struct is a class holding a `napi_support::Projection`** (`Holding::Projected`):
  the owner's `Arc`, type-erased, and the path from it to the value. Each call
  finds the value again from the owner, and the instance keeps the owner
  alive after JS dropped it. The owner is never written (a copy-on-write
  `Arc` copies first), so a path that resolved once always does. Its `&self`
  methods map as any class's do. A copy handed out elsewhere (`From<&T>`, a
  value class's `wrap`) is a projection of a value of its own.
- **An enum whose variants each carry one of those structs** (`V(Box<S>)` or
  `V(S)`) is a union of `{ kind, value }` objects, one per variant
  (`<Enum><Variant>`): `kind` is the variant's name in camelCase, `value` the
  projected class. The value remembers the enum it was reached through, so an
  argument `&Enum` takes the object back (`<enum>_from_js`). A value not
  reached as a variant, or of another class than `kind` says, throws.
- **A method returning `&T`, `Option<&T>`, `&[T]` or `&[Arc<T>]`** of a
  projected struct or union, on a projected class or on a class behind an
  `Arc` (the owner), is a step: the projection calls the method again on
  each use, and goes through the `Arc` of a table's element. Its arguments
  move into the step, so they must be values (a string, a number). A type
  reached both ways (from a table and from what refers to it) is one class.

`Option<()>` returns `true` or `null` (`true | null` in the `.d.ts`, where
napi would write `boolean | null`): the value says whether the call did
anything.

The root lists `usvg::Node` and the four node types: `tree.root()` is a
`usvg.Group`, `group.children()` and `tree.nodeById(id)` hand out
`usvg.Node` (`usvg.NodeGroup | usvg.NodePath | usvg.NodeImage | usvg.NodeText`), and
`resvg.renderNode(node, transform, pixmap)` takes one back. It lists the
definitions that own content too, `ClipPath`, `Mask` and `Pattern`: from the
tree's tables (`tree.clipPaths()`) or from what refers to them
(`group.clipPath()`, `clipPath.clipPath()`, `mask.mask()`), and their
`root()` is a `usvg.Group` of the same tree. The toy tests the rules on its
`Scene` (a tree of `Layer`s and `Dot`s, and a table of `Arc<Dot>`),
including that a node outlives its owner's JS object.

### Generic types

The phases know no type parameter: a generic struct or enum is left out, and
a type with arguments (`Bag<Gem>`) has no registry key. `Config::instantiate`
lists the generic types to read anyway, each as one instantiation:
`Instantiate { ty: "Bag", params: &[("T", "toy::Gem")] }`, every type
parameter in the definition's order, each as the generated code spells its
type. `napi_gen::generic` rewrites the parsed sources once, before anything
reads them: `Bag<T>`'s fields and variants with `Gem` for `T`, its `impl<T>
Bag<T>` blocks the same, its `impl Bag<Gem>` blocks kept as they are, and
every `Bag<Gem>` named anywhere (a field, a return, a `Deref` target, in any
crate read) as plain `Bag`. From there it is a type like any other: fields,
methods, payload enums, data types and `Deref` chains map as usual, under the
type's own name (`toy.Bag`, no arguments in a JS name). The generated code
still needs the arguments: every path naming an instantiated definition gets
them, `toy::Bag::<toy::Gem>`, valid in a type, an expression and a pattern.
The root reads `filtra_types`' `Filter`, `Node` and `Primitive` this way,
with `I = usvg::Group` ([ADR 0002](docs/adr/0002-api-details.md), "Other
rules of the 0.51 port").

One instantiation per type. An `impl` for another (`impl Bag<u8>`) is
dropped, and a member naming another (`map<U>(self, ..) -> Bag<U>`) keeps
its arguments, so nothing maps it and the report says why. The bounds on a
parameter are not checked: the generated code does not compile when the type
does not meet them. A listed type with a parameter left out, or out of
order, fails the build, and so does an entry matching no generic type. The
toy tests it on `Bag`, `Slot`, `Piece` and the `Pouch` that derefs to a
`Bag<Gem>`.

### Re-exported crates

A discovered crate the primary re-exports as a module (usvg's
`filtra_types`, the toy's `fx`, listed with root `toy::fx`) may define a
name another crate defines too: filtra's `Color` and `Rect` beside usvg's
and tiny-skia's. Registries key by bare name, so `napi_gen::qualify` reads
the crate's clashing structs as the primary names them, `fx::Color`: every
reference in the crate's sources is rewritten to that path, and its files
are the module's in `by_module`. The definitions keep their names, and their
code goes in the crate's namespace under them (`fx.Color`): the item is
named with the namespace's prefix already (`FxColor`), which `namespaced`
keeps. The report lists the keyed names. A `Deref` whose target is in such a
crate (`toy.Effect` to an `fx::Chain<Gem>`) follows it into the crate's
files. Only structs are qualified: a payload enum clashing with another
crate's is not, and breaks the build (the toy's fx enum is `Act`, not `Step`).

Rules the 0.51 types brought, all toy-tested: a fixed-size array (`[f32; 4]`)
is a number list; a payload enum may carry another, one level deep, with no
class inside; a `usize` a variant carries is a `number` (saturating `u32`);
a `Vec` of payload enums is a list of unions; an `Option<&T>` getter of an
owned, non-class type returns a copy or `null`; a borrowed `Clone` class held
behind an `Arc` is returned as a copy; an `Option` of an integer, a `bool`
or a tuple of mapped values (`Option<(f32, f32)>`, `[number, number]`) is
optional, and a field of an object type deriving `Copy`, optional or not, is
copied, not cloned (`fx.Link.rate`, an `Option<fx::FxRate>`, as
`clippy::clone_on_copy` wants); a shared class's (`Arc`-held) public fields of plain types are
read-only getters (`usvg.FontData.index`). Only the names `qualify` keyed
keep a prefix-like ident (`fx.FxRate` stays `FxRate`), and a name a crate
file imports from elsewhere (`use other::Color;`) is not rewritten. The
decisions behind them: [ADR 0002](docs/adr/0002-api-details.md), "Other
rules of the 0.51 port".
`scripts/dts-aliases.mts` also declares `private constructor()` in every
class with none, so TypeScript refuses `new usvg.FontKey()` as napi does,
and `#private` in every class, as `tsc` does for a class with private
fields: classes are then nominal, so `tree.font(db)` (a `fontdb.Database`
has every member of a `usvg.FontKey`) or a plain object where a class goes
fails to compile, as napi refuses it at run time.

A plain object's fields and a read-only class's getters carry the doc of the
upstream member they read (`emit::member_docs`): the accessor's, else the
field's. A union's variant object carries its variant's doc and its fields'.

### Async twins

`Config::asynchronous` lists the members that get an async twin, by source
root and name: `("usvg", "Tree::from_data")` for a static or a method,
`("resvg", "render")` for a free function. `napi_gen::twin` writes
`<name>Async(...args, signal?)` beside the sync member, returning a promise
([ADR 0001](docs/adr/0001-thin-generic-wrapper.md); [ADR 0002, Q23, Q28,
Q29](docs/adr/0002-api-details.md)). The root lists parsing
(`usvg.Tree.fromDataAsync`, `fromStrAsync`), writing back (`toStringAsync`),
rendering (`resvg.renderAsync`, `renderNodeAsync`), encoding
(`tiny_skia.Pixmap.encodePngAsync`) and loading fonts
(`fontdb.Database.loadSystemFontsAsync`, `loadFontsDirAsync`). There is no
render-then-encode chain (Q29): two round trips, which the helpers chain.

- **Arguments are read on the main thread**, into values a worker thread can
  own: bytes and strings are copied, an option object becomes its upstream
  struct, a class behind an `Arc` or a projection is cloned (`usvg.Tree`, a
  `usvg.Node`), a `Copy` class copied (`tiny_skia.Transform`). An argument
  error (a wrong class, a disposed instance) throws at the call, as napi's
  own conversions do.
- **The call runs on the worker thread**, panics contained, through
  `napi_support::spawn` (napi's `AsyncTask`, so libuv's pool natively and
  the WASI host's under WASI). The result is made JS on the main thread. A
  `Result` error rejects with the `code` and `message` the sync member
  throws: the promise resolves with a promise rejected with that error,
  which it adopts, because napi's own rejection keeps only a `Status` for
  the code.
- **A leased value** (Q28): a class held by value and borrowed (`&T` of an
  owned class, `&mut T` of any, a `&mut` view such as the pixmap
  `resvg.render` draws on) cannot be copied or shared, so it goes with the
  call. `napi_support::Slot::lease` takes it out of the slot; until the
  promise settles, every use of the instance throws an `Error` whose `code`
  is `Leased` (`this Pixmap is in use by an async call`), and so does
  `dispose()`, which leaves the instance as it was. The value comes back
  however the call ends: resolved, rejected, or dropped unrun because its
  signal fired while it was queued. The `Lease` puts it back when dropped,
  and the slot takes it once the task let go of its hold, which napi does
  on the main thread after settling (`Task::finally`): the instance is
  usable again from the first line after the `await`, never earlier, so a
  fast call cannot slip past a check. A copy-on-write class (`fontdb.Database`
  loading fonts) is leased the same way: its `Arc` goes with the call, and
  other handles on the same value keep reading theirs.
- **An option object** is taken as any value and read by
  `napi_support::options`: an `AbortSignal` there (the signal passed one
  place early) throws a `TypeError` naming the slot and the signal's place
  (`<fn>: argument 3, \`resolvers\`, is an AbortSignal; the signal is the
  last argument, 4: ...`) rather than reading as an empty object, and a key
  the object does not read throws as it does in the sync call; the `.d.ts` still says `opt?: ns.Options | undefined | null`. One
  borrowing lists JS passes cannot cross (it borrows them on the main
  thread): listing a twin of a member taking one fails the build.
- **`signal`** is checked before anything is read (`napi_support::Signal`):
  not an `AbortSignal`, it throws. Already aborted, the call rejects with an
  `AbortError` and never runs, its leases back before the promise is
  returned (`napi_support::spawn`). Aborting drops a call still queued,
  which rejects the same way; a call already running finishes, as
  `Task::compute` cannot be interrupted.
  `test/api/async.mjs` runs with `UV_THREADPOOL_SIZE=1` (the WASI loader
  reads it too) and a slow render in front, so the call it aborts is queued.
- A listed member that cannot have a twin fails the build, with the reason:
  a constructor (list a factory), a return that borrows from the receiver,
  an argument with no owned form, a class with a shared name returned
  (napi builds it from the sync factory's constructor only). Its
  `.d.ts` is napi's, from the return type (`Promise<usvg.Tree>`), with
  `Promise<void>` and `Promise<true | null>` written out for `()` and
  `Option<()>`.

The toy has one of each: a static that throws (`Canvas.fromTextAsync`),
free functions taking a leased view (`paintAsync`), a union (`countAsync`)
and numbers (`spinAsync`, slow on purpose, to queue behind), and methods
leasing an owned receiver (`fillAsync`), leasing a copy-on-write one
(`pushAsync`) and cloning an `Arc` (`joinedAsync`), a static taking an
`Arc` (`Dictionary.ofAsync`), and an option object borrowing a trait object
(`respellAsync`).

If you are adding to the API, `build/config.rs` is where it goes: a class,
a function or a twin is a line of an allowlist, and the generator does the
rest. If upstream moved and something stopped mapping, it is `vocab.rs` or
`emit.rs`, and the codegen report says which member and why.

The split is verifiable rather than a matter of taste: `src/lib.rs`,
`index.d.ts` and `codegen-report.txt` are committed and CI diffs them, so a
refactor of the generator is correct exactly when the output does not move.

`src/lib.rs`, `index.js` and `index.d.ts` are generated *and* committed, and the
generator is deterministic: CI regenerates them and fails on any diff. A
version bump is therefore readable as a diff: moving between resvg 0.47 and
0.48.1 — usvg, fontdb and tiny-skia along with it — changes five lines of
`src/lib.rs`, all of them doc comments, and the test suite passes untouched.
What that diff cannot show is behaviour: the same bump moves 390 pixels of
`photo-card.png`, all inside the colour emoji. The examples are there to catch
that half.

The generator keeps no signature guards of its own: what the template and the
guard call by hand (`Indent`, the resolver fields) is checked by rustc when
`src/lib.rs` compiles, and an upstream move shows up there or as a diff in the
committed output. Additions need no edit: a new `Options` field, method of a
listed class or enum variant appears in the bindings, and in TypeScript, on
its own.

Two things about `AbortSignal` that the tests had to learn the hard way: napi
listens for the abort *event*, so a signal that is already aborted when the task
is scheduled is ignored (`napi_support::Signal` refuses it up front); and
`Task::compute` is not interruptible, so abort drops a *queued* task and never
stops a running one. `test/api/async.mjs` therefore occupies the single-thread
pool with a blocker before it aborts anything.

To build against a checkout instead of the crates.io cache:

```bash
USVG_SRC_DIR=/path/to/resvg/crates/usvg/src cargo build --release
```

## Scripts

```
npm run build         # napi build --platform --release
npm test              # the suite on the native binding, then the four examples
npm run test:wasi     # the same suite against the wasm build (POSIX shells)
npm run test:examples # renders demo/examples/*.svg headlessly
npm run test:browser  # the demo in headless Chromium (after demo:build; see below)
npm run conformance   # resvg's corpus against its references (conformance:fetch first)
npm run typecheck     # tsc --strict over the .d.ts / .d.mts, every .mts, and the JSDoc of the .mjs below
npm run build:helpers # emits helpers*.mjs and helpers*.d.mts from the .mts (commit them)
npm run demo          # builds the wasm bundle and serves demo/ on :8787
```

`test:wasi` points `index.js` at `resvg-napi.wasi.cjs` through
`NAPI_RS_NATIVE_LIBRARY_PATH`, so the same suite exercises the wasm
build. That run is why nothing in the suite assumes an installed font: WASI has
no font directories, and `loadSystemFonts()` finds nothing there. Tests take
the database and the family name from `test/support.mjs`, which falls back to a
font file (`RESVG_TEST_FONT`, a few well-known paths, and last the repo's own
`demo/fonts/IBMPlexSans-Latin.ttf`), so no test skips for want of a font. The
fixtures' text is ASCII, which that face covers. The env-var prefix is POSIX-shell syntax; on Windows use
`npm test`, which CI does too.

`test:browser` is the only run of the browser entry: `browser.js`, which
`demo/build.mts` bundles into `demo/resvg.js`, the WASI browser loader and its
worker. Node resolves `index.js`, so `npm test` and `test:wasi` never reach
them. `demo/smoke.mts` starts `demo/serve.mts` (it sets the COOP/COEP headers
the threads build needs), loads the demo in headless Chromium through
Playwright, and checks a pixel of the PNG the page renders on load; a console
error, a page error or a failed request fails it. It needs `npm run demo:build`
first and a browser once: `npx playwright install chromium`. It is not part of
`npm test`, so the suite needs no browser; CI runs it in the `browser` job, on
the wasm the build job made.


## Lint and guards

```
cargo fmt --all --check
cargo clippy --workspace --release --all-targets -- -D warnings
node --test "scripts/*.spec.mts" # the scripts' own tests, offline
npm run check:package            # what publish would ship: root tarball, manifests
```

The scripts' tests are `*.spec.mts`, not `*.test.mts`: plain `node --test`,
which `npm test` runs, would pick the latter up on every test-matrix entry.

The scripts and the demo's Node side are TypeScript, strict, and nothing
compiles them: Node runs a `.mts` as it is, stripping the types (CI's Node 22
does). So they use erasable syntax only (no `enum`, no `namespace`, no
parameter properties), import each other with the `.mts` extension and types
with `import type`, which `tsconfig.json` enforces (`erasableSyntaxOnly`,
`verbatimModuleSyntax`). Three files stay `.mjs`, because the test matrix
runs them on Node 20.3, which strips no types: `demo/render.mjs`
(`test:examples`), `demo/svg-filters.mjs` (it imports it, and so do two
tests) and `scripts/api-diff.mjs` (a test imports it). They are typed in
JSDoc instead, and `tsconfig.json` checks them as strictly (`checkJs`).

The compiler is the one `rust-toolchain.toml` pins, locally and in CI: rustup
installs it on first use. A new stable lands through that file, in its own pull
request -- dependabot opens it when one is out -- so a clippy release
cannot turn unrelated pull requests red.

CI runs the lint on `x86_64-unknown-linux-gnu` only -- the toolchain is warm
there and nothing here is target-specific enough to lint thirteen times -- and
regenerates the committed bindings to fail on any diff: `src/lib.rs`,
`index.js`, `index.d.ts` and its `dts-header.d.ts`, `browser.js` and the five
WASI shims.

It does not build all thirteen targets on a pull request. It builds
`x86_64-unknown-linux-gnu`, which everything above runs on, and
`wasm32-wasip1-threads`, which is a different code path. The other eleven build
on the merge, on a `v*` tag, on a manual dispatch, or on a pull request labelled
`full-matrix`. Adding a target means the triple in `package.json` under
`napi.targets`, then `npm run create-npm-dirs`; `scripts/ci-targets.mts` reads
that list and derives the host and cross flag from the triple.

The codegen keeps a report of everything it derived and everything it left
alone, with the reason. It is off by default, because it rides on
`cargo::warning` and buried real warnings:

```bash
RESVG_NAPI_CODEGEN_LOG=1 cargo build --release
```

That report is the first place to look when a member is missing from the
TypeScript surface: it says which member, and why.

It is snapshotted in `codegen-report.txt`, and CI fails on a diff -- the same
treatment the generated bindings get, because the README points at that report
as the answer to "why is this member missing". After a change that moves the
derived surface on purpose, regenerate it and commit the diff:

```bash
npm run report
```

## The `breaking-api` label

The API mirrors upstream, so a resvg, usvg, fontdb or tiny-skia bump can move
it without anyone writing a line here. Every pull request's `index.d.ts` diff is
classified, and the label says the result:

- **none**: no declaration added, removed or changed. Doc comments and
  whitespace do not count.
- **additive**: additions only -- a new declaration, an optional parameter
  appended, a union alias that gained a member, an interface merged into a
  class of the same name.
- **breaking**: anything else -- a declaration removed (a move between
  namespaces is one), a signature changed in any way (narrowed, retyped,
  optional made required), a union or enum member dropped, a required field
  added to an existing interface.

`scripts/api-diff.mjs` keys every declaration as `namespace.container.member`
with its normalised signature and compares the two sets; anything changed that
is not one of the widenings above is breaking, on purpose. To see what a branch
does:

```bash
git show origin/main:index.d.ts > /tmp/base.d.ts
node scripts/api-diff.mjs /tmp/base.d.ts index.d.ts
```

`.github/workflows/api.yml` runs it on each pull request against the merge
base, sets or clears `breaking-api`, and keeps one comment with the summary up
to date (it only starts one when there is something to say). It runs as
`pull_request_target`, so it can label pull requests from forks, and for that
reason it runs nothing from the pull request: its scripts come from `main`, and
the head's `index.d.ts` is read as data with `git show`. A change to it or to
the script therefore takes effect after the merge, not on its own pull request.
`resvg.yml` applies the label to the bumps it opens itself, because a pull
request opened with `GITHUB_TOKEN` starts no workflow.

The label is what the release notes are sorted by: `.github/release.yml` puts
labelled pull requests under **Breaking** in the generated body. Every update
round that touches the binary or the API ends in a release, so that section is
where a user learns what upstream moved. The label can be set or removed by
hand when the classifier is wrong; the next push to the pull request
reclassifies it.

## Third-party notices

`THIRD-PARTY-NOTICES.md` is generated from `Cargo.lock` and committed, the same
treatment `codegen-report.txt` gets and for the same reason: the crate graph
moves under you, most often on a resvg bump. Every `.node` and the `.wasm`
statically link 91 crates, and MIT, BSD-2, BSD-3, ISC and Unicode-3.0 all ask
for their notice to travel with a binary. After a dependency changes:

```bash
npm run licenses
```

That writes the snapshot *and* copies it, with `LICENSE-APACHE` and
`LICENSE-MIT`, into all thirteen `npm/*` packages. The copies are the point: a
notice about what a `.node` contains has to ship in the package that holds the
`.node`, and the root package holds none -- it ships JavaScript and type
declarations. Shipping it only from the root, as 0.3.0 did, put it in the one
package none of that code is in. `files[]` names all three in every platform
manifest -- `npm run licenses` writes that entry as well as the file,
because `napi create-npm-dirs` rewrites those manifests from `napi.targets` and
would otherwise drop the notices without saying so.

CI checks it beside the codegen report, in the linux build job: reading the
graph needs a toolchain and a warm registry, which the package job has neither
of. A bump that moves the graph fails there rather than shipping a notice that
no longer describes the binary -- or a platform package left holding the
previous one.

## Releasing

A release is a tag, nothing else:

```bash
git tag -a vX.Y.Z -m vX.Y.Z && git push origin vX.Y.Z
```

The repository stays at version 0.0.0. On a `v*` tag, CI runs
`scripts/set-version.mts` with the tag's version before it builds, packs and
publishes. That one script writes the version into the seven places it
lives, and every one of them has failed a release at least once:
- `package.json`, its `optionalDependencies` and the wasm `peerDependencies`
  (0.3.0 shipped asking for the 0.2.0 wasm package);
- the thirteen `npm/*` manifests;
- `Cargo.toml` and `Cargo.lock`. `CARGO_PKG_VERSION` is hashed into every
  class's napi type tag, so two releases sharing a crate version accept each
  other's objects without an error;
- `index.js`, whose binding checks name the version.

The build job then checks that `napi build` reproduces exactly what the script
wrote. Nothing is committed: no release pull request, and no lockfile pull
request after it. The platform packages are never in `package-lock.json`,
which CI's `npm install` tolerates.

CI builds every target, publishes the platform packages before the root one,
and creates the GitHub release with the pull requests merged since the last
tag as its body.

There is no `CHANGELOG.md` any more. It was a file to remember at every pull
request, and it recorded what a release body is for. The generated list of pull
requests is the *what*, with the `breaking-api` ones under **Breaking**; the
*why*, and what a user has to change, is written by hand at the top of the
release once CI has opened it.
