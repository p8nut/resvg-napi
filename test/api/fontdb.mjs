// fontdb's members that take or hand out a face ID, a query or a callback
// (#181): `fontdb.ID` is an opaque class held by value, `fontdb.Query` an
// option object borrowing a list of `fontdb.Family` (`{ type, value }`),
// `withFaceData` returns what its closure was handed, copied, and a face's
// `fontdb.Source` is a union out and an input enum in.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { inspect } from 'node:util';
import binding from '../../index.js';

const { fontdb, usvg, guard } = binding;
const FONT_URL = new URL('../../demo/fonts/IBMPlexSans-Latin.ttf', import.meta.url);
const FONT = readFileSync(FONT_URL);
const FAMILY = 'IBM Plex Sans';

function database() {
  const db = new fontdb.Database();
  db.loadFontData(FONT);
  return db;
}

test('fontdb.ID: handed out by FaceInfo.id, passed back to face(id)', () => {
  const db = database();
  const [info] = db.faces();
  const id = info.id;
  assert.ok(id instanceof fontdb.ID);
  assert.match(String(id), /^\d+$/);
  assert.equal(db.face(id).postScriptName, info.postScriptName);
  assert.equal(String(db.face(id).id), String(id), 'the same ID, printed the same');
  assert.equal(db.face(fontdb.ID.dummy()), null, 'no face for a dummy ID');
});

test('query: a list of families, weight, stretch and style over Default', () => {
  const db = database();
  const id = String(db.faces()[0].id);
  assert.equal(String(db.query({ families: [{ type: 'name', value: FAMILY }] })), id);
  assert.equal(String(db.query({ families: [{ type: 'name', value: 'Nope' }, { type: 'name', value: FAMILY }] })), id);
  assert.equal(db.query({ families: [{ type: 'name', value: 'Nope' }] }), null);
  assert.equal(db.query(), null, 'no families: nothing matches');
  // A generic family is the database's own setting.
  assert.equal(db.query({ families: [{ type: 'serif' }] }), null);
  db.setSerifFamily(FAMILY);
  assert.equal(String(db.query({ families: [{ type: 'serif' }], weight: 700, stretch: 'normal', style: 'italic' })), id);
  assert.throws(() => db.query({ weight: 70000 }), { code: 'InvalidArg', message: 'invalid weight: 70000' });
  assert.throws(() => db.query({ families: [{ type: 'name' }] }), { code: 'InvalidArg', message: "Family 'name' needs a value" });
});

test('familyName: a named family is itself, a generic one the database\'s', () => {
  const db = new fontdb.Database();
  assert.equal(db.familyName({ type: 'name', value: 'Arial' }), 'Arial');
  assert.equal(db.familyName({ type: 'serif' }), 'Times New Roman');
  db.setMonospaceFamily('Mono X');
  assert.equal(db.familyName({ type: 'monospace' }), 'Mono X');
  assert.throws(() => db.familyName({ type: 'nope' }), { code: 'InvalidArg', message: 'invalid Family type: "nope"' });
});

test('withFaceData: the font file and its face index, copied out', () => {
  const db = database();
  const id = db.faces()[0].id;
  const [data, index] = db.withFaceData(id);
  assert.ok(Buffer.isBuffer(data));
  assert.ok(data.equals(FONT));
  assert.equal(index, 0);
  assert.equal(db.withFaceData(fontdb.ID.dummy()), null);
});

test('removeFace and makeFaceDataUnshared take an ID', () => {
  const db = database();
  const id = db.faces()[0].id;
  // fontdb's `memmap` is off on WASI: the member throws there, by design.
  if (binding.__napiBindingTarget?.startsWith('wasm32')) {
    assert.throws(() => db.makeFaceDataUnshared(id), /upstream feature is off/);
  } else {
    db.makeFaceDataUnshared(id);
  }
  assert.equal(db.len(), 1);
  db.removeFace(id);
  assert.equal(db.len(), 0);
  assert.equal(db.face(id), null);
});

const TEXT = '<svg xmlns="http://www.w3.org/2000/svg" width="80" height="30"><text id="t" x="2" y="20">Hi</text></svg>';

/** The first glyph of `#t` in `tree`. */
const glyphOf = (tree) => tree.nodeById('t').value.layouted()[0].positionedGlyphs[0];

