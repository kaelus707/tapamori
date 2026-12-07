const test = require('node:test');
const assert = require('node:assert/strict');
const { defToDb, dbToDef, label, formatElapsed } = require('./obs-core.js');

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
