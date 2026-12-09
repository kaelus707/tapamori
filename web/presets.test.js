const test = require('node:test');
const assert = require('node:assert/strict');
const { GROUPS, ACTION_NAMES, tiles, filterTiles, currentKey, byId, normKeys, match, apply, describe, comboOf } = require('./presets.js');

test('catalog matches spec', () => {
  assert.deepEqual(GROUPS.map(({ name, presets }) => [name, presets.length]), [
    ['Open', 9], ['Shortcut', 11], ['Media', 11], ['Discord', 3], ['System', 1], ['OBS', 7],
  ]);
  const presets = GROUPS.flatMap(group => group.presets);
  assert.equal(presets.length, 42);
  assert.equal(new Set(presets.map(preset => preset.id)).size, 42);
  assert.equal(byId('screenshot').keys, 'win+shift+s');
  assert.equal(byId('screenshot').symbol, 'screenshot');
  assert.equal(byId('unknown'), null);
});

test('the OBS group has one preset per new OBS action', () => {
  const obs = GROUPS.find(group => group.name === 'OBS').presets;
  assert.deepEqual(obs.map(preset => preset.action), [
    'obs_replay', 'obs_replay_save', 'obs_virtualcam', 'obs_studio', 'obs_transition', 'obs_record_pause', 'obs_screenshot',
  ]);
  for (const preset of obs) assert.equal(preset.target, undefined, preset.id);
});

test('normKeys', () => {
  assert.equal(normKeys('Win + Shift + S'), 'shift+win+s');
  assert.equal(normKeys('shift+win+s'), 'shift+win+s');
  assert.equal(normKeys('super+shift+s'), 'shift+win+s');
  assert.equal(normKeys('super+alt+SHIFT+Control+return'), 'ctrl+shift+alt+win+enter');
  assert.equal(normKeys('Control+escape'), 'ctrl+esc');
  assert.equal(normKeys('ctrl+control+escape'), null);
  assert.equal(normKeys('win+super+s'), null);
  assert.equal(normKeys('s+win'), null);
  assert.equal(normKeys('del'), 'delete');
  assert.equal(normKeys('ctrl+c+v'), null);
  assert.equal(normKeys('ctrl+shift'), null);
  assert.equal(normKeys('ctrl++c'), null);
  assert.equal(normKeys(''), null);
});

test('match', () => {
  assert.equal(match({ action: 'launch', target: 'CALC.EXE' }), 'calculator');
  assert.equal(match({ action: 'launch', target: 'calc.exe', args: 'x' }), null);
  assert.equal(match({ action: 'launch', target: 'calc.exe', args: ' ' }), null);
  assert.equal(match({ action: 'launch', target: 'C:\\Windows\\System32\\calc.exe' }), null);
  assert.equal(match({ action: 'launch', target: 'calc' }), null);
  assert.equal(match({ action: 'launch', target: 'calc.exe', args: null }), 'calculator');
  assert.equal(match({ action: 'launch', target: 'calc.exe', args: '', symbol: 'star' }), 'calculator');
  assert.equal(match({ action: 'hotkey', keys: 'Win+Shift+S' }), 'screenshot');
  assert.equal(match({ action: 'hotkey', keys: 'shift+win+s' }), 'screenshot');
  assert.equal(match({ action: 'hotkey', keys: 'Win + Shift + S' }), 'screenshot');
  assert.equal(match({ action: 'hotkey', keys: 'ctrl+c+v' }), null);
  // Keys go down in written order: the main key must come last, the modifiers may come in any order.
  assert.equal(match({ action: 'hotkey', keys: 'c+ctrl' }), null);
  assert.equal(match({ action: 'hotkey', keys: 'shift+s+win' }), null);
  assert.equal(match({ action: 'hotkey', keys: 'Control+C' }), 'copy');
  // The server rejects a key named twice, aliases included.
  assert.equal(match({ action: 'hotkey', keys: 'ctrl+control+c' }), null);
  assert.equal(match({ action: 'hotkey', keys: 'ctrl+ctrl+c' }), null);
  assert.equal(match({ action: 'mute' }), 'mute');
  assert.equal(match({ action: 'volume', target: 'unused' }), 'volume-slider');
  assert.equal(match({ action: 'lock', symbol: 'star' }), 'lock-pc');
  assert.equal(match({ action: 'text', text: 'hi' }), null);
  // Own keys for a rebound Discord shortcut keep the preset.
  assert.equal(match({ action: 'discord_mute', keys: 'ctrl+alt+m' }), 'discord-mute');
  assert.equal(match({ action: 'discord_deafen' }), 'discord-deafen');
  assert.equal(match({ action: 'discord_sound' }), 'discord-sound');
  assert.equal(match({ action: 'mic_mute' }), 'mic-mute');
});

test('match does not mutate', () => {
  const button = { action: 'hotkey', keys: ' Win + Shift + S ', label: 'My capture', symbol: 'star' };
  const before = { ...button };
  assert.equal(match(button), 'screenshot');
  assert.deepEqual(button, before);
});

