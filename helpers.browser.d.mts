/**
 * The helpers, without a binding: `createHelpers(binding)` builds them on the
 * binding it is given (ADR 0001, "Helpers sit beside it, in JS"; ADR 0002,
 * Q32). What a bundler's `browser` condition resolves `resvg-napi/helpers`
 * to, where the binding is the loaded wasm module the page passes in; in
 * Node, `helpers.mjs` (`helpers.d.mts`) adds the set bound to the native
 * binding, `./index.js`. Nothing here loads a binding.
 *
 * Code on the generated API only: `usvg`, `fontdb`, `tiny_skia`, `resvg`,
 * `svgtypes` and `guard`. Every parse goes through a fresh
 * `guard.ImageHrefResolver` and `guard.FontResolver`, so the helpers are safe
 * on untrusted SVG by default, which the raw API is not.
 *
 * `helpers.browser.mjs` and `helpers.browser.d.mts` are emitted by `tsc`
 * (`npm run build:helpers`) from `helpers.browser.mts`: edit that one.
 * `npm run typecheck` reads the declarations against `test/helpers-types.mts`.
 */
import type { usvg, fontdb, guard, resvg, svgtypes, tiny_skia } from './index.js';
/** What `createHelpers` needs of a binding: its namespaces. */
export interface Binding {
    usvg: typeof usvg;
    fontdb: typeof fontdb;
    guard: typeof guard;
    resvg: typeof resvg;
    svgtypes: typeof svgtypes;
    tiny_skia: typeof tiny_skia;
}
/**
 * A `usvg.Node`: what `tree.nodeById` and `group.children()` hand back. The
 * binding names the union itself now; this stays for code that imported it.
 */
export type Node = usvg.Node;
/**
 * A box in the tree's units, as a plain object: what `nodeExtent` returns,
 * the numbers of Rust's `NonZeroRect`, and what `crop` takes back.
 */
export interface Box {
    x: number;
    y: number;
    width: number;
    height: number;
}
/**
 * How the helpers parse: `usvg.Options`, with the fonts, the resolvers and
 * the guard's options beside them. Every parse goes through a fresh
 * `guard.ImageHrefResolver` and a fresh `guard.FontResolver` over the fonts
 * unless one is passed.
 */
