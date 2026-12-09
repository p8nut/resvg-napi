# ADR 0002: details of the mirrored API

- Status: accepted, 2026-11-05. Refines [ADR 0001](0001-thin-generic-wrapper.md).
- Implemented by the plan in [`docs/migration-0.10.md`](../migration-0.10.md).

These are the questions ADR 0001 left open once the generator was read. Each
numbered item matches the decision log (Q21–Q35).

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

- `usvg.Options.imageHrefResolver` and `fontResolver` take an instance of a
  **provider class**. A provider is hand-written Rust in the resvg-specific
  `guard` module, for example
  `new guard.ImageHrefResolver({ images, resourcesDir })`, with `misses()` to
  read back unresolved hrefs.
- Without a provider, usvg's default applies.
- The generator mechanism is generic: "this field accepts an instance of a
  class that provides the Rust type".
- Use one provider instance per parse. The helpers create a fresh one each
  time.

As of resvg 0.51, the resolvers are no longer `Options` fields: they are
`usvg.Resolvers`, the parse's third argument (`imageHref`, `font`), before
an async twin's `signal`. `font` takes a `guard.FontResolver(db)` or a
`usvg.FontdbResolver`.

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

As of resvg 0.51, `Options.fontdb` is gone: the database belongs to the font
resolver, `new guard.FontResolver(db)` or `new usvg.FontdbResolver(db)`, in
`usvg.Resolvers.font`. Left out, usvg's default resolves no font, so text
does not render, as before with no database.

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

## Boundary grep (Q35)

The CI grep that keeps the generic part free of `usvg`, `resvg`, `fontdb`,
`tiny_skia`, `tiny-skia` and `svgtypes` covers comments too: whole words, case
sensitive. Examples in comments use the toy crate.