test('PositionedGlyph.font is a usvg.FontKey, and tree.font(key) its face', () => {
  const db = database();
  const tree = usvg.Tree.fromStr(TEXT, { fontFamily: FAMILY }, { font: new usvg.FontdbResolver(db) });
  const glyph = glyphOf(tree);
  // Opaque: the resolver's own key, read back through the tree that holds
  // the face's data.
  assert.ok(glyph.font instanceof usvg.FontKey);
  const data = tree.font(glyph.font);
  assert.ok(data instanceof usvg.FontData);
  const bytes = data.asBytes();
  assert.ok(Buffer.isBuffer(bytes));
  assert.ok(bytes.equals(FONT), 'the bytes of the face that drew it');
  // A copy per read: changing one leaves the next read alone.
  bytes[0] ^= 0xff;
  assert.ok(data.asBytes().equals(FONT));
  // The face's index in its file: a public field, read only.
  assert.equal(data.index, 0);
  // A key of another tree (an empty one) is none of this one's faces.
  assert.equal(usvg.Tree.fromStr('<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>').font(glyph.font), null);
});

test('usvg.FontdbResolver: over a database, or the system fonts', () => {
  const db = database();
  const resolver = new usvg.FontdbResolver(db);
  assert.ok(glyphOf(usvg.Tree.fromStr(TEXT, { fontFamily: FAMILY }, { font: resolver })));
  // The database is shared, not copied: the resolver reads it on first use.
  const tree = usvg.Tree.fromStr(TEXT, { fontFamily: FAMILY }, { font: resolver });
  assert.ok(tree.font(glyphOf(tree).font).asBytes().equals(FONT));
  // No resolver: no font, so no glyph.
  assert.equal(usvg.Tree.fromStr(TEXT, { fontFamily: FAMILY }).nodeById('t'), null);
  assert.ok(usvg.FontdbResolver.system() instanceof usvg.FontdbResolver);
});

test('guard.FontResolver: a font file read once while trees use it', () => {
  const db = database();
  const trees = [1, 2].map(() => usvg.Tree.fromStr(TEXT, { fontFamily: FAMILY }, { font: new guard.FontResolver(db) }));
  // Rust side, the trees share one `Arc` of a file's bytes, held weakly by
  // the cache (src/guard.rs tests that); JS reads a copy each time, so it
  // can only see the same content.
  const [a, b] = trees.map((t) => t.font(glyphOf(t).font).asBytes());
  assert.ok(a.equals(FONT) && b.equals(FONT));
  // A face loaded from a file the same way.
  const files = new fontdb.Database();
  files.loadFontFile(fileURLToPath(FONT_URL));
  const fromFile = trees.map(() => usvg.Tree.fromStr(TEXT, { fontFamily: FAMILY }, { font: new guard.FontResolver(files) }));
  for (const t of fromFile) assert.ok(t.font(glyphOf(t).font).asBytes().equals(FONT));
});

test('Source out: a face\'s bytes, or the file it is read from', () => {
  const db = database();
  const [info] = db.faces();
  assert.equal(info.source.type, 'binary');
  assert.ok(info.source.bytes.equals(FONT));
  const [source, index] = db.faceSource(info.id);
  assert.equal(source.type, 'binary');
  assert.ok(source.bytes.equals(FONT));
  assert.equal(index, 0);
  assert.equal(db.faceSource(fontdb.ID.dummy()), null);
  // Printing reads no bytes getter: each read copies the whole font.
  assert.equal(inspect(source), "SourceBinary { type: 'binary' }");
  assert.doesNotMatch(inspect(info, { depth: 3 }), /Buffer/);

  const path = fileURLToPath(FONT_URL);
  const files = new fontdb.Database();
  files.loadFontFile(path);
  assert.deepEqual(files.faces()[0].source, { type: 'file', value: path });
});

test('Source in: loadFontSource takes { type, bytes } or { type, value }', () => {
  const db = new fontdb.Database();
  const [id] = db.loadFontSource({ type: 'binary', bytes: FONT });
  assert.ok(id instanceof fontdb.ID);
  assert.ok(db.face(id).source.bytes.equals(FONT));
  // What faceSource hands out goes back in.
  const ids = db.loadFontSource(db.faceSource(id)[0]);
  assert.equal(ids.length, 1);
  assert.equal(db.len(), 2);

  const path = fileURLToPath(FONT_URL);
  const [fid] = db.loadFontSource({ type: 'file', value: path });
  assert.deepEqual(db.face(fid).source, { type: 'file', value: path });
  assert.ok(db.withFaceData(fid)[0].equals(FONT), 'read from the file');
  assert.deepEqual(db.loadFontSource({ type: 'binary', bytes: new Uint8Array([1, 2, 3]) }), [], 'not a font: no face');

  assert.throws(() => db.loadFontSource({ type: 'binary' }), { code: 'InvalidArg', message: "Source 'binary' needs bytes" });
  assert.throws(() => db.loadFontSource({ type: 'file' }), { code: 'InvalidArg', message: "Source 'file' needs a value" });
  assert.throws(() => db.loadFontSource({ type: 'sharedFile', value: path, bytes: FONT }),
    { code: 'InvalidArg', message: "Source 'sharedFile' cannot be passed in: it carries several values" });
  assert.throws(() => db.loadFontSource({ type: 'nope' }), { code: 'InvalidArg' });
});