export interface ParseOptions extends usvg.Options {
    /**
     * The fonts: a `fontdb.Database`, or font files (paths) and buffers to load
     * into a new one. Default: the system fonts, scanned once per binding and
     * shared (`systemFonts()`). Under WASI the system has none.
     */
    fonts?: fontdb.Database | Array<string | Uint8Array>;
    /**
     * The family used where the SVG names none: a family name, not a CSS list.
     * Default: the sans-serif family of `fonts` (`familyName({ type:
     * 'sansSerif' })`) when it has a face, else usvg's, Times New Roman.
     */
    fontFamily?: string;
    /**
     * The image resolver (`usvg.Resolvers.imageHref`). Default: a fresh
     * `guard.ImageHrefResolver` reading `images` and `resourcesRoot`.
     */
    imageHrefResolver?: guard.ImageHrefResolver;
    /**
     * The font resolver (`usvg.Resolvers.font`), which then selects from its
     * own database: `fonts` is not read. Default: a fresh `guard.FontResolver`
     * over `fonts`. Only a `guard.FontResolver` reports `pendingFonts`.
     */
    fontResolver?: guard.FontResolver | usvg.FontdbResolver;
    /** Image bytes by href, tried before any file (`guard.ImageHrefResolverOptions`). */
    images?: Record<string, Uint8Array>;
    /**
     * Widens what hrefs may read to this ancestor of `resourcesDir`. Files are
     * read only under `resourcesDir`; without it, none.
     */
    resourcesRoot?: string;
}
/** `parseAsync`'s options: a signal drops the parse while it is queued. */
export interface ParseAsyncOptions extends ParseOptions {
    signal?: AbortSignal;
}
/** A parsed document and what it could not resolve. */
export interface Parsed {
    tree: usvg.Tree;
    /** The `<image>` hrefs nothing resolved, or that were refused. */
    pendingImages: string[];
    /** The named font families the fonts lack: text in them fell back. */
    pendingFonts: string[];
}
/** The size and look of one render. */
export interface RenderParams {
    /** Uniform scale factor. Default: 1. */
    scale?: number;
    /** Target width in px, rounded; keeps the aspect ratio, overrides `scale`. */
    width?: number;
    /** Target height in px, rounded; keeps the aspect ratio, overrides `scale` (`width` wins). */
    height?: number;
    /**
     * Background: any CSS colour `svgtypes.Color.fromStr` reads (`#eee`,
     * `teal`, `rgba(255, 0, 0, .5)`, `rgb(255 0 0 / 50%)`, `hwb(90 10% 10%)`).
     * Default: transparent.
     */
    background?: string;
    /**
     * Render only this rectangle, in the tree's units: sizing then applies to
     * the crop. A plain `Box` (`nodeExtent(node)`), or a `tiny_skia.Rect` or
     * `tiny_skia.NonZeroRect` (`tree.root().absLayerBoundingBox()`).
     */
    crop?: Box | tiny_skia.Rect | tiny_skia.NonZeroRect;
    /**
     * Refuse a canvas of more than this many pixels, before allocating it.
     * Default: `MAX_PIXELS`. A group with a filter, opacity, mask or clip path
     * renders through a layer of its own, which can be larger.
     */
    maxPixels?: number;
}
/** A render that may parse: parse options and render params in one object. */
export interface RenderOptions extends ParseOptions, RenderParams {
}
/** `RenderOptions` for the async twins: a signal drops a queued step. */
export interface RenderAsyncOptions extends RenderOptions {
    signal?: AbortSignal;
}
/** A node render's params: no `crop`, the node is the crop. */
export type NodeRenderParams = Omit<RenderParams, 'crop'>;
/** Un-premultiplied RGBA8 pixels, row-major, no padding. */
export interface RawImage {
    width: number;
    height: number;
    data: Buffer;
}
/** `measureText`'s options: the text's size and family, and how to parse. */
export interface MeasureOptions extends Omit<ParseOptions, 'fontSize'> {
    /** Font size of the text. Default: 12. */
    fontSize?: number;
    /** Its family. Default: `fontFamily`, else `sans-serif`. */
    family?: string;
}
/** What a document's source is: SVG text, or its bytes (not SVGZ). */
export type Source = string | Uint8Array;
/** The helper set `createHelpers` builds. */
export interface Helpers {
    /** Parses through the guard. Throws the binding's parse errors; SVGZ with advice. */
    parse(svg: Source, options?: ParseOptions): Parsed;
    /** `parse` on a worker thread; the system fonts, if used, are scanned on one too. */
    parseAsync(svg: Source, options?: ParseAsyncOptions): Promise<Parsed>;
    /**
     * A PNG of `svg` (parsed with `options`, then freed) or of a parsed tree
     * (left as it is, parse options ignored).
     */
    renderPng(svg: Source | usvg.Tree, options?: RenderOptions): Buffer;
    /** `renderPng` off the main thread: parse, render and encode each take a worker trip. */
    renderPngAsync(svg: Source | usvg.Tree, options?: RenderAsyncOptions): Promise<Buffer>;
    /** `renderPng`, as raw pixels. */
    renderRaw(svg: Source | usvg.Tree, options?: RenderOptions): RawImage;
    /** `renderRaw` off the main thread. */
    renderRawAsync(svg: Source | usvg.Tree, options?: RenderAsyncOptions): Promise<RawImage>;
    /** One node in a PNG sized to its extent (`nodeExtent`). */
    renderNodePng(node: usvg.Node, params?: NodeRenderParams): Buffer;
    /** `renderNodePng` off the main thread. */
    renderNodePngAsync(node: usvg.Node, params?: NodeRenderParams & {
        signal?: AbortSignal;
    }): Promise<Buffer>;
    /**
     * The width `text` draws at, in user units: its stroke box. 0 when nothing
     * draws. Whitespace is kept as written, so `a  b` is wider than `a b`;
     * spaces at either end draw no ink and do not count.
     */
    measureText(text: string, options?: MeasureOptions): number;
    /**
     * `fitTextWidths`, parsing each pass with `parse(svg, options)`, or with a
     * `render` of your own.
     */
    fitTextWidths(svg: string, options?: ParseOptions | ((svg: string) => Renderer)): FitResult;
    /**
     * The shared system fonts, scanned on the first call. Each generic family
     * (`serif`, `sans-serif`, `monospace`, `cursive`, `fantasy`) whose family
     * is not installed is pointed to one that is.
     */
    systemFonts(): fontdb.Database;
    /**
     * The shared system fonts, scanned on a worker thread, generic families as
     * `systemFonts()` sets them. A signal abandons the wait.
     */
    systemFontsAsync(signal?: AbortSignal): Promise<fontdb.Database>;
}
/** What fitting reads of a parsed `usvg.Tree`. */
export type Renderer = Pick<usvg.Tree, 'size' | 'nodeById'>;
/** One element carrying a width constraint, and what is needed to rewrite it. */
export interface WidthConstraint {
    /** The element's opening tag, verbatim. */
    tag: string;
    /** The tag name: `text`, `tspan`, ... */
    name: string;
    /** The attribute text inside that tag, verbatim. */
    attrs: string;
    /** The element's `id`, or null when it had none and one must be generated. */
    id: string | null;
    /** The limit, in the document's own units -- not canvas pixels. */
    max: number;
    /** Byte offset of the tag in the source string. */
    index: number;
}
/** One element that was compressed, and by how much. */
export interface Adjustment {
    id: string;
    /** Measured width before, in the document's units. */
    from: number;
    /** The limit it was fitted to. */
    to: number;
    /** The horizontal scale applied: `to / from`. */
    factor: number;
    /**
     * Measured width after, as a check on the one-pass assumption. Absent when
     * the verifying parse threw: `problems` then says why.
     */
    measured?: number;
}
export interface FitResult {
    /** The source, with a `scale(k 1)` composed onto each fitted element. */
    svg: string;
    adjustments: Adjustment[];
    /** Constraints that could not be honoured, each saying why. */
    problems: string[];
}
/**
 * What `guardedParse` passes on: `usvg.Options`, with the image resolver's
 * own options and the fonts a fresh `guard.FontResolver` selects from
 * (default: none).
 */
