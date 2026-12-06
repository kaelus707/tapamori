// Free-grid arithmetic for the deck and the editor: plain ES5, no DOM, so node tests it as is.
// Cells are { row, col, w, h }, one-based, like /api/deck. place() mirrors place() in src/layout.rs.
var TapamoriGrid = (function () {
  'use strict';

  // Default size and minimum width/height per kind ('key', 'volume', 'player:compact', 'player:cover').
  var DEFAULTS = { volume: [0, 1], 'player:compact': [0, 2], 'player:cover': [0, 4] }; // width 0 = full
  var MINS = { volume: [2, 1], 'player:compact': [4, 2], 'player:cover': [4, 4] };
  var MAX_ROW = 100;

  function overlaps(a, b) {
    return a.row < b.row + b.h && b.row < a.row + a.h && a.col < b.col + b.w && b.col < a.col + a.w;
  }

  // Can cells[idx] (or a new key when idx < 0) sit at row/col with size w x h: on the page and clear of every other key?
  // A placed key starts in row 1 to MAX_ROW, as src/layout.rs requires; it may reach below.
  function fits(cells, idx, row, col, w, h, columns) {
    if (row < 1 || row > MAX_ROW || col < 1 || w < 1 || h < 1 || col + w - 1 > columns) return false;
    var c = { row: row, col: col, w: w, h: h };
    for (var i = 0; i < cells.length; i++) if (i !== idx && overlaps(c, cells[i])) return false;
    return true;
  }

  // The lowest occupied row (0 for none).
  function rows(cells) {
    var n = 0;
    for (var i = 0; i < cells.length; i++) n = Math.max(n, cells[i].row + cells[i].h - 1);
    return n;
  }

  // Forward-cursor placement of the cells in `todo` (indices into cells) around what is already in `taken`.
  function fill(cells, todo, taken, columns) {
    var row = 1, col = 1;
    todo.forEach(function (i) {
      var c = cells[i];
      for (;;) {
        if (col + c.w - 1 > columns) { row++; col = 1; continue; }
        c.row = row; c.col = col;
        if (!taken.some(function (t) { return overlaps(c, t); })) { taken.push(c); col += c.w; return; }
        col++;
      }
    });
  }


  // Default and minimum size of a kind on a page of `columns`: { w, h, minW, minH }.
  function bounds(kind, columns) {
    var d = DEFAULTS[kind] || [1, 1], m = MINS[kind] || [1, 1];
    return { w: d[0] || columns, h: d[1], minW: Math.min(m[0], columns), minH: m[1], maxH: kind === 'volume' ? 1 : 6 }; // a volume slider stays one row
  }

  // The file's size value for w x h: null for the kind's default, else "fullxH" (only when `full`, the user's choice) or "WxH".
  function sizeString(kind, columns, w, h, full) {
    var b = bounds(kind, columns);
    if (w === b.w && h === b.h) return null;
    return (full ? 'full' : w) + 'x' + h;
  }

  // The Size menu: the kind's default first, then the fixed sizes at or above its minimum that fit the page width.
  function sizeOptions(kind, columns) {
    var b = bounds(kind, columns), out = [], seen = {};
    [['Default', b.w, b.h], ['1x1', 1, 1], ['2x1', 2, 1], ['1x2', 1, 2], ['2x2', 2, 2], ['4x2', 4, 2], ['Full width', columns, b.h]].forEach(function (o) {
      var key = o[1] + 'x' + o[2];
      if (o[1] < b.minW || o[2] < b.minH || o[2] > b.maxH || o[1] > columns || seen[key]) return;
      seen[key] = true;
      out.push({ label: o[0] === 'Default' ? 'Default (' + (o[1] === columns ? 'full' : o[1]) + 'x' + o[2] + ')' : o[0], w: o[1], h: o[2], size: sizeString(kind, columns, o[1], o[2], o[0] === 'Full width') });
    });
    return out;
  }

  // The size nearest to dw x dh (not below the minimum) that cells[idx] can take at its row/col, or null.
  function fitSize(cells, idx, dw, dh, minW, minH, maxH, columns) {
    var c = cells[idx], best = null, bd = Infinity;
    for (var h = minH; h <= Math.min(Math.max(dh, minH), maxH); h++) {
      for (var w = minW; w <= Math.max(dw, minW); w++) {
        var d = Math.abs(dw - w) + Math.abs(dh - h);
        if (d < bd && fits(cells, idx, c.row, c.col, w, h, columns)) { bd = d; best = { w: w, h: h }; }
      }
    }
    return best;
  }

  // Pins every key to its current cell (buttons and cells in the same order). Sizes are left as they are.
  function pin(buttons, cells) {
    buttons.forEach(function (b, i) { b.row = cells[i].row; b.col = cells[i].col; });
  }

  function isPinned(buttons) {
    return buttons.some(function (b) { return b.row !== undefined && b.row !== null; });
  }

  // buttons: [{ kind, row?, col?, size? }] with size "WxH", "full" or "fullxH". null when a key cannot be placed.
  function place(columns, buttons) {
    var cells = [], pinned = [], todo = [];
    for (var i = 0; i < buttons.length; i++) {
      var b = buttons[i], d = DEFAULTS[b.kind] || [1, 1], m = MINS[b.kind] || [1, 1];
      var w = d[0] || columns, h = d[1];
      if (b.size) {
        var p = /^(full|\d+)(?:x(\d+))?$/.exec(b.size);
        if (!p || (p[2] === undefined && p[1] !== 'full')) return null;
        w = p[1] === 'full' ? columns : parseInt(p[1], 10);
        h = p[2] === undefined ? d[1] : parseInt(p[2], 10);
      }
      if (w < 1 || w > columns || h < 1 || h > 6 || w < Math.min(m[0], columns) || h < m[1] || (b.kind === 'volume' && h !== 1)) return null;
      var c = { row: 1, col: 1, w: w, h: h };
      if (b.row !== undefined && b.row !== null) {
        c.row = b.row; c.col = b.col;
        if (!fits(pinned, -1, c.row, c.col, w, h, columns)) return null;
        pinned.push(c);
      } else todo.push(i);
      cells.push(c);
    }
    fill(cells, todo, pinned, columns);
    return cells;
  }

  // Narrow screens: the same keys in reading order (row, then col), no gaps, widths capped at narrowCols.
  // Returns new cells in the input order.
  function flow(cells, narrowCols) {
    var out = cells.map(function (c) { return { row: c.row, col: c.col, w: Math.min(c.w, narrowCols), h: c.h }; });
    var order = out.map(function (c, i) { return i; }).sort(function (a, b) {
      return cells[a].row - cells[b].row || cells[a].col - cells[b].col || a - b;
    });
    fill(out, order, [], narrowCols);
    return out;
  }

  return { place: place, fits: fits, flow: flow, rows: rows, bounds: bounds, sizeString: sizeString, sizeOptions: sizeOptions, fitSize: fitSize, pin: pin, isPinned: isPinned };
}());

if (typeof module !== 'undefined') module.exports = TapamoriGrid;
