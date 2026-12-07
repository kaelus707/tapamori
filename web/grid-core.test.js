'use strict';
const test = require('node:test');
const assert = require('node:assert');
const G = require('./grid-core.js');
const fixtures = require('./layout-fixtures.json');

test('fixtures_match_rust', () => {
  for (const f of fixtures) {
    const cells = G.place(f.columns, f.buttons).map((c) => [c.row, c.col, c.w, c.h]);
    assert.deepStrictEqual(cells, f.cells, f.name);
  }
});

test('place_rejects_overlap_and_small_sizes', () => {
  assert.strictEqual(G.place(5, [{ kind: 'key', row: 1, col: 1 }, { kind: 'key', row: 1, col: 1 }]), null);
  assert.strictEqual(G.place(5, [{ kind: 'player:compact', size: '2x2' }]), null);
});

test('fits_rejects_overlap_and_edge', () => {
  const cells = [{ row: 1, col: 1, w: 2, h: 2 }, { row: 1, col: 3, w: 1, h: 1 }];
  assert.ok(G.fits(cells, 0, 1, 1, 2, 2, 5), 'its own cell is free for itself');
  assert.ok(G.fits(cells, 1, 1, 4, 2, 1, 5));
  assert.ok(!G.fits(cells, 1, 2, 2, 1, 1, 5), 'overlap');
  assert.ok(!G.fits(cells, 1, 1, 5, 2, 1, 5), 'past the right edge');
  assert.ok(!G.fits(cells, 1, 0, 3, 1, 1, 5), 'above the page');
  assert.ok(G.fits(cells, -1, 3, 1, 1, 1, 5), 'a new key');
});

test('flow_keeps_order_and_widths', () => {
  const cells = [
    { row: 2, col: 1, w: 5, h: 1 }, // full width, listed first but lower
    { row: 1, col: 4, w: 1, h: 1 },
    { row: 1, col: 1, w: 2, h: 1 },
    { row: 1, col: 2, w: 1, h: 1 },
  ];
  const out = G.flow(cells, 3).map((c) => [c.row, c.col, c.w, c.h]);
  // reading order: (1,1) 2 wide, (1,2) 1, (1,4) 1 wraps, then the full key capped to 3 on its own row
  assert.deepStrictEqual(out, [[3, 1, 3, 1], [2, 1, 1, 1], [1, 1, 2, 1], [1, 3, 1, 1]]);
  assert.strictEqual(cells[0].w, 5, 'input untouched');
});

test('rows_counts_tall_keys', () => {
  assert.strictEqual(G.rows([]), 0);
  assert.strictEqual(G.rows([{ row: 1, col: 1, w: 1, h: 1 }, { row: 2, col: 1, w: 2, h: 4 }]), 5);
});

test('size_menu_filters_by_minimum', () => {
  const sizes = (kind, cols) => G.sizeOptions(kind, cols).map((o) => o.label);
  assert.deepStrictEqual(sizes('key', 5), ['Default (1x1)', '2x1', '1x2', '2x2', '4x2', 'Full width']);
  assert.deepStrictEqual(sizes('volume', 5), ['Default (fullx1)', '2x1']); // a volume slider stays one row
  assert.deepStrictEqual(sizes('player:cover', 5), ['Default (fullx4)', '3x2', '2x3', '4x2', '4x4']);
  assert.deepStrictEqual(sizes('player:cover', 3), ['Default (fullx4)', '3x2', '2x3']);
  assert.deepStrictEqual(sizes('player:compact', 5), ['Default (fullx2)', '3x2', '4x2']);
  assert.deepStrictEqual(sizes('key', 2), ['Default (1x1)', '2x1', '1x2', '2x2']);
  assert.strictEqual(G.sizeOptions('key', 5)[0].size, null);
  assert.strictEqual(G.sizeOptions('key', 5)[5].size, 'fullx1');
  assert.strictEqual(G.sizeString('volume', 5, 5, 1), null);
  assert.strictEqual(G.sizeString('volume', 5, 3, 1), '3x1');
});

