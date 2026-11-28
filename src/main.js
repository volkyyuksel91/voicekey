(() => {
  'use strict';

  const $ = (id) => document.getElementById(id);
  const hasTauri = !!(window.__TAURI__ && window.__TAURI__.core);

  // ---------- Backend (real or mock) ----------
  let invoke, listen;
  if (hasTauri) {
    invoke = window.__TAURI__.core.invoke;
    listen = window.__TAURI__.event.listen;
  } else {
    const mock = {
      settings: { hotkey: 'Control+Shift+Space', language: 'auto', model: 'ggml-base.bin', mic: null, auto_paste: true, restore_clipboard: true, fast_mode: false, keep_mic_ready: true },
      models: [
        { file: 'ggml-base.bin', label: 'Base (multilingual)', bundled: true },
        { file: 'ggml-large-v3-turbo.bin', label: 'Large v3 Turbo', bundled: false },
      ],
    };
    const delay = (v, ms = 150) => new Promise((r) => setTimeout(() => r(v), ms));
    invoke = async (cmd, args) => {
      switch (cmd) {
        case 'get_settings': return delay({ ...mock.settings });
        case 'save_settings': mock.settings = { ...args.settings }; return delay(null, 100);
        case 'list_mics': return delay(['MacBook Pro Microphone', 'USB Audio Device']);
        case 'list_models': return delay(mock.models.map((m) => ({ ...m })));
        case 'import_model':
          mock.models.push({ file: 'ggml-small.bin', label: 'ggml-small.bin', bundled: false });
          return delay('ggml-small.bin', 1200);
        case 'get_status': return delay({ state: 'ready', message: '' });
        case 'check_accessibility': return delay(false);
        case 'request_accessibility': return delay(null);
        default: throw 'Unknown command: ' + cmd;
      }
    };
    listen = async () => () => {};
  }

  // ---------- State ----------
  let settings = null;      // last good (saved) settings
  let capturing = false;
  let captureHandler = null;
  let saveQueue = Promise.resolve();

  // ---------- Status pill ----------
  const STATUS_LABELS = {
    loading: 'Loading model…',
    ready: 'Ready',
    recording: 'Recording',
    transcribing: 'Transcribing…',
    error: 'Error',
  };
  function setStatus(state, message) {
    const known = STATUS_LABELS[state] ? state : 'error';
    const pill = $('status-pill');
    pill.className = 'pill pill-' + known;
    let text = STATUS_LABELS[known];
    if (known === 'error' && message) text += ': ' + message;
    else if (known === 'error' && !STATUS_LABELS[state]) text += ': ' + (message || state);
    $('status-text').textContent = text;
    pill.title = text;
  }
  const errStr = (e) => (typeof e === 'string' ? e : (e && e.message) || String(e));

  // ---------- Inline errors ----------
  const errTimers = {};
  function showError(key, msg) {
    const el = $(key + '-error');
    if (!el) return;
    el.textContent = msg;
    el.hidden = !msg;
    clearTimeout(errTimers[key]);
    if (msg) errTimers[key] = setTimeout(() => { el.hidden = true; }, 8000);
  }

  // ---------- Hotkey ----------
  const MODIFIER_CODES = new Set([
    'ControlLeft', 'ControlRight', 'ShiftLeft', 'ShiftRight',
    'AltLeft', 'AltRight', 'MetaLeft', 'MetaRight', 'OS', 'AltGraph', 'CapsLock', 'Fn',
  ]);
  const isMac = /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);

  function renderHotkey(accel) {
    const box = $('hotkey-display');
    box.classList.remove('capturing');
    box.textContent = '';
    if (!accel) { box.textContent = 'Not set'; return; }
    const names = { Control: isMac ? 'Ctrl' : 'Ctrl', Alt: isMac ? 'Option' : 'Alt', Super: isMac ? 'Cmd' : 'Win' };
    accel.split('+').forEach((part) => {
      const k = document.createElement('kbd');
      k.textContent = prettyKey(names[part] || part);
      box.appendChild(k);
    });
  }
  function prettyKey(k) {
    if (/^Key[A-Z]$/.test(k)) return k.slice(3);
    if (/^Digit\d$/.test(k)) return k.slice(5);
    if (/^Numpad/.test(k)) return 'Num ' + k.slice(6);
    const map = { Backquote: '`', Minus: '-', Equal: '=', BracketLeft: '[', BracketRight: ']', Backslash: '\\', Semicolon: ';', Quote: "'", Comma: ',', Period: '.', Slash: '/', ArrowUp: 'Up', ArrowDown: 'Down', ArrowLeft: 'Left', ArrowRight: 'Right' };
    return map[k] || k;
  }

  function startCapture() {
    if (capturing) return;
    capturing = true;
    showError('hotkey', '');
    const box = $('hotkey-display');
    box.textContent = 'Press a key or combination…';
    box.classList.add('capturing');
    $('hotkey-btn').textContent = 'Cancel';

    captureHandler = (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (e.repeat) return;
      if (e.code === 'Escape') { endCapture(); return; }
      if (!e.code || MODIFIER_CODES.has(e.code)) return;
      const parts = [];
      if (e.ctrlKey) parts.push('Control');
      if (e.altKey) parts.push('Alt');
      if (e.shiftKey) parts.push('Shift');
      if (e.metaKey) parts.push('Super');
      parts.push(e.code);
      const accel = parts.join('+');
      endCapture();
      commit({ hotkey: accel }, 'hotkey');
    };
    window.addEventListener('keydown', captureHandler, true);
  }
  function endCapture() {
    if (!capturing) return;
    capturing = false;
    window.removeEventListener('keydown', captureHandler, true);
    captureHandler = null;
    $('hotkey-btn').textContent = 'Change';
    renderHotkey(settings && settings.hotkey);
  }

  // ---------- Controls <-> settings ----------
  function applySettingsToUI(s) {
    if (!capturing) renderHotkey(s.hotkey);
    document.querySelectorAll('#language button').forEach((b) => {
      b.setAttribute('aria-checked', String(b.dataset.value === s.language));
    });
    const model = $('model');
    if (s.model) {
      if (![...model.options].some((o) => o.value === s.model)) {
        const o = document.createElement('option');
        o.value = s.model; o.textContent = s.model;
        model.appendChild(o);
      }
      model.value = s.model;
    }
    $('mic').value = s.mic == null ? '' : s.mic;
    if ($('mic').value !== (s.mic == null ? '' : s.mic)) {
      // saved mic not currently present: keep it selectable
      const o = document.createElement('option');
      o.value = s.mic; o.textContent = s.mic + ' (not found)';
      $('mic').appendChild(o);
      $('mic').value = s.mic;
    }
    $('auto_paste').checked = !!s.auto_paste;
    $('restore_clipboard').checked = !!s.restore_clipboard;
    $('restore_clipboard').disabled = !s.auto_paste;
    $('fast_mode').checked = !!s.fast_mode;
    $('keep_mic_ready').checked = !!s.keep_mic_ready;
  }

  // Save a partial change; on failure revert to last good value and show error.
  function commit(patch, errKey) {
    const run = async () => {
      const next = { ...settings, ...patch };
      try {
        await invoke('save_settings', { settings: next });
        settings = next;
        showError(errKey, '');
      } catch (e) {
        showError(errKey, errStr(e));
      }
      applySettingsToUI(settings);
    };
    saveQueue = saveQueue.then(run, run);
    return saveQueue;
  }

  async function loadModels() {
    const models = await invoke('list_models');
    const sel = $('model');
    sel.textContent = '';
    models.forEach((m) => {
      const o = document.createElement('option');
      o.value = m.file;
      o.textContent = m.label + (m.bundled ? ' (bundled)' : '');
      sel.appendChild(o);
    });
    return models;
  }
  async function loadMics() {
    let mics = [];
    try { mics = await invoke('list_mics'); } catch (e) { showError('mic', errStr(e)); }
    const sel = $('mic');
    sel.textContent = '';
    const def = document.createElement('option');
    def.value = ''; def.textContent = 'System default';
    sel.appendChild(def);
    (mics || []).forEach((name) => {
      const o = document.createElement('option');
      o.value = name; o.textContent = name;
      sel.appendChild(o);
    });
  }

  async function importModel() {
    const btn = $('import-btn');
    const sel = $('model');
    btn.disabled = true; sel.disabled = true;
    btn.textContent = 'Importing…';
    showError('model', '');
    try {
      const file = await invoke('import_model');
      if (file) {
        await loadModels();
        if (![...sel.options].some((o) => o.value === file)) {
          const o = document.createElement('option');
          o.value = file; o.textContent = file;
          sel.appendChild(o);
        }
        await commit({ model: file }, 'model');
      }
    } catch (e) {
      showError('model', errStr(e));
    } finally {
      btn.disabled = false; sel.disabled = false;
      btn.textContent = 'Import model…';
      if (settings) applySettingsToUI(settings);
    }
  }

  // ---------- Accessibility ----------
  async function checkA11y() {
    try {
      const ok = await invoke('check_accessibility');
      $('a11y-banner').hidden = !!ok;
    } catch (e) {
      $('a11y-banner').hidden = true;
    }
  }

  // ---------- Transcript ----------
  let lastText = '';
  function showTranscript(t) {
    lastText = (t && t.text) || '';
    const box = $('transcript-text');
    const meta = $('transcript-meta');
    if (!lastText) {
      box.textContent = 'Hold your hotkey and speak.';
      box.classList.add('empty');
      meta.hidden = true;
      $('copy-btn').disabled = true;
      return;
    }
    box.textContent = lastText;
    box.classList.remove('empty');
    const secs = typeof t.ms === 'number' ? (t.ms / 1000).toFixed(1) + ' s' : '';
    meta.textContent = [t.language, secs].filter(Boolean).join(' · ');
    meta.hidden = !meta.textContent;
    $('copy-btn').disabled = false;
  }
  async function copyTranscript() {
    if (!lastText) return;
    const btn = $('copy-btn');
    try {
      await navigator.clipboard.writeText(lastText);
      btn.textContent = 'Copied';
    } catch (e) {
      btn.textContent = 'Copy failed';
    }
    setTimeout(() => { btn.textContent = 'Copy'; }, 1500);
  }

  // ---------- Init ----------
  function wire() {
    $('hotkey-btn').addEventListener('click', () => (capturing ? endCapture() : startCapture()));
    document.querySelectorAll('#language button').forEach((b) =>
      b.addEventListener('click', () => {
        if (settings && b.dataset.value !== settings.language) commit({ language: b.dataset.value }, 'language');
      }));
    $('model').addEventListener('change', (e) => commit({ model: e.target.value }, 'model'));
    $('mic').addEventListener('change', (e) => commit({ mic: e.target.value === '' ? null : e.target.value }, 'mic'));
    $('auto_paste').addEventListener('change', (e) => commit({ auto_paste: e.target.checked }, 'paste'));
    $('restore_clipboard').addEventListener('change', (e) => commit({ restore_clipboard: e.target.checked }, 'paste'));
    $('fast_mode').addEventListener('change', (e) => commit({ fast_mode: e.target.checked }, 'paste'));
    $('keep_mic_ready').addEventListener('change', (e) => commit({ keep_mic_ready: e.target.checked }, 'paste'));
    $('import-btn').addEventListener('click', importModel);
    $('copy-btn').addEventListener('click', copyTranscript);
    $('a11y-grant').addEventListener('click', async () => {
      try { await invoke('request_accessibility'); } catch (e) { setStatus('error', errStr(e)); }
      setTimeout(checkA11y, 800);
    });
    $('a11y-recheck').addEventListener('click', checkA11y);
    window.addEventListener('focus', checkA11y);
  }

  async function init() {
    wire();
    try {
      await listen('status', (ev) => setStatus(ev.payload.state, ev.payload.message));
      await listen('transcript', (ev) => showTranscript(ev.payload));
      await loadMics();
      await loadModels();
      settings = await invoke('get_settings');
      applySettingsToUI(settings);
      const st = await invoke('get_status');
      setStatus(st.state, st.message);
      checkA11y();
    } catch (e) {
      setStatus('error', errStr(e));
    }
  }

  init().catch((e) => setStatus('error', errStr(e)));
})();