test('apply', () => {
  const button = {};
  apply(button, 'calculator');
  assert.deepEqual(button, {
    action: 'launch', target: 'calc.exe', args: null, keys: null, text: null,
    stat: null, scene: null, filter: null, steps: null, repeat: null, hold: null, layout: null, symbol: 'calculator', label: 'Calculator',
  });

  const withImage = { image: 'image.png', symbol: null };
  apply(withImage, 'calculator');
  assert.equal(withImage.image, 'image.png');
  assert.equal(withImage.symbol, null);

  const withLabel = { label: 'Calc', symbol: 'star' };
  apply(withLabel, 'calculator');
  assert.equal(withLabel.label, 'Calc');
  assert.equal(withLabel.symbol, 'star');

  apply(button, 'screenshot', 'calculator');
  assert.equal(button.action, 'hotkey');
  assert.equal(button.keys, 'win+shift+s');
  assert.equal(button.target, null);
  assert.equal(button.label, 'Screenshot');
  assert.equal(button.symbol, 'screenshot');

  apply(button, 'play-pause', 'screenshot');
  assert.equal(button.action, 'play_pause');
  assert.equal(button.keys, null);
});

test('switching presets preserves a custom symbol', () => {
  const button = { symbol: 'star' };
  apply(button, 'calculator');
  apply(button, 'screenshot', 'calculator');
  assert.equal(button.symbol, 'star');
});

test('every preset round-trips through apply and match and has a description', () => {
  for (const { presets } of GROUPS) {
    for (const preset of presets) {
      const button = {};
      apply(button, preset.id);
      assert.equal(match(button), preset.id, `match for ${preset.id}`);
      assert.notEqual(describe(button), '', `description for ${preset.id}`);
    }
  }
});

test('describe', () => {
  assert.equal(describe({ action: 'launch', target: 'explorer.exe' }), 'Opens explorer.exe');
  assert.equal(describe({ action: 'hotkey', keys: 'win+shift+s' }), 'Presses Win+Shift+S');
  assert.equal(describe({ action: 'hotkey', keys: 'alt+f4' }), 'Presses Alt+F4');
  assert.equal(describe({ action: 'hotkey', keys: ' ctrl + c ' }), 'Presses Ctrl+C');
  assert.equal(describe({ action: 'play_pause' }), 'Plays or pauses media');
  assert.equal(describe({ action: 'next' }), 'Skips to the next track');
  assert.equal(describe({ action: 'previous' }), 'Goes to the previous track');
  assert.equal(describe({ action: 'mute' }), 'Mutes or unmutes the PC');
  assert.equal(describe({ action: 'volume_up' }), 'Turns the volume up');
  assert.equal(describe({ action: 'volume_down' }), 'Turns the volume down');
  assert.equal(describe({ action: 'volume' }), 'Shows a volume slider');
  assert.equal(describe({ action: 'lock' }), 'Locks the PC');
  assert.equal(describe({ action: 'player' }), 'Shows what the PC plays and controls it');
  assert.equal(describe({ action: 'discord_mute' }), 'Mutes or unmutes your microphone in Discord');
  assert.equal(describe({ action: 'discord_deafen' }), 'Deafens or undeafens you in Discord');
  assert.equal(describe({ action: 'mic_mute' }), 'Mutes or unmutes your microphone for every app');
  assert.equal(describe({ action: 'discord_sound' }), 'Mutes or unmutes Discord on the PC');
  assert.equal(describe({ action: 'text', text: 'hi' }), '');
  assert.equal(describe({ action: 'obs_source', target: 'Cam', scene: 'Game' }), 'Shows or hides Cam in Game');
  assert.equal(describe({ action: 'obs_filter', target: 'Cam', filter: 'Blur' }), 'Turns Blur on Cam on or off');
});

test('apply ignores an unknown preset ID', () => {
  const button = { action: 'hotkey', keys: 'ctrl+c', label: 'Copy' };
  assert.equal(apply(button, 'unknown', 'copy'), undefined);
  assert.deepEqual(button, { action: 'hotkey', keys: 'ctrl+c', label: 'Copy' });
});

test('describe omits empty action fields', () => {
  assert.equal(describe({ action: 'launch', target: null }), '');
  assert.equal(describe({ action: 'hotkey', keys: ' ' }), '');
});

test('match player layouts', () => {
  assert.equal(match({ action: 'player' }), 'player-compact');
  assert.equal(match({ action: 'player', layout: null }), 'player-compact');
  assert.equal(match({ action: 'player', layout: 'compact' }), 'player-compact');
  assert.equal(match({ action: 'player', layout: 'cover' }), 'player-cover');
  assert.equal(match({ action: 'player', layout: 'other' }), null);
});

test('apply clears layout when leaving player', () => {
  const button = {};
  apply(button, 'player-cover');
  assert.equal(button.layout, 'cover');
  apply(button, 'player-compact', 'player-cover');
  assert.equal(button.layout, null);
  apply(button, 'player-cover', 'player-compact');
  apply(button, 'mute', 'player-cover');
  assert.equal(button.action, 'mute');
  assert.equal(button.layout, null);
});

