var TapamoriPresets = (function () {
  'use strict';

  var GROUPS = [
    { name: 'Open', presets: [
      { id: 'file-explorer', name: 'File Explorer', action: 'launch', target: 'explorer.exe', symbol: 'folder' },
      { id: 'calculator', name: 'Calculator', action: 'launch', target: 'calc.exe', symbol: 'calculator' },
      { id: 'notepad', name: 'Notepad', action: 'launch', target: 'notepad.exe', symbol: 'page-edit' },
      { id: 'paint', name: 'Paint', action: 'launch', target: 'mspaint.exe', symbol: 'design-pencil' },
      { id: 'task-manager', name: 'Task Manager', action: 'launch', target: 'taskmgr.exe', symbol: 'activity' },
      { id: 'windows-settings', name: 'Windows Settings', action: 'launch', target: 'ms-settings:', symbol: 'settings' },
      { id: 'control-panel', name: 'Control Panel', action: 'launch', target: 'control.exe', symbol: 'app-window' },
      { id: 'command-prompt', name: 'Command Prompt', action: 'launch', target: 'cmd.exe', symbol: 'terminal' },
      { id: 'windows-terminal', name: 'Windows Terminal', action: 'launch', target: 'wt.exe', symbol: 'terminal-tag' }
    ] },
    { name: 'Shortcut', presets: [
      { id: 'screenshot', name: 'Screenshot', action: 'hotkey', keys: 'win+shift+s', symbol: 'screenshot' },
      { id: 'copy', name: 'Copy', action: 'hotkey', keys: 'ctrl+c', symbol: 'copy' },
      { id: 'paste', name: 'Paste', action: 'hotkey', keys: 'ctrl+v', symbol: 'paste-clipboard' },
      { id: 'cut', name: 'Cut', action: 'hotkey', keys: 'ctrl+x', symbol: 'scissor' },
      { id: 'undo', name: 'Undo', action: 'hotkey', keys: 'ctrl+z', symbol: 'undo' },
      { id: 'redo', name: 'Redo', action: 'hotkey', keys: 'ctrl+y', symbol: 'redo' },
      { id: 'select-all', name: 'Select all', action: 'hotkey', keys: 'ctrl+a', symbol: 'select-window' },
      { id: 'show-desktop', name: 'Show desktop', action: 'hotkey', keys: 'win+d', symbol: 'computer' },
      { id: 'task-view', name: 'Task view', action: 'hotkey', keys: 'win+tab', symbol: 'multi-window' },
      { id: 'clipboard-history', name: 'Clipboard history', action: 'hotkey', keys: 'win+v', symbol: 'clipboard-check' },
      { id: 'close-window', name: 'Close window', action: 'hotkey', keys: 'alt+f4', symbol: 'xmark-square' }
    ] },
    { name: 'Media', presets: [
      { id: 'play-pause', name: 'Play / Pause', action: 'play_pause', symbol: 'play' },
      { id: 'next-track', name: 'Next track', action: 'next', symbol: 'skip-next' },
      { id: 'previous-track', name: 'Previous track', action: 'previous', symbol: 'skip-prev' },
      { id: 'mute', name: 'Mute', action: 'mute', symbol: 'sound-off' },
      { id: 'volume-up', name: 'Volume up', action: 'volume_up', symbol: 'sound-high' },
      { id: 'volume-down', name: 'Volume down', action: 'volume_down', symbol: 'sound-low' },
      { id: 'volume-slider', name: 'Volume slider', action: 'volume', symbol: 'sound-min' },
      { id: 'player-compact', name: 'Player (compact)', action: 'player', symbol: 'music-double-note' },
      { id: 'player-cover', name: 'Player (cover)', action: 'player', layout: 'cover', symbol: 'music-double-note' },
      { id: 'mixer', name: 'Volume mixer', action: 'mixer', symbol: 'sound-high' },
      { id: 'mic-mute', name: 'Mute microphone', action: 'mic_mute', symbol: 'microphone-mute' }
    ] },
    { name: 'Discord', presets: [
      { id: 'discord-mute', name: 'Mute', action: 'discord_mute', symbol: 'microphone-mute' },
      { id: 'discord-deafen', name: 'Deafen', action: 'discord_deafen', symbol: 'headset-warning' },
      { id: 'discord-sound', name: 'Discord sound', action: 'discord_sound', symbol: 'sound-off' }
    ] },
    { name: 'System', presets: [
      { id: 'lock-pc', name: 'Lock PC', action: 'lock', symbol: 'lock' }
    ] },
    { name: 'OBS', presets: [
      { id: 'obs-replay', name: 'Replay buffer', action: 'obs_replay', symbol: 'clock-rotate-right' },
      { id: 'obs-replay-save', name: 'Save replay', action: 'obs_replay_save', symbol: 'floppy-disk' },
      { id: 'obs-virtualcam', name: 'Virtual camera', action: 'obs_virtualcam', symbol: 'video-camera' },
      { id: 'obs-studio', name: 'Studio mode', action: 'obs_studio', symbol: 'view-columns-2' },
      { id: 'obs-transition', name: 'Transition', action: 'obs_transition', symbol: 'fast-arrow-right' },
      { id: 'obs-record-pause', name: 'Pause recording', action: 'obs_record_pause', symbol: 'pause' },
      { id: 'obs-screenshot', name: 'OBS screenshot', action: 'obs_screenshot', symbol: 'camera' }
    ] }
  ];

  var presets = GROUPS.reduce(function (all, group) {
    return all.concat(group.presets);
  }, []);
  var modifiers = ['ctrl', 'shift', 'alt', 'win'];
  var aliases = { super: 'win', control: 'ctrl', 'return': 'enter', escape: 'esc', del: 'delete' };

  function byId(id) {
    for (var i = 0; i < presets.length; i++) {
      if (presets[i].id === id) return presets[i];
    }
    return null;
  }

  // The server (keys.rs, actions.rs) presses keys in written order and rejects a key named twice. Modifiers are all
  // held before the main key either way, so their order among themselves is free; a modifier after the main key
  // (c+ctrl) or a repeated one (ctrl+control+c) is no preset.
  function normKeys(keys) {
    if (typeof keys !== 'string') return null;

    var parts = keys.split('+');
    var held = [];
    var main = null;
    for (var i = 0; i < parts.length; i++) {
      var part = parts[i].trim().toLowerCase();
      if (!part) return null;
      if (Object.prototype.hasOwnProperty.call(aliases, part)) part = aliases[part];
      if (modifiers.indexOf(part) !== -1) {
        if (main !== null || held.indexOf(part) !== -1) return null;
        held.push(part);
      } else {
        if (main !== null) return null;
        main = part;
      }
    }
    if (main === null) return null;

    var ordered = modifiers.filter(function (modifier) {
      return held.indexOf(modifier) !== -1;
    });
    ordered.push(main);
    return ordered.join('+');
  }

  function match(button) {
    var target;
    var keys;
    if (button.action === 'launch') {
      if (typeof button.target !== 'string' || (button.args != null && button.args !== '')) return null;
      target = button.target.toLowerCase();
    } else if (button.action === 'hotkey') {
      keys = normKeys(button.keys);
      if (keys === null) return null;
    }

    for (var i = 0; i < presets.length; i++) {
      var preset = presets[i];
      if (preset.action !== button.action) continue;
      if (preset.action === 'launch' && preset.target.toLowerCase() !== target) continue;
      if (preset.action === 'hotkey' && normKeys(preset.keys) !== keys) continue;
      if (preset.action === 'player' && (preset.layout || 'compact') !== (button.layout || 'compact')) continue;
      return preset.id;
    }
    return null;
  }

  // Today's names for every action, also the step menu's labels.
  var ACTION_NAMES = {
    launch: 'Own program, file or link\u2026', hotkey: 'Own key combination\u2026', text: 'Type text', url: 'Open a link',
    multi: 'Macro: several steps', page: 'Go to page', volume: 'Volume slider', volume_up: 'Volume up', volume_down: 'Volume down',
    mute: 'Mute', now_playing: 'Now playing: title, play or pause', stat: 'Show CPU, RAM or the time', play_pause: 'Play or pause',
    next: 'Next track', previous: 'Previous track', lock: 'Lock the PC', obs_scene: 'OBS: switch scene',
    obs_record: 'OBS: start or stop recording', obs_stream: 'OBS: start or stop streaming', obs_mute: 'OBS: mute or unmute a source',
    obs_volume: 'OBS: volume slider for a source', obs_source: 'OBS: show or hide a source', obs_filter: 'OBS: filter on or off',
    obs_replay: 'OBS: start or stop the replay buffer', obs_replay_save: 'OBS: save the replay',
    obs_virtualcam: 'OBS: start or stop the virtual camera', obs_studio: 'OBS: studio mode on or off',
    obs_transition: 'OBS: studio mode transition', obs_record_pause: 'OBS: pause or resume recording',
    obs_screenshot: 'OBS: screenshot of the program', audio_output: 'Audio output'
  };
  // Actions without a preset: one plain tile each, in its natural group.
  var PLAIN = [
    ['OBS', 'obs_scene', 'video-camera'], ['OBS', 'obs_record', 'play'], ['OBS', 'obs_stream', 'antenna-signal'],
    ['OBS', 'obs_mute', 'microphone-mute'], ['OBS', 'obs_volume', 'sound-min'], ['OBS', 'obs_source', 'eye'], ['OBS', 'obs_filter', 'light-bulb'], ['Live tiles', 'now_playing', 'music-note'], ['Live tiles', 'stat', 'cpu'],
    ['System', 'audio_output', 'sound-high'], ['Page', 'page', 'home-simple'], ['Custom', 'launch', 'app-window'], ['Custom', 'hotkey', 'list'],
    ['Custom', 'text', 'text'], ['Custom', 'url', 'link'], ['Custom', 'multi', 'flash']
  ];
  var TILE_ORDER = ['Open', 'Shortcut', 'Media', 'System', 'OBS', 'Discord', 'Live tiles', 'Player', 'Page', 'Custom'];

  function tiles() {
    var by = {};
    TILE_ORDER.forEach(function (name) { by[name] = []; });
    presets.forEach(function (p) {
      var group = p.action === 'player' ? 'Player' : GROUPS.filter(function (g) { return g.presets.indexOf(p) !== -1; })[0].name;
      by[group].push({ key: p.id, name: p.name, symbol: p.symbol, action: p.action, preset: p.id });
    });
    PLAIN.forEach(function (t) {
      by[t[0]].push({ key: 'action:' + t[1], name: ACTION_NAMES[t[1]], symbol: t[2], action: t[1], preset: null });
    });
    return TILE_ORDER.filter(function (name) { return by[name].length; }).map(function (name) { return { name: name, tiles: by[name] }; });
  }

  function filterTiles(groups, query) {
    var q = String(query || '').trim().toLowerCase();
    if (!q) return groups;
    return groups.map(function (g) {
      var group = g.name.toLowerCase().indexOf(q) !== -1; // the group's label finds all its tiles
      return { name: g.name, tiles: g.tiles.filter(function (t) { return group || t.name.toLowerCase().indexOf(q) !== -1; }) };
    }).filter(function (g) { return g.tiles.length; });
  }

  function currentKey(button) {
    return match(button) || 'action:' + button.action;
  }

  function apply(button, id, previousId) {
    var preset = byId(id);
    if (!preset) return;

    button.action = preset.action;
    button.target = preset.target || null;
    button.args = null;
    button.keys = preset.keys || null;
    button.text = null;
    button.stat = null;
    button.scene = null;
    button.filter = null;
    button.steps = null;
    button.repeat = null;
    button.hold = null;
    button.layout = preset.layout || null;
    if (preset.action === 'player' || preset.action === 'mixer') {
      // The server rejects an image on a player or a mixer.
      button.image = null;
    }

    var previous = byId(previousId);
    if ((!button.symbol && !button.image) || (previous && button.symbol === previous.symbol)) {
      button.symbol = preset.symbol;
    }
    if (!button.label || (previous && button.label === previous.name)) button.label = preset.name;
  }

  function describe(button) {
    switch (button.action) {
      case 'launch':
        return button.target && button.target.trim() ? 'Opens ' + button.target : '';
      case 'hotkey':
        if (!button.keys || !button.keys.trim()) return '';
        var keys = button.keys.split('+').map(function (part) {
          var key = part.trim();
          return key.charAt(0).toUpperCase() + key.slice(1);
        });
        return 'Presses ' + keys.join('+');
      case 'play_pause': return 'Plays or pauses media';
      case 'next': return 'Skips to the next track';
      case 'previous': return 'Goes to the previous track';
      case 'mute': return 'Mutes or unmutes the PC';
      case 'volume_up': return 'Turns the volume up';
      case 'volume_down': return 'Turns the volume down';
      case 'volume': return 'Shows a volume slider';
      case 'lock': return 'Locks the PC';
      case 'mixer': return 'Sets the volume of each app on the PC';
      case 'player': return 'Shows what the PC plays and controls it';
      case 'discord_mute': return 'Mutes or unmutes your microphone in Discord';
      case 'discord_deafen': return 'Deafens or undeafens you in Discord';
      case 'mic_mute': return 'Mutes or unmutes your microphone for every app';
      case 'audio_output': return button.target ? 'Makes ' + button.target + ' the default audio output' : 'Makes an audio output the default';
      case 'discord_sound': return 'Mutes or unmutes Discord on the PC';
      case 'obs_volume': return button.target ? 'Shows a volume slider for ' + button.target + ' in OBS' : 'Shows a volume slider for an OBS audio source';
      case 'obs_source': return button.target && button.scene ? 'Shows or hides ' + button.target + ' in ' + button.scene : 'Shows or hides a source in a scene';
      case 'obs_filter': return button.target && button.filter ? 'Turns ' + button.filter + ' on ' + button.target + ' on or off' : 'Turns a filter of a source on or off';
      case 'obs_replay': return 'Starts or stops the OBS replay buffer';
      case 'obs_replay_save': return 'Saves the OBS replay buffer';
      case 'obs_virtualcam': return 'Starts or stops the OBS virtual camera';
      case 'obs_studio': return 'Turns OBS studio mode on or off';
      case 'obs_transition': return 'Moves the preview to program in OBS studio mode';
      case 'obs_record_pause': return 'Pauses or resumes the OBS recording';
      case 'obs_screenshot': return 'Saves a PNG of the OBS program in its recording folder';
      default: return '';
    }
  }

  // Named keys the PC side understands (keys.rs), by KeyboardEvent.key.
  var NAMED = { ArrowUp: 'up', ArrowDown: 'down', ArrowLeft: 'left', ArrowRight: 'right', Enter: 'enter', Escape: 'esc', Tab: 'tab',
    ' ': 'space', Backspace: 'backspace', Delete: 'delete', Insert: 'insert', Home: 'home', End: 'end',
    PageUp: 'pageup', PageDown: 'pagedown', PrintScreen: 'printscreen' };
  var MODIFIERS = ['Control', 'Shift', 'Alt', 'AltGraph', 'Meta', 'OS'];

  /** A recorded key press as keys text, like "ctrl+shift+m". null: only a modifier so far; '': a key the PC cannot press. */
  function comboOf(e) {
    if (MODIFIERS.indexOf(e.key) >= 0) return null;
    var key = null, m;
    // The letter as the layout types it (a German Z is "z"); the physical key when a modifier changed the character.
    if (/^Numpad([0-9]|Enter)$/.test(e.code || '')) return ''; // the PC side has no numpad keys; the main key would be another key
    if (/^[a-z0-9]$/i.test(e.key)) key = e.key.toLowerCase();
    else if ((m = /^Key([A-Z])$/.exec(e.code || ''))) key = m[1].toLowerCase();
    else if ((m = /^Digit([0-9])$/.exec(e.code || ''))) key = m[1];
    else if ((m = /^F([0-9]{1,2})$/.exec(e.key)) && +m[1] >= 1 && +m[1] <= 24) key = 'f' + m[1];
    else if (NAMED.hasOwnProperty(e.key)) key = NAMED[e.key];
    else if (e.code === 'Space') key = 'space';
    if (!key) return '';
    var parts = [];
    if (e.ctrlKey) parts.push('ctrl');
    if (e.shiftKey) parts.push('shift');
    if (e.altKey) parts.push('alt');
    if (e.metaKey) parts.push('win');
    parts.push(key);
    return parts.join('+');
  }

  return { GROUPS: GROUPS, ACTION_NAMES: ACTION_NAMES, tiles: tiles, filterTiles: filterTiles, currentKey: currentKey, byId: byId, normKeys: normKeys, match: match, apply: apply, describe: describe, comboOf: comboOf };
}());

if (typeof module !== 'undefined') module.exports = TapamoriPresets;
