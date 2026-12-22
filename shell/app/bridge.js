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
      folder: 'Folder: ', commands: 'Commands:', cut: '... (cut)', sizes: 'No diff, sizes: ', lines: ' lines', risk: { low: 'Low risk', high: 'High risk', critical: 'Critical: allowed for this call only' } },
    ru: { title: 'Разрешить действие?', allow: 'Разрешить один раз', deny: 'Отклонить', left: ' с осталось', more: ' ещё ждут',
      folder: 'Папка: ', commands: 'Команды:', cut: '... (обрезано)', sizes: 'Без diff, размеры: ', lines: ' строк', risk: { low: 'Низкий риск', high: 'Высокий риск', critical: 'Критично: только для этого вызова' } },
    uk: { title: 'Дозволити дію?', allow: 'Дозволити один раз', deny: 'Відхилити', left: ' с залишилося', more: ' ще чекають',
      folder: 'Папка: ', commands: 'Команди:', cut: '... (обрізано)', sizes: 'Без diff, розміри: ', lines: ' рядків', risk: { low: 'Низький ризик', high: 'Високий ризик', critical: 'Критично: лише для цього виклику' } },
  };
  function words() {
    var lang = String(document.documentElement.lang || navigator.language || 'en').slice(0, 2).toLowerCase();
    return WORDS[lang] || WORDS.en;
  }
  function element(tag, style, text) {
    var node = document.createElement(tag);
    if (style === BUTTON) {
      // the glass button of the app itself, so that the panels look like the rest of the window
      node.className = 'glass-button glass-button-outline';
      node.setAttribute('style', 'min-height:30px;padding:0 12px;font:inherit');
    } else if (typeof style === 'string' && FIELD && style.indexOf(FIELD) === 0) {
      node.setAttribute('style', FIELD_GLASS + style.slice(FIELD.length));
    } else {
      node.setAttribute('style', style);
    }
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
    // SPEC-013, second slice: what the parser saw and what the write changes; text only, never HTML.
    var pre = 'white-space:pre-wrap;word-break:break-all;background:#111216;padding:10px;border-radius:6px;max-height:30vh;overflow:auto;margin:0 0 12px;font:12px ui-monospace,Consolas,monospace';
    if (card.commands && card.commands.length) {
      box.appendChild(element('div', 'opacity:.85;margin-bottom:4px', w.commands + (card.reason ? ' (' + card.reason + ')' : '')));
      box.appendChild(element('pre', pre, card.commands.join('\n') + (card.commandsCut ? '\n' + w.cut : '')));
    }
    if (card.diff) {
      var d = card.diff;
      if (d.unavailable) {
        box.appendChild(element('div', 'opacity:.85;margin-bottom:12px', w.sizes + String(d.before_bytes || 0) + (d.after_bytes !== undefined ? ' -> ' + String(d.after_bytes) : '') + ' (' + String(d.unavailable) + ')'));
      } else {
        box.appendChild(element('div', 'opacity:.85;margin-bottom:4px', '+' + Number(d.added || 0) + ' / -' + Number(d.removed || 0) + w.lines));
        box.appendChild(element('pre', pre, String(d.text || '') + (d.truncated ? '\n' + w.cut : '')));
      }
    }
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
        summary: String(frame.summary || ''), until: Date.now() + Number(frame.expires_in_ms || 0),
        commands: Array.isArray(frame.commands) ? frame.commands.map(String) : null, commandsCut: frame.commands_truncated === true,
        reason: frame.reason ? String(frame.reason) : '', diff: frame.diff && typeof frame.diff === 'object' ? frame.diff : null });
    } else if (frame.type === 'approval:closed') {
      waiting = waiting.filter(function (card) { return card.id !== frame.id; });
    }
    render();
  });

  // SPEC-014: the history panel, opened from the tray. It asks the server through the shell and
  // shows paths, sizes and fingerprints only; text is set as text.
  var HWORDS = {
    en: { title: 'History', close: 'Close', undo: 'Roll back', session: 'Roll back session', empty: 'Nothing recorded yet.', done: 'Rolled back.', none: 'none', back: 'rolled back', diff: 'Changes', running: 'command still running', nodiff: 'no line diff', more: 'more paths not shown', barrier: 'command: the session cannot be rolled back past it' },
    ru: { title: 'История', close: 'Закрыть', undo: 'Откатить', session: 'Откатить сессию', empty: 'Пока ничего не записано.', done: 'Откачено.', none: 'нет', back: 'откачено', diff: 'Изменения', running: 'команда ещё идёт', nodiff: 'без построчного сравнения', more: 'остальные пути не показаны', barrier: 'команда: сессию дальше не откатить' },
    uk: { title: 'Історія', close: 'Закрити', undo: 'Відкотити', session: 'Відкотити сесію', empty: 'Поки нічого не записано.', done: 'Відкочено.', none: 'немає', back: 'відкочено', diff: 'Зміни', running: 'команда ще триває', nodiff: 'без порядкового порівняння', more: 'інші шляхи не показані', barrier: 'команда: сесію далі не відкотити' },
  };
  var historyOpen = false;
  var historyItems = [];
  var historyNote = '';
  // SPEC-014, second slice: the line diff of one operation, text only.
  var historyDiff = null;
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
    if (historyDiff) {
      var pane = element('div', 'margin-bottom:10px;padding:8px;border-radius:6px;background:#15161a');
      (historyDiff.diffs || []).forEach(function (d) {
        var diff = d.diff || {};
        pane.appendChild(element('div', 'font-weight:600;word-break:break-all;margin-top:4px', String(d.path)));
        if (diff.unavailable) {
          pane.appendChild(element('div', 'opacity:.7', w.nodiff + ' (' + String(diff.unavailable) + ')'));
        } else {
          pane.appendChild(element('div', 'opacity:.85', '+' + Number(diff.added || 0) + ' / -' + Number(diff.removed || 0)));
          pane.appendChild(element('pre', 'white-space:pre-wrap;word-break:break-all;max-height:40vh;overflow:auto;margin:4px 0;font:12px ui-monospace,Consolas,monospace', String(diff.text || '') + (diff.truncated ? '\n...' : '')));
        }
      });
      if (historyDiff.more) pane.appendChild(element('div', 'opacity:.7', w.more));
      box.appendChild(pane);
    }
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
      if ((item.paths || []).length) {
        var show = element('button', 'padding:4px 10px;border-radius:6px;border:1px solid #555;background:#2b2d33;color:#eee;cursor:pointer', w.diff);
        show.onclick = function () { ask({ type: 'history:diff', id: String(item.id) }); };
        top.appendChild(show);
      }
      row.appendChild(top);
      if (item.pending) row.appendChild(element('div', 'opacity:.7', w.running));
      else if (item.barrier) row.appendChild(element('div', 'opacity:.7', w.barrier + (item.reason ? ' (' + String(item.reason) + ')' : '')));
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
    historyDiff = null;
    drawHistory();
    ask({ type: 'history:list', limit: 50 });
  });
  tauri.event.listen('history:event', function (message) {
    var frame = message.payload || {};
    if (Array.isArray(frame.items)) {
      historyItems = frame.items;
    } else if (Array.isArray(frame.diffs)) {
      historyDiff = frame;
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
  var FIELD_GLASS = 'padding:5px 8px;border-radius:8px;border:1px solid rgba(255,255,255,.14);background:rgba(255,255,255,.05);color:inherit';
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
    // The client card's own token (SPEC-017) is not shown here.
    var asking = String(frame.request_id || '');
    if (asking.indexOf('cl-') === 0 || asking.indexOf('rm-') === 0) return;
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

  // SPEC-021: the rooms of agents, opened from the tray. The owner opens, invites, reads, accepts and
  // closes; an invitation code is shown once here and kept nowhere.
  var RWORDS = {
    en: { title: 'Agent rooms', close: 'Close', open: 'Open a room', goal: 'Goal of the room', coordinator: 'Coordinator', invite: 'Invite', role: 'Role', report: 'Report', accept: 'Accept', closeRoom: 'Close the room', code: 'Invitation code: shown once, valid 10 minutes. Give it to the agent.', hide: 'Hide', copy: 'Copy', empty: 'No rooms.', notokens: 'No live named tokens with the full right: create them in Tokens.', noserver: 'The server did not take the command.', off: 'Rooms are off: SWARM=on in the settings (ACCESS_TOKENS=on as well).', noreport: 'No report yet.', revoke: 'Revoke', cancel: 'Cancel', handoff: 'Hand off', from: 'From task', to: 'To', next: 'Next task no.', brief: 'Brief', excerpt: 'Excerpt of the report', review: 'show me first' },
    ru: { title: 'Комнаты агентов', close: 'Закрыть', open: 'Открыть комнату', goal: 'Цель комнаты', coordinator: 'Координатор', invite: 'Пригласить', role: 'Роль', report: 'Отчёт', accept: 'Принять', closeRoom: 'Закрыть комнату', code: 'Код приглашения: показывается один раз, действует 10 минут. Передайте его агенту.', hide: 'Скрыть', copy: 'Копировать', empty: 'Комнат нет.', notokens: 'Нет живых именных токенов с полным правом: создайте их в «Токенах…».', noserver: 'Сервер не принял команду.', off: 'Комнаты выключены: SWARM=on в настройках (нужен и ACCESS_TOKENS=on).', noreport: 'Отчёта ещё нет.', revoke: 'Отозвать', cancel: 'Отменить', handoff: 'Передать', from: 'Из задачи', to: 'Кому', next: 'Номер следующей', brief: 'Задание', excerpt: 'Выдержка отчёта', review: 'сначала показать мне' },
  };
  RWORDS.uk = RWORDS.ru;
  // SPEC-021-rooms-2 FR-10, FR-13: the words of the cards of the modes and of the phrases for a chat.
  Object.assign(RWORDS.en, { modesTitle: 'Agent modes', subagents: 'Subagents', swarm: 'Agent swarm', table: 'Table', soon: 'soon', modeOn: 'On', modeOff: 'Off', turnOn: 'Turn on', turnOff: 'Turn off', warnSub: 'Turning the swarm off turns the subagents off too.', confirm: 'Confirm', restartNote: 'Saved. The server restarts to apply it.', phraseTitle: 'Phrase for the chat: shown once. Paste it into any chat of an agent and nothing else is needed.', phraseCopy: 'Copy the phrase', byPhrase: 'Coordinator by phrase', rolesCount: 'Limit of agents (empty: no limit)', noLimit: 'any number of chats', noanswer: 'The server did not answer. It may be restarting: try again in a few seconds.', membersLabel: 'Members (one phrase for everyone)', coordLabel: 'Coordinator', free: 'Free roles', names: 'Role names, comma separated (optional)' });
  Object.assign(RWORDS.ru, { helpTitle: 'Как пользоваться', help: ['1. Включи «Рой агентов» и нажми «Открыть комнату».', '2. Фразу координатора вставь в один чат, фразу участников в остальные.', '3. Задачи ставь координатору обычными словами: он раздаст их участникам.', '4. Для проверки впиши команды: сервер сам проверит результат участника.'], guide: 'Подробно: docs/ROOMS.md в папке проекта.', dockTip: 'Чаты вместе работают над одной задачей' });
Object.assign(RWORDS.en, { helpTitle: 'How to use it', help: ['1. Turn on the agent swarm and press Open a room.', '2. Paste the coordinator phrase in one chat, the members phrase in the others.', '3. Give tasks to the coordinator in plain words: it hands them to the members.', '4. For checks, add commands: the server checks the result of a member itself.'], guide: 'More: docs/ROOMS.md in the project folder.', dockTip: 'Chats work together on one task' });
Object.assign(RWORDS.ru, { modesTitle: 'Агентные режимы', subagents: 'Субагенты', swarm: 'Рой агентов', table: 'Стол', soon: 'скоро', modeOn: 'Включен', modeOff: 'Выключен', turnOn: 'Включить', turnOff: 'Выключить', warnSub: 'Выключение роя выключит и субагентов.', confirm: 'Подтвердить', restartNote: 'Сохранено. Сервер перезапускается, чтобы применить.', phraseTitle: 'Фраза для чата: показана один раз. Вставьте её в любой чат агента, больше ничего не нужно.', phraseCopy: 'Скопировать фразу', byPhrase: 'Координатор по фразе', rolesCount: 'Лимит агентов (пусто: без лимита)', noLimit: 'любое число чатов', noanswer: 'Сервер не ответил. Возможно, он перезапускается: попробуйте через несколько секунд.', membersLabel: 'Участники (одна фраза на всех)', coordLabel: 'Координатор', free: 'Свободные роли', names: 'Имена ролей через запятую (необязательно)' });
Object.assign(RWORDS.en, { checks: 'Check commands, one per line (optional): the server runs them after each report' });
Object.assign(RWORDS.ru, { checks: 'Команды проверки, по одной в строке (необязательно): сервер запускает их после каждого отчёта' });
Object.assign(RWORDS.en, { phraseTitle: 'Phrases for the chats. Copy them as many times as you need: they work while the room is open.', phraseCopied: 'Copied', handoffTitle: 'Pass a part of a report to another member (optional)', handoffHelp: 'Takes a piece of one member report and gives it to another as a new task. Pick the source task, who gets it, the number of the new task, what to do, and the exact quote from the report.', brief: 'What the receiver must do', excerpt: 'Quote from the report to pass on (exactly as in the report)', review: 'Show it to me first, before it is sent' });
Object.assign(RWORDS.ru, { phraseTitle: 'Фразы для чатов. Копируйте сколько угодно раз: они работают, пока комната открыта.', phraseCopied: 'Скопировано', handoffTitle: 'Передать часть отчёта другому участнику (необязательно)', handoffHelp: 'Берёт кусок отчёта одного участника и отдаёт другому как новую задачу. Выберите задачу-источник, кому передать, номер новой задачи, что нужно сделать и точную цитату из отчёта.', brief: 'Что должен сделать получатель', excerpt: 'Цитата из отчёта, которую передать (точно, как в отчёте)', review: 'Сначала показать мне, потом отправить' });
  var roomsOpen = false;
  var roomList = [];
  var roomTokens = [];
  var roomNote = '';
  var roomCode = '';
  var roomReport = null;
  var roomWaiting = {};
  var roomPhrases = [];
  var modesCfg = null;
  var modePending = null;
  // SPEC-021-rooms-2 FR-10: the three modes of agents, their cards and what a switch does. No DOM here;
  // only the swarm is ready until the steps of the subagents and of the table are accepted.
  var MODES_READY = { subagents: false, swarm: true, table: false };
  var MODE_IDS = ['subagents', 'swarm', 'table'];
  function modeState(cfg) {
    var v = cfg && typeof cfg.SWARM === 'string' ? cfg.SWARM.trim().toLowerCase() : 'off';
    return { subagents: false, swarm: v === 'on', table: false };
  }
  function modeCards(state, ready) {
    ready = ready || MODES_READY;
    return MODE_IDS.map(function (id) { return { id: id, on: !!state[id], soon: !ready[id], disabled: !ready[id] }; });
  }
  function modeSwitch(state, id, want, ready) {
    ready = ready || MODES_READY;
    if (MODE_IDS.indexOf(id) < 0 || !ready[id]) return { ok: false, state: state, warn: [] };
    var next = { subagents: state.subagents, swarm: state.swarm, table: state.table };
    var warn = [];
    next[id] = !!want;
    if (id === 'subagents' && want) next.swarm = true;
    if (id === 'swarm' && !want && state.subagents) { next.subagents = false; warn.push('subagents'); }
    return { ok: true, state: next, warn: warn };
  }
  // The rooms need the named tokens, or the server stops at start: the switch writes both.
  function modeConfig(state) { return state.swarm ? { SWARM: 'on', ACCESS_TOKENS: 'on' } : { SWARM: 'off' }; }
  // A room cannot be opened while the swarm is off; a config that is not loaded yet does not block it.
  function modeCanOpen(cfg) { return !cfg || modeState(cfg).swarm; }
  // SPEC-021-rooms-3 FR-2, FR-4: the frame that opens a room and the card of a room as lines of words. No DOM.
  var ROOM_TEXT = {
    ru: { member: 'Участник', coordinator: 'Координатор', invited: 'ждёт входа', joined: 'в комнате', revoked: 'отозван' },
    en: { member: 'Member', coordinator: 'Coordinator', invited: 'waiting to join', joined: 'joined', revoked: 'revoked' }
  };
  function roomText(lang) { return ROOM_TEXT[String(lang || 'en').slice(0, 2).toLowerCase()] || ROOM_TEXT.en; }
  function roomFrame(goal, namesText, count, lang, coordinator, checksText) {
    var names = String(namesText || '').split(',').map(function (n) { return n.trim(); }).filter(Boolean).slice(0, 7);
    var frame = { type: 'room:open', goal: String(goal || '').trim(), shared: true, lang: lang };
    if (names.length) {
      frame.roles = names;
    } else {
      var n = parseInt(count, 10);
      if (n > 0) frame.seats = Math.min(63, n);
    }
    var checks = String(checksText || '').split('\n').map(function (c) { return c.trim(); }).filter(Boolean).slice(0, 5).map(function (c) { return c.slice(0, 512); });
    if (checks.length) frame.checks = checks;
    if (coordinator) frame.coordinator = coordinator;
    return frame;
  }  function roomLines(room, lang) {
    var w = roomText(lang);
    room = room || {};
    return {
      members: (room.members || []).map(function (m) {
        var role = m.role === 'coordinator' ? w.coordinator : String(m.role);
        return (m.name ? String(m.name) + ' · ' + role : role) + ' · ' + (w[m.state] || String(m.state));
      }),
      free: (room.free || []).map(String),
      tasks: (room.tasks || []).map(function (t) { return '#' + t.id + ' → ' + String(t.to) + ' · ' + String(t.phase); })
    };
  }
  function roomsTip(lang) {
    var w = RWORDS[String(lang || 'ru').slice(0, 2).toLowerCase()] || RWORDS.ru;
    return w.title + ': ' + w.dockTip;
  }  function roomsHelp(lang) {
    var w = RWORDS[String(lang || 'ru').slice(0, 2).toLowerCase()] || RWORDS.ru;
    return { title: w.helpTitle, steps: w.help.slice(), guide: w.guide };
  }  function roomsStale(shown, fresh) { return JSON.stringify(shown || []) !== JSON.stringify(fresh || []); }  function canInvite(tokens) { return !!(tokens && tokens.length); }  Object.defineProperty(window, 'agentModes', { value: { state: modeState, cards: modeCards, toggle: modeSwitch, config: modeConfig, canOpen: modeCanOpen, roomLines: roomLines, roomFrame: roomFrame, canInvite: canInvite, roomsStale: roomsStale, roomsHelp: roomsHelp, roomsTip: roomsTip } });
  function rwords() {
    var lang = String(document.documentElement.lang || navigator.language || 'en').slice(0, 2).toLowerCase();
    return RWORDS[lang] || RWORDS.en;
  }
  function roomFailure(frame) {
    return frame.error === 'OFF' ? rwords().off : String(frame.error || '') + ': ' + String(frame.message || '');
  }
  function roomAsk(frame, then) {
    asked += 1;
    var id = 'rm-' + asked;
    frame.request_id = id;
    roomWaiting[id] = then;
    // A server that restarts never answers: say so instead of staying silent.
    if (typeof setTimeout === 'function') setTimeout(function () { if (roomWaiting[id]) { delete roomWaiting[id]; roomNote = rwords().noanswer; drawRooms(); } }, 10000);
    invoke('history_command', { frame: frame }).then(function (sent) {
      if (!sent) { delete roomWaiting[id]; roomNote = rwords().noserver; drawRooms(); }
    }, function (error) { delete roomWaiting[id]; roomNote = String(error); drawRooms(); });
  }
  function roomRefresh() {
    modesLoad();
    roomAsk({ type: 'room:list' }, function (frame) {
      if (frame.ok) roomList = frame.rooms || []; else roomNote = roomFailure(frame);
      drawRooms();
    });
    roomAsk({ type: 'token:list' }, function (frame) {
      roomTokens = (frame.tokens || []).filter(function (t) {
        return t.scope === 'full' && t.kind !== 'oauth' && !t.revoked_at_ms && (!t.expires_at_ms || t.expires_at_ms > Date.now());
      });
      drawRooms();
    });
  }
  // SPEC-021-rooms-3 FR-4: while the panel is open it asks for the rooms every two seconds, so a chat that took a
  // seat shows up at once. The panel is drawn anew only when the list is out of date, and not while the owner has
  // typed something into it: a redraw would throw the text away.
  var roomTimer = null;
  var roomDirty = false;
  function roomBusy() {
    var panel = document.getElementById('mcp-rooms');
    if (!panel) return false;
    var fields = panel.querySelectorAll('input,textarea');
    for (var i = 0; i < fields.length; i += 1) if (String(fields[i].value || '') !== '' && fields[i].type !== 'checkbox') return true;
    return false;
  }
  function roomWatch() {
    if (roomTimer || typeof setInterval !== 'function') return;
    roomTimer = setInterval(function () {
      if (!roomsOpen) { clearInterval(roomTimer); roomTimer = null; return; }
      roomAsk({ type: 'room:list' }, function (frame) {
        if (!frame.ok) return;
        var fresh = frame.rooms || [];
        if (roomsStale(roomList, fresh)) { roomList = fresh; roomDirty = true; }
        if (roomDirty && roomsOpen && !roomBusy()) { roomDirty = false; drawRooms(); }
      });
    }, 2000);
  }
  function roomDo(frame) {
    roomAsk(frame, function (answer) {
      if (answer.ok) {
        roomNote = '';
        if (answer.code && !answer.phrase) roomCode = String(answer.code);
        if (answer.phrase) {
          roomPhrases = [{ role: rwords().coordLabel, phrase: String(answer.phrase) }].concat(answer.members && answer.members.phrase ? [{ role: rwords().membersLabel, phrase: String(answer.members.phrase) }] : [], (answer.roles || []).map(function (r) {
            return { role: String(r.role), phrase: String(r.phrase) };
          }));
          if (answer.room) savePhrases(answer.room, roomPhrases);
        }
        if (frame.type === 'room:report') roomReport = { room: frame.room, id: frame.id, body: answer.body };
      } else roomNote = roomFailure(answer);
      roomRefresh();
    });
  }
  function modesLoad() {
    var api = window.electronAPI;
    if (!api || !api.getConfig) return;
    api.getConfig().then(function (cfg) { modesCfg = cfg; drawRooms(); }, function () {});
  }
  function modeApply(plan) {
    modePending = null;
    var api = window.electronAPI;
    api.getConfig().then(function (cfg) {
      var next = Object.assign({}, cfg, modeConfig(plan.state));
      return api.saveConfig(next).then(function (res) {
        if (res && res.success === false) { roomNote = String(res.error || ''); drawRooms(); return undefined; }
        modesCfg = next;
        roomNote = rwords().restartNote;
        drawRooms();
        return api.restartServer();
      });
    }).catch(function (error) { roomNote = String(error); drawRooms(); });
  }
  function modeAsk(id, want) {
    var plan = modeSwitch(modeState(modesCfg), id, want);
    if (!plan.ok) return;
    if (plan.warn.length) { modePending = plan; drawRooms(); return; }
    modeApply(plan);
  }
  function drawModes(box, w) {
    var state = modeState(modesCfg);
    var help = element('details', 'margin-bottom:10px;padding:8px 10px;border-radius:8px;background:rgba(255,255,255,.04);border:1px solid rgba(255,255,255,.08)', '');
    help.appendChild(element('summary', 'cursor:pointer;font-weight:600', w.helpTitle));
    w.help.forEach(function (step) { help.appendChild(element('div', 'margin-top:4px;opacity:.9', step)); });
    help.appendChild(element('div', 'margin-top:6px;opacity:.7;font-size:12px', w.guide));
    box.appendChild(help);
    box.appendChild(element('div', 'font-weight:600;margin-bottom:6px', w.modesTitle));
    var cards = element('div', 'display:flex;gap:8px;margin-bottom:12px;flex-wrap:wrap');
    modeCards(state).forEach(function (card) {
      var item = element('div', 'flex:1;min-width:180px;padding:10px;border-radius:8px;background:rgba(255,255,255,.06);border:1px solid rgba(255,255,255,.1);' + (card.soon ? 'opacity:.6' : ''));
      item.appendChild(element('div', 'font-weight:600;margin-bottom:4px', w[card.id]));
      item.appendChild(element('div', 'margin-bottom:6px;opacity:.85', card.soon ? w.soon : (card.on ? w.modeOn : w.modeOff)));
      var toggle = element('button', BUTTON, card.on ? w.turnOff : w.turnOn);
      toggle.disabled = card.disabled || !modesCfg;
      toggle.onclick = function () { modeAsk(card.id, !card.on); };
      item.appendChild(toggle);
      cards.appendChild(item);
    });
    box.appendChild(cards);
    if (modePending) {
      var ask = element('div', 'margin-bottom:12px;padding:8px;border-radius:6px;background:rgba(245,165,36,.14)');
      ask.appendChild(element('div', 'margin-bottom:6px', w.warnSub));
      var yes = element('button', BUTTON, w.confirm);
      yes.onclick = function () { modeApply(modePending); };
      var no = element('button', BUTTON, w.cancel);
      no.onclick = function () { modePending = null; drawRooms(); };
      ask.appendChild(yes);
      ask.appendChild(no);
      box.appendChild(ask);
    }
  }
  // The phrases of an open room stay on this computer, so they can be copied again and again (the server keeps only
  // hashes of the codes, never the codes).
  var PHRASE_KEY = 'mcp.roomPhrases';
  function loadPhrases() {
    try { return JSON.parse(localStorage.getItem(PHRASE_KEY) || '{}') || {}; } catch (e) { return {}; }
  }
  function savePhrases(room, list) {
    try { var all = loadPhrases(); all[String(room)] = list; localStorage.setItem(PHRASE_KEY, JSON.stringify(all)); } catch (e) { /* no storage: the phrases are shown for this session only */ }
  }
  function drawPhrases(box, w) {
    var saved = loadPhrases();
    var groups = [];
    roomList.forEach(function (room) {
      var list = saved[String(room.room)];
      if (list && list.length) groups.push({ room: room.room, list: list });
    });
    if (!groups.length && roomPhrases.length) groups.push({ room: '', list: roomPhrases });
    groups.forEach(function (g) {
      var shown = element('div', 'margin-bottom:10px;padding:10px;border-radius:12px;background:rgba(113,222,177,.12);border:1px solid rgba(113,222,177,.25)');
      shown.appendChild(element('div', 'margin-bottom:6px;font-weight:600', (g.room ? '#' + g.room + ' · ' : '') + w.phraseTitle));
      g.list.forEach(function (p) {
        var line = element('div', 'margin-bottom:8px');
        line.appendChild(element('div', 'font-weight:600;margin-bottom:2px', p.role));
        line.appendChild(element('div', 'font-family:Consolas,monospace;word-break:break-word;margin-bottom:4px', p.phrase));
        var copy = element('button', BUTTON, w.phraseCopy);
        copy.onclick = function () {
          if (navigator.clipboard) navigator.clipboard.writeText(p.phrase);
          copy.textContent = w.phraseCopied;
          setTimeout(function () { copy.textContent = w.phraseCopy; }, 1500);
        };
        line.appendChild(copy);
        shown.appendChild(line);
      });
      box.appendChild(shown);
    });
  }  function tokenSelect(byPhrase) {
    var select = element('select', FIELD);
    if (byPhrase) { var none = element('option', '', rwords().byPhrase); none.value = ''; select.appendChild(none); }
    roomTokens.forEach(function (t) { var opt = element('option', '', String(t.name)); opt.value = String(t.id); select.appendChild(opt); });
    return select;
  }
  function drawRooms() {
    if (!document.body) { document.addEventListener('DOMContentLoaded', drawRooms, { once: true }); return; }
    var old = document.getElementById('mcp-rooms');
    if (old) old.remove();
    if (!roomsOpen) { showDashboard(); markRoomsButton(); return; }
    var w = rwords();
    var veil = element('div', 'display:flex;flex-direction:column;gap:12px;min-height:0;flex:1;overflow:auto;font:13px system-ui,sans-serif;color:#e6edf7');
    veil.id = 'mcp-rooms';
    var box = element('div', 'padding:18px;flex:none');
    box.className = 'relative rounded-2xl liquid-glass-card border border-white/10';
    var head = element('div', 'display:flex;justify-content:space-between;align-items:center;margin-bottom:10px');
    head.appendChild(element('div', 'font-size:17px;font-weight:600', w.title));
    var close = element('button', BUTTON, w.close);
    close.onclick = function () { roomsOpen = false; roomCode = ''; roomPhrases = []; roomReport = null; drawRooms(); };
    head.appendChild(close);
    box.appendChild(head);
    if (roomNote) box.appendChild(element('div', 'margin-bottom:10px;padding:8px;border-radius:6px;background:rgba(255,255,255,.06);word-break:break-word', roomNote));
    drawModes(box, w);
    drawPhrases(box, w);
    if (roomCode) {
      var shown = element('div', 'margin-bottom:10px;padding:8px;border-radius:6px;background:rgba(113,222,177,.12)');
      shown.appendChild(element('div', 'margin-bottom:6px', w.code));
      shown.appendChild(element('div', 'font-family:Consolas,monospace;word-break:break-all;margin-bottom:6px', roomCode));
      var copy = element('button', BUTTON, w.copy);
      copy.onclick = function () { if (navigator.clipboard) navigator.clipboard.writeText(roomCode); };
      var hide = element('button', BUTTON, w.hide);
      hide.onclick = function () { roomCode = ''; drawRooms(); };
      shown.appendChild(copy);
      shown.appendChild(hide);
      box.appendChild(shown);
    }
    if (roomReport) {
      var rep = element('div', 'margin-bottom:10px;padding:8px;border-radius:6px;background:rgba(255,255,255,.06)');
      rep.appendChild(element('div', 'font-weight:600;margin-bottom:4px', '#' + roomReport.room + ' · ' + w.report + ' ' + roomReport.id));
      rep.appendChild(element('div', 'white-space:pre-wrap;word-break:break-word', roomReport.body == null ? w.noreport : String(roomReport.body)));
      var hideReport = element('button', BUTTON, w.hide);
      hideReport.onclick = function () { roomReport = null; drawRooms(); };
      rep.appendChild(hideReport);
      box.appendChild(rep);
    }
    var canOpen = modeCanOpen(modesCfg);
    if (!canOpen) box.appendChild(element('div', 'margin-bottom:10px;color:#f5a524', w.off));
    var form = element('div', 'display:flex;flex-wrap:wrap;gap:6px;align-items:center;margin-bottom:14px');
    var goal = element('input', FIELD + ';flex:1;min-width:220px');
    goal.placeholder = w.goal;
    goal.maxLength = 2048;
    var coordinator = tokenSelect(true);
    var names = element('input', FIELD + ';flex:1;min-width:180px');
    names.placeholder = w.names;
    names.maxLength = 300;
    var checks = element('textarea', FIELD + ';flex-basis:100%;min-height:54px;resize:vertical');
    checks.placeholder = w.checks;
    checks.title = w.checks;
    checks.maxLength = 3000;    var count = element('input', FIELD + ';width:150px');
    count.type = 'number';
    count.min = '1';
    count.max = '63';
    count.value = '';
    count.title = w.rolesCount;
    count.placeholder = w.rolesCount;
    coordinator.title = w.coordinator;
    var open = element('button', BUTTON, w.open);
    open.disabled = !canOpen;
    if (!canOpen) open.style.opacity = '.5';
    open.onclick = function () {
      if (!goal.value.trim()) return;
      roomDo(roomFrame(goal.value, names.value, count.value, String(document.documentElement.lang || 'ru').slice(0, 2), coordinator.value, checks.value));
    };
    form.appendChild(goal);
    form.appendChild(names);
    form.appendChild(checks);
    form.appendChild(coordinator);
    form.appendChild(count);
    form.appendChild(open);
    box.appendChild(form);
    if (!roomList.length) box.appendChild(element('div', 'opacity:.75', w.empty));
    roomList.forEach(function (room) {
      var card = element('div', 'border-top:1px solid #333;padding:10px 0');
      card.appendChild(element('div', 'font-weight:600;margin-bottom:6px;word-break:break-word', '#' + room.room + ' · ' + String(room.goal || '')));
      // SPEC-021: a member's seat is revoked; a pending handoff is cancelled; a task is handed off.
      var lines = roomLines(room, String(document.documentElement.lang || 'ru'));
      (room.members || []).forEach(function (m, at) {
        var seat = element('div', 'display:flex;gap:6px;align-items:center;opacity:.9');
        seat.appendChild(element('div', 'flex:1', lines.members[at]));
        if (m.token && m.state !== 'revoked' && !room.closed) {
          var revoke = element('button', BUTTON, w.revoke);
          revoke.onclick = function () { roomDo({ type: 'room:revoke', room: room.room, token: String(m.token) }); };
          seat.appendChild(revoke);
        }
        card.appendChild(seat);
      });
      var freeText = lines.free.concat(room.more ? [w.noLimit] : []);
      if (freeText.length) card.appendChild(element('div', 'opacity:.8;margin-top:4px', w.free + ': ' + freeText.join(', ')));
      (room.handoffs || []).forEach(function (h) {
        var pass = element('div', 'display:flex;gap:6px;align-items:center;margin-top:4px;opacity:.9');
        pass.appendChild(element('div', 'flex:1', '#' + h.source + ' ↪ #' + h.next + ' → ' + String(h.to) + ' · ' + String(h.state)));
        if (h.state === 'pending') {
          var cancel = element('button', BUTTON, w.cancel);
          cancel.onclick = function () { roomDo({ type: 'room:cancel', room: room.room, next: Number(h.next) }); };
          pass.appendChild(cancel);
        }
        card.appendChild(pass);
      });
      (room.tasks || []).forEach(function (t) {
        var line = element('div', 'display:flex;gap:6px;align-items:center;margin-top:4px');
        line.appendChild(element('div', 'flex:1', '#' + t.id + ' → ' + String(t.to) + ' · ' + String(t.phase)));
        var read = element('button', BUTTON, w.report);
        read.onclick = function () { roomDo({ type: 'room:report', room: room.room, id: t.id }); };
        var accept = element('button', BUTTON, w.accept);
        accept.disabled = t.phase !== 'reported';
        accept.onclick = function () { roomDo({ type: 'room:accept', room: room.room, id: t.id }); };
        line.appendChild(read);
        line.appendChild(accept);
        card.appendChild(line);
      });
      var seats = (room.members || []).filter(function (m) { return m.token && m.state === 'joined'; });
      if ((room.tasks || []).length && seats.length && !room.closed) {
        var hand = element('div', 'display:flex;flex-wrap:wrap;gap:6px;align-items:center;margin-top:8px');
        var source = element('select', FIELD);
        source.title = w.from;
        room.tasks.forEach(function (t) { var o = element('option', '', '#' + t.id); o.value = String(t.id); source.appendChild(o); });
        var target = element('select', FIELD);
        target.title = w.to;
        seats.forEach(function (m) { var o = element('option', '', String(m.name) + ' · ' + String(m.role)); o.value = String(m.token); target.appendChild(o); });
        var top = 0;
        (room.tasks || []).forEach(function (t) { top = Math.max(top, Number(t.id) || 0); });
        (room.handoffs || []).forEach(function (h) { top = Math.max(top, Number(h.next) || 0); });
        var next = element('input', FIELD + ';width:70px');
        next.type = 'number';
        next.min = '1';
        next.title = w.next;
        next.value = String(top + 1);
        var brief = element('textarea', FIELD + ';flex:1;min-width:220px;min-height:54px;resize:vertical');
        brief.placeholder = w.brief;
        brief.maxLength = 4096;
        var excerpt = element('textarea', FIELD + ';flex:1;min-width:220px;min-height:54px;resize:vertical');
        excerpt.placeholder = w.excerpt;
        excerpt.maxLength = 4096;
        var review = element('input', '');
        review.type = 'checkbox';
        var reviewLabel = element('label', 'display:flex;gap:4px;align-items:center', '');
        reviewLabel.appendChild(review);
        reviewLabel.appendChild(document.createTextNode(w.review));
        var send = element('button', BUTTON, w.handoff);
        send.onclick = function () {
          var n = parseInt(next.value, 10);
          if (!(n > 0) || !target.value || !brief.value.trim()) return;
          roomDo({ type: 'room:handoff', room: room.room, source: Number(source.value), next: n, to: target.value, brief: brief.value.trim(), excerpt: excerpt.value.trim(), review: review.checked });
        };
        [source, target, next, brief, excerpt, reviewLabel, send].forEach(function (x) { hand.appendChild(x); });
        var extra = element('details', 'margin-top:8px');
        extra.appendChild(element('summary', 'cursor:pointer;opacity:.85', w.handoffTitle));
        extra.appendChild(element('div', 'opacity:.7;font-size:12px;margin:4px 0 6px', w.handoffHelp));
        extra.appendChild(hand);
        card.appendChild(extra);
      }
      var row = element('div', 'display:flex;flex-wrap:wrap;gap:6px;align-items:center;margin-top:8px');
      var who = tokenSelect();
      var role = element('input', FIELD + ';width:140px');
      role.placeholder = w.role;
      role.maxLength = 96;
      var invite = element('button', BUTTON, w.invite);
      invite.disabled = !roomTokens.length;
      invite.onclick = function () { if (who.value && role.value.trim()) roomDo({ type: 'room:invite', room: room.room, token: who.value, role: role.value.trim() }); };
      var shut = element('button', BUTTON, w.closeRoom);
      shut.onclick = function () { roomDo({ type: 'room:close', room: room.room }); };
      if (canInvite(roomTokens)) { row.appendChild(who); row.appendChild(role); row.appendChild(invite); }
      row.appendChild(shut);
      card.appendChild(row);
      box.appendChild(card);
    });
    veil.appendChild(box);
    mountRooms(veil);
    markRoomsButton();
  }
  function roomAnswer(message) {
    var frame = message.payload || {};
    var then = roomWaiting[frame.request_id];
    if (!then) return;
    delete roomWaiting[frame.request_id];
    then(frame);
  }
  tauri.event.listen('room:event', roomAnswer);
  tauri.event.listen('token:event', roomAnswer);
  tauri.event.listen('rooms:open', function () {
    roomsOpen = true;
    roomNote = '';
    roomCode = '';
    roomReport = null;
    drawRooms();
    roomRefresh();
    roomWatch();
  });

  // SPEC-021-rooms-2 FR-10: the panel is reachable from the window too, not only from the tray menu.
  // The rooms are one icon beside the Settings button, in its own classes; the words are
  // in the tooltip. The tokens are not here: the owner key is enough for the rooms, the tray keeps the tokens.
  // The rooms take the place of the endpoints, the monitor and the logs in the same window, and the icon beside
  // Settings brings them back: it is lit while the rooms are shown.
  function roomsHost() { return document.querySelector('main.dashboard'); }
  function hideDashboard(host) {
    for (var i = 1; i < host.children.length; i += 1) {
      var c = host.children[i];
      if (c.id === 'mcp-rooms') continue;
      if (c.getAttribute('data-mcp-hid') !== '1') { c.setAttribute('data-mcp-hid', '1'); c.setAttribute('data-mcp-display', c.style.display || ''); }
      c.style.display = 'none';
    }
  }
  function showDashboard() {
    var hidden = document.querySelectorAll('[data-mcp-hid="1"]');
    for (var i = 0; i < hidden.length; i += 1) {
      hidden[i].style.display = hidden[i].getAttribute('data-mcp-display') || '';
      hidden[i].removeAttribute('data-mcp-hid');
    }
  }
  function mountRooms(view) {
    var host = roomsHost();
    if (!host) { document.body.appendChild(view); return; }
    hideDashboard(host);
    host.appendChild(view);
  }
  function markRoomsButton() {
    var b = document.getElementById('mcp-rooms-btn');
    if (!b) return;
    var lit = 'hsl(var(--primary, 187 72% 71%) / ';
    b.setAttribute('aria-pressed', roomsOpen ? 'true' : 'false');
    b.style.background = roomsOpen ? lit + '.22)' : '';
    b.style.borderColor = roomsOpen ? lit + '.65)' : '';
    b.style.color = roomsOpen ? lit + '1)' : '';
  }
  function keepRooms() {
    markRoomsButton();
    if (!roomsOpen) return;
    var host = roomsHost();
    if (host) hideDashboard(host);
    if (!document.getElementById('mcp-rooms')) drawRooms();
  }
  var ROOMS_ICON = '<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="2.6" fill="#71DEB1" stroke="none"/><circle cx="5" cy="6" r="2"/><circle cx="19" cy="6" r="2"/><circle cx="12" cy="20" r="2"/><path d="M6.6 7.4l3.6 3.2M17.4 7.4l-3.6 3.2M12 14.6v3.4"/></svg>';
  function roomsButton() {
    if (!document.body) { document.addEventListener('DOMContentLoaded', roomsButton, { once: true }); return; }
    function ensure() {
      if (document.getElementById('mcp-rooms-btn')) { keepRooms(); return; }
      var model = Array.prototype.slice.call(document.querySelectorAll('button')).filter(function (x) { return /^(Настройки|Налаштування|Settings)$/i.test(String(x.innerText || '').trim()); })[0];
      if (!model || !model.parentNode) return;
      var open = model.cloneNode(false);
      open.removeAttribute('aria-haspopup');
      open.id = 'mcp-rooms-btn';
      open.title = roomsTip(String(document.documentElement.lang || 'ru').slice(0, 2));
      open.innerHTML = ROOMS_ICON;
      open.style.padding = '0 10px';
      open.onclick = function () {
        if (roomsOpen) { roomsOpen = false; roomCode = ''; roomPhrases = []; roomReport = null; drawRooms(); return; }
        roomsOpen = true;
        roomNote = '';
        roomCode = '';
        roomReport = null;
        drawRooms();
        roomRefresh();
        roomWatch();
      };
      model.parentNode.insertBefore(open, model);
    }    ensure();
    setInterval(ensure, 1000);
  }  roomsButton();

  // SPEC-017: connecting MCP clients, opened from the tray. A token made here goes into the client's
  // file and nowhere else: it is not shown, kept or logged.
  var CWORDS = {
    en: { title: 'Connect a client', close: 'Close', connect: 'Connect', undo: 'Undo the last write', read: 'read only', full: 'full', right: 'Right of a new token:', missing: 'Not found on this PC.', fresh: 'The file is not there yet: it will be created.', add: 'The entry mcp-terminal will be added; nothing else changes.', same: 'Connected already.', taken: 'The file has another entry named mcp-terminal: nothing is changed.', invalid: 'The file cannot be read safely, nothing is changed: ', oauth: 'OAuth: only the address goes into the files; each client asks for consent on its first call.', token: 'A token named after the client is created and written into its file.', off: 'Turn ACCESS_TOKENS or OAUTH on in the settings first.', stopped: 'The server is not running: start it first.', done: 'Done: restart the client or refresh its MCP list.', undone: 'The file is back as it was.', noserver: 'The server did not take the command.', claudeCode: 'Close Claude Code before connecting: it rewrites this file while it runs.', claude: 'Claude Desktop: its file takes local commands only; a remote server is added in its settings as a connector (a later step).', desktop: 'Claude Desktop (through the tunnel)', need_server: 'Start the server.', need_tunnel: 'Start a tunnel with an https address.', need_oauth: 'Turn ACCESS_TOKENS and OAUTH on.', need_approvals: 'Turn APPROVALS on: the server is reachable from the internet.', unstable: 'The tunnel address changes on each start: the connector then has to be added again. A fixed domain avoids it.', changed: 'The tunnel address changed since the last copy; add the connector again. Before: ', steps: '1. Copy the address.\n2. Claude Desktop: Settings > Connectors > Add custom connector.\n3. Paste the address, choose OAuth.\n4. Allow on the consent card here (read only unless you choose full).', dcr: 'OAuth client: automatic registration (DCR).', cimd: "OAuth client: Claude's published identity (CIMD) or automatic registration.", copyUrl: 'Copy the address', copied: 'Copied.', openClaude: 'Open connectors', check: 'Check in the browser', bridge: 'For the experienced: a local bridge npx mcp-remote <address> in claude_desktop_config.json; the card does not write it, and no secret goes into its arguments.' },
    ru: { title: 'Подключить клиент', close: 'Закрыть', connect: 'Подключить', undo: 'Отменить последнюю запись', read: 'только чтение', full: 'полный', right: 'Право нового токена:', missing: 'Не найден на этом ПК.', fresh: 'Файла ещё нет: он будет создан.', add: 'Будет добавлена запись mcp-terminal, остальное не меняется.', same: 'Уже подключён.', taken: 'В файле уже есть другая запись mcp-terminal: ничего не меняется.', invalid: 'Файл нельзя безопасно прочитать, ничего не меняется: ', oauth: 'OAuth: в файлы пишется только адрес; согласие клиент спросит при первом вызове.', token: 'Будет создан токен с именем клиента и записан в его файл.', off: 'Сначала включите ACCESS_TOKENS или OAUTH в настройках.', stopped: 'Сервер не запущен: сначала запустите его.', done: 'Готово: перезапустите клиент или обновите список MCP.', undone: 'Файл возвращён как был.', noserver: 'Сервер не принял команду.', claudeCode: 'Закройте Claude Code перед подключением: он переписывает этот файл, пока работает.', claude: 'Claude Desktop: его файл принимает только локальные команды; удалённый сервер добавляется в его настройках как коннектор (следующий шаг).', desktop: 'Claude Desktop (через туннель)', need_server: 'Запустите сервер.', need_tunnel: 'Запустите туннель с адресом https.', need_oauth: 'Включите ACCESS_TOKENS и OAUTH.', need_approvals: 'Включите APPROVALS: сервер доступен из интернета.', unstable: 'Адрес туннеля меняется при каждом запуске: коннектор придётся добавить заново. Постоянный домен это убирает.', changed: 'Адрес туннеля изменился с прошлого копирования; добавьте коннектор заново. Был: ', steps: '1. Скопируйте адрес.\n2. Claude Desktop: Settings > Connectors > Add custom connector.\n3. Вставьте адрес, выберите OAuth.\n4. Разрешите на карточке согласия здесь (только чтение, если не выбран полный доступ).', dcr: 'OAuth-клиент: автоматическая регистрация (DCR).', cimd: "OAuth-клиент: Claude's published identity (CIMD) или автоматическая регистрация.", copyUrl: 'Скопировать адрес', copied: 'Скопировано.', openClaude: 'Открыть коннекторы', check: 'Проверить в браузере', bridge: 'Для опытных: локальный мост npx mcp-remote <адрес> в claude_desktop_config.json; карточка его не пишет, и секрет в его аргументы не идёт.' },
  };
  CWORDS.uk = CWORDS.ru;
  var clientsOpen = false;
  var clientInfo = null;
  var clientNote = '';
  var clientBusy = '';
  var clientScope = 'read';
  var clientWaiting = null;
  // SPEC-017, third slice: Claude Desktop through a tunnel.
  var clientDesktop = null;
  function cwords() {
    var lang = String(document.documentElement.lang || navigator.language || 'en').slice(0, 2).toLowerCase();
    return CWORDS[lang] || CWORDS.en;
  }
  function clientRefresh() {
    invoke('client_check').then(function (info) { clientInfo = info; drawClients(); }, function (error) { clientNote = String(error); drawClients(); });
    invoke('client_desktop').then(function (info) { clientDesktop = info; drawClients(); }, function () {});
  }
  function clientDone(result, okText) {
    var w = cwords();
    clientBusy = '';
    clientNote = result && result.ok ? (result.same ? w.same : okText || w.done) : String((result && result.message) || '');
    clientRefresh();
  }
  function clientFailed(error) { clientDone({ ok: false, message: String(error) }); }
  function clientConnect(c) {
    var w = cwords();
    if (!clientInfo || clientBusy) return;
    clientBusy = c.client;
    clientNote = '';
    if (clientInfo.mode === 'token') {
      asked += 1;
      clientWaiting = { id: 'cl-' + asked, client: c.client };
      invoke('history_command', { frame: { type: 'token:create', request_id: clientWaiting.id, name: String(c.title), scope: clientScope } }).then(function (sent) {
        if (!sent) { clientWaiting = null; clientDone({ ok: false, message: w.noserver }); }
      }, function (error) { clientWaiting = null; clientFailed(error); });
    } else {
      invoke('client_write', { client: c.client }).then(function (result) { clientDone(result); }, clientFailed);
    }
    drawClients();
  }
  function clientUndo(c) {
    var w = cwords();
    if (clientBusy) return;
    clientBusy = c.client;
    invoke('client_undo', { client: c.client }).then(function (result) {
      if (result && result.ok && result.token_id) tokenAsk({ type: 'token:revoke', id: String(result.token_id) });
      clientDone(result, w.undone);
    }, clientFailed);
  }
  function drawClients() {
    if (!document.body) { document.addEventListener('DOMContentLoaded', drawClients, { once: true }); return; }
    var old = document.getElementById('mcp-clients');
    if (old) old.remove();
    if (!clientsOpen) return;
    var w = cwords();
    var info = clientInfo || {};
    var veil = element('div', 'position:fixed;inset:0;z-index:2147483646;background:rgba(0,0,0,.55);display:flex;align-items:center;justify-content:center;font:13px system-ui,sans-serif');
    veil.id = 'mcp-clients';
    var box = element('div', 'width:min(680px,94vw);max-height:84vh;overflow:auto;background:#1e1f24;color:#eee;border-radius:10px;padding:18px;box-shadow:0 10px 40px rgba(0,0,0,.6)');
    var head = element('div', 'display:flex;justify-content:space-between;align-items:center;margin-bottom:10px');
    head.appendChild(element('div', 'font-size:17px;font-weight:600', w.title));
    var close = element('button', BUTTON, w.close);
    close.onclick = function () { clientsOpen = false; drawClients(); };
    head.appendChild(close);
    box.appendChild(head);
    if (clientNote) box.appendChild(element('div', 'margin-bottom:10px;padding:8px;border-radius:6px;background:#2b2d33;word-break:break-word', clientNote));
    if (info.url) box.appendChild(element('div', 'font-family:Consolas,monospace;opacity:.8;margin-bottom:6px', String(info.url)));
    if (clientInfo && !info.running) box.appendChild(element('div', 'margin-bottom:6px;color:#f5a524', w.stopped));
    box.appendChild(element('div', 'margin-bottom:10px;' + (info.mode === 'off' ? 'color:#f5a524' : 'opacity:.85'), w[info.mode] || ''));
    if (info.mode === 'token') {
      var rights = element('div', 'display:flex;gap:6px;align-items:center;margin-bottom:10px');
      rights.appendChild(element('div', '', w.right));
      var scope = element('select', FIELD);
      [['read', w.read], ['full', w.full]].forEach(function (o) { var opt = element('option', '', o[1]); opt.value = o[0]; if (o[0] === clientScope) opt.selected = true; scope.appendChild(opt); });
      scope.onchange = function () { clientScope = scope.value === 'full' ? 'full' : 'read'; };
      rights.appendChild(scope);
      box.appendChild(rights);
    }
    (info.clients || []).forEach(function (c) {
      var card = element('div', 'border-top:1px solid #333;padding:10px 0');
      card.appendChild(element('div', 'font-weight:600;margin-bottom:4px', String(c.title)));
      if (c.path) card.appendChild(element('div', 'font-family:Consolas,monospace;word-break:break-all;opacity:.8;margin-bottom:4px', String(c.path)));
      var state = { missing: w.missing, 'new': w.fresh, add: w.add, same: w.same, taken: w.taken, invalid: w.invalid + String(c.message || '') }[c.state];
      if (state) card.appendChild(element('div', 'margin-bottom:6px', state));
      if (c.client === 'claude-code' && (c.state === 'new' || c.state === 'add')) card.appendChild(element('div', 'margin-bottom:6px;color:#f5a524', w.claudeCode));
      var row = element('div', 'display:flex;flex-wrap:wrap;gap:6px;align-items:center');
      var ready = c.state === 'new' || c.state === 'add';
      var connect = element('button', BUTTON, clientBusy === c.client ? '…' : w.connect);
      connect.disabled = !!clientBusy || !ready || !info.running || info.mode === 'off';
      if (connect.disabled) connect.style.opacity = '.5';
      connect.onclick = function () { clientConnect(c); };
      row.appendChild(connect);
      if (c.undo) {
        var undo = element('button', BUTTON, w.undo);
        undo.disabled = !!clientBusy;
        undo.onclick = function () { clientUndo(c); };
        row.appendChild(undo);
      }
      card.appendChild(row);
      box.appendChild(card);
    });
    var d = clientDesktop;
    var desk = element('div', 'border-top:1px solid #333;padding-top:8px');
    desk.appendChild(element('div', 'font-weight:600;margin-bottom:4px', w.desktop));
    if (d) {
      if (d.url) desk.appendChild(element('div', 'font-family:Consolas,monospace;word-break:break-all;opacity:.85;margin-bottom:4px', String(d.url)));
      (d.missing || []).forEach(function (m) { desk.appendChild(element('div', 'color:#f5a524;margin-bottom:2px', w['need_' + m] || String(m))); });
      if (d.url && !d.stable) desk.appendChild(element('div', 'color:#f5a524;margin-bottom:4px', w.unstable));
      if (d.changed) desk.appendChild(element('div', 'color:#f5a524;margin-bottom:4px;word-break:break-all', w.changed + String(d.previous || '')));
      if (d.ready) {
        desk.appendChild(element('div', 'white-space:pre-wrap;margin:4px 0', w.steps));
        desk.appendChild(element('div', 'opacity:.85;margin-bottom:6px', d.cimd ? w.cimd : w.dcr));
      }
      var drow = element('div', 'display:flex;flex-wrap:wrap;gap:6px;align-items:center;margin-bottom:6px');
      var copyIt = element('button', BUTTON, w.copyUrl);
      copyIt.disabled = !d.ready;
      if (copyIt.disabled) copyIt.style.opacity = '.5';
      copyIt.onclick = function () {
        invoke('client_desktop_copy').then(function (r) { clientNote = r && r.ok ? w.copied : String((r && r.message) || ''); clientRefresh(); }, clientFailed);
      };
      drow.appendChild(copyIt);
      var openIt = element('button', BUTTON, w.openClaude);
      openIt.onclick = function () { invoke('open_external', { url: 'https://claude.ai/settings/connectors' }); };
      drow.appendChild(openIt);
      if (d.check) {
        var checkIt = element('button', BUTTON, w.check);
        checkIt.onclick = function () { invoke('open_external', { url: String(d.check) }); };
        drow.appendChild(checkIt);
      }
      desk.appendChild(drow);
    }
    desk.appendChild(element('div', 'opacity:.7', w.bridge));
    box.appendChild(desk);
    veil.appendChild(box);
    document.body.appendChild(veil);
  }
  tauri.event.listen('clients:open', function () {
    clientsOpen = true;
    clientNote = '';
    clientInfo = null;
    drawClients();
    clientRefresh();
  });
  tauri.event.listen('token:event', function (message) {
    var frame = message.payload || {};
    if (!clientWaiting || frame.request_id !== clientWaiting.id) return;
    var client = clientWaiting.client;
    clientWaiting = null;
    if (!(frame.ok && frame.secret)) {
      clientDone({ ok: false, message: String(frame.error || '') + ': ' + String(frame.message || '') });
      return;
    }
    var id = frame.token && frame.token.id ? String(frame.token.id) : null;
    invoke('client_write', { client: client, secret: String(frame.secret), tokenId: id }).then(function (result) {
      if (id && !(result && result.ok && !result.same)) tokenAsk({ type: 'token:revoke', id: id });
      clientDone(result);
    }, function (error) {
      if (id) tokenAsk({ type: 'token:revoke', id: id });
      clientFailed(error);
    });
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