test('player presets round-trip and drop the fields a player rejects', () => {
  for (const [id, layout] of [['player-compact', null], ['player-cover', 'cover']]) {
    const button = { label: 'Music', image: 'cover.png', repeat: true, steps: [{ action: 'mute' }] };
    apply(button, id);
    assert.deepEqual(button, {
      label: 'Music', image: null, repeat: null, steps: null, action: 'player', target: null, args: null,
      keys: null, text: null, stat: null, scene: null, filter: null, hold: null, layout, symbol: 'music-double-note',
    });
    assert.equal(match(button), id);
    assert.equal(describe(button), 'Shows what the PC plays and controls it');
  }
});

test('tiles_cover_every_action', () => {
  const flat = tiles().flatMap(g => g.tiles);
  const actions = new Set(flat.map(t => t.action));
  for (const a of Object.keys(ACTION_NAMES)) assert.ok(actions.has(a), a);
  const keys = flat.map(t => t.key);
  for (const g of GROUPS) for (const p of g.presets) assert.ok(keys.includes(p.id), p.id);
  assert.equal(new Set(keys).size, keys.length);
  assert.equal(flat.find(t => t.key === 'action:stat').preset, null);
});

test('tiles_group_order', () => {
  assert.deepEqual(tiles().map(g => g.name),
    ['Open', 'Shortcut', 'Media', 'System', 'OBS', 'Discord', 'Live tiles', 'Player', 'Page', 'Custom']);
});

test('filter_tiles_empty_query_and_no_hit', () => {
  const g = tiles();
  assert.deepEqual(filterTiles(g, ''), g);
  assert.deepEqual(filterTiles(g, 'zzzz'), []);
  assert.deepEqual(filterTiles(g, ' OBS '), [g.find(x => x.name === 'OBS')]);
  assert.deepEqual(filterTiles(g, 'discord'), [g.find(x => x.name === 'Discord')]);
  const lock = filterTiles(g, 'lock').flatMap(x => x.tiles);
  assert.ok(lock.some(t => t.key === 'lock-pc'));
});

test('current_key_prefers_preset', () => {
  assert.equal(currentKey({ action: 'hotkey', keys: 'ctrl+c' }), 'copy');
  assert.equal(currentKey({ action: 'lock' }), 'lock-pc');
  assert.equal(currentKey({ action: 'stat', stat: 'cpu' }), 'action:stat');
  assert.equal(currentKey({ action: 'hotkey', keys: 'ctrl+alt+q' }), 'action:hotkey');
});

test('a recorded key press becomes keys text the PC understands', () => {
  const ev = (key, code, mods = {}) => Object.assign({ key, code, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false }, mods);
  assert.equal(comboOf(ev('M', 'KeyM', { ctrlKey: true, shiftKey: true })), 'ctrl+shift+m');
  assert.equal(comboOf(ev('z', 'KeyY', { ctrlKey: true })), 'ctrl+z'); // German layout: the key labelled Z
  assert.equal(comboOf(ev('!', 'Digit1', { shiftKey: true })), 'shift+1');
  assert.equal(comboOf(ev('@', 'KeyQ', { ctrlKey: true, altKey: true })), 'ctrl+alt+q'); // AltGr changed the character
  assert.equal(comboOf(ev('F13', 'F13')), 'f13');
  assert.equal(comboOf(ev('F4', 'F4', { altKey: true })), 'alt+f4');
  assert.equal(comboOf(ev('Escape', 'Escape', { ctrlKey: true, shiftKey: true })), 'ctrl+shift+esc');
  assert.equal(comboOf(ev(' ', 'Space', { ctrlKey: true })), 'ctrl+space');
  assert.equal(comboOf(ev('ArrowLeft', 'ArrowLeft', { metaKey: true })), 'win+left');
  assert.equal(comboOf(ev('Control', 'ControlLeft', { ctrlKey: true })), null);
  assert.equal(comboOf(ev('Shift', 'ShiftLeft', { shiftKey: true })), null);
  assert.equal(comboOf(ev(';', 'Semicolon')), '');
  assert.equal(comboOf(ev('1', 'Numpad1')), '');
  assert.equal(comboOf(ev('F25', 'F25')), '');
  assert.equal(comboOf(ev('Enter', 'NumpadEnter')), '');
  assert.equal(comboOf(ev('Enter', 'Enter', { ctrlKey: true })), 'ctrl+enter');
});

test('volume mixer preset sits in Media, matches, and apply clears the image', () => {
  const t = tiles().find(g => g.name === 'Media').tiles.find(x => x.name === 'Volume mixer');
  assert.equal(t.action, 'mixer');
  assert.equal(match({ action: 'mixer' }), 'mixer');
  assert.equal(describe({ action: 'mixer' }), 'Sets the volume of each app on the PC');
  const button = { image: 'x.png' };
  apply(button, 'mixer');
  assert.equal(button.action, 'mixer');
  assert.equal(button.image, null);
});
