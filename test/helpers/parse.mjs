// `parse` / `parseAsync` (step 11 of docs/migration-0.10.md): the guard on by
// default, `pendingImages` / `pendingFonts` as 0.9's `Resvg` reported them, the SVGZ
// advice of #167, the system fonts scanned once, and `createHelpers(binding)`.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import zlib from 'node:zlib';
import binding from '../../index.js';
import helpers, { createHelpers, parse, parseAsync, renderPng, systemFonts, systemFontsAsync } from '../../helpers.mjs';
import { guardedParse } from '../../helpers.browser.mjs';

const { usvg, fontdb, tiny_skia, resvg, guard } = binding;

/** A 20x20 PNG of one colour. */
function png(r, g, b) {
  const p = new tiny_skia.Pixmap(20, 20);
  p.fill(tiny_skia.Color.fromRgba8(r, g, b, 255));
  return p.encodePng();
}
const RED = png(255, 0, 0);

const doc = (...hrefs) => `<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="20" height="20">
  ${hrefs.map((h) => `<image xlink:href="${h}" x="0" y="0" width="20" height="20"/>`).join('')}
  <text x="2" y="15" font-family="No Such Family, Another Missing One">hi</text>
</svg>`;

/** The first pixel of `tree` rendered at its size. */
function pixel(tree) {
  const pixmap = new tiny_skia.Pixmap(20, 20);
  resvg.render(tree, tiny_skia.Transform.identity(), pixmap);
  return [...pixmap.data().subarray(0, 4)];
}

const FONT = readFileSync(new URL('../../demo/fonts/IBMPlexSans-Latin.ttf', import.meta.url));

test('pendingImages and pendingFonts: what 0.9\'s Resvg reported', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'resvg-helpers-'));
  writeFileSync(join(dir, 'disk.png'), RED);
  const outside = mkdtempSync(join(tmpdir(), 'resvg-helpers-out-'));
  writeFileSync(join(outside, 'secret.png'), RED);
  const [abs, up] = [join(outside, 'secret.png'), `../${outside.split(/[\\/]/).pop()}/secret.png`];
  const svg = doc('logo', 'disk.png', 'missing.png', abs, up);
  const fonts = ['No Such Family', 'Another Missing One'];
  // What the flat `Resvg` reported for each, before 0.10 removed it.
  const cases = [
    [{}, {}, ['logo', 'disk.png', 'missing.png', abs, up]],
    [{ resourcesDir: dir }, {}, ['logo', 'missing.png', abs, up]],
    [{ resourcesDir: dir }, { logo: RED }, ['missing.png', abs, up]],
    [{ resourcesDir: dir, resourcesRoot: tmpdir() }, { logo: RED }, ['missing.png']],
  ];
  for (const [options, images, pending] of cases) {
    const sync = parse(svg, { ...options, images });
    const async = await parseAsync(Buffer.from(svg), { ...options, images });
    for (const got of [sync, async]) {
      assert.deepEqual([got.pendingImages, got.pendingFonts], [pending, fonts], JSON.stringify(options));
      assert.ok(got.tree instanceof usvg.Tree);
    }
    assert.ok(renderPng(sync.tree).equals(renderPng(async.tree)), 'and the same pixels');
  }
});

test('the guard is the default: a file outside resourcesDir is not read', () => {
  const outside = mkdtempSync(join(tmpdir(), 'resvg-helpers-out-'));
  const secret = join(outside, 'secret.png');
  writeFileSync(secret, RED);
  const inside = mkdtempSync(join(tmpdir(), 'resvg-helpers-in-'));
  // The raw API reads it (test/api/guard.mjs); the helpers do not.
  assert.deepEqual(pixel(usvg.Tree.fromStr(doc(secret))), [255, 0, 0, 255], 'raw: read');
  for (const options of [{}, { resourcesDir: inside }, { fonts: [] }]) {
    const { tree, pendingImages } = parse(doc(secret), options);
    assert.deepEqual(pixel(tree), [0, 0, 0, 0], 'helpers: not read');
    assert.deepEqual(pendingImages, [secret]);
  }
  // Supplied images and resourcesDir still work.
  assert.deepEqual(pixel(parse(doc('x'), { images: { x: RED } }).tree), [255, 0, 0, 255]);
  writeFileSync(join(inside, 'in.png'), RED);
  assert.deepEqual(pixel(parse(doc('in.png'), { resourcesDir: inside }).tree), [255, 0, 0, 255]);
});

