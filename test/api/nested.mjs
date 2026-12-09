// What 0.10 left out of the old `SvgNode` surface (#191), back through generic
// rules: a payload variant carrying a class hands it out, borrowed from the
// document rather than copied (the tree an `<image>` embeds), or a copy of
// it out of a shared definition (what an `feImage` draws), `usvg.Font.families`
// is read from the enum usvg re-exports from svgtypes, and a glyph's `font` is
// the `usvg.FontKey` of the face that drew it.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import binding from '../../index.js';

const { fontdb, usvg, resvg, tiny_skia, guard, filtra_types } = binding;
const FONT = readFileSync(new URL('../../demo/fonts/IBMPlexSans-Latin.ttf', import.meta.url));

/** The first node of `kind` under `group`, depth first. */
function find(group, kind) {
  for (const n of group.children()) {
    if (n.kind === kind) return n.value;
    if (n.kind === 'group') {
      const found = find(n.value, kind);
      if (found) return found;
    }
  }
  return undefined;
}

/** Every group of the tree, the root first. */
function groups(tree) {
  const out = [];
  const walk = (g) => {
    out.push(g);
    for (const n of g.children()) if (n.kind === 'group') walk(n.value);
  };
  walk(tree.root());
  return out;
}

test('an <image> of an SVG: kind().value is the tree it embeds', () => {
  const inner = '<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect id="r" width="4" height="4" fill="lime"/></svg>';
  const href = `data:image/svg+xml;base64,${Buffer.from(inner).toString('base64')}`;
  const tree = usvg.Tree.fromStr(`<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8">
    <image href="${href}" width="8" height="8"/></svg>`);
  const kind = find(tree.root(), 'image').kind();
  assert.equal(kind.type, 'svg');
  assert.ok(kind.value instanceof usvg.Tree);
  assert.equal(kind.value.size().width(), 4);
  assert.equal(kind.value.nodeById('r').kind, 'path');
  // A tree like any other: it renders, and keeps the document it is borrowed
  // from alive.
  tree.dispose();
  const pixmap = new tiny_skia.Pixmap(4, 4);
  resvg.render(kind.value, tiny_skia.Transform.identity(), pixmap);
  assert.deepEqual([...pixmap.data().subarray(0, 4)], [0, 255, 0, 255]);
});

test('an feImage: the image primitive\'s value is the group it draws', () => {
  const tree = usvg.Tree.fromStr(`<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="10" height="10">
    <filter id="f"><feImage xlink:href="#src"/></filter>
    <rect id="src" width="5" height="5" fill="blue"/>
    <rect width="10" height="10" filter="url(#f)"/></svg>`);
  const [node] = groups(tree).flatMap((g) => g.filters())[0].nodes();
  assert.ok(node instanceof filtra_types.Node);
  const { primitive } = node;
  assert.equal(primitive.type, 'image');
  const root = primitive.value;
  assert.ok(root instanceof usvg.Group);
  assert.deepEqual(root.children().map((n) => n.kind), ['path']);
  // A copy out of the shared filter: its rect renders after the document's
  // own handle is gone.
  tree.dispose();
  const pixmap = new tiny_skia.Pixmap(10, 10);
  resvg.renderNode(root.children()[0], tiny_skia.Transform.identity(), pixmap);
  assert.deepEqual([...pixmap.data().subarray(0, 4)], [0, 0, 255, 255]);
});

