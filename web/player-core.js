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

  return { fmt: fmt, remaining: remaining, extrapolate: extrapolate, seekTarget: seekTarget, nextRepeat: nextRepeat, valueText: valueText };
}());

if (typeof module !== 'undefined') module.exports = TapamoriPlayer;
