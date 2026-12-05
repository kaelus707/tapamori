const test = require('node:test');
const assert = require('node:assert/strict');
const { fmt, remaining, extrapolate, seekTarget, nextRepeat, valueText, keySeek } = require('./player-core.js');

test('fmt', () => {
  assert.equal(fmt(0), '0:00');
  assert.equal(fmt(59999), '0:59');
  assert.equal(fmt(185000), '3:05');
  assert.equal(fmt(3723000), '1:02:03');
  assert.equal(fmt(null), '');
  assert.equal(fmt(undefined), '');
  assert.equal(fmt(-1), '');
});

test('remaining', () => {
  assert.equal(remaining(42000, 215000), '-2:53');
  assert.equal(remaining(300000, 215000), '-0:00');
  assert.equal(remaining(1000, null), '');
});

test('extrapolate stops at duration', () => {
  assert.equal(extrapolate(1000, 5000, 7500, true, 60000), 3500);
  assert.equal(extrapolate(1000, 5000, 7500, false, 60000), 1000);
  assert.equal(extrapolate(59000, 0, 10000, true, 60000), 60000);
  assert.equal(extrapolate(1000, 5000, 4000, true, 60000), 1000); // a clock step back never rewinds
  assert.equal(extrapolate(1000, 0, 2000, true, null), 3000); // no duration: no cap
});

test('seekTarget clamps to duration', () => {
  assert.equal(seekTarget(0.5, 200000), 100000);
  assert.equal(seekTarget(1.4, 200000), 200000);
  assert.equal(seekTarget(-0.2, 200000), 0);
  assert.equal(seekTarget(0.3333, 1000), 333);
});

test('nextRepeat cycles off, list, track', () => {
  assert.equal(nextRepeat('off'), 'list');
  assert.equal(nextRepeat('list'), 'track');
  assert.equal(nextRepeat('track'), 'off');
});

test('valueText', () => {
  assert.equal(valueText(83000, 215000), '1:23 of 3:35');
  assert.equal(valueText(83000, null), '1:23');
});

test('keySeek: arrows step 5 s, Home to the start, End to 1 s before the end', () => {
  assert.equal(keySeek('ArrowRight', 10200, 200000), 15200);
  assert.equal(keySeek('ArrowUp', 10200.4, 200000), 15200);
  assert.equal(keySeek('ArrowLeft', 3000, 200000), 0);
  assert.equal(keySeek('ArrowDown', 10000, 200000), 5000);
  assert.equal(keySeek('ArrowRight', 198000, 200000), 200000);
  assert.equal(keySeek('Home', 90000, 200000), 0);
  assert.equal(keySeek('End', 90000, 200000), 199000);
  assert.equal(keySeek('End', 0, 500), 0);
  assert.equal(keySeek('Enter', 90000, 200000), null);
  assert.equal(keySeek('a', 90000, 200000), null);
});