test('a filter\'s graph: filtra_types nodes, unions nested in unions', () => {
  const tree = usvg.Tree.fromStr(`<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="10" height="10">
    <filter id="f" x="0" y="0" width="1" height="1">
      <feFlood flood-color="red" flood-opacity="0.5" result="flood"/>
      <feColorMatrix in="SourceGraphic" type="saturate" values="0.25"/>
      <feColorMatrix type="matrix" values="1 0 0 0 0  0 1 0 0 0  0 0 1 0 0  0 0 0 1 0"/>
      <feImage xlink:href="#src"/>
      <feComposite in="flood" operator="arithmetic" k1="1" k2="0" k3="0" k4="0"/>
    </filter>
    <rect id="src" width="5" height="5" fill="blue"/>
    <rect width="10" height="10" filter="url(#f)"/></svg>`);
  const [filter] = groups(tree).flatMap((g) => g.filters());
  assert.ok(filter instanceof usvg.Filter);
  assert.equal(filter.id(), 'f');
  const nodes = filter.nodes();
  assert.deepEqual(nodes.map((n) => n.primitive.type), ['flood', 'colorMatrix', 'colorMatrix', 'image', 'composite']);
  const [flood, saturate, matrix, , composite] = nodes;
  assert.deepEqual(flood.primitive.value.color, { r: 1, g: 0, b: 0, a: 1 });
  assert.equal(flood.primitive.value.opacity, 0.5);
  // A union carried by a union: the colour matrix's own kind.
  assert.deepEqual(saturate.primitive.value, { type: 'saturate', value: 0.25 });
  assert.equal(matrix.primitive.value.type, 'matrix');
  assert.equal(matrix.primitive.value.value.length, 20);
  assert.deepEqual(saturate.inputs, [{ type: 'sourceGraphic' }]);
  assert.deepEqual(composite.inputs[0], { type: 'result', value: 0 });
  assert.deepEqual(composite.primitive.value.operator, { type: 'arithmetic', k1: 1, k2: 0, k3: 0, k4: 0 });
  assert.equal(typeof flood.colorInterpolation, 'string');
  assert.equal(typeof flood.subregion, 'object');
});

test('a convolve matrix: its optional target and kernel unit length', () => {
  const svg = (attrs) => `<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">
    <filter id="f"><feConvolveMatrix order="3" kernelMatrix="0 0 0 0 1 0 0 0 0" ${attrs}/></filter>
    <rect width="10" height="10" filter="url(#f)"/></svg>`;
  const convolve = (attrs) => {
    const [filter] = groups(usvg.Tree.fromStr(svg(attrs))).flatMap((g) => g.filters());
    const { primitive } = filter.nodes()[0];
    assert.equal(primitive.type, 'convolveMatrix');
    return primitive.value;
  };
  const set = convolve('targetX="0" targetY="2"');
  assert.deepEqual([set.targetX, set.targetY], [0, 2]);
  const unset = convolve('');
  assert.deepEqual([unset.targetX, unset.targetY, unset.kernelUnitLength], [undefined, undefined, undefined]);
});

test('usvg.Font.families: the font-family list, generic and named', () => {
  const db = new fontdb.Database();
  db.loadFontData(FONT);
  const tree = usvg.Tree.fromStr(`<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">
    <text font-family="'IBM Plex Sans', Nope, serif, monospace">hi</text></svg>`, {}, { font: new guard.FontResolver(db) });
  const [chunk] = find(tree.root(), 'text').chunks();
  assert.deepEqual(chunk.spans[0].font.families, [
    { type: 'named', value: 'IBM Plex Sans' },
    { type: 'named', value: 'Nope' },
    { type: 'serif' },
    { type: 'monospace' },
  ]);
});

test('PositionedGlyph.font: the face that drew the glyph, for tree.font(key)', () => {
  const db = new fontdb.Database();
  db.loadFontData(FONT);
  const tree = usvg.Tree.fromStr(`<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20">
    <text x="2" y="15" font-family="Nope, IBM Plex Sans">hi</text></svg>`, {}, { font: new guard.FontResolver(db) });
  const [span] = find(tree.root(), 'text').layouted();
  const glyph = span.positionedGlyphs[0];
  assert.ok(glyph.font instanceof usvg.FontKey);
  const face = tree.font(glyph.font);
  assert.ok(face.asBytes().equals(FONT));
  // The bytes are the face fontdb holds.
  assert.ok(db.withFaceData(db.faces()[0].id)[0].equals(face.asBytes()));
});
