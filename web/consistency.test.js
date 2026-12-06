// Copies that must not drift: preset symbols vs the Rust catalog, the deck's and the editor's ownInk, and the
// editor's category table vs the server's (the deck takes `cat` from the server).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { GROUPS } = require('./presets.js');

const read = (rel) => fs.readFileSync(path.join(__dirname, rel), 'utf8').replace(/\r\n/g, '\n');
const between = (src, start, end) => {
  const i = src.indexOf(start);
  assert.notEqual(i, -1, `missing ${start}`);
  const j = src.indexOf(end, i);
  assert.notEqual(j, -1, `no end after ${start}`);
  return src.slice(i, j + end.length);
};

test('every preset symbol is in SYMBOLS of src/symbols.rs', () => {
  const array = between(read('../src/symbols.rs'), 'pub const SYMBOLS: &[&str] = &[', '];');
  const symbols = new Set([...array.matchAll(/"([^"]+)"/g)].map((m) => m[1]));
  assert.ok(symbols.size > 0);
  for (const { presets } of GROUPS) {
    for (const preset of presets) assert.ok(symbols.has(preset.symbol), `${preset.id}: ${preset.symbol}`);
  }
});

test('ownInk is the same in app.js and editor.js', () => {
  const ownInk = (file) => between(read(file), '\nfunction ownInk(', '\n}\n');
  assert.equal(ownInk('editor.js'), ownInk('app.js'));
});

test("the editor's categories match the server's", () => {
  const fn = between(read('../src/server.rs'), 'fn category(a: &Action)', '\n}\n');
  const server = {};
  // An arm may span lines once rustfmt wraps it.
  for (const [, variants, cat] of fn.matchAll(/((?:\s*\|?\s*Action::\w+(?: \{ \.\. \})?)+)\s*=>\s*"(\w+)",/g)) {
    for (const [, name] of variants.matchAll(/Action::(\w+)/g)) {
      server[name.replace(/(?<=.)([A-Z])/g, '_$1').toLowerCase()] = cat;
    }
  }
  assert.equal(server.play_pause, 'media');
  assert.equal(server.adguard_protection, undefined);
  const table = between(read('editor.js'), 'const CAT = {', '"system");\n');
  const catOf = new Function(table + '\nreturn catOf;')();
  for (const [action, cat] of Object.entries(server)) assert.equal(catOf(action), cat, action);
});