export type GuardedParseOptions = usvg.Options & Pick<guard.ImageHrefResolverOptions, 'images' | 'resourcesRoot'> & {
    fonts?: fontdb.Database;
    /**
     * The family used where the SVG names none: a family name, not a CSS
     * list. Default: the sans-serif family of `fonts` when it has a face,
     * else usvg's, Times New Roman.
     */
    fontFamily?: string;
};
/**
 * The canvas cap the helpers default to: 2^26 px, an 8192x8192 canvas or
 * 256 MiB (ADR 0002, Q25).
 */
export declare const MAX_PIXELS: number;
/**
 * Where a `usvg.Node` will draw, contours and filters included: a group's
 * layer box, a path's or a text's stroke box (its geometric box would clip the
 * stroke), an image's box. `null` when it has no visible size. A plain
 * `{ x, y, width, height }`, the numbers of Rust's `NonZeroRect`, which `crop`
 * takes back.
 */
export declare function nodeExtent(node: usvg.Node): Box | null;
/**
 * Elements carrying a width constraint, with the tag text needed to rewrite it.
 * Tags inside comments and CDATA sections are not elements, so they are skipped.
 */
export declare function findWidthConstraints(svg: string): WidthConstraint[];
/**
 * A `render` for `fitTextWidths` that is safe on untrusted SVG: each parse
 * gets a fresh `guard.ImageHrefResolver` (images supplied by href, files only
 * under `resourcesDir`, SVGZ and oversized images refused). The raw
 * `usvg.Tree.fromStr` resolves `<image href>` from any local path instead.
 *
 * @param binding  the binding (native or wasm): `{ usvg, guard }`
 * @param options  `usvg.Options` (`fontFamily`, `resourcesDir`...), plus the
 *                 resolver's `images` and `resourcesRoot`, and the `fonts`
 *                 a fresh `guard.FontResolver` selects from
 * @returns (svg) => usvg.Tree
 */
export declare function guardedParse(binding: Pick<Binding, 'usvg' | 'guard'>, options?: GuardedParseOptions): (svg: string) => usvg.Tree;
/**
 * Fits every `data-maxwidth` element by compressing it horizontally.
 *
 * @param svg     source, after any templating
 * @param render  `(svg) => usvg.Tree`; supply fonts and options here.
 *                 `guardedParse(binding, options)` is the safe default. The
 *                 raw `usvg.Tree.fromStr` resolves `<image href>` from any
 *                 local path: do not pass untrusted SVG through it without a
 *                 `guard.ImageHrefResolver`.
 * @returns `{ svg, adjustments, problems }`
 */
export declare function fitTextWidths(svg: string, render: (svg: string) => Renderer): FitResult;
/**
 * The helpers on `binding`: the native module in Node (`helpers.mjs` passes
 * `./index.js`), in a browser the wasm module the page loaded. One set per
 * binding, so the system fonts are scanned once per binding whoever asks.
 * Throws a `TypeError` when `binding` is not a loaded resvg-napi module.
 */
export declare function createHelpers(binding: Binding): Helpers;