test('a resolver of your own is used, not disposed, and reports through parse', () => {
  const images = new guard.ImageHrefResolver({ images: { a: RED } });
  const fonts = new guard.FontResolver();
  const out = parse(doc('a', 'b'), { imageHrefResolver: images, fontResolver: fonts });
  assert.deepEqual(out.pendingImages, ['b']);
  assert.deepEqual(images.misses(), ['b']);
  assert.deepEqual(out.pendingFonts, fonts.misses());
  assert.equal(images.disposed, false);
});

test('SVGZ: refused before parsing, with advice (#167)', async () => {
  const red = '<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="red"/></svg>';
  const refused = {
    code: 'SvgzFeatureNotEnabled',
    message: 'SVGZ is not supported: inflate it first, e.g. zlib.gunzipSync(data, { maxOutputLength })',
  };
  for (const data of [zlib.gzipSync(red), Buffer.from([0x1f, 0x8b, 1, 2]), new Uint8Array([0x1f, 0x8b])]) {
    assert.throws(() => parse(data), refused);
    assert.throws(() => renderPng(data), refused);
    await assert.rejects(parseAsync(data), refused);
    await assert.rejects(helpers.renderPngAsync(data), refused);
  }
  // What the message advises works.
  assert.equal(parse(zlib.gunzipSync(zlib.gzipSync(red), { maxOutputLength: 1 << 20 })).tree.size().width(), 10);
  // Other parse errors are the binding's, unchanged.
  assert.throws(() => parse('<svg'), { code: 'ParsingFailed' });
  assert.throws(() => parse(Buffer.from([0xff, 0xfe, 0x3c])), { code: 'NotAnUtf8Str' });
  await assert.rejects(parseAsync('<svg xmlns="http://www.w3.org/2000/svg" width="0" height="0"/>'), { code: 'InvalidSize' });
  assert.throws(() => parse(42), TypeError);
});

test('fonts: a database, files and buffers, or the system fonts', async () => {
  const text = '<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><text x="2" y="15" font-family="IBM Plex Sans">hi</text></svg>';
  const db = new fontdb.Database();
  db.loadFontData(FONT);
  assert.deepEqual(parse(text, { fonts: db }).pendingFonts, []);
  // A resolver of one's own: usvg's fontdb one reports no misses, a guard one
  // its own.
  assert.deepEqual(parse(text, { fontResolver: new usvg.FontdbResolver(new fontdb.Database()) }).pendingFonts, []);
  assert.deepEqual(parse(text, { fontResolver: new guard.FontResolver() }).pendingFonts, ['IBM Plex Sans']);
  assert.deepEqual(parse(text, { fontResolver: new guard.FontResolver(db) }).pendingFonts, []);
  assert.deepEqual(parse(text, { fonts: [FONT] }).pendingFonts, []);
  const file = fileURLToPath(new URL('../../demo/fonts/IBMPlexSans-Latin.ttf', import.meta.url));
  if (existsSync(file)) assert.deepEqual(parse(text, { fonts: [file] }).pendingFonts, []);
  assert.deepEqual(parse(text, { fonts: [] }).pendingFonts, ['IBM Plex Sans'], 'an empty list is no fonts');
  assert.ok(renderPng(text, { fonts: db }).equals(renderPng(text, { fonts: [FONT] })));
  assert.throws(() => parse(text, { fonts: 'x' }), TypeError);
  // With a resolver of one's own, `fonts` is not read: nothing is loaded.
  assert.deepEqual(parse(text, { fonts: 'x', fontResolver: new guard.FontResolver(db) }).pendingFonts, []);
  // The option resvg 0.51 removed is refused, not ignored.
  assert.throws(() => parse(text, { fontdb: db }), { name: 'TypeError', message: /^fontdb: removed/ });
  await assert.rejects(parseAsync(text, { fontdb: db }), { name: 'TypeError', message: /^fontdb: removed/ });
  assert.throws(() => guardedParse(binding, { fontdb: db }), { name: 'TypeError', message: /^fontdb: removed/ });
  // No `fonts`: the system's, one database shared.
  assert.ok(systemFonts() instanceof fontdb.Database);
  assert.equal(systemFonts(), systemFonts());
});