test('fit_size_stops_at_neighbours_and_minimum', () => {
  const cells = [{ row: 1, col: 1, w: 1, h: 1 }, { row: 1, col: 3, w: 1, h: 1 }];
  assert.deepStrictEqual(G.fitSize(cells, 0, 4, 1, 1, 1, 6, 5), { w: 2, h: 1 });
  assert.deepStrictEqual(G.fitSize(cells, 0, 4, 3, 1, 1, 6, 5), { w: 2, h: 3 });
  assert.deepStrictEqual(G.fitSize(cells, 0, 0, 0, 1, 1, 6, 5), { w: 1, h: 1 });
  assert.strictEqual(G.fitSize([{ row: 1, col: 1, w: 4, h: 2 }, { row: 1, col: 3, w: 1, h: 1 }], 0, 4, 2, 4, 2, 6, 5), null);
});

test('pin_page_writes_every_cell', () => {
  const buttons = [{ kind: 'key' }, { kind: 'key', size: '2x1' }, { kind: 'key' }];
  assert.strictEqual(G.isPinned(buttons), false);
  const cells = G.place(3, buttons);
  G.pin(buttons, cells);
  assert.strictEqual(G.isPinned(buttons), true);
  assert.deepStrictEqual(buttons.map((b) => [b.row, b.col]), [[1, 1], [1, 2], [2, 1]]);
  assert.deepStrictEqual(G.place(3, buttons).map((c) => [c.row, c.col, c.w, c.h]), cells.map((c) => [c.row, c.col, c.w, c.h]));
});

test('volume_height_is_fixed_at_one_like_rust', () => {
  assert.strictEqual(G.bounds('volume', 5).maxH, 1);
  assert.strictEqual(G.place(5, [{ kind: 'volume', size: '2x2' }]), null);
  assert.strictEqual(G.place(5, [{ kind: 'volume', size: 'fullx2' }]), null);
  assert.deepStrictEqual(G.place(5, [{ kind: 'volume', size: '3x1' }])[0], { row: 1, col: 1, w: 3, h: 1 });
  const b = G.bounds('volume', 5);
  // the handle may not make it taller, whatever the pointer asks for
  assert.deepStrictEqual(G.fitSize([{ row: 1, col: 1, w: 2, h: 1 }], 0, 5, 4, b.minW, b.minH, b.maxH, 5), { w: 5, h: 1 });
});

test('player_minimums_match_rust', () => {
  assert.deepStrictEqual([G.bounds('player:compact', 5).minW, G.bounds('player:compact', 5).minH], [3, 2]);
  assert.ok(G.place(5, [{ kind: 'player:compact', size: '3x2' }]));
  assert.strictEqual(G.place(5, [{ kind: 'player:compact', size: '3x1' }]), null);
  // Cover: at least 3x2 or 2x3, never 2x2.
  assert.deepStrictEqual([G.bounds('player:cover', 5).minW, G.bounds('player:cover', 5).minH], [2, 2]);
  assert.deepStrictEqual(G.bounds('player:cover', 5).least, [{ w: 3, h: 2 }, { w: 2, h: 3 }]);
  assert.ok(G.place(5, [{ kind: 'player:cover', size: '3x2' }]));
  assert.ok(G.place(5, [{ kind: 'player:cover', size: '2x3' }]));
  assert.ok(G.place(5, [{ kind: 'player:cover', size: 'fullx2' }]));
  assert.strictEqual(G.place(5, [{ kind: 'player:cover', size: '2x2' }]), null);
  assert.strictEqual(G.place(5, [{ kind: 'player:cover', size: '1x6' }]), null);
  assert.strictEqual(G.place(5, [{ kind: 'player:cover', size: '5x1' }]), null);
  // the resize handle never offers 2x2 for a cover (null: the drag keeps its last size); asking for 3x2 gives it
  const b = G.bounds('player:cover', 5);
  assert.strictEqual(G.fitSize([{ row: 1, col: 1, w: 2, h: 3 }], 0, 2, 2, b.minW, b.minH, b.maxH, 5, 'player:cover'), null);
  assert.deepStrictEqual(G.fitSize([{ row: 1, col: 1, w: 2, h: 3 }], 0, 3, 2, b.minW, b.minH, b.maxH, 5, 'player:cover'), { w: 3, h: 2 });
});

