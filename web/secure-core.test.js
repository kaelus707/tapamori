const test = require('node:test');
const assert = require('node:assert/strict');
const { tokenFromHash, validToken } = require('./secure-core.js');

const T = 'ab'.repeat(32);

test('tokenFromHash takes a 64 hex token from #t=', () => {
  assert.equal(tokenFromHash('#t=' + T), T);
});

test('tokenFromHash gives null for anything else', () => {
  for (const h of ['', '#', '#t=', '#t=' + T.slice(1), '#t=' + T + '0', '#t=' + T.toUpperCase(), '#x=' + T,
    't=' + T, '#t=' + T + '&x=1', '#t=' + 'g'.repeat(64), null, undefined]) {
    assert.equal(tokenFromHash(h), null, String(h));
  }
});

test('validToken passes only a stored 64 hex token on', () => {
  assert.equal(validToken(T), T);
  for (const t of [null, '', T.toUpperCase(), T + 'a', 'x'.repeat(64)]) assert.equal(validToken(t), null, String(t));
});
