// Runs in the window of the shell before the page loads and gives the unchanged React interface the
// window.electronAPI it was written for (SPEC-012 FR-1). The methods and events are those of
// desktop/src/main/preload.ts: a method calls a command of the shell, an event arrives through listen.
// tests/shell/bridge.test.mjs runs this file as it is; it has no build step.
(function () {
  'use strict';
  var tauri = window.__TAURI__;
  var invoke = tauri.core.invoke;

  // For the methods Electron sends without waiting for an answer: nothing is returned, and a
  // refusal of the shell does not become an unhandled rejection in the page.
  function send(command, args) {
    invoke(command, args).catch(function (error) { console.error(command, error); });
  }

  // Returns the function that ends the subscription. It may be called before the shell has
  // registered the listener: no event is delivered after it, and the listener is released as
  // soon as it exists.
  function subscribe(event, callback, shape) {
    var active = true;
    var registered = tauri.event.listen(event, function (message) {
      if (active) callback(shape ? shape(message.payload) : message.payload);
    });
    return function () {
      if (!active) return;
      active = false;
      registered.then(function (unlisten) { unlisten(); }, function () {});
    };
  }

  function two(value) { return value < 10 ? '0' + value : String(value); }

  // An entry made by the shell already has both; an entry without them gets them as Electron gives them.
  function logEntry(entry) {
    var now = new Date();
    return Object.assign({
      id: crypto.randomUUID(),
      timestamp: two(now.getHours()) + ':' + two(now.getMinutes()) + ':' + two(now.getSeconds()),
    }, entry);
  }

  window.electronAPI = {
    startServer: function () { return invoke('server_start'); },
    stopServer: function () { return invoke('server_stop'); },
    restartServer: function () { return invoke('server_restart'); },
    getServerStatus: function () { return invoke('server_status'); },

    getConfig: function () { return invoke('config_get'); },
    saveConfig: function (config) { return invoke('config_save', { config: config }); },
    selectFolder: function () { return invoke('dialog_select_folder'); },
    generateToken: function () { return invoke('token_generate'); },

    onLog: function (callback) { return subscribe('log:entry', callback, logEntry); },
    onStatusChange: function (callback) { return subscribe('server:status-change', callback); },
    clearLogs: function () { return invoke('logs_clear'); },

    setMonitoring: function (enabled) { return invoke('monitor_set', { enabled: enabled }); },
    onMonitoring: function (callback) { return subscribe('monitor:snapshot', callback); },

    minimizeWindow: function () { send('window_minimize'); },
    maximizeWindow: function () { send('window_toggle_maximize'); },
    closeWindow: function () { send('window_close'); },
    hideToTray: function () { send('window_hide_to_tray'); },
    exitApp: function () { send('app_quit'); },

    openExternal: function (url) { send('open_external', { url: url }); },
  };

  // SPEC-013: a call of the server waits for the owner. The card lies over the unchanged interface,
  // one at a time; the others wait their turn. Text is set as text, never as markup.
  var waiting = [];
  var ticking = null;
  var WORDS = {
    en: { title: 'Allow this action?', allow: 'Allow once', deny: 'Deny', left: ' s left', more: ' more waiting',
      folder: 'Folder: ', risk: { low: 'Low risk', high: 'High risk', critical: 'Critical: allowed for this call only' } },
    ru: { title: 'Разрешить действие?', allow: 'Разрешить один раз', deny: 'Отклонить', left: ' с осталось', more: ' ещё ждут',
      folder: 'Папка: ', risk: { low: 'Низкий риск', high: 'Высокий риск', critical: 'Критично: только для этого вызова' } },
    uk: { title: 'Дозволити дію?', allow: 'Дозволити один раз', deny: 'Відхилити', left: ' с залишилося', more: ' ще чекають',
      folder: 'Папка: ', risk: { low: 'Низький ризик', high: 'Високий ризик', critical: 'Критично: лише для цього виклику' } },
  };
  function words() {
    var lang = String(document.documentElement.lang || navigator.language || 'en').slice(0, 2).toLowerCase();
    return WORDS[lang] || WORDS.en;
  }
  function element(tag, style, text) {
    var node = document.createElement(tag);
    node.setAttribute('style', style);
    if (text !== undefined) node.textContent = text;
    return node;
  }
  function answer(id, allow) {
    waiting = waiting.filter(function (card) { return card.id !== id; });
    invoke('approval_answer', { id: id, allow: allow }).catch(function (error) { console.error('approval_answer', error); });
    render();
  }
  function render() {
    if (!document.body) { document.addEventListener('DOMContentLoaded', render, { once: true }); return; }
    var old = document.getElementById('mcp-approval');
    if (old) old.remove();
    if (ticking) { clearInterval(ticking); ticking = null; }
    var card = waiting[0];
    if (!card) return;
    var w = words();
    var critical = card.risk === 'critical';
    var veil = element('div', 'position:fixed;inset:0;z-index:2147483647;background:rgba(0,0,0,.55);display:flex;align-items:center;justify-content:center;font:14px system-ui,sans-serif');
    veil.id = 'mcp-approval';
    var box = element('div', 'width:min(560px,90vw);max-height:80vh;overflow:auto;background:#1e1f24;color:#eee;border-radius:10px;padding:20px;box-shadow:0 10px 40px rgba(0,0,0,.6);border-top:4px solid ' + (critical ? '#e5484d' : card.risk === 'high' ? '#f5a524' : '#3e9b4f'));
    box.appendChild(element('div', 'font-size:17px;font-weight:600;margin-bottom:6px', w.title));
    box.appendChild(element('div', 'opacity:.85;margin-bottom:10px', card.tool + ' · ' + (w.risk[card.risk] || card.risk)));
    if (card.cwd) box.appendChild(element('div', 'opacity:.7;margin-bottom:8px;word-break:break-all', w.folder + card.cwd));
    box.appendChild(element('pre', 'white-space:pre-wrap;word-break:break-all;background:#111216;padding:10px;border-radius:6px;max-height:40vh;overflow:auto;margin:0 0 12px', card.summary));
    var foot = element('div', 'display:flex;align-items:center;gap:10px');
    var left = element('div', 'flex:1;opacity:.7', '');
    var deny = element('button', 'padding:8px 14px;border-radius:6px;border:1px solid #555;background:#2a2b31;color:#eee;cursor:pointer', w.deny);
    var allow = element('button', 'padding:8px 14px;border-radius:6px;border:0;background:' + (critical ? '#e5484d' : '#3e63dd') + ';color:#fff;cursor:pointer', w.allow);
    deny.onclick = function () { answer(card.id, false); };
    allow.onclick = function () { answer(card.id, true); };
    foot.appendChild(left); foot.appendChild(deny); foot.appendChild(allow);
    box.appendChild(foot);
    veil.appendChild(box);
    document.body.appendChild(veil);
    // Deny has the focus: Enter by habit does not allow anything.
    deny.focus();
    function tick() {
      var seconds = Math.max(0, Math.ceil((card.until - Date.now()) / 1000));
      left.textContent = seconds + w.left + (waiting.length > 1 ? ' · ' + (waiting.length - 1) + w.more : '');
    }
    tick();
    ticking = setInterval(tick, 500);
  }
  tauri.event.listen('approval:event', function (message) {
    var frame = message.payload || {};
    if (frame.type === 'approval:request') {
      waiting.push({ id: frame.id, tool: String(frame.tool), risk: String(frame.risk), cwd: String(frame.cwd || ''),
        summary: String(frame.summary || ''), until: Date.now() + Number(frame.expires_in_ms || 0) });
    } else if (frame.type === 'approval:closed') {
      waiting = waiting.filter(function (card) { return card.id !== frame.id; });
    }
    render();
  });

  // SPEC-014: the history panel, opened from the tray. It asks the server through the shell and
  // shows paths, sizes and fingerprints only; text is set as text.
  var HWORDS = {
    en: { title: 'History', close: 'Close', undo: 'Roll back', session: 'Roll back session', empty: 'Nothing recorded yet.', done: 'Rolled back.', none: 'none', back: 'rolled back', barrier: 'command: the session cannot be rolled back past it' },
    ru: { title: 'История', close: 'Закрыть', undo: 'Откатить', session: 'Откатить сессию', empty: 'Пока ничего не записано.', done: 'Откачено.', none: 'нет', back: 'откачено', barrier: 'команда: сессию дальше не откатить' },
    uk: { title: 'Історія', close: 'Закрити', undo: 'Відкотити', session: 'Відкотити сесію', empty: 'Поки нічого не записано.', done: 'Відкочено.', none: 'немає', back: 'відкочено', barrier: 'команда: сесію далі не відкотити' },
  };
  var historyOpen = false;
  var historyItems = [];
  var historyNote = '';
  var asked = 0;
  function hwords() {
    var lang = String(document.documentElement.lang || navigator.language || 'en').slice(0, 2).toLowerCase();
    return HWORDS[lang] || HWORDS.en;
  }
  function ask(frame) {
    asked += 1;
    frame.request_id = 'ui-' + asked;
    invoke('history_command', { frame: frame }).catch(function (error) { console.error('history_command', error); });
  }
  function state(s, w) {
    if (!s || s.kind === 'none') return w.none;
    return s.kind + ' ' + (s.size === undefined || s.size === null ? '' : s.size + ' B ') + String(s.sha || '').slice(0, 12);
  }
  function drawHistory() {
    if (!document.body) { document.addEventListener('DOMContentLoaded', drawHistory, { once: true }); return; }
    var old = document.getElementById('mcp-history');
    if (old) old.remove();
    if (!historyOpen) return;
    var w = hwords();
    var veil = element('div', 'position:fixed;inset:0;z-index:2147483646;background:rgba(0,0,0,.55);display:flex;align-items:center;justify-content:center;font:13px system-ui,sans-serif');
    veil.id = 'mcp-history';
    var box = element('div', 'width:min(760px,94vw);max-height:84vh;overflow:auto;background:#1e1f24;color:#eee;border-radius:10px;padding:18px;box-shadow:0 10px 40px rgba(0,0,0,.6)');
    var head = element('div', 'display:flex;justify-content:space-between;align-items:center;margin-bottom:10px');
    head.appendChild(element('div', 'font-size:17px;font-weight:600', w.title));
    var close = element('button', 'padding:6px 12px;border-radius:6px;border:1px solid #555;background:#2b2d33;color:#eee;cursor:pointer', w.close);
    close.onclick = function () { historyOpen = false; drawHistory(); };
    head.appendChild(close);
    box.appendChild(head);
    if (historyNote) box.appendChild(element('div', 'margin-bottom:10px;padding:8px;border-radius:6px;background:#2b2d33;word-break:break-word', historyNote));
    if (!historyItems.length) box.appendChild(element('div', 'opacity:.7', w.empty));
    var sessions = {};
    historyItems.forEach(function (item) {
      var row = element('div', 'border-top:1px solid #333;padding:8px 0');
      var top = element('div', 'display:flex;justify-content:space-between;gap:8px;align-items:center');
      var when = new Date(Number(item.time_ms || 0)).toLocaleString();
      top.appendChild(element('div', 'font-weight:600', when + ' · ' + item.tool + (item.rolled_back ? ' · ' + w.back : '')));
      if (!item.rolled_back && !item.barrier) {
        var undo = element('button', 'padding:4px 10px;border-radius:6px;border:1px solid #555;background:#2b2d33;color:#eee;cursor:pointer', w.undo);
        undo.onclick = function () { ask({ type: 'history:rollback', id: String(item.id) }); };
        top.appendChild(undo);
      }
      row.appendChild(top);
      if (item.barrier) row.appendChild(element('div', 'opacity:.7', w.barrier));
      (item.paths || []).forEach(function (p) {
        row.appendChild(element('div', 'opacity:.85;word-break:break-all;font-family:Consolas,monospace;font-size:12px', String(p.path) + '  ' + state(p.before, w) + ' → ' + state(p.after, w)));
      });
      var s = String(item.session || '');
      if (s && !sessions[s]) {
        sessions[s] = true;
        var whole = element('button', 'margin-top:6px;padding:4px 10px;border-radius:6px;border:1px solid #555;background:#2b2d33;color:#eee;cursor:pointer', w.session + ' ' + s);
        whole.onclick = function () { ask({ type: 'history:rollback_session', session: s }); };
        row.appendChild(whole);
      }
      box.appendChild(row);
    });
    veil.appendChild(box);
    document.body.appendChild(veil);
  }
  tauri.event.listen('history:open', function () {
    historyOpen = true;
    historyNote = '';
    drawHistory();
    ask({ type: 'history:list', limit: 50 });
  });
  tauri.event.listen('history:event', function (message) {
    var frame = message.payload || {};
    if (Array.isArray(frame.items)) {
      historyItems = frame.items;
    } else if (frame.ok) {
      historyNote = hwords().done;
      ask({ type: 'history:list', limit: 50 });
    } else {
      historyNote = String(frame.error || '') + ': ' + String(frame.message || '');
      if (frame.error === 'CONFLICT' || frame.error === 'FAILED') ask({ type: 'history:list', limit: 50 });
    }
    drawHistory();
  });

  // SPEC-015: the tokens panel, opened from the tray. A new token is shown once and kept nowhere.
  var TWORDS = {
    en: { title: 'Access tokens', close: 'Close', create: 'Create', revoke: 'Revoke', name: 'Name', limit: 'Requests per minute', days: 'Days (0: no end)', read: 'read only', full: 'full', copy: 'Copy', once: 'Copy the token now: it is shown only once.', empty: 'No tokens yet.', gone: 'revoked or ended' },
    ru: { title: 'Токены доступа', close: 'Закрыть', create: 'Создать', revoke: 'Отозвать', name: 'Имя', limit: 'Запросов в минуту', days: 'Дней (0: без срока)', read: 'только чтение', full: 'полный', copy: 'Копировать', once: 'Скопируйте токен сейчас: он показывается один раз.', empty: 'Токенов пока нет.', gone: 'отозван или истёк' },
    uk: { title: 'Токени доступу', close: 'Закрити', create: 'Створити', revoke: 'Відкликати', name: 'Назва', limit: 'Запитів за хвилину', days: 'Днів (0: без терміну)', read: 'лише читання', full: 'повний', copy: 'Копіювати', once: 'Скопіюйте токен зараз: його показують лише раз.', empty: 'Токенів поки немає.', gone: 'відкликано або закінчився' },
  };
  var tokensOpen = false;
  var tokenList = [];
  var tokenNote = '';
  var tokenSecret = '';
  function twords() {
    var lang = String(document.documentElement.lang || navigator.language || 'en').slice(0, 2).toLowerCase();
    return TWORDS[lang] || TWORDS.en;
  }
  function tokenAsk(frame) {
    asked += 1;
    frame.request_id = 'ui-' + asked;
    invoke('history_command', { frame: frame }).catch(function (error) { console.error('history_command', error); });
  }
  var BUTTON = 'padding:5px 11px;border-radius:6px;border:1px solid #555;background:#2b2d33;color:#eee;cursor:pointer';
  var FIELD = 'padding:5px 8px;border-radius:6px;border:1px solid #555;background:#15161a;color:#eee';
  function drawTokens() {
    if (!document.body) { document.addEventListener('DOMContentLoaded', drawTokens, { once: true }); return; }
    var old = document.getElementById('mcp-tokens');
    if (old) old.remove();
    if (!tokensOpen) { tokenSecret = ''; return; }
    var w = twords();
    var veil = element('div', 'position:fixed;inset:0;z-index:2147483646;background:rgba(0,0,0,.55);display:flex;align-items:center;justify-content:center;font:13px system-ui,sans-serif');
    veil.id = 'mcp-tokens';
    var box = element('div', 'width:min(720px,94vw);max-height:84vh;overflow:auto;background:#1e1f24;color:#eee;border-radius:10px;padding:18px;box-shadow:0 10px 40px rgba(0,0,0,.6)');
    var head = element('div', 'display:flex;justify-content:space-between;align-items:center;margin-bottom:10px');
    head.appendChild(element('div', 'font-size:17px;font-weight:600', w.title));
    var close = element('button', BUTTON, w.close);
    close.onclick = function () { tokensOpen = false; drawTokens(); };
    head.appendChild(close);
    box.appendChild(head);
    if (tokenSecret) {
      var shown = element('div', 'margin-bottom:10px;padding:10px;border-radius:6px;background:#2a2616;border:1px solid #f5a524');
      shown.appendChild(element('div', 'margin-bottom:6px', w.once));
      shown.appendChild(element('div', 'font-family:Consolas,monospace;word-break:break-all;margin-bottom:6px', tokenSecret));
      var copy = element('button', BUTTON, w.copy);
      var secret = tokenSecret;
      copy.onclick = function () { if (navigator.clipboard) navigator.clipboard.writeText(secret).catch(function () {}); };
      shown.appendChild(copy);
      box.appendChild(shown);
    }
    if (tokenNote) box.appendChild(element('div', 'margin-bottom:10px;padding:8px;border-radius:6px;background:#2b2d33;word-break:break-word', tokenNote));
    var form = element('div', 'display:flex;flex-wrap:wrap;gap:6px;align-items:center;margin-bottom:12px');
    var name = element('input', FIELD + ';flex:1;min-width:140px');
    name.placeholder = w.name;
    name.maxLength = 64;
    var scope = element('select', FIELD);
    [['read', w.read], ['full', w.full]].forEach(function (o) { var opt = element('option', '', o[1]); opt.value = o[0]; scope.appendChild(opt); });
    var limit = element('input', FIELD + ';width:90px');
    limit.type = 'number'; limit.min = '1'; limit.value = '1200'; limit.title = w.limit;
    var days = element('input', FIELD + ';width:70px');
    days.type = 'number'; days.min = '0'; days.value = '0'; days.title = w.days;
    var create = element('button', BUTTON, w.create);
    create.onclick = function () {
      tokenAsk({ type: 'token:create', name: name.value, scope: scope.value, limit_per_min: Math.max(1, Math.floor(Number(limit.value) || 1200)), expires_in_days: Math.max(0, Math.floor(Number(days.value) || 0)) });
    };
    [name, scope, limit, days, create].forEach(function (n) { form.appendChild(n); });
    box.appendChild(form);
    if (!tokenList.length) box.appendChild(element('div', 'opacity:.7', w.empty));
    tokenList.forEach(function (token) {
      var row = element('div', 'border-top:1px solid #333;padding:8px 0;display:flex;justify-content:space-between;gap:8px;align-items:center');
      var end = token.expires_at_ms ? ' · → ' + new Date(Number(token.expires_at_ms)).toLocaleDateString() : '';
      row.appendChild(element('div', token.live ? '' : 'opacity:.5', String(token.name) + ' · ' + (token.scope === 'full' ? w.full : w.read) + ' · ' + token.limit_per_min + '/min' + end + (token.live ? '' : ' · ' + w.gone)));
      if (token.live) {
        var revoke = element('button', BUTTON, w.revoke);
        revoke.onclick = function () { tokenAsk({ type: 'token:revoke', id: String(token.id) }); };
        row.appendChild(revoke);
      }
      box.appendChild(row);
    });
    veil.appendChild(box);
    document.body.appendChild(veil);
  }
  tauri.event.listen('tokens:open', function () {
    tokensOpen = true;
    tokenNote = '';
    tokenSecret = '';
    drawTokens();
    tokenAsk({ type: 'token:list' });
  });
  tauri.event.listen('token:event', function (message) {
    var frame = message.payload || {};
    if (Array.isArray(frame.tokens)) {
      tokenList = frame.tokens;
    } else if (frame.ok) {
      tokenNote = '';
      if (frame.secret) tokenSecret = String(frame.secret);
      tokenAsk({ type: 'token:list' });
    } else {
      tokenNote = String(frame.error || '') + ': ' + String(frame.message || '');
    }
    drawTokens();
  });

  // WebView2 does not act on -webkit-app-region, so the title bar is dragged from here: a press of
  // the main button on .drag-region outside .no-drag moves the window, a double click maximises it.
  document.addEventListener('mousedown', function (event) {
    var target = event.target;
    if (event.button !== 0 || !target || typeof target.closest !== 'function') return;
    if (target.closest('.no-drag') || !target.closest('.drag-region')) return;
    send(event.detail === 2 ? 'window_toggle_maximize' : 'window_start_drag');
  });
})();