test('narrow_pages_keep_the_cover_minimum_that_fits', () => {
  // 2 columns: 3x2 does not fit, so only 2x3 counts (no 2x2, no fullx2); 1 column: 1x3. As in src/layout.rs.
  assert.deepStrictEqual(G.bounds('player:cover', 2).least, [{ w: 2, h: 3 }]);
  assert.ok(G.place(2, [{ kind: 'player:cover', size: '2x3' }]));
  assert.ok(G.place(2, [{ kind: 'player:cover' }]));
  assert.strictEqual(G.place(2, [{ kind: 'player:cover', size: '2x2' }]), null);
  assert.strictEqual(G.place(2, [{ kind: 'player:cover', size: 'fullx2' }]), null);
  assert.ok(G.place(1, [{ kind: 'player:cover', size: '1x3' }]));
  assert.strictEqual(G.place(1, [{ kind: 'player:cover', size: '1x2' }]), null);
  assert.deepStrictEqual(G.sizeOptions('player:cover', 2).map((o) => o.label), ['Default (fullx4)', '2x3']);
  assert.deepStrictEqual(G.sizeOptions('player:cover', 1).map((o) => o.label), ['Default (fullx4)', '1x3']);
  const b = G.bounds('player:cover', 2);
  assert.deepStrictEqual(G.fitSize([{ row: 1, col: 1, w: 2, h: 3 }], 0, 2, 2, b.minW, b.minH, b.maxH, 2, 'player:cover'), { w: 2, h: 3 });
  // the old limits stay where the shapes fit: volume 1x1 on 1 column, Compact 3x2 on 3
  assert.ok(G.place(1, [{ kind: 'volume', size: '1x1' }]));
  assert.ok(G.place(3, [{ kind: 'player:compact', size: '3x2' }]));
});

test('full_is_written_only_when_chosen', () => {
  assert.strictEqual(G.sizeString('key', 4, 4, 2, false), '4x2');
  assert.strictEqual(G.sizeString('key', 4, 4, 2, true), 'fullx2');
});

test('kind_change_that_breaks_a_pinned_page_is_detected_by_place', () => {
  // A compact player (4x2 at row 1) with a key below it: switching it to cover (default fullx4) no longer fits.
  const page = (kind, size) => [{ kind, row: 1, col: 1, size }, { kind: 'key', row: 3, col: 1 }];
  assert.ok(G.place(5, page('player:compact')));
  assert.strictEqual(G.place(5, page('player:cover')), null);
  // a 1x2 key turned into a volume key is refused too, until its size is reset
  assert.strictEqual(G.place(5, [{ kind: 'volume', size: '1x2' }]), null);
  assert.ok(G.place(5, [{ kind: 'volume' }]));
});

test('rows_stop_at_100_as_in_rust', () => {
  // The preview's spare row below a key at row 100 is no drop target: row 101 would be refused on save.
  const cells = [{ row: 100, col: 1, w: 1, h: 1 }];
  assert.ok(G.fits(cells, -1, 100, 2, 1, 1, 5), 'row 100 is fine');
  assert.ok(!G.fits(cells, -1, 101, 1, 1, 1, 5), 'row 101 is not');
  assert.ok(!G.fits(cells, 0, 101, 1, 1, 1, 5), 'nor is moving the key down');
  assert.ok(G.fits(cells, -1, 100, 2, 2, 3, 5), 'a tall key may start at row 100 and reach below, as src/layout.rs allows');
  assert.strictEqual(G.fitSize(cells, 0, 1, 2, 1, 1, 6, 5).h, 2, 'resizing a key at row 100 down still works');
  assert.strictEqual(G.fitSize([{ row: 101, col: 1, w: 1, h: 1 }], 0, 2, 1, 1, 1, 6, 5), null, 'a key flowing past row 100 cannot be pinned by resizing');
  assert.strictEqual(G.place(5, [{ kind: 'key', row: 101, col: 1 }]), null);
});

test('pinning_a_page_past_row_100_is_refused', () => {
  // 500 keys flow to row 100, the next one to row 101: the editor checks the whole pinned page before it pins.
  const buttons = [];
  for (let i = 0; i < 501; i++) buttons.push({ kind: 'key' });
  const cells = G.place(5, buttons);
  assert.deepStrictEqual(cells[500], { row: 101, col: 1, w: 1, h: 1 }, 'flowing past row 100 is allowed');
  const pinned = buttons.map((b) => Object.assign({}, b));
  G.pin(pinned, cells);
  assert.strictEqual(G.place(5, pinned), null);
  G.pin(pinned.slice(0, 500), cells);
  assert.ok(G.place(5, pinned.slice(0, 500)), 'the first 500 pin fine');
});
