// Media player arithmetic for the deck: plain ES5, no DOM, so node tests it as is.
var TapamoriPlayer = (function () {
  'use strict';

  function pad(n) { return n < 10 ? '0' + n : String(n); }

  // ms -> "3:05" or "1:02:03"; anything but a number >= 0 is "".
  function fmt(ms) {
    if (typeof ms !== 'number' || !isFinite(ms) || ms < 0) return '';
    var s = Math.floor(ms / 1000), h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60;
    s %= 60;
    return h ? h + ':' + pad(m) + ':' + pad(s) : m + ':' + pad(s);
  }

  function remaining(pos, dur) {
    return typeof dur === 'number' && dur > 0 ? '-' + fmt(Math.max(0, dur - pos)) : '';
  }

  // The position now, from one measured at receivedAt (both on this device's clock); never past the duration.
  function extrapolate(pos, receivedAt, now, playing, dur) {
    var p = pos + (playing ? Math.max(0, now - receivedAt) : 0);
    return typeof dur === 'number' && dur > 0 ? Math.min(p, dur) : p;
  }

  function seekTarget(fraction, dur) {
    return Math.round(Math.max(0, Math.min(1, fraction)) * dur);
  }

  function nextRepeat(r) {
    return r === 'off' ? 'list' : r === 'list' ? 'track' : 'off';
  }

  function valueText(pos, dur) {
    return typeof dur === 'number' && dur > 0 ? fmt(pos) + ' of ' + fmt(dur) : fmt(pos);
  }

  // A key on the progress bar: arrows step 5 s, Home seeks to the start, End to 1 s before the end; other keys null.
  function keySeek(key, pos, dur) {
    var step = { ArrowRight: 5000, ArrowUp: 5000, ArrowLeft: -5000, ArrowDown: -5000 }[key];
    var t = key === 'Home' ? 0 : key === 'End' ? dur - 1000 : step ? Math.round(pos) + step : null;
    return t === null ? null : Math.max(0, Math.min(dur, t));
  }

  // Player heights in px, as app.css draws them: padding 16 (12 stacked), title + artist 48 (+16 album), progress 44 inline or
  // 48 with the times under the bar, controls 64, volume 44 (Cover has one too), and the margins between them. Roomy (pl-roomy) scales them up:
  // title + artist 68 (+20 album), progress 52 under the bar, controls 88 (the play button), volume 44 + 16, wider margins.
  var SIDE_MIN = 336, ROOMY_W = 448, ROOMY_INFO = 324; // narrowest text column for five controls in a row, normal and roomy
  var STACK_FIVE = 284, BESIDE_MIN = 80; // a stacked card's column for five controls; the smallest cover beside it
  // A stacked column narrower than previous, play and next in a row (46 + 4, 64 + 20, 46 + 4) puts play above the other
  // two (pl-narrow), which shrink to 44 px side by side: a row of 44 px and a 4 px gap more; under 88 px, two rows.
  var STACK_THREE = 184, STACK_TWO = 88, NARROW_ROW = 48;
  function narrowRows(iw) { return iw < STACK_TWO ? 2 : iw < STACK_THREE ? 1 : 0; }

  // The smallest card height that fits; w and h are the card's outer size, part says it is narrower than the page.
  function need(cover, stack, w, part) {
    var pad = stack ? 24 : 32;
    if (!cover) return pad + (stack ? 48 + 8 + 48 + 4 + 64 + 4 + 44 + narrowRows(w - pad) * NARROW_ROW : 64 + 8 + 44 + 4 + 44);
    if (!stack) return pad + 236;
    // A small card (a 3x2 Cover on a portrait iPad) wide enough for the cover beside the text needs only the text's height;
    // one narrower than the page takes three controls for that (shuffle and repeat step aside) rather than taller rows.
    // A phone-wide card puts the cover on top at 60 % of its width.
    if (w - pad - 24 - STACK_FIVE >= BESIDE_MIN || part && w - pad - 24 - STACK_THREE >= BESIDE_MIN) return pad + 220;
    return pad + Math.round((w - pad) * 0.6) + 12 + 220 + narrowRows(w - pad) * NARROW_ROW;
  }

  // Compact: one column (title, progress, controls, volume) on a phone or when it is tall; else title and controls share a row.
  // Cover on a landscape card with the height for roomy controls: left, as large as the roomy text column allows. Otherwise
  // left at full height when the text column keeps SIDE_MIN, else on top if it can still be 160 px, else a smaller square left.
  // Returns { col, roomy } and for Cover also top (cover above), side (the square), body (the text column width) and,
  // only when set, narrow (play above previous and next): 1, or 2 when previous and next take a row each.
  function shape(cover, stack, w, h, part) {
    var pad = stack ? 24 : 32, iw = w - pad, ih = h - pad, col = stack, roomy = false, side, top, body;
    if (!cover) {
      if (!stack) { col = roomy = ih >= 304 + 24; if (!roomy) roomy = ih >= 212 + 48; }
      var compact = { col: col, roomy: roomy };
      if (stack && narrowRows(iw)) compact.narrow = narrowRows(iw);
      return compact;
    }
    var info = stack ? 220 : 236, narrow = stack && narrowRows(iw) > 0;
    if (narrow) info += narrowRows(iw) * NARROW_ROW;
    if (stack) {
      side = Math.min(Math.round(iw * 0.6), ih - 12 - info);
      top = true;
      // Too short for a 160 px cover on top: beside the text, if that makes it bigger.
      var beside = Math.min(ih, iw - 24 - STACK_FIVE);
      if (part && beside < BESIDE_MIN) beside = Math.min(ih, iw - 24 - STACK_THREE);
      if (side < 160 && beside >= BESIDE_MIN && beside > side) { side = beside; top = false; }
    }
    else if (iw > ih && ih >= ROOMY_INFO + 48 && Math.min(ih, iw - 24 - ROOMY_W) >= 160) {
      side = Math.min(ih, iw - 24 - ROOMY_W); top = false; roomy = true;
    }
    else if (iw - ih - 24 >= SIDE_MIN) { side = ih; top = false; }
    else if (ih - 12 - info >= 160) { side = Math.min(iw, ih - 12 - info); top = true; }
    else { side = Math.max(80, Math.min(ih, iw - 24 - SIDE_MIN)); top = false; }
    body = top ? Math.max(side, Math.min(iw, 360)) : iw - side - 24;
    if (!stack && top && Math.min(iw, ih - 12 - ROOMY_INFO) >= 160 && iw >= ROOMY_W) {
      roomy = true;
      side = Math.min(iw, ih - 12 - ROOMY_INFO);
      body = Math.max(side, ROOMY_W);
    }
    var out = { col: col, roomy: roomy, top: top, side: side, body: body };
    if (narrow && top) out.narrow = narrowRows(iw);
    return out;
  }

  // A player of any size: its content is laid out for w/s x h/s and drawn scaled by s, the largest s <= 1 at which that
  // layout fits (need), so the deck's rows never grow for a player. Returns { s, w, h, stack } with the layout's size.
  var MIN_SCALE = 0.1;
  function fit(cover, w, h, part) {
    var s = 1, W = w, H = h, stack = w < 500;
    while (s > MIN_SCALE) {
      W = w / s; H = h / s; stack = W < 500;
      if (H >= need(cover, stack, W, part)) break;
      s = Math.max(MIN_SCALE, s * 0.98);
    }
    W = w / s; H = h / s; stack = W < 500;
    return { s: s, w: W, h: H, stack: stack };
  }

  return {
    fmt: fmt, remaining: remaining, extrapolate: extrapolate, seekTarget: seekTarget, nextRepeat: nextRepeat,
    valueText: valueText, keySeek: keySeek, need: need, shape: shape, fit: fit
  };
}());

if (typeof module !== 'undefined') module.exports = TapamoriPlayer;
