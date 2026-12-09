// Tapamori design directions, 2026-12-09: one shared content set, drawn by each design's CSS.
// Every view is plain markup; a design is a class (d-transit, d-draft, d-block) plus a mode (m-dark, m-light).
(function () {
  document.body.insertAdjacentHTML('afterbegin', window.SPRITE);

  var ic = function (id, cls) { return '<svg class="i' + (cls ? ' ' + cls : '') + '" aria-hidden="true"><use href="#' + id + '"/></svg>'; };

  // Synthetic cover art for the player, the same in every design.
  var COVER = '<svg class="cover" viewBox="0 0 100 100" preserveAspectRatio="xMidYMid slice" aria-hidden="true">' +
    '<rect width="100" height="100" fill="#284a66"/><rect width="100" height="40" fill="#1d3b53"/>' +
    '<circle cx="63" cy="57" r="17" fill="#f2b56b"/><rect y="60" width="100" height="40" fill="#10263a"/>' +
    '<path d="M38 66h50M44 72h38M50 78h26M56 84h14" stroke="#f2b56b" stroke-opacity=".55" stroke-width="1.6"/></svg>';

  var KEYS = [
    { icon: 'video-camera', label: 'Starting soon', kind: 'OBS scene', at: '1 / 1', xy: 'A1' },
    { icon: 'video-camera', label: 'Live', kind: 'OBS scene', at: '1 / 2', xy: 'B1', on: true, color: 'red' },
    { icon: 'microphone-mute', label: 'Mic', kind: 'Microphone', at: '1 / 3', xy: 'C1', on: true, led: true },
    { icon: 'screenshot', label: 'Screenshot', kind: 'Hotkey', at: '1 / 4', xy: 'D1', combo: ['Win', 'Shift', 'S'], color: 'amber', sel: true },
    { tile: '21:47', label: 'Clock', kind: 'Live tile', at: '1 / 5', xy: 'E1' },
    { icon: 'fast-arrow-right', label: 'Games', kind: 'Page', at: '2 / 4', xy: 'D2', color: 'green', page: true }
  ];

  function key(k, editor) {
    var cls = 'key' + (k.tile ? ' tile' : '') + (k.page ? ' pagekey' : '') + (k.on ? ' is-on' : '') +
      (k.color ? ' c-' + k.color : '') + (editor && k.sel ? ' is-sel' : '') + (k.state ? ' is-' + k.state : '');
    var body = k.tile
      ? '<span class="tile-v">' + k.tile + '</span>'
      : '<span class="picto">' + ic(k.icon) + '</span>';
    var combo = k.combo ? '<span class="combo">' + k.combo.map(function (c) { return '<kbd>' + c + '</kbd>'; }).join('') + '</span>' : '';
    return '<div class="' + cls + '" style="grid-area:' + k.at + '"' + (k.on ? ' aria-pressed="true"' : '') + '>' +
      '<span class="xy">' + k.xy + '</span>' + (k.led ? '<span class="led"></span>' : '') +
      body + '<span class="txt"><span class="lab">' + k.label + '</span><span class="kind">' + k.kind + '</span>' + combo + '</span>' +
      (editor && k.sel ? '<span class="dim dim-w"><span>1 col</span></span><span class="dim dim-h"><span>1 row</span></span><span class="grip"></span>' : '') +
      '</div>';
  }

  function player() {
    return '<div class="key player is-on" style="grid-area:2 / 1 / 4 / 4">' +
      '<span class="xy">A2</span>' +
      '<div class="art">' + COVER + '</div>' +
      '<div class="pl-body">' +
        '<div class="meta"><span class="title">Low Tide</span><span class="artist">Halden</span><span class="album">Shoreline Sessions</span></div>' +
        '<div class="prog"><span class="t">1:42</span><span class="bar"><span class="track"><span class="fill" style="width:40%"></span></span><span class="knob" style="left:40%"></span></span><span class="t rem">−2:31</span></div>' +
        '<div class="ctrls">' +
          '<span class="pb opt">' + ic('shuffle') + '</span>' +
          '<span class="pb">' + ic('skip-prev') + '</span>' +
          '<span class="pb play">' + ic('pause') + '</span>' +
          '<span class="pb">' + ic('skip-next') + '</span>' +
          '<span class="pb opt is-on">' + ic('repeat') + '</span>' +
        '</div>' +
      '</div></div>';
  }

  function slider() {
    return '<div class="key slider" style="grid-area:3 / 4 / 4 / 6">' +
      '<span class="xy">D3</span>' +
      '<span class="sl-head"><span class="lab">Volume</span><span class="pct">64<small>%</small></span></span>' +
      '<span class="sl-row"><span class="pb">' + ic('sound-low') + '</span>' +
      '<span class="bar"><span class="track"><span class="fill" style="width:64%"></span></span><span class="knob" style="left:64%"></span></span>' +
      '<span class="pb">' + ic('sound-high') + '</span></span></div>';
  }

  function grid(editor) {
    return '<div class="grid">' + (editor ? '<div class="cell free" style="grid-area:2 / 5">+</div>' : '') +
      KEYS.map(function (k) { return key(k, editor); }).join('') + player() + slider() + '</div>';
  }

  var PAGES = ['Main', 'Stream', 'Games', 'Music'];
  function pages() {
    return '<nav class="pages" aria-label="Pages"><span class="sheetno">Page 2 of 4</span>' +
      PAGES.map(function (p, i) { return '<span class="pg' + (i === 1 ? ' cur' : '') + '"' + (i === 1 ? ' aria-current="page"' : '') + '><span class="stop"></span><span class="pn">' + p + '</span></span>'; }).join('') +
      '</nav>';
  }

  function deck() {
    return '<div class="dv">' + pages() + grid(false) + '</div>';
  }

  var sel = function (v) { return '<span class="sel">' + v + '<span class="chev"></span></span>'; };
  var inp = function (v, focus) { return '<span class="inp' + (focus ? ' is-focus' : '') + '">' + v + (focus ? '<span class="caret"></span>' : '') + '</span>'; };
  var box = function (on, text) { return '<span class="check"><span class="box' + (on ? ' on' : '') + '"></span>' + text + '</span>'; };
  var f = function (label, ctl) { return '<div class="f"><span class="fl">' + label + '</span>' + ctl + '</div>'; };

  function editor(designName, modeName) {
    var nav = [['home-simple', 'Overview'], ['view-columns-2', 'Buttons'], ['link', 'Connect'], ['antenna-signal', 'Devices'], ['settings', 'Settings']];
    return '<div class="ev">' +
      '<nav class="side"><p class="brand"><span class="mark"></span>Tapamori</p><ul>' +
        nav.map(function (n, i) { return '<li class="nv' + (i === 1 ? ' cur' : '') + '">' + ic(n[0]) + '<span>' + n[1] + '</span></li>'; }).join('') +
      '</ul><p class="ver">Version 0.25.3</p></nav>' +
      '<div class="main">' +
        '<header class="top"><h1>Buttons</h1><p class="dirty"><span class="dot"></span>Unsaved changes</p><span class="btn">Discard</span><span class="btn primary">Save</span></header>' +
        '<div class="cols">' +
          '<section class="col pages-col"><h2>Pages</h2><ul class="plist">' +
            PAGES.map(function (p, i) { return '<li class="' + (i === 1 ? 'cur' : '') + '"><span class="stop"></span><span class="pn">' + p + '</span><span class="n">' + [6, 8, 12, 4][i] + '</span></li>'; }).join('') +
            '</ul><span class="btn add">+ Page</span>' +
            '<div class="fields">' + f('Name', inp('Stream')) + f('Columns', inp('5')) + f('Apps', inp('obs64.exe')) +
            '<p class="hint">Apps that open this page when they come to the front.</p>' +
            '<div class="row"><span class="btn">Up</span><span class="btn">Down</span></div><span class="btn danger">Delete page</span></div>' +
          '</section>' +
          '<section class="col preview-col"><div class="phead"><h2>Stream</h2>' + f('Design', sel(designName)) + f('Mode', sel(modeName)) + '</div>' +
            grid(true) + '<span class="btn add">+ Button</span></section>' +
          '<section class="col form-col"><h2>Button <span class="where">D1 · page Stream</span></h2>' +
            '<section class="block"><h3>Action</h3>' +
              '<span class="btn pick">' + ic('screenshot') + '<span class="pv">Screenshot</span><span class="act">Choose…</span></span>' +
              '<p class="hint">Presses Win+Shift+S</p>' +
              f('Keys', inp('win+shift+s', true)) + box(false, 'Repeat while held') +
            '</section>' +
            '<section class="block"><h3>Appearance</h3>' +
              f('Label', inp('Screenshot')) +
              f('Symbol', '<span class="btn pick">' + ic('screenshot') + '<span class="pv">screenshot</span><span class="act">Choose…</span></span>') +
              f('Image', '<span class="row"><span class="none">None</span><span class="btn">Choose…</span><span class="btn">Upload…</span></span>') +
              f('Color', '<span class="row"><span class="swatch c-amber"></span><span class="hex">#F5A524</span>' + box(false, 'None') + '</span>') +
            '</section>' +
            '<section class="block"><h3>Size</h3>' + sel('1 × 1') + '</section>' +
            '<div class="row acts"><span class="btn">Earlier</span><span class="btn">Later</span><span class="btn">Duplicate</span><span class="btn danger">Delete</span></div>' +
            '<span class="btn ghost sc">Keyboard shortcuts <kbd>?</kbd></span>' +
          '</section>' +
        '</div></div></div>';
  }

  function states() {
    var S = [['', 'Rest'], ['down', 'Pressed'], ['on', 'On'], ['running', 'Running'], ['offline', 'Offline']];
    return '<div class="dv states">' + S.map(function (s) {
      var k = { icon: 'microphone-mute', label: 'Mic', kind: 'Microphone', at: 'auto', xy: 'C1', led: s[0] === 'on', on: s[0] === 'on', state: s[0] === 'on' ? '' : s[0] };
      return '<figure>' + key(k, false) + '<figcaption>' + s[1] + '</figcaption></figure>';
    }).join('') + '</div>';
  }

  // Fill every [data-view] slot: data-view="deck|editor|states", data-design, data-mode.
  var NAMES = { transit: 'Transit', draft: 'Draft', block: 'Block' };
  document.querySelectorAll('[data-view]').forEach(function (el) {
    var d = el.getAttribute('data-design'), m = el.getAttribute('data-mode');
    el.classList.add('d-' + d, 'm-' + m);
    var v = el.getAttribute('data-view');
    el.innerHTML = v === 'deck' ? deck() : v === 'editor' ? editor(NAMES[d], m === 'dark' ? 'Dark' : 'Light') : states();
  });
})();
