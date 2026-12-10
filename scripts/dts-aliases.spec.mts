import test from 'node:test';
import assert from 'node:assert/strict';
import { brands, dropAliases, privateConstructors } from './dts-aliases.mts';

test('drops the alias napi prints after a class, and nothing else', () => {
  const text = [
    'export declare namespace usvg {',
    '  export class Tree {',
    '    size(): number',
    '  }',
    '  export type UsvgTree = Tree',
    '  export interface Size {',
    '    width: number',
    '  }',
    '  export type Other = Size',
    '  export type Node = usvg.NodeGroup | usvg.NodePath',
    '}',
    'export declare class Counter {',
    '}',
    'export type ToyCounter = Counter',
    '',
  ].join('\n');
  assert.equal(
    dropAliases(text),
    [
      'export declare namespace usvg {',
      '  export class Tree {',
      '    size(): number',
      '  }',
      '  export interface Size {',
      '    width: number',
      '  }',
      '  export type Other = Size',
      '  export type Node = usvg.NodeGroup | usvg.NodePath',
      '}',
      'export declare class Counter {',
      '}',
      '',
    ].join('\n'),
  );
});

test('declares a private constructor in a class with none, once', () => {
  const text = [
    'export declare namespace usvg {',
    '  export class Key {',
    '    get disposed(): boolean',
    '  }',
    '  export class Db {',
    '    constructor()',
    '    /** A nested `constructor(` in a doc. */',
    '  }',
    '}',
    'export declare class Counter {',
    '}',
  ].join('\n');
  const once = privateConstructors(text);
  assert.equal(
    once,
    [
      'export declare namespace usvg {',
      '  export class Key {',
      '    private constructor()',
      '    get disposed(): boolean',
      '  }',
      '  export class Db {',
      '    constructor()',
      '    /** A nested `constructor(` in a doc. */',
      '  }',
      '}',
      'export declare class Counter {',
      '  private constructor()',
      '}',
    ].join('\n'),
  );
  assert.equal(privateConstructors(once), once);
});

test('brands every class with #private, once, before its members', () => {
  const text = [
    'export declare namespace usvg {',
    '  export class Key {',
    '    private constructor()',
    '  }',
    '}',
    'export declare class Counter {',
    '  constructor()',
    '}',
    'export interface Plain {',
    '  n: number',
    '}',
  ].join('\n');
  const once = brands(text);
  assert.equal(
    once,
    [
      'export declare namespace usvg {',
      '  export class Key {',
      '    #private',
      '    private constructor()',
      '  }',
      '}',
      'export declare class Counter {',
      '  #private',
      '  constructor()',
      '}',
      'export interface Plain {',
      '  n: number',
      '}',
    ].join('\n'),
  );
  assert.equal(brands(once), once);
  // With the private constructor, in the order the script runs them.
  const both = brands(privateConstructors('export declare class K {\n}'));
  assert.equal(both, 'export declare class K {\n  #private\n  private constructor()\n}');
  assert.equal(brands(privateConstructors(both)), both);
});
