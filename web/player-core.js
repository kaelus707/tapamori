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

  return {
    fmt: fmt, remaining: remaining, extrapolate: extrapolate, seekTarget: seekTarget, nextRepeat: nextRepeat,
    valueText: valueText, keySeek: keySeek
  };
}());

if (typeof module !== 'undefined') module.exports = TapamoriPlayer;
