// Setup page on the plain address while HTTPS is on. Plain ES5 for iPadOS 13 Safari; text only via textContent.
// It polls the secure address until the iPad trusts the certificate, then moves there with this origin's token.
'use strict';

(function () {
  var POLL_MS = 2000;
  var TOKEN_KEY = 'tapamori.token';
  var secure = 'https://' + location.host + '/';
  var status = document.getElementById('secure-status');
  var go = document.getElementById('secure-go');
  var timer = 0, busy = false, trusted = false;

  function schedule() {
    if (!trusted && !timer && !document.hidden) timer = setTimeout(check, POLL_MS);
  }

  // Succeeds only once the certificate is trusted: an untrusted one makes fetch fail.
  function check() {
    timer = 0;
    if (trusted || busy || document.hidden) return;
    busy = true;
    fetch(secure + 'api/tls-check').then(function (r) {
      if (r.status === 204) ready();
    }, function () {}).then(function () {
      busy = false;
      schedule();
    });
  }

  function ready() {
    trusted = true;
    status.textContent = 'Certificate trusted. You can continue.';
    status.className = 'setup-status is-ok';
    go.disabled = false;
    go.focus();
  }

  go.addEventListener('click', function () {
    var token = null;
    try { token = SecureCore.validToken(localStorage.getItem(TOKEN_KEY)); } catch (e) {}
    // No copy stays on the plain address; the secure deck replaces the handed-over token on first use.
    try { localStorage.removeItem(TOKEN_KEY); } catch (e) {}
    // The fragment never reaches a server; the secure deck stores it and removes it from the address.
    location.href = secure + (token ? '#t=' + token : '');
  });

  document.addEventListener('visibilitychange', function () {
    if (!document.hidden && !timer) check();
  });
  check();
})();
