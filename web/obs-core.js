// OBS's own log fader for the deck's obs_volume slider: plain ES5, no DOM, so node tests it as is.
// Mirrors def_to_db / db_to_def in src/obs.rs.
var ObsCore = (function () {
  'use strict';

  var OFFSET = 6, RANGE = 96, SPAN = RANGE + OFFSET;

  // Slider position 0..1 to dB; 0 is -Infinity.
  function defToDb(d) {
    if (d >= 1) return 0;
    if (d <= 0) return -Infinity;
    return -SPAN * Math.pow(SPAN / OFFSET, -d) + OFFSET;
  }

  // dB to slider position 0..1.
  function dbToDef(db) {
    if (db >= 0) return 1;
    if (db <= -RANGE) return 0;
    return (-Math.log10(-db + OFFSET) + Math.log10(SPAN)) / (-Math.log10(OFFSET) + Math.log10(SPAN));
  }

  // The value as OBS writes it: "-8.4 dB", and "-inf dB" at the bottom.
  function label(db) {
    return db <= -100 ? '-inf dB' : db.toFixed(1) + ' dB';
  }

  // Elapsed milliseconds as m:ss, or h:mm:ss from one hour.
  function formatElapsed(ms) {
    var s = Math.floor(Math.max(0, ms) / 1000), h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60, r = s % 60;
    var two = function (n) { return (n < 10 ? '0' : '') + n; };
    return h > 0 ? h + ':' + two(m) + ':' + two(r) : m + ':' + two(r);
  }

  // What a slider sets, so queued values coalesce per volume: the player's app, a mixer app, one OBS input, or Windows.
  function slideKey(sl, target) {
    if (sl.app) return 'app:' + target;
    if (sl.mixer && sl.mixer !== 'windows') return 'mix:' + sl.mixer;
    return sl.obs !== undefined ? 'obs:' + sl.obs : 'windows';
  }

  return { defToDb: defToDb, dbToDef: dbToDef, label: label, formatElapsed: formatElapsed, slideKey: slideKey };
})();

if (typeof module !== 'undefined') module.exports = ObsCore;
