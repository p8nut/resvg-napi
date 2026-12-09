// The generated surface, read end to end. Most getters come out of the codegen
// and nothing else calls them, so a mapping that breaks -- a panic, a throw, a
// wrong type -- would ship unnoticed. This walks a document that exercises the
// rare members, reads every getter on everything it reaches, and checks the
// ones no other test touches were actually read.
import assert from 'node:assert/strict';
import { copyFileSync, mkdtempSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import binding from '../index.js';
import { testFonts, testFontFile } from './support.mjs';
const { fontdb, usvg, guard } = binding;

// 1. which artifact is loaded: the native addon, or the WASI module when
//    NAPI_RS_NATIVE_LIBRARY_PATH points at its loader (npm run test:wasi).
const wasi = process.env.NAPI_RS_NATIVE_LIBRARY_PATH?.includes('wasi');
if (wasi) {
  assert.match(binding.__napiBindingTarget, /^wasm32-wasi/, '__napiBindingTarget under WASI');
} else {
  assert.equal(binding.__napiBindingTarget, 'native', '__napiBindingTarget');
}

// 2. fontdb.Database members no other test calls
{
  const db = new fontdb.Database();
  assert.equal(db.isEmpty(), true, 'a new database is empty');
  const file = testFontFile();
  if (wasi) {
    // No mmap under WASI: fontdb is built without `memmap` there, so files
    // are read into memory.
    db.loadFontsDir(join(file, '..'));
    assert.equal(db.isEmpty(), false, 'loadFontsDir under WASI');
    const one = new fontdb.Database();
    one.loadFontFile(file);
    assert.equal(one.len(), 1, 'loadFontFile under WASI');
  } else {
    const dir = mkdtempSync(join(tmpdir(), 'resvg-fonts-'));
    copyFileSync(file, join(dir, 'face.ttf'));
    db.loadFontsDir(dir);
    assert.equal(db.isEmpty(), false, 'loadFontsDir found the face');
    db.loadFontsDir(join(dir, 'nowhere'));
    assert.equal(db.len(), 1, 'a missing directory adds nothing and does not throw');
  }
}

// 3. the walk, over the namespaced surface: the tree and every node,
//    definition and value reachable from it
const fonts = testFonts(binding);
const png = readFileSync(new URL('../demo/assets/roster.png', import.meta.url)).toString('base64');
const tree = usvg.Tree.fromStr(`<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="320" height="240">
  <defs>
    <radialGradient id="rg" cx="50%" cy="50%" r="50%" fx="30%" fy="30%"><stop offset="0" stop-color="#fff"/><stop offset="1" stop-color="#000"/></radialGradient>
    <linearGradient id="lg"><stop offset="0" stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient>
    <pattern id="pt" width="8" height="8" patternUnits="userSpaceOnUse"><rect width="4" height="4" fill="teal"/></pattern>
    <clipPath id="cp"><circle cx="40" cy="40" r="30"/></clipPath>
    <mask id="mk"><rect width="80" height="80" fill="#fff"/></mask>
    <filter id="fl"><feGaussianBlur stdDeviation="2"/><feOffset dx="2" dy="2"/></filter>
    <path id="curve" d="M10 200 Q160 150 310 200"/>
  </defs>
  <g id="grp" opacity=".9" clip-path="url(#cp)" mask="url(#mk)" filter="url(#fl)">
    <rect id="r" width="80" height="80" fill="url(#rg)" stroke="url(#lg)" stroke-width="3" paint-order="stroke"/>
  </g>
  <rect x="90" width="40" height="40" fill="url(#pt)"/>
  <text id="t" x="10 20 30" y="120" dy="0 2 4" font-size="18" letter-spacing="1" word-spacing="3"
        font-variant="small-caps" font-kerning="none" dominant-baseline="middle" alignment-baseline="middle"
        font-variation-settings="'wght' 500" text-decoration="underline overline line-through"
        textLength="200" lengthAdjust="spacingAndGlyphs" paint-order="stroke">Spaced Text</text>
  <text id="v" x="300" y="20" writing-mode="tb" font-size="12">vertical</text>
  <text font-size="14"><textPath xlink:href="#curve">along a path</textPath></text>
  <image id="im" x="160" y="10" width="60" height="40" xlink:href="data:image/png;base64,${png}"/>
</svg>`, { fontFamily: fonts.family }, { font: new guard.FontResolver(fonts.db) });

// Zero-argument methods are read off index.d.ts, class by class (the same
// name takes an argument elsewhere: `Rect.transform(ts)`), so a method the
// codegen adds is walked too; renders, serialisers, loaders, async twins and
// dispose are not reads.
const dts = readFileSync(new URL('../index.d.ts', import.meta.url), 'utf8');
const zeroArg = new Set();
let inClass;
for (const line of dts.split('\n')) {
  inClass = line.match(/^\s*export (?:declare )?class (\w+)/)?.[1] ?? inClass;
  const m = line.match(/^\s+(\w+)\(\): /);
  if (m && !/^(render|to|take|load|encode|dispose$)|Async$/.test(m[1])) zeroArg.add(`${inClass}.${m[1]}`);
}

const read = new Set();
const seen = new WeakSet();
function walk(value, depth) {
  if (value === null || typeof value !== 'object' || ArrayBuffer.isView(value) || depth > 12) return;
  if (Array.isArray(value)) return value.forEach((v) => walk(v, depth + 1));
  if (seen.has(value)) return;
  seen.add(value);
  const cls = value.constructor?.name;
  if (!cls || cls === 'Object') return Object.values(value).forEach((v) => walk(v, depth + 1));
  for (let p = Object.getPrototypeOf(value); p && p !== Object.prototype; p = Object.getPrototypeOf(p)) {
    for (const [name, d] of Object.entries(Object.getOwnPropertyDescriptors(p))) {
      const call = d.get ? () => d.get.call(value) : zeroArg.has(`${cls}.${name}`) && typeof d.value === 'function' ? () => d.value.call(value) : null;
      if (!call) continue;
      let out;
      assert.doesNotThrow(() => { out = call(); }, `${cls}.${name}`);
      read.add(`${cls}.${name}`);
      walk(out, depth + 1);
    }
  }
}
walk(tree, 0);
for (const id of ['grp', 'r', 't', 'v', 'im']) walk(tree.nodeById(id), 0);

// The members the review found untested anywhere, by class: each must have
// been reached, or the document above stopped exercising it.
const wanted = [
  'Text.dy', 'Text.writingMode',
  'PositionedGlyph.outlineTransform', 'PositionedGlyph.svgTransform', 'PositionedGlyph.colrTransform',
  'RadialGradient.fx', 'RadialGradient.fy', 'Image.isVisible',
  // reached only as the payload of a `TextFlow` (#251)
  'TextPath.id', 'TextPath.startOffset', 'TextPath.path',
];
const missed = wanted.filter((m) => !read.has(m));
assert.deepEqual(missed, [], 'getters the walk should have reached');
// `TextChunk` and `TextSpan` are read-only classes (a `Fill` in them holds a
// paint server's class), whose getters `in` finds on the prototype; `Font` is
// a plain object (every member maps, `Font.families` included).
const [chunk] = tree.nodeById('t').value.chunks();
const [span] = chunk.spans;
for (const k of ['letterSpacing', 'wordSpacing', 'smallCaps', 'applyKerning', 'dominantBaseline',
  'alignmentBaseline', 'paintOrder']) assert.ok(k in span, `TextSpan.${k}`);
assert.ok('textFlow' in chunk, 'TextChunk.textFlow');
assert.deepEqual(span.font.variations, [{ tag: 'wght', value: 500 }]);
assert.ok(span.font.families.length > 0, 'Font.families');