/**
 * The binding, with every `fontdb.Database` and guard resolver it makes
 * recorded, so a test can see which ones were disposed.
 */
function tracked() {
  const made = [];
  const record = (Real) => {
    function Made(...args) {
      const v = new Real(...args);
      made.push(v);
      return v;
    }
    Object.defineProperty(Made, Symbol.hasInstance, { value: (v) => v instanceof Real });
    return Made;
  };
  const { fontdb: f, guard: g } = binding;
  const b = {
    ...binding,
    fontdb: { ...f, Database: record(f.Database) },
    guard: { ...g, ImageHrefResolver: record(g.ImageHrefResolver), FontResolver: record(g.FontResolver) },
  };
  return { made, helpers: createHelpers(b) };
}

test('what parse makes for itself it disposes, on success and on failure (#248)', async () => {
  const text = '<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><text x="2" y="15" font-family="IBM Plex Sans">hi</text></svg>';
  for (const run of [(h, svg, o) => h.parse(svg, o), (h, svg, o) => h.parseAsync(svg, o)]) {
    // A parse that throws: the resolvers and the database from `fonts: [...]`.
    {
      const { made, helpers: h } = tracked();
      await assert.rejects(async () => run(h, '<svg', { fonts: [FONT] }), { code: 'ParsingFailed' });
      assert.equal(made.length, 3, 'a database and two resolvers');
      assert.deepEqual(made.map((v) => v.disposed), [true, true, true]);
    }
    // A parse that succeeds: the same, and the tree keeps the faces it needs.
    {
      const { made, helpers: h } = tracked();
      const { tree, pendingFonts } = await run(h, text, { fonts: [FONT] });
      assert.deepEqual(pendingFonts, []);
      assert.deepEqual(made.map((v) => v.disposed), [true, true, true]);
      assert.ok(h.renderPng(tree).equals(renderPng(text, { fonts: [FONT] })), 'the text still draws');
    }
    // A database of the caller's own is the caller's to dispose.
    {
      const { made, helpers: h } = tracked();
      const db = new fontdb.Database();
      db.loadFontData(FONT);
      await assert.rejects(async () => run(h, '<svg', { fonts: db }));
      await run(h, text, { fonts: db });
      assert.equal(db.disposed, false);
      assert.equal(made.length, 4, 'two resolvers per parse');
    }
  }
});

/**
 * The binding, with `fontdb.Database` counted: how many are made and how many
 * system scans run. The constructor returns the real instance, so the binding
 * still recognises it.
 */
function counted() {
  const count = { made: 0, scans: 0 };
  const Real = binding.fontdb.Database;
  function Database() {
    const db = new Real();
    count.made++;
    const sync = db.loadSystemFonts.bind(db);
    const async = db.loadSystemFontsAsync.bind(db);
    db.loadSystemFonts = () => { count.scans++; return sync(); };
    db.loadSystemFontsAsync = (s) => { count.scans++; return async(s); };
    return db;
  }
  Object.defineProperty(Database, Symbol.hasInstance, { value: (v) => v instanceof Real });
  return { count, binding: { ...binding, fontdb: { ...binding.fontdb, Database } } };
}

test('system fonts: scanned once per binding, sync or async', async () => {
  const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"/>';
  {
    const { count, binding: b } = counted();
    const h = createHelpers(b);
    await Promise.all([h.parseAsync(svg), h.parseAsync(svg), h.renderPngAsync(svg)]);
    h.parse(svg);
    h.renderPng(svg);
    await h.parseAsync(svg);
    assert.equal(count.scans, 1, 'one scan');
    assert.equal(h.systemFonts(), await h.systemFontsAsync(), 'one database');
    // A database of one's own is not the system's, and scans nothing.
    h.parse(svg, { fonts: [] });
    assert.equal(count.scans, 1);
  }
  {
    const { count, binding: b } = counted();
    const h = createHelpers(b);
    h.parse(svg);
    await h.parseAsync(svg);
    assert.equal(count.scans, 1, 'sync first, then async: one scan');
  }
  // The default set is this binding's, and memoised.
  assert.equal(createHelpers(binding), helpers);
  assert.equal(await systemFontsAsync(), systemFonts());
  // An aborted wait rejects; the scan it shared goes on.
  const ac = new AbortController();
  ac.abort();
  await assert.rejects(createHelpers(counted().binding).systemFontsAsync(ac.signal));
});

