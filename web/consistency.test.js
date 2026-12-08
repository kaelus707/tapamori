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
  // OBS action names are not always the snake case of the variant (ObsVirtualCam is obs_virtualcam).
  const obsKind = between(read('../src/config.rs'), 'pub fn obs_kind(&self)', '\n    }\n');
  const named = Object.fromEntries([...obsKind.matchAll(/Self::(\w+)(?: \{ \.\. \})? => "(\w+)"/g)].map((m) => [m[1], m[2]]));
  const server = {};
  // An arm may span lines once rustfmt wraps it.
  for (const [, variants, cat] of fn.matchAll(/((?:\s*\|?\s*Action::\w+(?: \{ \.\. \})?)+)\s*=>\s*"(\w+)",/g)) {
    for (const [, name] of variants.matchAll(/Action::(\w+)/g)) {
      server[named[name] || name.replace(/(?<=.)([A-Z])/g, '_$1').toLowerCase()] = cat;
    }
  }
  assert.equal(server.play_pause, 'media');
  assert.equal(server.discord_sound, 'media');
  assert.equal(server.mic_mute, 'media');
  assert.equal(server.adguard_protection, undefined);
  for (const a of ['obs_replay', 'obs_replay_save', 'obs_virtualcam', 'obs_studio', 'obs_transition', 'obs_record_pause', 'obs_screenshot']) {
    assert.equal(server[a], 'plugin', a);
  }
  const table = between(read('editor.js'), 'const CAT = {', '"system");\n');
  const catOf = new Function(table + '\nreturn catOf;')();
  for (const [action, cat] of Object.entries(server)) assert.equal(catOf(action), cat, action);
  // The editor offers every OBS action, in the action menu and as a macro step.
  const editor = read('editor.js');
  const actions = new Function(between(editor, 'const ACTIONS = {', '};') + '\nreturn ACTIONS;')();
  const steps = new Function(between(editor, 'const STEP_ACTIONS = [', '];') + '\nreturn STEP_ACTIONS;')();
  const names = require('./presets.js').ACTION_NAMES;
  for (const a of Object.values(named)) {
    // A slider is no macro step.
    assert.ok(Object.hasOwn(actions, a) && steps.includes(a) === (a !== 'obs_volume') && Object.hasOwn(names, a), a);
  }
});

// Light mode is written once for data-mode="light"; system mode (no data-mode) needs the same rules under the media
// query, and plain CSS cannot share one block between the two, so the copy is checked here.
test('the system-mode light copy equals the data-mode="light" rules', () => {
  for (const file of ['app.css', 'editor.css']) {
    const src = read(file);
    const rules = between(src, '/* light rules */\n', '/* light rules end */\n').slice('/* light rules */\n'.length, -'/* light rules end */\n'.length);
    for (const line of rules.split('\n')) {
      const t = line.trim();
      if (!t.includes('{') || t.startsWith('@media')) continue;
      for (const sel of t.slice(0, t.indexOf('{')).split(',')) assert.ok(sel.trim().startsWith(':root[data-mode="light"]'), `${file}: ${sel.trim()}`);
    }
    const copy = '/* light rules end */\n@media (prefers-color-scheme: light) {\n' + rules.split(':root[data-mode="light"]').join(':root:not([data-mode="dark"])') + '} /* light copy end */\n';
    assert.ok(src.includes(copy), `${file}: the @media (prefers-color-scheme: light) copy after "light rules end" differs`);
  }
});

// index.html sets design, mode and the iOS status bar before the first paint from what app.js stored.
test('the early head script picks the status bar from the stored mode, or the OS under system', () => {
  const html = read('index.html');
  const code = between(html, '<script>\n', '</script>').slice('<script>\n'.length, -'</script>'.length);
  for (const key of ["'tapamori.theme'", "'tapamori.mode'"]) assert.ok(read('app.js').includes(key + ';'), key);
  const run = (stored, osLight) => {
    const attrs = {}, bar = { content: 'black-translucent', setAttribute(k, v) { this.content = v; } };
    const document = { documentElement: { setAttribute: (k, v) => { attrs[k] = v; } }, querySelector: () => bar };
    const localStorage = { getItem: (k) => stored[k] ?? null };
    const window = { matchMedia: () => ({ matches: osLight }) };
    new Function('document', 'localStorage', 'window', code)(document, localStorage, window);
    return [attrs['data-mode'] || 'none', bar.content];
  };
  assert.deepEqual(run({ 'tapamori.mode': 'light' }, false), ['light', 'default']);
  assert.deepEqual(run({ 'tapamori.mode': 'dark' }, true), ['dark', 'black-translucent']);
  assert.deepEqual(run({ 'tapamori.mode': 'system' }, true), ['none', 'default']);
  assert.deepEqual(run({}, false), ['none', 'black-translucent']);
  const blocked = { getItem() { throw new Error('blocked'); } };
  assert.deepEqual((() => { const bar = { content: 'black-translucent', setAttribute(k, v) { this.content = v; } };
    new Function('document', 'localStorage', 'window', code)({ documentElement: { setAttribute() {} }, querySelector: () => bar }, blocked, { matchMedia: () => ({ matches: true }) });
    return bar.content; })(), 'default');
});

test('the App icon field offers the five icons and the editor shows the chosen one', () => {
  const html = read('editor.html');
  const pick = between(html, '<fieldset class="field icon-pick" id="icon-pick"', '</fieldset>');
  const radios = [...pick.matchAll(/<input type="radio" name="icon" value="(\w+)"[^>]*>\s*<img src="\/app-icons\/(\w+)\.png" alt="">\s*<span>([^<]+)<\/span>/g)];
  assert.deepEqual(radios.map((m) => [m[1], m[2], m[3]]), [
    ['leaf', 'leaf', 'Leaf'], ['flower', 'flower', 'Flower'], ['gate', 'gate', 'Gate'], ['tap', 'tap', 'Tap'], ['seal', 'seal', 'Seal'],
  ]);
  assert.match(pick, /<legend>App icon<\/legend>/);
  assert.ok(html.includes('<p class="hint" id="icon-hint">On the iPad, remove Tapamori from the Home Screen and add it again to see the new icon.</p>'));
  const js = read('editor.js');
  assert.match(js, /cfg\.icon \|\| "gate"/);
  assert.match(js, /\/app-icons\/" \+ \w+ \+ "\.png"/);
  assert.match(js, /cfg\.icon = v === "gate" \? null : v/);
});