// `pushFaceInfo` takes a `fontdb.FaceInfoObject`: every field of a
// `FaceInfo` in its input form. fontdb does not parse the source, so what
// JS says is what a later parse finds.
test('pushFaceInfo: a face handed out, changed, goes back in', () => {
  const db = database();
  const [face] = db.faces();
  const id = db.pushFaceInfo({
    id: face.id,
    source: face.source,
    index: face.index,
    families: [['Renamed', 'englishUnitedStates'], ...face.families],
    postScriptName: 'Renamed-Bold',
    style: face.style,
    weight: 700,
    stretch: face.stretch,
    monospaced: face.monospaced,
  });
  assert.ok(id instanceof fontdb.ID);
  assert.notEqual(String(id), String(face.id), 'the ID is the one the database gave');
  assert.equal(db.len(), 2);
  const pushed = db.face(id);
  assert.equal(pushed.postScriptName, 'Renamed-Bold');
  assert.equal(pushed.weight, 700);
  assert.deepEqual(pushed.families, [['Renamed', 'englishUnitedStates'], [FAMILY, 'englishUnitedStates']]);
  assert.ok(pushed.source.bytes.equals(FONT), 'the bytes, copied');
  assert.deepEqual(db.faces().map((f) => f.postScriptName), ['IBMPlexSans-Regular', 'Renamed-Bold']);
  // Found by the family JS gave it, and drawn from the bytes.
  const q = db.query({ families: [{ type: 'name', value: 'Renamed' }], weight: 700 });
  assert.equal(String(q), String(id));
  const fonts = new guard.FontResolver(db);
  const tree = usvg.Tree.fromStr(TEXT, { fontFamily: 'Renamed' }, { font: fonts });
  assert.deepEqual(fonts.misses(), [], 'the family JS gave it is known');
  assert.ok(tree.font(glyphOf(tree).font).asBytes().equals(FONT));
});

test('pushFaceInfo: what JS says is checked at the call, or harmless later', () => {
  const db = database();
  const [face] = db.faces();
  const info = {
    id: fontdb.ID.dummy(), source: { type: 'binary', bytes: FONT }, index: 0, families: [['Bogus', 'englishUnitedStates']],
    postScriptName: 'Bogus', style: 'normal', weight: 400, stretch: 'normal', monospaced: false,
  };
  // usvg's font fallback reads `families[0]` unchecked: an empty list
  // would panic in a later parse, so it throws here.
  assert.throws(() => db.pushFaceInfo({ ...info, families: [] }),
    { code: 'InvalidArg', message: 'FaceInfo.families may not be empty' });
  assert.throws(() => db.pushFaceInfo({ ...info, index: -1 }), { code: 'InvalidArg', message: /FaceInfo\.index/ });
  assert.throws(() => db.pushFaceInfo({ ...info, weight: 70000 }), { code: 'InvalidArg', message: /FaceInfo\.weight/ });
  assert.throws(() => db.pushFaceInfo({ ...info, source: { type: 'sharedFile', value: '/f', bytes: FONT } }),
    { code: 'InvalidArg' });
  assert.throws(() => db.pushFaceInfo({ ...info, id: String(face.id) }));
  assert.equal(db.len(), 1, 'nothing refused was kept');
  // A face index past the font's, or bytes that are no font: the face is
  // kept, and a parse that picks it draws nothing rather than failing.
  db.pushFaceInfo({ ...info, index: 9 });
  db.pushFaceInfo({ ...info, families: [['Junk', 'englishUnitedStates']], source: { type: 'binary', bytes: Buffer.from('junk') } });
  assert.equal(db.len(), 3);
  for (const family of ['Bogus', 'Junk']) {
    const tree = usvg.Tree.fromStr(TEXT, { fontFamily: family }, { font: new usvg.FontdbResolver(db) });
    assert.ok(tree);
  }
});