const GENERICS = ['serif', 'sansSerif', 'monospace', 'cursive', 'fantasy'];
const resolves = (db, family) => db.query({ families: [family] }) !== null;

/** `binding`, its "system" scan loading `fonts` (buffers) instead. */
function scanning(fonts) {
  const Real = binding.fontdb.Database;
  function Database() {
    const db = new Real();
    db.loadSystemFonts = () => { for (const f of fonts) db.loadFontData(f); };
    db.loadSystemFontsAsync = async () => db.loadSystemFonts();
    return db;
  }
  Object.defineProperty(Database, Symbol.hasInstance, { value: (v) => v instanceof Real });
  return { ...binding, fontdb: { ...binding.fontdb, Database } };
}

test('system fonts: every generic family resolves to an installed face', async () => {
  // This machine's fonts, whatever they are.
  const raw = new fontdb.Database();
  raw.loadSystemFonts();
  const db = systemFonts();
  for (const type of GENERICS) {
    if (!db.isEmpty()) assert.ok(resolves(db, { type }), type);
    // One that resolved already is left alone.
    if (resolves(raw, { type })) assert.equal(db.familyName({ type }), raw.familyName({ type }), type);
  }
  raw.dispose();
  // A system with one family: every generic is pointed to it, sync or async.
  const sync = createHelpers(scanning([FONT])).systemFonts();
  const async = await createHelpers(scanning([FONT])).systemFontsAsync();
  for (const one of [sync, async]) {
    for (const type of GENERICS) assert.equal(one.familyName({ type }), 'IBM Plex Sans', type);
  }
  // A system with none (WASI): nothing to point to, nothing thrown.
  assert.ok(createHelpers(scanning([])).systemFonts().isEmpty());
});

test('fontFamily: the sans-serif family of the fonts by default', () => {
  const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><text x="2" y="15">hi</text></svg>';
  // usvg's default, Times New Roman, is no longer what an unstyled text asks for.
  const db = systemFonts();
  if (!db.isEmpty()) {
    const { tree, pendingFonts } = parse(svg);
    assert.deepEqual(pendingFonts, []);
    assert.equal(tree.root().children()[0]?.kind, 'text');
  }
  const own = new fontdb.Database();
  own.loadFontData(FONT);
  own.setSansSerifFamily('IBM Plex Sans');
  for (const parsed of [parse(svg, { fonts: own }), { tree: guardedParse(binding, { fonts: own })(svg), pendingFonts: [] }]) {
    assert.deepEqual(parsed.pendingFonts, []);
    assert.equal(parsed.tree.root().children()[0]?.kind, 'text');
  }
  // One given is used as it is.
  assert.deepEqual(parse(svg, { fonts: own, fontFamily: 'Nope Sans' }).pendingFonts, ['Nope Sans']);
  // A sans-serif family with no face in the fonts: usvg's default stays.
  own.setSansSerifFamily('Nope Sans');
  assert.deepEqual(parse(svg, { fonts: own }).pendingFonts, ['Times New Roman']);
  own.dispose();
});

test('createHelpers: an explicit binding, and a refusal without one', () => {
  assert.throws(() => createHelpers(), TypeError);
  assert.throws(() => createHelpers({ usvg }), TypeError);
  // A binding loaded by hand, the way a page passes the wasm module: here the
  // WASI build when it was built (npm run demo:wasm), else index.js again.
  const require = createRequire(import.meta.url);
  const wasm = new URL('../../resvg-napi.wasm32-wasi.wasm', import.meta.url);
  const other = existsSync(wasm) ? require('../../resvg-napi.wasi.cjs') : require('../../index.js');
  const h = createHelpers(other);
  const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="8" height="4"><rect width="8" height="4" fill="#3b82f6"/></svg>';
  const raw = h.renderRaw(svg, { fonts: [], scale: 2, background: 'white' });
  assert.deepEqual([raw.width, raw.height], [16, 8]);
  assert.deepEqual([...raw.data.subarray(0, 4)], [0x3b, 0x82, 0xf6, 0xff]);
  assert.ok(h.renderPng(svg, { fonts: [] }).equals(renderPng(svg, { fonts: [] })), `${other.__napiBindingTarget} and ${binding.__napiBindingTarget} agree`);
  console.log(`  createHelpers over ${other.__napiBindingTarget}`);
});
