# ADR 0002: details of the mirrored API

- Status: accepted, 2026-11-05. Refines [ADR 0001](0001-thin-generic-wrapper.md).
- Implemented by the plan in [`docs/migration-0.10.md`](../migration-0.10.md).

These are the questions ADR 0001 left open once the generator was read. Each
numbered item matches the decision log (Q21–Q35; Q36–Q39 are in
[`docs/migration-0.10.md`](../migration-0.10.md)). Q40 and Q41, and the
amendments marked "As built (0.51)", came with the port to resvg 0.51
(0.16); Q42 with the fixes before its release.

## Names (Q21)

- Types keep their Rust names and live in the namespace of the crate that
  **defines** them. For example `fontdb.FaceInfo` (not `FontFace`),
  `tiny_skia.Transform` (not `Matrix`), `tiny_skia.Rect` and
  `tiny_skia.Size` (not `BBox` and `Dimensions`).
- A re-exported type appears once, under its defining crate. `usvg.Color`
  and `tiny_skia.Color` are different types, and the namespaces keep them
  apart.
- Methods are camelCase (`node_by_id` becomes `nodeById`).
- Constants keep their Rust name, `SCREAMING_CASE` included:
  `usvg::DEFAULT_MAX_DEPTH` is `usvg.DEFAULT_MAX_DEPTH`. Every public `const`
  a wrapped crate exports, of a number, boolean or string type, is mirrored
  without an allowlist, a crate read only for its listed classes
  (`Role::Classes`) included: `tiny_skia.BYTES_PER_PIXEL`. A `usize` is a
  number the build checks fits a `u32`; a newtype over `f32` whose `get` is a
  `const fn` is its number (`tiny_skia.ALPHA_OPAQUE === 1`). Any other type
  is left out and reported.
- Associated constants (`impl T { pub const X }`) keep their Rust name too,
  as static read-only properties `T.X`:
  - On a class, a constant of a number, boolean or string type is that
    value, and a constant of type `Self` on a class held by value is a
    fresh instance on each read: `tiny_skia.Color.BLACK`.
  - On a type JS reads as a number, boolean or string, which has no class,
    they are a frozen object of the type's name in its namespace, each
    value converted as the type is: `fontdb.Weight.BOLD === 700`. Only a
    discovered crate's types get one.
  - napi declares no static property: the constants of a class are hidden
    static methods, turned into getters when the module loads, and the
    `.d.ts` header declares them, merged into the class by a namespace of
    its name.
  - Anything else is left out and reported. So is every associated constant
    of a crate read only for its listed classes (`Role::Classes`) that is
    not on one of those classes: its types are what its listed classes
    reach.
