// The token hand-over from the setup page (http) to the secure deck (https): plain ES5, no DOM, so node tests it as is.
var SecureCore = (function () {
  'use strict';

  var TOKEN = /^[0-9a-f]{64}$/;

  // '#t=<64 hex>' gives the token; anything else gives null.
  function tokenFromHash(hash) {
    var t = typeof hash === 'string' && hash.indexOf('#t=') === 0 ? hash.slice(3) : '';
    return TOKEN.test(t) ? t : null;
  }

  // A stored token worth handing over, or null.
  function validToken(t) {
    return typeof t === 'string' && TOKEN.test(t) ? t : null;
  }

  // A token handed over from the plain address crossed the network in clear: replace it once over https.
  function needsRotate(protocol, flag) {
    return protocol === 'https:' && flag === '1';
  }

  return { tokenFromHash: tokenFromHash, validToken: validToken, needsRotate: needsRotate };
})();

if (typeof module !== 'undefined') module.exports = SecureCore;
