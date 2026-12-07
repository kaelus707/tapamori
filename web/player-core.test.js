const test = require('node:test');
const assert = require('node:assert/strict');
const { fmt, remaining, extrapolate, seekTarget, nextRepeat, valueText, keySeek, need, shape } = require('./player-core.js');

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

// Grid sizes as layout() passes them: an iPad deck has 12 px gaps, a phone (< 500 px) stacks.
test('cover_roomy_when_alone_landscape', () => {
  // 1180x820 with the cover alone: a smaller square leaves the text column the room for big type and controls.
  assert.deepEqual(shape(true, false, 1156, 796), { col: false, roomy: true, top: false, side: 652, body: 448 });
  // A taller card keeps the square at full height while the column still has the room.
  assert.deepEqual(shape(true, false, 1156, 500), { col: false, roomy: true, top: false, side: 468, body: 632 });
});

test('cover: portrait alone goes roomy on top, short or phone cards stay normal', () => {
  assert.deepEqual(shape(true, false, 796, 1156), { col: false, roomy: true, top: true, side: 764, body: 764 });
  // Shorter than the roomy controls need: cover left at full height, normal sizes.
  assert.deepEqual(shape(true, false, 1156, 300), { col: false, roomy: false, top: false, side: 268, body: 832 });
  const phone = shape(true, true, 366, need(true, true, 366));
  assert.equal(phone.roomy, false);
  assert.equal(phone.top, true);
});

test('compact: one column when tall, roomy when it has the height, never on a phone', () => {
  assert.deepEqual(shape(false, false, 1156, 204), { col: false, roomy: false });
  assert.deepEqual(shape(false, false, 1156, 300), { col: false, roomy: true });
  assert.deepEqual(shape(false, false, 1156, 400), { col: true, roomy: true });
  assert.deepEqual(shape(false, true, 366, 600), { col: true, roomy: false });
});

test('need: the smallest heights app.css draws', () => {
  assert.equal(need(false, false, 1156), 196);
  assert.equal(need(false, true, 366), 244);
  assert.equal(need(true, false, 1156), 268);
  assert.equal(need(true, true, 366), 24 + 205 + 12 + 220);
});

test('small cover cards: 2x3 keeps the cover on top, a short 3x2 puts it beside the text', () => {
  // 2x3 on a landscape iPad (220 px columns, 12 px gaps): 452 x 600, the cover on top.
  const tall = shape(true, true, 452, 600);
  assert.equal(tall.top, true);
  assert.ok(tall.side >= 160);
  // 3x2 on a portrait iPad (148 px columns): 468 wide. Its rows need not grow for a cover on top.
  assert.equal(need(true, true, 468), 24 + 220);
  const wide = shape(true, true, 468, need(true, true, 468));
  assert.deepEqual(wide, { col: true, roomy: false, top: false, side: 136, body: 284 });
  // 3x2 on an iPad mini (744 px portrait): 427 wide, still beside the text.
  assert.equal(need(true, true, 427), 24 + 220);
  assert.equal(shape(true, true, 427, 244).top, false);
  // A phone-wide card still stacks the cover on top.
  assert.equal(need(true, true, 366), 24 + 205 + 12 + 220);
  assert.equal(shape(true, true, 366, need(true, true, 366)).narrow, undefined);
  // A 3x2 Compact on a 5-column phone (about 190 px): play above previous and next as well.
  assert.equal(need(false, true, 190), 24 + 220 + 48);
  assert.equal(shape(false, true, 190, 292).narrow, 1);
  assert.equal(shape(false, true, 366, 244).narrow, undefined);
  // 3x2 on a 6-column portrait iPad (392 px, narrower than the page): three controls beside the cover, rows stay.
  assert.equal(need(true, true, 392, true), 24 + 220);
  assert.deepEqual(shape(true, true, 392, 244, true), { col: true, roomy: false, top: false, side: 160, body: 184 });
  // 2x3 on a 6-column 320 px phone (96 px): previous and next each on a row of their own.
  assert.equal(need(true, true, 96, true), 24 + 43 + 12 + 220 + 96);
  assert.equal(shape(true, true, 96, need(true, true, 96, true), true).narrow, 2);
  // 2x3 on a 5-column phone (145 px): play above previous and next, one row more.
  assert.equal(need(true, true, 145), 24 + 73 + 12 + 220 + 48);
  const slim = shape(true, true, 145, need(true, true, 145));
  assert.deepEqual([slim.top, slim.narrow, slim.side], [true, 1, 73]);
  // 3x2 on a landscape iPad: wide enough not to stack; cover left, a column for five controls.
  const land = shape(true, false, 684, 2 * 180 + 12);
  assert.equal(land.top, false);
  assert.ok(land.body >= 328);
});

test('fit scales a player of any size instead of growing rows', () => {
  const fit = require('./player-core.js').fit;
  // A card with room keeps scale 1 and its own size.
  assert.deepEqual(fit(true, 1000, 600, false), { s: 1, w: 1000, h: 600, stack: false });
  assert.equal(fit(true, 145, 379, true).s, 1); // a 2x3 Cover on a phone still fits as it is
  // Smaller cards scale down until the layout fits; the layout keeps the card's shape.
  for (const cover of [true, false]) {
    for (const [w, h] of [[62, 62], [140, 64], [358, 152], [96, 300], [300, 96], [1100, 90], [220, 220]]) {
      for (const part of [true, false]) {
        const f = fit(cover, w, h, part);
        assert.ok(f.s > 0 && f.s < 1, `${cover} ${w}x${h} scales down`);
        assert.ok(f.h >= need(cover, f.stack, f.w, part) || f.s === 0.1, `${cover} ${w}x${h} fits`);
        assert.ok(Math.abs(f.w * f.s - w) < 1e-6 && Math.abs(f.h * f.s - h) < 1e-6, 'same shape as the card');
        assert.equal(f.stack, f.w < 500);
      }
    }
  }
});

test('cover_has_room_for_volume', () => {
  // 4 rows of 96 px keys (12 px gaps) on an iPad width still hold the Cover card with its volume line.
  assert.ok(need(true, false, 1024) <= 4 * 96 + 3 * 12);
});
