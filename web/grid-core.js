// Free-grid arithmetic for the deck and the editor: plain ES5, no DOM, so node tests it as is.
// Cells are { row, col, w, h }, one-based, like /api/deck. place() mirrors place() in src/layout.rs.
var TapamoriGrid = (function () {
  'use strict';

  // Default size and smallest sizes per kind ('key', 'volume', 'player:compact', 'player:cover'). A kind may have
  // several smallest shapes: a size is allowed when it reaches one of them. A player takes any size: its content scales
  // to the card on the deck. Mirrors src/layout.rs.
  var DEFAULTS = { volume: [0, 1], 'player:compact': [0, 2], 'player:cover': [0, 4] }; // width 0 = full
  var MINS = { volume: [[2, 1]] };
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


  // The kind's smallest shapes on a page of `columns`: those that fit its width; if none does, the narrowest at the page's
  // width (a Cover on 2 columns is at least 2x3, on 1 column 1x3). Mirrors kind_mins in src/layout.rs.
  function mins(kind, columns) {
    var ms = MINS[kind] || [[1, 1]], fit = ms.filter(function (m) { return m[0] <= columns; });
    if (fit.length) return fit;
    var least = Math.min.apply(null, ms.map(function (m) { return m[0]; }));
    return ms.filter(function (m) { return m[0] === least; }).map(function (m) { return [columns, m[1]]; });
  }

  // Is w x h at least one of the kind's smallest shapes on this page?
  function allowed(kind, columns, w, h) {
    return mins(kind, columns).some(function (m) { return w >= m[0] && h >= m[1]; });
  }

  // Default and minimum size of a kind on a page of `columns`: { w, h, minW, minH, maxH, least }. minW and minH are the
  // lowest width and height any allowed size has (allowed() decides the pair); least lists the smallest shapes as { w, h }.
  function bounds(kind, columns) {
    var d = DEFAULTS[kind] || [1, 1], ms = mins(kind, columns);
    var ws = ms.map(function (m) { return m[0]; }), hs = ms.map(function (m) { return m[1]; });
    return { w: d[0] || columns, h: d[1], minW: Math.min.apply(null, ws), minH: Math.min.apply(null, hs), maxH: kind === 'volume' ? 1 : 6, // a volume slider stays one row
      least: ms.map(function (m) { return { w: m[0], h: m[1] }; }) };
  }

  // The file's size value for w x h: null for the kind's default, else "fullxH" (only when `full`, the user's choice) or "WxH".
  function sizeString(kind, columns, w, h, full) {
    var b = bounds(kind, columns);
    if (w === b.w && h === b.h) return null;
    return (full ? 'full' : w) + 'x' + h;
  }

  // The Size menu: the kind's default first, then the fixed sizes allowed for it that fit the page width.
  // A player lists its own sizes (small to large) instead of the key sizes.
  function sizeOptions(kind, columns) {
    var b = bounds(kind, columns), out = [], seen = {};
    var player = kind.indexOf('player') === 0;
    var fixed = player ? [['1x1', 1, 1], ['2x1', 2, 1], ['2x2', 2, 2], ['3x2', 3, 2], ['2x3', 2, 3], ['4x2', 4, 2], ['4x4', 4, 4]] : [['1x1', 1, 1], ['2x1', 2, 1], ['1x2', 1, 2], ['2x2', 2, 2], ['4x2', 4, 2]];
    [['Default', b.w, b.h]].concat(fixed, [['Full width', columns, b.h]]).forEach(function (o) {
      var key = o[1] + 'x' + o[2];
      if (!allowed(kind, columns, o[1], o[2]) || o[2] > b.maxH || o[1] > columns || seen[key]) return;
      seen[key] = true;
      out.push({ label: o[0] === 'Default' ? 'Default (' + (o[1] === columns ? 'full' : o[1]) + 'x' + o[2] + ')' : o[0], w: o[1], h: o[2], size: sizeString(kind, columns, o[1], o[2], o[0] === 'Full width') });
    });
    return out;
  }

  // The size nearest to dw x dh (not below the minimum) that cells[idx] can take at its row/col, or null.
  // kind (optional): only sizes allowed() for it.
  function fitSize(cells, idx, dw, dh, minW, minH, maxH, columns, kind) {
    var c = cells[idx], best = null, bd = Infinity;
    for (var h = minH; h <= Math.min(Math.max(dh, minH), maxH); h++) {
      for (var w = minW; w <= Math.max(dw, minW); w++) {
        if (kind && !allowed(kind, columns, w, h)) continue;
        var d = Math.abs(dw - w) + Math.abs(dh - h);
        // a tie keeps the size it has
        if ((d < bd || (d === bd && w === c.w && h === c.h)) && fits(cells, idx, c.row, c.col, w, h, columns)) { bd = d; best = { w: w, h: h }; }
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
      var b = buttons[i], d = DEFAULTS[b.kind] || [1, 1];
      var w = d[0] || columns, h = d[1];
      if (b.size) {
        var p = /^(full|\d+)(?:x(\d+))?$/.exec(b.size);
        if (!p || (p[2] === undefined && p[1] !== 'full')) return null;
        w = p[1] === 'full' ? columns : parseInt(p[1], 10);
        h = p[2] === undefined ? d[1] : parseInt(p[2], 10);
      }
      if (w < 1 || w > columns || h < 1 || h > 6 || !allowed(b.kind, columns, w, h) || (b.kind === 'volume' && h !== 1)) return null;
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

  // Several keys at once (the editor's multi-selection).
  // The box around the cells: { row, col, w, h }.
  function box(cells) {
    var top = Infinity, left = Infinity, bottom = 0, right = 0;
    cells.forEach(function (c) {
      top = Math.min(top, c.row); left = Math.min(left, c.col);
      bottom = Math.max(bottom, c.row + c.h - 1); right = Math.max(right, c.col + c.w - 1);
    });
    return { row: top, col: left, w: right - left + 1, h: bottom - top + 1 };
  }

  // Indices of the cells that touch the rectangle between cells r1/c1 and r2/c2 (any two opposite corners).
  function within(cells, r1, c1, r2, c2) {
    var rect = { row: Math.min(r1, r2), col: Math.min(c1, c2), h: Math.abs(r2 - r1) + 1, w: Math.abs(c2 - c1) + 1 }, out = [];
    for (var i = 0; i < cells.length; i++) if (overlaps(rect, cells[i])) out.push(i);
    return out;
  }

  // Can every cell in idxs move by dr rows and dc columns: on the page and clear of the cells outside the group?
  function groupFits(cells, idxs, dr, dc, columns) {
    var rest = cells.filter(function (c, i) { return idxs.indexOf(i) < 0; });
    return idxs.every(function (i) { var c = cells[i]; return fits(rest, -1, c.row + dr, c.col + dc, c.w, c.h, columns); });
  }

  // The first row/col, in reading order, where `shapes` (a layout whose box starts at 1/1) fits beside `cells`, or null.
  function groupSpot(cells, shapes, columns) {
    var w = box(shapes).w;
    for (var row = 1; row <= MAX_ROW; row++) {
      for (var col = 1; col + w - 1 <= columns; col++) {
        var all = shapes.every(function (s) { return fits(cells, -1, s.row + row - 1, s.col + col - 1, s.w, s.h, columns); });
        if (all) return { row: row, col: col };
      }
    }
    return null;
  }

  return { place: place, fits: fits, flow: flow, box: box, within: within, groupFits: groupFits, groupSpot: groupSpot, rows: rows, bounds: bounds, allowed: allowed, sizeString: sizeString, sizeOptions: sizeOptions, fitSize: fitSize, pin: pin, isPinned: isPinned };
}());

if (typeof module !== 'undefined') module.exports = TapamoriGrid;