- napi keys classes by Rust identifier, so the binding prefixes identifiers
  with the crate (`UsvgColor`) and sets `js_name` and `namespace`. The prefix
  is invisible from JS: the `export type UsvgColor = Color` alias napi writes
  for every class is dropped from the `.d.ts` after each build
  (`scripts/dts-aliases.mts`, #251).
- Each enum mirrored as a union gets a named TypeScript type under the
  enum's name: `export type Node = NodeGroup | NodePath | NodeImage |
  NodeText` in `usvg`, and every signature says `usvg.Node`. Where that name
  is taken in the namespace by an interface, class or other type (fontdb's
  input form `fontdb.Source`), the union stays spelled out and the
  generator report says so (`not aliased: ...`).

## Tree nodes (Q22)

`usvg.Node` is a discriminated union, `{ kind: 'group' | 'path' | 'image' |
'text', value }`, which is the direct translation of the Rust enum. Each
value is a projection handle: it keeps the tree alive and re-resolves the
node on each call.

A definition a union variant holds behind an `Arc` is that definition's
class, as in Rust: `usvg.Paint`'s `{ type: 'linearGradient', value }` holds a
`usvg.LinearGradient` (the same class `tree.linearGradients()` hands out), and
`usvg.TextFlow`'s `path` variant a `usvg.TextPath`. Until #251 it was reduced
to its `id`, to look up in the tree's tables, and `TextPath`, in none, was
unreachable. A union holding a class makes its holder a class too:
`usvg.Fill` and `usvg.Stroke` are read-only classes, not plain objects.

## Errors (Q23)

- A `Result<T, E>` whose `E` is an enum throws (sync) or rejects (async).
  `code` is the variant name and `message` is the Rust `Display`, unchanged.
- Each error enum gets a TypeScript type of its codes. The hand-written
  `ParseErrorCode` goes away.
- Friendlier wording, such as the SVGZ advice from #167, belongs to the
  helpers.

## Option-returning functions (Q24)

- `new` is the JS constructor. It throws when Rust returns `None`, because a
  JS `new` cannot return `null`.
- Every other function returns `T | null` for `Option<T>`.

## Large allocations (Q25)

The raw API has no size limit. `new tiny_skia.Pixmap(w, h)` with a huge size
aborts the process, exactly as in Rust, and the docs say so. The helpers
refuse anything over `maxPixels` (2^26) before allocating.

## Resolvers (Q26)

- `usvg.Resolvers`' `imageHref` and `font` take an instance of a **provider
  class**. `Resolvers` is the parse's third argument, a plain object:
  `usvg.Tree.fromStr(text, options?, resolvers?)`, and in an async twin
  before the `signal`.
- A provider is either hand-written Rust in the resvg-specific `guard`
  module, for example `new guard.ImageHrefResolver({ images, resourcesDir })`
  with `misses()` to read back unresolved hrefs, or a mirrored class whose
  value the field can take: `usvg.FontdbResolver`.
- Without a provider, usvg's default applies.
- The generator mechanism is generic: "this field accepts an instance of a
  class that provides the Rust type".
- Use one provider instance per parse. The helpers create a fresh one each
  time.

As built (0.51):
- Until resvg 0.51 the resolvers were `usvg.Options` fields
  (`imageHrefResolver`, `fontResolver`). usvg 0.51 moved them to
  `usvg::Resolvers`, so they moved with it.
- **A provider can be a mirrored class.** A listed class held behind a
  read-only `Arc` whose type implements the field's trait (`impl
  FontResolver for FontdbResolver`) provides it with no config entry, its
  `Arc` shared as an `Arc<dyn FontResolver>` (Q40). A class held by value
  provides a field of its type the same way (`defaultSize` takes a
  `tiny_skia.Size`).
- **Several providers make a union field.** `resolvers.font` takes a
  `guard.FontResolver` or a `usvg.FontdbResolver` (napi's `Either`, a union
  in TypeScript), the listed providers first. Another class, or a plain
  object, throws.
- **One instance per parse applies only to providers that record misses**,
  the `guard` ones: a reused instance lists the misses of every parse it
  served. A `usvg.FontdbResolver` records nothing and can be shared.

## Fonts (Q27)

- `usvg.Options.fontdb` takes a `fontdb.Database` instance. If that does not
  work inside a plain options object, it falls back to a trailing argument;
  PR 5 starts with a spike to find out.
- Without one, the raw API uses an **empty** database, as Rust does, so text
  does not render. The docs say so, with an example.
- The helpers load the system fonts once, cached and asynchronously.

As built: no trailing argument was needed. `usvg.Options.fontdb` takes the
`fontdb.Database` instance inside the plain options object, and a parse
shares it rather than copying it. The helpers scan the system fonts once and
share them: on a worker thread for the async helpers, in place for the sync
ones.

As built (0.51):
- There is no `Options.fontdb`: usvg 0.51 dropped it. The database belongs
  to the font resolver in `usvg.Resolvers.font`:
  `new usvg.FontdbResolver(db)` (upstream's own selection), or
  `new guard.FontResolver(db)` (the same, noting the named families the
  database lacks in `misses()`).
- `Resolvers::default()` has usvg's `NoFonts`: with no font resolver, no font
  is selected, so text does not render. The empty database of 0.50 had the
  same effect. The README says so.
- A resolver shares the database it is made with (its `Arc`), and keeps it as
  it was then: a font loaded into the database later copies it first (copy
  on write), and the resolver does not see it (Q41).
- `guard.FontResolver(db)` shares the font files it loads through a cache
  keyed by path that holds them weakly: a file in use by a tree is read once,
  whatever the database, the resolver or the face asking for it, and its
  bytes are freed with the last tree using them. The cache keeps nothing
  alive.
- A glyph's `font` is a `usvg.FontKey`, the resolver's key for the face. It
  is an opaque value class: its one field is a `u64`, which may not fit a JS
  number, so JS cannot read or build one. `tree.font(key)` returns the
  `usvg.FontData` that drew it, and `asBytes()` a copy of its bytes.
- The helpers keep their signatures. Each parse builds a fresh
  `guard.FontResolver` over their database, and their `fontdb` option is
  gone: passing it throws a `TypeError`.

## Mutable arguments in async calls (Q28)

A value taken as `&mut` by an async twin, such as `Pixmap` in
`resvg.renderAsync`, is **leased**:
- it moves into the task;
- it comes back in `finally`, whether the task succeeds, fails or is aborted;
- any access in between throws `in use by an async call`.

`Arc`-backed values, such as `Tree`, are cloned and need no lease.

As built (step 9): the error's `code` is `Leased`, and `dispose()` throws
it too, leaving the instance as it was. An owned value the call only reads
(`Pixmap` in `encodePngAsync`) is leased as well, since it cannot be shared
with the worker thread.

## Render-then-encode (Q29)

There is no generated chain. Rendering and encoding a PNG off the main
thread takes two worker round trips, which the helpers chain. A chain is added
only if a measurement justifies it (ADR 0001's Rust-helper rule).

## fontdb members left out of 0.10 (Q30)

`query`, `faceData`, `familyName`, `faceSource` and `families` leave in 0.10.
They need two generator rules: owned mirrors of borrowed argument types, and
callback arguments whose result is returned. **They must come back**:
tracked in #181, and named in the 0.10 release notes.

As built (0.11, #181): all five are back. `fontdb.Database` has `query`,
`withFaceData` (Rust's `with_face_data`: `[bytes, index]`), `familyName` and
`faceSource`, and `usvg.Font.families` is mapped, which makes `usvg.Font`,
`usvg.TextSpan` and `usvg.TextChunk` plain objects.

## Plain-data classes and conversions (Q31, Q34)

- `tiny_skia.Transform` is a class with its Rust associated functions and
  methods (`fromScale`, `preTranslate`, …).
- Every class whose fields are all public and convertible gets a static
  `fromObject(obj)` and an instance `toObject()`, for example `Transform`,
  `Rect`, `Size` and `svgtypes.Color`.
- Arguments accept only the class, so a conversion is always explicit. Two
  exceptions. A slice of a plain-data class (`&[Point]`) is an array of
  its `<Name>Object`s, since an array of instances would mean one crossing
  per element to build them. A `&mut` slice is returned as the call left
  it: JS passed a copy, which the call cannot write through
  (`Rect.fromPoints`, `Transform.mapPoints`; #252). And a data type taken by
  value, which has no class to build it with (`fontdb.FaceInfo` is
  read-only), is its `<Name>Object` when every field has an input form:
  `fontdb.Database.pushFaceInfo(info)` takes a `fontdb.FaceInfoObject`
  whose `id` is a `fontdb.ID`, `source` a `fontdb.Source` (`{ type, bytes }`,
  copied), and the rest numbers, strings and enums (#271). It is input-only:
  JS builds it from what the read-only class hands out. A list an upstream
  invariant keeps non-empty, and upstream code indexes unchecked, is refused
  empty at the call (`Config::non_empty`: a face's `families`).
- A member that only converts a plain-data class to or from a type nothing
  maps (`Point::to_f32x2`) is left out without being reported: `fromObject`
  and `toObject` already carry the data.
- Conversions the generator **invents** come in pairs: there is never
  `fromObject` without `toObject`.
- Conversions that come from a Rust trait follow Rust, one direction at a
  time: `FromStr` gives a static `fromStr()` that throws on failure, and
  `Display` gives `toString()`. One does not require the other, and nothing
  reports the asymmetry: Rust ships one-way types on purpose.

## Helpers outside Node (Q32)

`resvg-napi/helpers` works in Node with no setup. In a browser, the loaded
binding is passed in: `createHelpers(binding)`. A `browser` condition in
`package.json` `exports` picks the variant.

## CSS colours (Q33)

`svgtypes` is exposed, starting with `svgtypes.Color`, whose `fromStr` is
generated from `FromStr`. svgtypes is already a direct dependency. The
helpers parse `background` with it.

## Trait-object option fields (Q40)

usvg 0.51's `Resolvers::font` is a `&'a dyn FontResolver`. An option object
holding a borrowed trait object cannot become its upstream struct the usual
way (`to_upstream(&self) -> Upstream`):
- borrowing from the JS object ties the struct to the call's stack frame, and
  an async twin needs it on a worker thread;
- `'static` needs a value that outlives the struct: `Box::leak` leaks it on
  every parse;
- taking the instance's value out (`take()`) empties the JS instance, so a
  provider could serve one parse only, and a `guard` resolver's `misses()`
  would have nothing to read from.

So such a struct gets `parts(&self) -> (Upstream<'static>, Owners)`, the
upstream value with every other field set and its trait-object fields left at
their default, and the owners apart: one `Arc<dyn Trait>` per field, shared
with the provider instance. `Owners::attach(&self, upstream) -> Upstream<'s>`
sets the fields JS provided to borrows of the owners, for the call. Sync and async alike:
the sync call attaches and calls; the async twin builds both halves on the
main thread, moves them to the worker (they are `Send` when the trait has
`Send + Sync` supertraits; the build fails otherwise) and attaches there. No
leak and no `unsafe`, and the provider stays usable: what the parse noted is
read on the main thread once it settled. A struct with both a trait-object
field and a list field fails the build: the two need different lifetimes.

## Closure arguments (Q41)

usvg 0.51's `FontdbResolver::new(load: impl FnOnce() -> D)`, with `D:
Into<Arc<Database>>`, loads the database lazily, when text first needs a
font. JS has no `FnOnce` worth mirroring: a callback would run on a worker
thread for an async parse, which JS cannot. So a zero-input `impl FnOnce() ->
R` argument takes what the closure would return: an `R`, or the `X` of a type
parameter `R: Into<X>`. The value is converted before the call and moved into
`move || v`. `new usvg.FontdbResolver(db)` takes a `fontdb.Database`.

- Laziness is dropped: JS built the value already. `FontdbResolver.system()`,
  which upstream builds with a closure of its own, stays lazy.
- The doc follows. Upstream's paragraphs naming the argument describe the
  closure ("created by `load` when text first needs a font") and are dropped;
  a note says JS passes the value, and for a copy-on-write class that it is
  shared as it is at the call.
- The value is a snapshot. A `fontdb.Database` is copy-on-write behind an
  `Arc`, so the resolver shares it as it is at the call: loading a font into
  `db` afterwards copies the database first, and the resolver keeps the
  faces it was made with. Build the resolver after loading the fonts.

## Option objects refuse unknown keys (Q42)

napi reads the keys of a `#[napi(object)]` it knows and ignores the rest. A
misspelt key sets nothing, and so does a key the object used to have: 0.15
code passing `usvg.Tree.fromStr(svg, { fontdb: db })` parsed with no font
and rendered no text, without an error. Every option object now throws a
`TypeError` (`code` `InvalidArg`) for a key it does not read, sync and async:
`usvg.Options has no key \`fontz\`; its keys: resourcesDir, dpi, ...`. A key
an earlier version had says where it went instead, from
`Config::former_keys` in build/config.rs: `fontdb`, `fontResolver` and
`imageHrefResolver` "moved to the 3rd argument, usvg.Resolvers".

- A key whose value is `undefined` passes: it sets nothing, and spreading a
  partial object produces such keys.
- Keys are the object's enumerable string keys, inherited ones too, as napi
  reads them. The check is one property-name list per call, compared
  against a static list.
- The rule is generic (`napi_support::Strict`, `napi_support::Keys`); only
  the former keys and their advice are resvg's.

## Other rules of the 0.51 port

- **A signal in an options slot throws.** An async twin reads an option
  object argument as any value: an `AbortSignal` there (the signal passed one
  place early, as `fromStrAsync(svg, opts, signal)` was before `resolvers`
  came) throws a `TypeError` rather than reading as an empty object, which
  would drop the signal without a word. The message names the slot it
  landed in and the signal's place (`argument 3, \`resolvers\`, is an
  AbortSignal; the signal is the last argument, 4`): the 0.15 caller did
  pass the options.
- **Opaque value classes.** A listed `Copy` class with no field JS can read
  (`usvg.FontKey`) is still a class: JS receives it and passes it back
  (`tree.font(glyph.font)`). The `.d.ts` declares `private constructor()` in every
  class with no constructor, so TypeScript refuses `new usvg.FontKey()` as
  napi does at run time.
- **Classes are nominal in the `.d.ts`.** TypeScript compares classes by
  their members, and a `usvg.FontKey` has none JS reads: `tree.font(db)`
  compiled and threw at run time. Every class declares `#private`, as `tsc`
  does for a class with private fields, so only an instance of the class
  itself is one, as napi checks at run time. This mirrors Rust, whose
  types are nominal: distinct per crate path (`tiny_skia::Color` is not
  `svgtypes::Color`), and two versions of a crate do not mix. So here too:
  TypeScript never assigns one `#private` class to another declared
  elsewhere, so two installed copies of resvg-napi do not mix, and neither
  do `index.d.ts` and the wasm package's own declarations
  (`resvg-napi.wasi.d.cts`). `resvg-napi-wasm32-wasi` is an internal
  platform package: import types from `resvg-napi`.
- **`filtra_types`** is the crate usvg 0.51 re-exports as
  `usvg::filtra_types`, its filter graph. It is a namespace of its own, as
  every crate is (Q21), and its generic types are read as one instantiation,
  `I = usvg::Group`, through `Config::instantiate`: `Filter.nodes()` is a
  list of `filtra_types.Node`, and an `feImage` primitive's `image` variant
  a `usvg.Group` of the same tree. `usvg::filter::Filter` derefs to
  `filtra_types::Filter<Group>`, and the generator follows a `Deref` into
  another crate. Names it shares with another crate (its `Color`, `Rect`)
  are keyed by module (`napi_gen::qualify`), and keep their names in their
  namespace.
- **Optional getters.** An `Option` of an integer, a `bool` or a tuple of
  mapped values is optional (`filtra_types.ConvolveMatrix`'s `targetX`,
  `kernelUnitLength`). A field of an object type deriving `Copy`, optional
  or not, is copied, not cloned.
- **Shared-class fields.** A class held behind an `Arc` has its public plain
  fields as read-only getters (`usvg.FontData.index`).

## Boundary grep (Q35)

The CI grep that keeps the generic part free of `usvg`, `resvg`, `fontdb`,
`tiny_skia`, `tiny-skia` and `svgtypes` covers comments too: whole words, case
sensitive. Examples in comments use the toy crate.
