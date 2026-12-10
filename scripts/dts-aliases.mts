// Drops the `export type UsvgTree = Tree` lines `napi build` writes into a
// `.d.ts`: `node scripts/dts-aliases.mts [file..]`, by default `index.d.ts`
// and `resvg-napi.wasi.d.cts` where they exist. Run after every `napi build`
// (package.json, CI), the toy's included.
//
// napi aliases each class's Rust identifier to its JS name, unconditionally
// (napi-derive's typegen always records it, the CLI prints it whenever the
// two differ). The generator prefixes those identifiers with the crate
// (`UsvgTree`), because napi keys a class by its Rust identifier and one
// generated file holds every namespace (ADR 0002, Names): so every class
// came with an alias naming that prefix, which is invisible from JS
// everywhere else. Nothing reads the aliases; `scripts/api-diff.mjs`
// ignores them.
//
// It also declares `private constructor()` in each class with none
// (`privateConstructors`), so TypeScript refuses what napi refuses, and a
// `#private` brand in every class (`brands`), so a class is nominal: an
// instance of another class, or a plain object, is not one.
import { existsSync, readFileSync, writeFileSync } from 'node:fs';

/**
 * `text` without the alias napi prints on the line after a class's closing
 * brace, naming that class: `export type <RustName> = <JsName>`.
 */
export function dropAliases(text: string): string {
  const lines = text.split('\n');
  const out: string[] = [];
  let open = '';
  for (const line of lines) {
    const head = line.match(/^\s*export (?:declare )?class ([\w$]+)\b/);
    if (head) open = head[1];
    const alias = line.match(/^(\s*)export type [\w$]+ = ([\w$]+)$/);
    if (alias && alias[2] === open && out.at(-1) === `${alias[1]}}`) continue;
    out.push(line);
  }
  return out.join('\n');
}

/**
 * `text` with `private constructor()` in every class that declares no
 * constructor: napi gives such a class none at runtime (`new` throws), and
 * TypeScript would otherwise accept `new usvg.FontKey()`.
 */
export function privateConstructors(text: string): string {
  const lines = text.split('\n');
  const out: string[] = [];
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    out.push(line);
    const head = line.match(/^(\s*)export (?:declare )?class [\w$]+\b.*\{$/);
    if (!head) continue;
    const end = lines.indexOf(`${head[1]}}`, i + 1);
    const body = lines.slice(i + 1, end === -1 ? undefined : end);
    const own = new RegExp(`^${head[1]}  (?:private |protected )?constructor\\(`);
    if (!body.some((l) => own.test(l))) out.push(`${head[1]}  private constructor()`);
  }
  return out.join('\n');
}

/**
 * `text` with `#private` in every class that has none: what `tsc` declares
 * for a class with private fields, which makes it nominal. TypeScript
 * compares classes by their members, so without it `tree.font(db)` compiles
 * (a `fontdb.Database` has every member of a `usvg.FontKey`, which has none)
 * and throws at runtime: napi checks the class. With it, only an instance of
 * the class itself, which napi made, is one.
 */
export function brands(text: string): string {
  const lines = text.split('\n');
  const out: string[] = [];
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    out.push(line);
    const head = line.match(/^(\s*)export (?:declare )?class [\w$]+\b.*\{$/);
    if (head && lines[i + 1] !== `${head[1]}  #private`) out.push(`${head[1]}  #private`);
  }
  return out.join('\n');
}

if (import.meta.main) {
  const given = process.argv.slice(2);
  const files = given.length ? given : ['index.d.ts', 'resvg-napi.wasi.d.cts'].filter((f) => existsSync(f));
  for (const f of files) {
    const text = readFileSync(f, 'utf8');
    const kept = brands(privateConstructors(dropAliases(text)));
    if (kept !== text) writeFileSync(f, kept);
  }
}
