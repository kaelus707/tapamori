const test = require('node:test');
const assert = require('node:assert/strict');
const { defToDb, dbToDef, label, formatElapsed, slideKey } = require('./obs-core.js');

test('slideKey keeps each volume target apart', () => {
  const windows = slideKey({ id: 1 }, undefined);
  const mic = slideKey({ id: 2, obs: 'Mic' }, undefined);
  assert.equal(slideKey({ id: 3 }, undefined), windows, 'two Windows sliders set one volume');
  assert.equal(slideKey({ id: 4, obs: 'Mic' }, undefined), mic, 'two faders of one input coalesce');
  assert.notEqual(mic, windows);
  assert.notEqual(slideKey({ id: 2, obs: 'Desktop' }, undefined), mic);
  assert.notEqual(slideKey({ id: 5, app: true }, 'spotify'), slideKey({ id: 5, app: true }, 'chrome'));
  assert.notEqual(slideKey({ id: 5, app: true }, 'spotify'), windows);
  assert.equal(slideKey({ mixer: '00ff00ff00ff00ff' }), 'mix:00ff00ff00ff00ff');
  assert.equal(slideKey({ id: 6, mixer: 'windows' }), windows, "the mixer's Windows row sets the one Windows volume");
});

test('formatElapsed gives m:ss, and h:mm:ss from one hour', () => {
  assert.equal(formatElapsed(5000), '0:05');
  assert.equal(formatElapsed(754000), '12:34');
  assert.equal(formatElapsed(3723000), '1:02:03');
  assert.equal(formatElapsed(0), '0:00');
  assert.equal(formatElapsed(59999), '0:59');
});

test("the fader follows OBS's log curve", () => {
  assert.equal(dbToDef(0), 1);
  assert.equal(dbToDef(3), 1);
  assert.equal(dbToDef(-96), 0);
  assert.equal(dbToDef(-Infinity), 0);
  assert.equal(defToDb(1), 0);
  assert.equal(defToDb(0), -Infinity);
  // -(102) * 17^(-0.5) + 6
  assert.ok(Math.abs(defToDb(0.5) - -18.739) < 0.01, String(defToDb(0.5)));
  assert.ok(Math.abs(dbToDef(defToDb(0.3)) - 0.3) < 1e-9);
});

test('label reads like OBS', () => {
  assert.equal(label(-8.43), '-8.4 dB');
  assert.equal(label(0), '0.0 dB');
  assert.equal(label(-Infinity), '-inf dB');
  assert.equal(label(-100), '-inf dB');
  assert.equal(label(-99.9), '-99.9 dB');
});
