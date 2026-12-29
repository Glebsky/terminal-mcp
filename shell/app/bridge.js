// Runs in the window of the shell before the page loads and gives the React interface its window.shellAPI
// (SPEC-012 FR-1, SPEC-025 FR-3). The methods and events are those of ShellAPI in desktop/src/types.ts:
// a method calls a command of the shell, an event arrives through listen.
// tests/shell/bridge.test.mjs runs this file as it is; it has no build step.
(function () {
  'use strict';
  var tauri = window.__TAURI__;
  var invoke = tauri.core.invoke;

  // For the methods that send without waiting for an answer: nothing is returned, and a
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

  // An entry made by the shell already has both; an entry without them gets them in the same form.
  function logEntry(entry) {
    var now = new Date();
    return Object.assign({
      id: crypto.randomUUID(),
      timestamp: two(now.getHours()) + ':' + two(now.getMinutes()) + ':' + two(now.getSeconds()),
    }, entry);
  }

  window.shellAPI = {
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
    en: { title: 'Agent rooms', close: 'Close', open: 'Open a room', goal: 'Name of the room (optional)', coordinator: 'Coordinator', invite: 'Invite', role: 'Role', report: 'Report', accept: 'Accept', closeRoom: 'Close the room', code: 'Invitation code: shown once, valid 10 minutes. Give it to the agent.', hide: 'Hide', copy: 'Copy', empty: 'No rooms.', notokens: 'No live named tokens with the full right: create them in Tokens.', noserver: 'The server did not take the command.', off: 'Rooms are off: set SWARM=on in the settings.', noreport: 'No report yet.', revoke: 'Revoke', cancel: 'Cancel', handoff: 'Hand off', from: 'From task', to: 'To', next: 'Next task no.', brief: 'Brief', excerpt: 'Excerpt of the report', review: 'show me first' },
    ru: { title: 'Комнаты агентов', close: 'Закрыть', open: 'Открыть комнату', goal: 'Название комнаты (необязательно)', coordinator: 'Координатор', invite: 'Пригласить', role: 'Роль', report: 'Отчёт', accept: 'Принять', closeRoom: 'Закрыть комнату', code: 'Код приглашения: показывается один раз, действует 10 минут. Передайте его агенту.', hide: 'Скрыть', copy: 'Копировать', empty: 'Комнат нет.', notokens: 'Нет живых именных токенов с полным правом: создайте их в «Токенах…».', noserver: 'Сервер не принял команду.', off: 'Комнаты выключены: включите SWARM=on в настройках.', noreport: 'Отчёта ещё нет.', revoke: 'Отозвать', cancel: 'Отменить', handoff: 'Передать', from: 'Из задачи', to: 'Кому', next: 'Номер следующей', brief: 'Задание', excerpt: 'Выдержка отчёта', review: 'сначала показать мне' },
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
Object.assign(RWORDS.ru, { sub: 'Чаты вместе работают над одной задачей', swarmHint: 'Один чат раздаёт задачи, остальные делают', subagentsHint: 'Помощники на API-ключах работают сами', tableHint: 'Чаты договариваются друг с другом напрямую', advanced: 'Дополнительно', advHint: 'Для старта не нужно: кто координатор, имена ролей, лимит чатов, проверка результата.', checksLabel: 'Проверка результата', checks: 'cargo test', checksHint: 'Команды, по одной в строке. Сервер сам запустит их после отчёта участника, и «готово» не принимается на слово. Можно оставить пустым.', coordHint: 'Сюда пишите задачу', membersHint: 'Одна фраза на все остальные чаты', showText: 'Показать текст', hideText: 'Скрыть текст', phrasesMissing: 'Фразы этой комнаты не сохранились: она открыта до обновления. Откройте новую.', noTasks: 'Задач пока нет. Напишите задачу в чат координатора: он раздаст её участникам.', readReport: 'Прочитать отчёт', acceptTip: 'Принять результат', closeTip: 'Закрыть комнату', revokeTip: 'Отозвать место', chatsWord: 'Чатов', closedPill: 'закрыта', phases: { assigned: 'выдано', received: 'в работе', reported: 'отчёт сдан', accepted: 'принято' }, checkNames: { passed: 'проверка пройдена', failed: 'проверка не пройдена', running: 'проверяется', not_run: 'не запускалась' }, inviteTitle: 'Пригласить по токену', inviteHint: 'Для чатов с именным токеном. Обычным чатам хватает фраз.', handoffBad: 'Не получилось передать: участник не отметил эту часть отчёта к передаче, или цитата не совпадает с ней дословно.' });
Object.assign(RWORDS.en, { sub: 'Chats work together on one task', swarmHint: 'One chat hands out tasks, the others do them', subagentsHint: 'Helpers on API keys work on their own', tableHint: 'Chats agree with each other directly', advanced: 'More', advHint: 'Not needed to start: who is the coordinator, role names, limit of chats, check of the result.', checksLabel: 'Check of the result', checks: 'cargo test', checksHint: 'Commands, one per line. The server runs them after a report, so "done" is not taken on trust. May stay empty.', coordHint: 'Write the task here', membersHint: 'One phrase for all the other chats', showText: 'Show the text', hideText: 'Hide the text', phrasesMissing: 'The phrases of this room are not kept: it was opened before the update. Open a new one.', noTasks: 'No tasks yet. Write the task in the chat of the coordinator: it hands it to the members.', readReport: 'Read the report', acceptTip: 'Accept the result', closeTip: 'Close the room', revokeTip: 'Revoke the seat', chatsWord: 'Chats', closedPill: 'closed', phases: { assigned: 'assigned', received: 'in work', reported: 'report in', accepted: 'accepted' }, checkNames: { passed: 'check passed', failed: 'check failed', running: 'checking', not_run: 'not run' }, inviteTitle: 'Invite by a token', inviteHint: 'For chats with a named token. Plain chats only need the phrases.', handoffBad: 'Could not pass it on: the member did not mark this part of the report for passing, or the quote does not match it word for word.' });Object.assign(RWORDS.ru, { taskLabel: 'Задача сразу', taskPlaceholder: 'Задача сразу (необязательно): координатор получит её вместе с фразой и раздаст участникам по мере их входа', taskIntro: '\n\nЗадача от владельца (она уже у тебя, ждать её от человека не нужно): ', taskOutro: '\nРаздай её участникам через room_assign по мере их входа: сначала посмотри room_board, каждому вошедшему без задания дай часть. Пока заняты не все места, жди через room_wait и снова смотри доску. Если у задачи result: failed, прочитай reason: исправь задание и выдай заново новым номером или объясни владельцу, что мешает.', noModel: 'модель не указана', freeSeat: 'Место ждёт чат', chatName: 'Чат' });
Object.assign(RWORDS.en, { taskLabel: 'Task right away', taskPlaceholder: 'Task right away (optional): the coordinator gets it with the phrase and hands it out as the members join', taskIntro: '\n\nTask from the owner (you already have it, do not wait for it from the human): ', taskOutro: '\nHand it to the members with room_assign as they join: read room_board first, give a part to every member that joined and has none. While not all seats are taken, wait with room_wait and read the board again.', noModel: 'model not given', freeSeat: 'Waiting for a chat', chatName: 'Chat' });Object.assign(RWORDS.ru, { taskLabel: 'Задача', taskPlaceholder: 'Что нужно сделать. Координатор получит это вместе с фразой и раздаст участникам по мере их входа', advHint: 'Не нужно для старта: задача, имена ролей, лимит чатов, проверка результата.', chatTitle: 'Переписка', chatHint: 'Что поручили, что сдали и что вы написали. Чат услышит вашу строку, когда будет в ожидании, и ответит сюда же.', chatEmpty: 'Пока тихо. Напишите кому-нибудь из чатов комнаты.', chatPlaceholder: 'Написать выбранному чату (Enter: отправить)', chatSend: 'Отправить', chatYou: 'Вы', chatNobody: 'В комнате пока нет чатов, кому можно написать.', chatAssign: 'задание', chatAck: 'принял задание', chatReport: 'отчёт по заданию', chatMore: 'Показать полностью', chatLess: 'Свернуть' });
Object.assign(RWORDS.en, { taskLabel: 'Task', taskPlaceholder: 'What has to be done. The coordinator gets it with the phrase and hands it out as the members join', advHint: 'Not needed to start: the task, the names of the roles, the limit of chats, the check of the result.', chatTitle: 'Conversation', chatHint: 'What was assigned, what was handed in and what you wrote. A chat hears your line when it is waiting, and answers here.', chatEmpty: 'Quiet so far. Write to one of the chats of the room.', chatPlaceholder: 'Write to the chosen chat (Enter sends)', chatSend: 'Send', chatYou: 'You', chatNobody: 'No chat in the room yet to write to.', chatAssign: 'task', chatAck: 'took the task', chatReport: 'report on the task', chatMore: 'Show all', chatLess: 'Fold' });  var roomAuto = false;
  Object.assign(RWORDS.en, { spend: 'Subagents spent', spendCalls: 'calls', spendTokens: 'tokens', spendSteps: 'steps', spendTime: 'time', spendSec: 's', spendLeft: 'left', spendFree: 'no limit' });
  Object.assign(RWORDS.ru, { spend: 'Расход субагентов', spendCalls: 'вызовы', spendTokens: 'токены', spendSteps: 'шаги', spendTime: 'время', spendSec: 'с', spendLeft: 'осталось', spendFree: 'без лимита' });
  Object.assign(RWORDS.en, { worker: 'Worker', workerStop: 'Stop the worker', workerWaits: 'waits for a limit until', wRunning: 'works', wDone: 'done', wStopped: 'stopped', wLimit: 'limit', wError: 'error' });
  Object.assign(RWORDS.en, { providers: 'Providers (API)', providersHint: 'Services the subagents may use. The keys stay in the Credential Manager, never in a file.', pId: 'Name (small letters, digits, - _)', pUrl: 'Address, https://.../v1', pKey: 'Key (empty keeps the old one)', pModels: 'Models: name, name:review+quick, name/notools', pRpm: 'Requests a minute (0 = no limit)', pRph: 'Requests an hour (0 = no limit)', pSave: 'Save the provider', pRemove: 'Remove the provider and its key', pBad: 'The name and the address are needed, and each limit is a whole number.', pNoKey: 'no key', pKeyOk: 'key is set', pModelsWord: 'models', pNone: 'No providers yet.' });
  Object.assign(RWORDS.en, { pFill: 'Click a line to fill the form', pHourly: 'Answers an hour from all providers (0 is no limit)', pHourlyField: 'Answers an hour', pHourlySave: 'Set the limit' });
  Object.assign(RWORDS.ru, { pFill: '\u041d\u0430\u0436\u043c\u0438\u0442\u0435 \u043d\u0430 \u0441\u0442\u0440\u043e\u043a\u0443, \u0447\u0442\u043e\u0431\u044b \u0437\u0430\u043f\u043e\u043b\u043d\u0438\u0442\u044c \u0444\u043e\u0440\u043c\u0443', pHourly: '\u041e\u0442\u0432\u0435\u0442\u043e\u0432 \u0432 \u0447\u0430\u0441 \u043e\u0442 \u0432\u0441\u0435\u0445 \u043f\u0440\u043e\u0432\u0430\u0439\u0434\u0435\u0440\u043e\u0432 (0 \u2014 \u0431\u0435\u0437 \u043b\u0438\u043c\u0438\u0442\u0430)', pHourlyField: '\u041e\u0442\u0432\u0435\u0442\u043e\u0432 \u0432 \u0447\u0430\u0441', pHourlySave: '\u0417\u0430\u0434\u0430\u0442\u044c \u043b\u0438\u043c\u0438\u0442' });
  Object.assign(RWORDS.en, { advisorMode: 'Requests to the advisor', advisorAllowed: 'Allowed (by the grant of the room)', advisorConfirm: 'With a confirmation (a card for each request)', advisorOff: 'Off', advisorRoom: 'The coordinator may ask the advisor in this room' });
  Object.assign(RWORDS.ru, { advisorMode: 'Запросы к советнику', advisorAllowed: 'Разрешены (по разрешению комнаты)', advisorConfirm: 'С подтверждением (карточка на каждый запрос)', advisorOff: 'Отключены', advisorRoom: 'Координатор может спрашивать советника в этой комнате' });
  Object.assign(RWORDS.en, { grants: 'Grants for workers', gWaiting: 'waits for you', gAllow: 'Allow', gDecline: 'Decline', gRevoke: 'Take the grant back', gNoCommands: 'no commands', gBrowserOn: 'browser: this computer only', gBrowserOff: 'no browser', gSteps: 'steps', gNoLimit: 'no limit' });
  Object.assign(RWORDS.ru, { worker: 'Воркер', workerStop: 'Остановить воркера', workerWaits: 'ждёт лимит до', wRunning: 'работает', wDone: 'готов', wStopped: 'остановлен', wLimit: 'лимит', wError: 'ошибка' });
  Object.assign(RWORDS.ru, { providers: 'Провайдеры (API)', providersHint: 'Сервисы, которыми могут пользоваться субагенты. Ключи лежат в Диспетчере учётных данных, не в файле.', pId: 'Имя (строчные буквы, цифры, - _)', pUrl: 'Адрес, https://.../v1', pKey: 'Ключ (пусто: оставить прежний)', pModels: 'Модели: имя, имя:review+quick, имя/notools', pRpm: 'Запросов в минуту (0 = без лимита)', pRph: 'Запросов в час (0 = без лимита)', pSave: 'Сохранить провайдера', pRemove: 'Удалить провайдера и его ключ', pBad: 'Нужны имя и адрес, а каждый лимит это целое число.', pNoKey: 'нет ключа', pKeyOk: 'ключ задан', pModelsWord: 'моделей', pNone: 'Провайдеров пока нет.' });
  Object.assign(RWORDS.ru, { grants: 'Разрешения воркерам', gWaiting: 'ждёт вас', gAllow: 'Разрешить', gDecline: 'Отклонить', gRevoke: 'Отозвать разрешение', gNoCommands: 'без команд', gBrowserOn: 'браузер: только этот компьютер', gBrowserOff: 'без браузера', gSteps: 'шагов', gNoLimit: 'без лимита' });
  Object.assign(RWORDS.en, { autoAccept: 'Accept by itself when the check passes' });
  Object.assign(RWORDS.ru, { autoAccept: 'Принимать самому, если проверка пройдена' });
  Object.assign(RWORDS.en, { resultFailed: 'not done', advHint: 'Not needed to start: the task, role names, limit of chats.' });
  Object.assign(RWORDS.ru, { resultFailed: 'не выполнено', advHint: 'Для старта не нужно: задача, имена ролей, лимит чатов.' });
  Object.assign(RWORDS.en, { statusDone: 'done', statusFailed: 'not done', waitOwner: 'waits for you', unconfirmed: 'not confirmed', unconfirmedTip: 'The chat did not confirm the task. Most likely it is not waiting: write to it in the conversation or in the chat itself: check room_wait.' });
  Object.assign(RWORDS.ru, { statusDone: 'готово', statusFailed: 'не выполнено', waitOwner: 'ждёт приёмки', unconfirmed: 'не подтверждено', unconfirmedTip: 'Чат не подтвердил задание. Скорее всего он не в ожидании: напишите ему в переписке или прямо в его чате: проверь room_wait.' });
  var roomsOpen = false;
  var roomList = [];
  var roomTokens = [];
  var roomNote = '';
  var roomCode = '';
  var roomReport = null;
  var roomWaiting = {};
  var roomPhrases = [];
  var roomTask = '';
  function roomTaskTail() {
    var text = roomTask;
    roomTask = '';
    return text ? rwords().taskIntro + text + rwords().taskOutro : '';
  }
  // SPEC-022 FR-2: the frame that saves a provider, from what the owner typed. A model is a name, then
  // :kinds joined by + (quick, review, writing), then /notools when it cannot call tools. No DOM.
  function providerFrame(form) {
    var id = String(form.id || '').trim();
    var url = String(form.base_url || '').trim();
    var limit = function (v) {
      var text = String(v === undefined || v === null ? '' : v).trim();
      if (text === '') return 0;
      return /^\d{1,9}$/.test(text) ? parseInt(text, 10) : -1;
    };
    var rpm = limit(form.rpm);
    var rph = limit(form.rph);
    if (!id || !url || rpm < 0 || rph < 0) return { error: 'bad' };
    var models = String(form.models || '').split(',').map(function (m) { return m.trim(); }).filter(Boolean).map(function (m) {
      var tools = true;
      if (/\/notools$/i.test(m)) { tools = false; m = m.replace(/\/notools$/i, ''); }
      var at = m.indexOf(':');
      var name = (at < 0 ? m : m.slice(0, at)).trim();
      var kinds = at < 0 ? [] : m.slice(at + 1).split('+').map(function (k) { return k.trim().toLowerCase(); }).filter(Boolean);
      if (!kinds.length && tools) return name;
      var row = { name: name };
      if (kinds.length) row.kinds = kinds;
      if (!tools) row.tools = false;
      return row;
    }).filter(function (m) { return (typeof m === 'string' ? m : m.name) !== ''; });
    var frame = { type: 'provider:set', id: id, base_url: url, models: models, rpm: rpm, rph: rph };
    var key = String(form.key || '').trim();
    if (key) frame.key = key;
    return frame;
  }
  // One provider of the list as a line of words: the name, the address, the models, the key, the limits and the trouble.
  function providerLine(row, w) {
    var parts = [row.id, row.base_url, (row.models || []).length + ' ' + w.pModelsWord, row.has_key ? w.pKeyOk : w.pNoKey];
    if (row.rpm) parts.push('RPM ' + row.rpm);
    if (row.rph) parts.push('RPH ' + row.rph);
    if (row.trouble) parts.push(String(row.trouble));
    return parts.join(' \u00b7 ');
  }
  // SPEC-022 FR-18: what the owner sees of a grant before and after the confirmation: the number, the service and
  // the model, the folder, the level, every command, the browser and the steps. No DOM.
  function grantLine(g, w) {
    var commands = (g.commands || []).length ? g.commands.join('; ') : w.gNoCommands;
    return ['#' + g.id, g.service + '/' + g.model, g.folder, g.access, commands, g.browser ? w.gBrowserOn : w.gBrowserOff, w.gSteps + ' ' + (g.steps ? g.steps : w.gNoLimit)].join(' \u00b7 ');
  }
  // A provider as the form shows it: the models as one line, a limit of 0 as an empty field.
  function providerForm(row) {
    var models = (row.models || []).map(function (m) {
      if (typeof m === 'string') return m;
      var text = String(m.name || '');
      if (m.kinds && m.kinds.length) text += ':' + m.kinds.join('+');
      if (m.tools === false) text += '/notools';
      return text;
    }).join(', ');
    return { id: String(row.id || ''), base_url: String(row.base_url || ''), models: models, rpm: row.rpm ? String(row.rpm) : '', rph: row.rph ? String(row.rph) : '' };
  }
  // The limit of answers an hour from all providers: digits only, empty is no limit.
  function limitFrame(text) {
    var typed = String(text === undefined || text === null ? '' : text).trim();
    if (typed !== '' && !/^\d{1,9}$/.test(typed)) return null;
    return { type: 'provider:limits', answers_per_hour: typed === '' ? 0 : parseInt(typed, 10) };
  }
  var modesCfg = null;
  var modePending = null;
  // SPEC-021-rooms-2 FR-10: the three modes of agents, their cards and what a switch does. No DOM here;
  // only the swarm is ready until the steps of the subagents and of the table are accepted.
  var MODES_READY = { subagents: true, swarm: true, table: false };
  var MODE_IDS = ['subagents', 'swarm', 'table'];
  function modeState(cfg) {
    var v = cfg && typeof cfg.SWARM === 'string' ? cfg.SWARM.trim().toLowerCase() : 'off';
    var sv = cfg && typeof cfg.SUBAGENTS === 'string' ? cfg.SUBAGENTS.trim().toLowerCase() : 'off';
    return { subagents: v === 'on' && sv === 'on', swarm: v === 'on', table: false };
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
  function modeConfig(state) { return state.swarm ? { SWARM: 'on', ACCESS_TOKENS: 'on', SUBAGENTS: state.subagents ? 'on' : 'off' } : { SWARM: 'off', SUBAGENTS: 'off' }; }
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
  // SPEC-022 FR-20: the workers of a room: how each one stands, when it waits for a limit, and the stop button.
  function workersBlock(room, w) {
    var list = room.workers || [];
    if (!list.length) return null;
    var words = { running: w.wRunning, done: w.wDone, stopped: w.wStopped, limit: w.wLimit, error: w.wError };
    var tones = { running: 'green', done: 'grey', stopped: 'grey', limit: 'amber', error: 'red' };
    var box = element('div', 'display:flex;flex-direction:column;gap:6px;margin-top:8px');
    list.forEach(function (x) {
      var row = line('gap:8px');
      row.appendChild(dot(tones[x.state] || 'grey'));
      var text = w.worker + ' #' + x.worker + ' · ' + (words[x.state] || x.state) + ' · ' + w.spendSteps + ' ' + (x.steps || 0);
      if (x.state === 'running' && x.waiting_until) text += ' · ' + w.workerWaits + ' ' + new Date(x.waiting_until).toTimeString().slice(0, 5);
      if (x.state !== 'running' && x.state !== 'done' && x.reason) text += ' · ' + x.reason;
      row.appendChild(element('div', 'flex:1;min-width:0;font-size:13px;word-break:break-word', text));
      if (x.state === 'running') row.appendChild(iconButton('power', w.workerStop, function () { roomDo({ type: 'room:worker_stop', room: room.room, worker: x.worker }); }, 'red'));
      box.appendChild(row);
    });
    return box;
  }
  // SPEC-022 FR-3: what the subagents of a room spent and what is left; empty while they are off.
  function roomSpend(room, lang) {
    var s = room && room.spend;
    if (!s) return '';
    var w = RWORDS[String(lang || 'ru').slice(0, 2).toLowerCase()] || RWORDS.ru;
    var part = function (word, key) {
      var left = s.left && s.left[key];
      return word + ' ' + s[key] + ' (' + (left == null ? w.spendFree : w.spendLeft + ' ' + left) + ')';
    };
    return w.spend + ': ' + [
      part(w.spendCalls, 'calls'), part(w.spendTokens, 'tokens'), part(w.spendSteps, 'steps'),
      w.spendTime + ' ' + Math.round((s.ms || 0) / 1000) + ' ' + w.spendSec
    ].join(' · ');
  }
  function roomsTip(lang) {
    var w = RWORDS[String(lang || 'ru').slice(0, 2).toLowerCase()] || RWORDS.ru;
    return w.title + ': ' + w.dockTip;
  }  function roomsHelp(lang) {
    var w = RWORDS[String(lang || 'ru').slice(0, 2).toLowerCase()] || RWORDS.ru;
    return { title: w.helpTitle, steps: w.help.slice(), guide: w.guide };
  }  function roomsStale(shown, fresh) { return JSON.stringify(shown || []) !== JSON.stringify(fresh || []); }  function canInvite(tokens) { return !!(tokens && tokens.length); }  Object.defineProperty(window, 'agentModes', { value: { state: modeState, cards: modeCards, toggle: modeSwitch, config: modeConfig, canOpen: modeCanOpen, roomLines: roomLines, roomSpend: roomSpend, roomFrame: roomFrame, canInvite: canInvite, roomsStale: roomsStale, roomsHelp: roomsHelp, roomsTip: roomsTip, providerFrame: providerFrame, providerLine: providerLine, grantLine: grantLine, advisorModeFrame: advisorModeFrame, advisorRoomFrame: advisorRoomFrame, providerForm: providerForm, limitFrame: limitFrame } });
  Object.assign(RWORDS.ru, { seatTip: 'Роль и промпт агента', seatInvited: 'Как в приглашении', seatBuiltin: 'встроенная', seatName: 'Имя своей роли', seatPrompt: 'Системный промпт роли', seatApply: 'Назначить роль', seatSave: 'Сохранить роль', seatDelete: 'Удалить роль', seatBusy: 'У агента есть задание в работе: роль можно сменить после отчёта.', seatBad: 'Нужно своё имя роли до 40 знаков (не встроенное) и промпт до 4000 знаков.' });
  Object.assign(RWORDS.en, { seatTip: 'Role and prompt of the agent', seatInvited: 'As in the invitation', seatBuiltin: 'built-in', seatName: 'Name of your own role', seatPrompt: 'System prompt of the role', seatApply: 'Give the role', seatSave: 'Save the role', seatDelete: 'Delete the role', seatBusy: 'The agent has a task in work: the role can change after its report.', seatBad: 'Your own role needs a name of up to 40 signs (not a built-in one) and a prompt of up to 4000 signs.' });
  Object.assign(RWORDS.ru, { planTitle: 'План выполнения', planAfter: 'после', planEdit: 'Править шаг', planText: 'Текст шага', planTo: 'Исполнитель шага', planSave: 'Сохранить шаг', planStarted: 'Шаг уже начат: его нельзя править.', plan_todo: 'не начат', plan_doing: 'в работе', plan_done: 'готов', plan_failed: 'не выполнен', planReturns: 'возвратов', planStuck: 'Шаг вернулся три раза и сам больше не выдаётся: поправь его, и счёт начнётся заново.' });
  Object.assign(RWORDS.en, { planTitle: 'Plan', planAfter: 'after', planEdit: 'Edit the step', planText: 'Text of the step', planTo: 'Who does the step', planSave: 'Save the step', planStarted: 'The step has started: it cannot be edited.', plan_todo: 'not started', plan_doing: 'in work', plan_done: 'done', plan_failed: 'failed', planReturns: 'returns', planStuck: 'The step came back three times and is not handed out again by itself: edit it and the count starts over.' });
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
    if (modeState(modesCfg).subagents) providerLoad();
    modesLoad();
    roomAsk({ type: 'room:list' }, function (frame) {
      if (frame.ok) { roomList = frame.rooms || []; advisorMode = frame.advisor_mode || 'allowed'; } else roomNote = roomFailure(frame);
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
    var on = document.activeElement;
    return !!(on && panel.contains(on) && /^(INPUT|TEXTAREA|SELECT)$/.test(on.tagName) && on.type !== 'checkbox' && on.type !== 'button');
  }
  var roomPulseTimer = null;
  function roomPoll() {
    if (!roomsOpen) return;
    roomAsk({ type: 'room:list' }, function (frame) {
      if (!frame.ok) return;
      var fresh = frame.rooms || [];
      if (frame.advisor_mode && frame.advisor_mode !== advisorMode) { advisorMode = frame.advisor_mode; roomDirty = true; }
      if (roomsStale(roomList, fresh)) { roomList = fresh; roomDirty = true; }
      roomList.forEach(function (r) { if (!r.closed && feedViews[r.room]) feedPull(r.room); });
      if (roomDirty && roomsOpen && !roomBusy()) { roomDirty = false; drawRooms(); }
    });
  }
  function roomPulse() {
    if (!roomsOpen || roomPulseTimer || typeof setTimeout !== 'function') return;
    roomPulseTimer = setTimeout(function () { roomPulseTimer = null; roomPoll(); }, 120);
  }
  if (typeof document !== 'undefined') document.addEventListener('focusout', function () { roomPulse(); });
  function roomWatch() {
    if (roomTimer || typeof setInterval !== 'function') return;
    // Only a safety net: the server tells the window when a room changes (room:changed).
    roomTimer = setInterval(function () {
      if (!roomsOpen) { clearInterval(roomTimer); roomTimer = null; return; }
      roomPoll();
    }, 15000);
  }
  function roomDo(frame) {
    if (frame.type === 'room:open' && roomAuto) frame.auto_accept = true;
    roomAsk(frame, function (answer) {
      if (answer.ok) {
        roomNote = '';
        if (answer.code && !answer.phrase) roomCode = String(answer.code);
        if (answer.phrase) {
          roomPhrases = [{ role: rwords().coordLabel, phrase: String(answer.phrase) + roomTaskTail() }].concat(answer.members && answer.members.phrase ? [{ role: rwords().membersLabel, phrase: String(answer.members.phrase) }] : [], (answer.roles || []).map(function (r) {
            return { role: String(r.role), phrase: String(r.phrase) };
          }));
          if (answer.room) savePhrases(answer.room, roomPhrases);
        }
        if (frame.type === 'room:report') roomReport = { room: frame.room, id: frame.id, body: answer.body };
      } else roomNote = frame.type === 'room:handoff' && answer.error === 'INVALID' ? rwords().handoffBad : roomFailure(answer);
      roomRefresh();
    });
  }
  function modesLoad() {
    var api = window.shellAPI;
    if (!api || !api.getConfig) return;
    api.getConfig().then(function (cfg) { modesCfg = cfg; if (modeState(cfg).subagents) providerLoad(); drawRooms(); }, function () {});
  }
  function modeApply(plan) {
    modePending = null;
    var api = window.shellAPI;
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
  // SPEC-021-rooms-4 FR-12: the window of the rooms is drawn as cards with icons. The modes are switches, the two
  // phrases of a room sit in its own card (no text until the owner asks for it), what is not needed to start is
  // folded, and the hints are in the cards themselves.
  var ICONS = {
    swarm: '<circle cx="12" cy="12" r="2.6" fill="currentColor" stroke="none"/><circle cx="5" cy="6" r="2"/><circle cx="19" cy="6" r="2"/><circle cx="5" cy="18" r="2"/><circle cx="19" cy="18" r="2"/><path d="M6.6 7.4l3.4 3.2M17.4 7.4L14 10.6M6.6 16.6l3.4-3.2M17.4 16.6L14 13.4"/>',
    bot: '<rect x="5" y="8" width="14" height="11" rx="3"/><path d="M12 8V4.5M9.5 13.5h.01M14.5 13.5h.01M9.5 16.5h5"/>',
    table: '<rect x="3" y="9" width="18" height="4" rx="1.5"/><path d="M6 13v7M18 13v7M8 6h8"/>',
    crown: '<path d="M3 8l4.5 4L12 5l4.5 7L21 8l-2 11H5z"/>',
    users: '<circle cx="9" cy="8" r="3.2"/><path d="M2.5 20a6.5 6.5 0 0 1 13 0"/><path d="M16 5.2a3.2 3.2 0 0 1 0 5.6M18 14a6.5 6.5 0 0 1 3.5 6"/>',
    copy: '<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V6a2 2 0 0 1 2-2h9"/>',
    eye: '<path d="M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/>',
    eyeOff: '<path d="M3 3l18 18"/><path d="M10.6 5.1A9.7 9.7 0 0 1 12 5c6.4 0 10 7 10 7a17 17 0 0 1-3.2 4M6.5 6.6C3.7 8.5 2 12 2 12s3.6 7 10 7c1.6 0 3-.4 4.2-1"/>',
    x: '<path d="M6 6l12 12M18 6L6 18"/>',
    plus: '<path d="M12 5v14M5 12h14"/>',
    check: '<path d="M5 12.5l4.5 4.5L19 7.5"/>',
    file: '<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><path d="M14 3v5h5M9 13h6M9 17h6"/>',
    power: '<path d="M12 3v8"/><path d="M6.3 7.3a8 8 0 1 0 11.4 0"/>',
    chevron: '<path d="M6 9l6 6 6-6"/>',
    sliders: '<path d="M4 7h10M18 7h2M4 17h2M10 17h10"/><circle cx="16" cy="7" r="2"/><circle cx="8" cy="17" r="2"/>',
    userOff: '<circle cx="10" cy="8" r="3.5"/><path d="M3 20a7 7 0 0 1 14 0M17 11h5"/>',
    send: '<path d="M5 12h14M13 6l6 6-6 6"/>',
    shield: '<path d="M12 3l8 3v6c0 4.5-3.2 7.6-8 9-4.8-1.4-8-4.5-8-9V6z"/><path d="M8.5 12l2.5 2.5 4.5-5"/>',
    key: '<circle cx="8" cy="15" r="4"/><path d="M11 12l9-9M16 7l3 3"/>'
  };
  ICONS.chat = '<path d="M21 12a8 8 0 0 1-11.6 7.1L4 20l1-4.6A8 8 0 1 1 21 12z"/>';
  function ico(name, size) {
    var span = document.createElement('span');
    span.setAttribute('style', 'display:inline-flex;flex:none');
    var s = size || 16;
    span.innerHTML = '<svg viewBox="0 0 24 24" width="' + s + '" height="' + s + '" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">' + (ICONS[name] || '') + '</svg>';
    return span;
  }
  var TONES = { green: ['#71DEB1', 'rgba(113,222,177,.14)', '113,222,177'], amber: ['#f5a524', 'rgba(245,165,36,.14)', '245,165,36'], red: ['#ff7a7a', 'rgba(255,107,107,.14)', '255,107,107'], blue: ['#8fb4ff', 'rgba(122,167,255,.14)', '122,167,255'], grey: ['#a3acb9', 'rgba(255,255,255,.07)', '163,172,185'] };  var PHASE_TONE = { assigned: 'amber', received: 'blue', reported: 'green', accepted: 'green' };
  var CHECK_TONE = { passed: 'green', failed: 'red', running: 'amber', not_run: 'grey' };
  var SEAT_TONE = { joined: 'green', revoked: 'red', invited: 'amber' };
  var SUB = 'padding:10px 12px;border-radius:12px;background:rgba(255,255,255,.04);border:1px solid rgba(255,255,255,.08)';
  var roomUi = { shown: {}, open: {} };
  function pill(text, tone) {
    var t = TONES[tone] || TONES.grey;
    var c = t[2];
    return element('span', 'display:inline-flex;align-items:center;gap:6px;padding:3px 10px;border-radius:999px;font-size:11px;font-weight:600;white-space:nowrap;color:' + t[0] + ';background:linear-gradient(135deg,rgba(' + c + ',.26),rgba(' + c + ',.08));border:1px solid rgba(' + c + ',.40);box-shadow:inset 0 1px 0 rgba(255,255,255,.18),0 0 12px rgba(' + c + ',.14);-webkit-backdrop-filter:blur(6px);backdrop-filter:blur(6px)', text);
  }
  var seenAt = {};
  function taskPlate(room, t, w) {
    var key = room.room + ':' + t.id + ':' + t.phase;
    if (!seenAt[key]) seenAt[key] = Date.now();
    var label = '';
    var tone = 'grey';
    var tip = '';
    if (t.result === 'failed') { label = w.statusFailed; tone = 'red'; tip = t.reason ? String(t.reason) : ''; }
    else if (t.phase === 'accepted' || t.result === 'done') { label = w.statusDone; tone = 'green'; }
    else if (t.phase === 'reported') { label = w.waitOwner; tone = 'amber'; }
    else if (t.phase === 'received') { label = (w.phases && w.phases.received) || 'received'; tone = 'blue'; }
    else {
      var age = Date.now() - seenAt[key];
      if (age > 90000) { label = w.unconfirmed; tone = 'amber'; tip = w.unconfirmedTip; }
      else {
        label = (w.phases && w.phases.assigned) || 'assigned';
        tone = 'blue';
        setTimeout(function () { if (roomsOpen && !roomBusy()) drawRooms(); }, 91500 - age);
      }
    }
    var plate = pill(label, tone);
    if (tip) plate.title = tip;
    return plate;
  }
  function dot(tone) {
    return element('span', 'width:8px;height:8px;border-radius:50%;flex:none;background:' + (TONES[tone] || TONES.grey)[0]);
  }
  function panelCard() {
    var card = element('div', 'padding:16px;flex:none');
    card.className = 'relative rounded-2xl liquid-glass-card border border-white/10';
    return card;
  }
  function line(extra) { return element('div', 'display:flex;align-items:center;gap:8px;' + (extra || '')); }
  function muted(text, extra) { return element('div', 'opacity:.65;font-size:12px;line-height:1.4;' + (extra || ''), text); }
  function badgeBox(name, tone) {
    var box = element('div', 'width:30px;height:30px;border-radius:10px;display:flex;align-items:center;justify-content:center;flex:none;background:' + (TONES[tone] || TONES.grey)[1] + ';color:' + (TONES[tone] || TONES.grey)[0]);
    box.appendChild(ico(name, 17));
    return box;
  }
  function iconButton(name, tip, onclick, tone) {
    var b = document.createElement('button');
    b.className = 'glass-button glass-button-outline';
    b.setAttribute('style', 'width:30px;min-height:30px;padding:0;display:inline-flex;align-items:center;justify-content:center;flex:none' + (tone ? ';color:' + (TONES[tone] || TONES.grey)[0] : ''));
    b.title = tip;
    b.setAttribute('aria-label', tip);
    b.appendChild(ico(name));
    b.onclick = onclick;
    return b;
  }
  function primaryButton(name, text, onclick) {
    var b = document.createElement('button');
    b.className = 'glass-button';
    b.setAttribute('style', 'min-height:32px;padding:0 14px;font:inherit;font-weight:600;display:inline-flex;align-items:center;gap:6px;flex:none;color:#71DEB1;border:1px solid rgba(113,222,177,.5);background:rgba(113,222,177,.14)');
    b.appendChild(ico(name));
    b.appendChild(document.createTextNode(text));
    b.onclick = onclick;
    return b;
  }
  function switchControl(on, disabled, tip, onclick) {
    var b = document.createElement('button');
    b.setAttribute('role', 'switch');
    b.setAttribute('aria-checked', on ? 'true' : 'false');
    b.title = tip;
    b.disabled = !!disabled;
    b.setAttribute('style', 'position:relative;width:40px;height:22px;border-radius:999px;border:1px solid rgba(255,255,255,.18);flex:none;padding:0;cursor:' + (disabled ? 'not-allowed' : 'pointer') + ';background:' + (on ? 'rgba(113,222,177,.55)' : 'rgba(255,255,255,.08)') + ';opacity:' + (disabled ? '.5' : '1'));
    var knob = document.createElement('span');
    knob.setAttribute('style', 'position:absolute;top:2px;left:' + (on ? '20px' : '2px') + ';width:16px;height:16px;border-radius:50%;background:#fff;transition:left .15s');
    b.appendChild(knob);
    b.onclick = onclick;
    return b;
  }
  function fold(key, iconName, title, hint) {
    var d = element('details', 'margin-top:10px');
    d.open = !!roomUi.open[key];
    d.ontoggle = function () { roomUi.open[key] = d.open; };
    var s = element('summary', 'cursor:pointer;display:flex;align-items:center;gap:8px;opacity:.9;font-weight:600');
    s.appendChild(ico(iconName, 15));
    s.appendChild(element('span', '', title));
    s.appendChild(ico('chevron', 14));
    d.appendChild(s);
    if (hint) d.appendChild(muted(hint, 'margin:6px 0 8px'));
    return d;
  }
  function labelled(text, node) {
    var box = element('div', 'display:flex;flex-direction:column;gap:4px;flex:1;min-width:200px');
    box.appendChild(muted(text));
    box.appendChild(node);
    return box;
  }
  var MODE_ICON = { subagents: 'bot', swarm: 'swarm', table: 'table' };
  function drawModes(box, w) {
    var state = modeState(modesCfg);
    var wrap = element('div', 'display:flex;gap:8px;flex-wrap:wrap');
    modeCards(state).forEach(function (card) {
      var item = element('div', SUB + ';flex:1;min-width:210px;display:flex;align-items:center;gap:10px' + (card.soon ? ';opacity:.55' : ''));
      item.appendChild(badgeBox(MODE_ICON[card.id], card.on ? 'green' : 'grey'));
      var text = element('div', 'flex:1;min-width:0');
      text.appendChild(element('div', 'font-weight:600', w[card.id]));
      text.appendChild(muted(w[card.id + 'Hint']));
      item.appendChild(text);
      if (card.soon) item.appendChild(pill(w.soon, 'grey'));
      else item.appendChild(switchControl(card.on, card.disabled || !modesCfg, card.on ? w.turnOff : w.turnOn, function () { modeAsk(card.id, !card.on); }));
      wrap.appendChild(item);
    });
    box.appendChild(wrap);
    if (modePending) {
      var ask = element('div', 'margin-top:8px;padding:10px 12px;border-radius:12px;background:rgba(245,165,36,.14);display:flex;align-items:center;gap:8px;flex-wrap:wrap');
      ask.appendChild(element('div', 'flex:1;min-width:200px', w.warnSub));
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
  // Two lines, by default without the text: the copy button and the button that shows the text.
  function phraseRows(into, key, list, w) {
    list.forEach(function (p, at) {
      var id = key + ':' + at;
      var coord = at === 0;
      var item = element('div', SUB + ';margin-top:6px');
      var top = line();
      top.appendChild(badgeBox(coord ? 'crown' : 'users', coord ? 'green' : 'blue'));
      var name = element('div', 'flex:1;min-width:0');
      name.appendChild(element('div', 'font-weight:600', coord ? w.coordLabel : String(p.role).split(' (')[0]));
      name.appendChild(muted(coord ? w.coordHint : w.membersHint));
      top.appendChild(name);
      var shown = !!roomUi.shown[id];
      top.appendChild(iconButton(shown ? 'eyeOff' : 'eye', shown ? w.hideText : w.showText, function () { roomUi.shown[id] = !shown; drawRooms(); }));
      var copy = iconButton('copy', w.phraseCopy, function () {
        if (navigator.clipboard) navigator.clipboard.writeText(p.phrase);
        while (copy.firstChild) copy.removeChild(copy.firstChild);
        copy.appendChild(ico('check'));
        copy.title = w.phraseCopied;
        copy.style.color = TONES.green[0];
        setTimeout(function () {
          while (copy.firstChild) copy.removeChild(copy.firstChild);
          copy.appendChild(ico('copy'));
          copy.title = w.phraseCopy;
          copy.style.color = '';
        }, 1500);
      });
      top.appendChild(copy);
      item.appendChild(top);
      if (shown) item.appendChild(element('div', 'margin-top:8px;padding:8px 10px;border-radius:8px;background:rgba(0,0,0,.25);font-family:Consolas,monospace;font-size:12px;word-break:break-word;user-select:all', String(p.phrase)));
      into.appendChild(item);
    });
  }
  var BRANDS = [[/claude|anthropic/i, '#d97757', 0], [/chatgpt|gpt|openai/i, '#10a37f', 0], [/clickup/i, '#7b68ee', 0], [/cursor/i, '#b8c0cc', 1], [/gemini|bard/i, '#4285f4', 0], [/copilot/i, '#8957e5', 0], [/deepseek/i, '#4d6bfe', 0], [/grok/i, '#d0d7de', 1], [/perplexity/i, '#20b8cd', 0], [/mistral/i, '#fa5310', 0]];
  function agentParts(raw) {
    var m = /^(.*?)\s*\((.*)\)\s*(\d*)$/.exec(String(raw || '').trim());
    if (!m) return { service: String(raw || '').trim(), model: '' };
    return { service: (m[1] + (m[3] ? ' ' + m[3] : '')).trim(), model: m[2].trim() };
  }
  function agentLook(service) {
    for (var i = 0; i < BRANDS.length; i += 1) if (BRANDS[i][0].test(service)) return { color: BRANDS[i][1], dark: !!BRANDS[i][2] };
    var hue = 0;
    for (var k = 0; k < service.length; k += 1) hue = (hue * 31 + service.charCodeAt(k)) % 360;
    return { color: service ? 'hsl(' + hue + ',52%,52%)' : 'rgba(255,255,255,.18)', dark: false };
  }
  function avatar(service, size) {
    var look = agentLook(service);
    var face = element('div', 'width:' + size + 'px;height:' + size + 'px;border-radius:50%;flex:none;display:flex;align-items:center;justify-content:center;font-weight:700;font-size:' + Math.round(size * 0.44) + 'px;color:' + (look.dark ? '#0b0d12' : '#fff') + ';background:' + look.color + ';box-shadow:inset 0 0 0 1px rgba(255,255,255,.25),0 2px 8px rgba(0,0,0,.35)', (service || '?').charAt(0).toUpperCase());
    return face;
  }
  // SPEC-026 FR-5: the plan of a room: its steps with their state; the owner edits a step that has not started.
  var planEditors = {};
  var STEP_TONE = { todo: 'grey', doing: 'blue', done: 'green', failed: 'red' };
  function planBlock(room, w) {
    var box = element('div', SUB + ';margin-top:10px;display:flex;flex-direction:column;gap:6px');
    box.appendChild(element('div', 'font-weight:600', w.planTitle));
    room.plan.forEach(function (s) {
      var key = String(room.room) + '|' + String(s.n);
      var row = line('align-items:flex-start;flex-wrap:wrap;gap:6px');
      row.appendChild(pill(String(s.n), 'grey'));
      row.appendChild(element('div', 'flex:1;min-width:160px;word-break:break-word', String(s.text)));
      if (s.to) row.appendChild(muted(String(s.to)));
      if (s.after && s.after.length) row.appendChild(muted(w.planAfter + ' ' + s.after.join(', ')));
      row.appendChild(pill(w['plan_' + s.state] || String(s.state), STEP_TONE[s.state] || 'grey'));
      if (s.returns) row.appendChild(muted(w.planReturns + ' ' + s.returns + '/3'));
      if (s.state === 'failed' && s.returns >= 3) box.appendChild(muted(w.planStuck, 'color:#ffb0b0'));
      var editable = !room.closed && s.state !== 'doing' && s.state !== 'done';
      if (editable) row.appendChild(iconButton('sliders', w.planEdit, function () { planEditors[key] = !planEditors[key]; drawRooms(); }));
      box.appendChild(row);
      if (editable && planEditors[key]) {
        var edit = line('gap:6px;flex-wrap:wrap');
        var text = element('input', FIELD + ';flex:1;min-width:200px');
        text.value = String(s.text);
        text.maxLength = 300;
        text.placeholder = w.planText + ' ' + s.n;
        var to = element('input', FIELD + ';width:140px');
        to.value = String(s.to || '');
        to.maxLength = 64;
        to.placeholder = w.planTo + ' ' + s.n;
        var err = element('div', 'color:#ffb0b0;font-size:12px', '');
        edit.appendChild(text);
        edit.appendChild(to);
        edit.appendChild(primaryButton('check', w.planSave, function () {
          roomAsk({ type: 'room:step', room: room.room, id: s.n, text: text.value.trim(), to: to.value.trim() }, function (answer) {
            if (answer.ok) { planEditors[key] = false; roomRefresh(); } else err.textContent = answer.error === 'CONFLICT' ? w.planStarted : roomFailure(answer);
          });
        }));
        box.appendChild(edit);
        box.appendChild(err);
      }
    });
    return box;
  }
  // SPEC-026 FR-4: the card of an agent opens an editor of its role: the choice of a role, the text of its prompt and the
  // roles of the owner. The server refuses a change while the agent has a task in work.
  var seatEditors = {};
  var seatRoles = {};
  function seatRolesLoad(number) {
    seatRoles[number] = seatRoles[number] || [];
    roomAsk({ type: 'room:roles', room: number }, function (frame) {
      if (frame.ok) { seatRoles[number] = frame.roles || []; drawRooms(); }
    });
  }
  function textButton(text, onclick) {
    var b = document.createElement('button');
    b.className = 'glass-button glass-button-outline';
    b.setAttribute('style', 'min-height:32px;padding:0 12px;font:inherit');
    b.textContent = text;
    b.onclick = onclick;
    return b;
  }
  function seatEditor(m, room, w) {
    var list = seatRoles[room.room];
    if (!list) { seatRolesLoad(room.room); return element('div', '', ''); }
    var box = element('div', SUB + ';display:flex;flex-direction:column;gap:8px');
    var suffix = ' \u00b7 ' + String(m.name);
    var pick = element('select', FIELD);
    var invited = element('option', '', w.seatInvited);
    invited.value = '';
    pick.appendChild(invited);
    var known = false;
    list.forEach(function (r) {
      var opt = element('option', '', String(r.name) + (r.builtin ? ' (' + w.seatBuiltin + ')' : ''));
      opt.value = String(r.name);
      pick.appendChild(opt);
      if (String(r.name) === String(m.role)) known = true;
    });
    pick.value = known ? String(m.role) : '';
    var name = element('input', FIELD);
    name.placeholder = w.seatName + suffix;
    name.maxLength = 40;
    var prompt = element('textarea', FIELD + ';min-height:90px;resize:vertical');
    prompt.placeholder = w.seatPrompt + suffix;
    prompt.maxLength = 4000;
    function chosen() { return list.filter(function (r) { return String(r.name) === pick.value; })[0]; }
    function fill() {
      var r = chosen();
      prompt.value = r ? String(r.prompt) : '';
      name.value = r && !r.builtin ? String(r.name) : '';
    }
    fill();
    pick.onchange = fill;
    var note = element('div', 'color:#ffb0b0;font-size:12px', '');
    function done(answer) {
      if (answer.ok) { note.textContent = ''; return true; }
      note.textContent = answer.error === 'CONFLICT' ? w.seatBusy : answer.error === 'INVALID' ? w.seatBad : roomFailure(answer);
      return false;
    }
    var row = line('flex-wrap:wrap;gap:6px');
    row.appendChild(primaryButton('check', w.seatApply, function () {
      roomAsk({ type: 'room:seat', room: room.room, to: String(m.name), role: pick.value }, function (answer) { if (done(answer)) roomRefresh(); });
    }));
    row.appendChild(textButton(w.seatSave, function () {
      roomAsk({ type: 'room:role', room: room.room, name: name.value.trim(), prompt: prompt.value }, function (answer) { if (done(answer)) seatRolesLoad(room.room); });
    }));
    row.appendChild(textButton(w.seatDelete, function () {
      var r = chosen();
      if (!r || r.builtin) return;
      roomAsk({ type: 'room:role', room: room.room, name: String(r.name), prompt: '' }, function (answer) { if (done(answer)) seatRolesLoad(room.room); });
    }));
    box.appendChild(pick);
    box.appendChild(name);
    box.appendChild(prompt);
    box.appendChild(row);
    box.appendChild(note);
    return box;
  }
  function agentCard(m, room, w, stateWords) {
    var p = agentParts(m.name);
    var isCoord = m.role === 'coordinator';
    var item = element('div', SUB + ';display:flex;align-items:center;gap:10px;min-width:0' + (m.state === 'revoked' ? ';opacity:.5' : ''));
    var face = element('div', 'position:relative;flex:none');
    face.appendChild(avatar(p.service, 38));
    if (isCoord) {
      var crown = element('div', 'position:absolute;right:-4px;bottom:-4px;width:18px;height:18px;border-radius:50%;display:flex;align-items:center;justify-content:center;background:#1c2230;color:#71DEB1;box-shadow:0 0 0 1px rgba(113,222,177,.5)');
      crown.appendChild(ico('crown', 11));
      face.appendChild(crown);
    }
    item.appendChild(face);
    var text = element('div', 'flex:1;min-width:0');
    text.appendChild(element('div', 'font-weight:600;word-break:break-word', p.service || w.freeSeat));
    if (p.service) text.appendChild(muted(p.model || w.noModel));
    var tags = line('margin-top:5px;flex-wrap:wrap;gap:5px');
    tags.appendChild(pill(isCoord ? w.coordLabel : String(m.role), isCoord ? 'green' : 'blue'));
    tags.appendChild(pill(stateWords[m.state] || String(m.state), SEAT_TONE[m.state] || 'grey'));
    text.appendChild(tags);
    item.appendChild(text);
    var seatKey = String(room.room) + '|' + String(m.token);
    var seatable = !!m.token && m.state !== 'revoked' && !room.closed;
    if (seatable) item.appendChild(iconButton('sliders', w.seatTip, function () { seatEditors[seatKey] = !seatEditors[seatKey]; drawRooms(); }));
    if (m.token && m.state !== 'revoked' && !room.closed) item.appendChild(iconButton('userOff', w.revokeTip, function () { roomDo({ type: 'room:revoke', room: room.room, token: String(m.token) }); }));
    if (!(seatable && seatEditors[seatKey])) return item;
    var card = element('div', 'display:flex;flex-direction:column;gap:6px;min-width:0');
    card.appendChild(item);
    card.appendChild(seatEditor(m, room, w));
    return card;  }  function tokenSelect(byPhrase) {
    var select = element('select', FIELD);
    if (byPhrase) { var none = element('option', '', rwords().byPhrase); none.value = ''; select.appendChild(none); }
    roomTokens.forEach(function (t) { var opt = element('option', '', String(t.name)); opt.value = String(t.id); select.appendChild(opt); });
    return select;
  }
  // SPEC-021-rooms-4 FR-16, FR-17: the conversation of a room: the feed of the owner and a line to one chat.
  var roomFeeds = {};
  var feedViews = {};
  function feedState(room) { return roomFeeds[room] || (roomFeeds[room] = { rows: [], last: 0 }); }
  function feedPull(room) {
    var st = feedState(room);
    roomAsk({ type: 'room:feed', room: room, after: st.last }, function (frame) {
      if (!frame.ok) return;
      if (typeof frame.last === 'number' && frame.last < st.last) { roomFeeds[room] = { rows: [], last: 0 }; feedPull(room); return; }
      var rows = frame.feed || [];
      if (!rows.length) return;
      rows.forEach(function (r) { if ((Number(r.n) || 0) <= st.last) return; st.rows.push(r); st.last = Number(r.n) || st.last; });
      feedPaint(room);
    });
  }
  function clock(at) {
    var d = new Date(Number(at));
    return isNaN(d.getTime()) ? '' : d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  }
  function bubble(room, r, w) {
    var text = String(r.text || '');
    var from = String(r.from || '');
    var to = String(r.to || '');
    if (r.kind === 'ack') return element('div', 'text-align:center;font-size:12px;opacity:.6', clock(r.at) + ' · ' + agentParts(from).service + ' ' + w.chatAck + ' #' + r.task);
    var mine = r.kind === 'owner';
    var tones = { owner: 'rgba(113,222,177,.16)', member: 'rgba(255,255,255,.08)', assign: 'rgba(122,167,255,.14)', report: 'rgba(245,165,36,.12)' };
    var sm = null;
    if (r.kind === 'report') {
      var sv = r.status || (/^\s*status:\s*(done|failed)/i.exec(text) || [])[1];
      sm = sv ? [null, String(sv)] : null;
    }
    var sTone = sm ? (sm[1].toLowerCase() === 'done' ? 'green' : 'red') : (r.kind === 'report' ? 'amber' : '');
    var row = element('div', 'display:flex;gap:8px;align-items:flex-end;' + (mine ? 'justify-content:flex-end' : ''));
    if (!mine) row.appendChild(avatar(agentParts(from).service, 28));
    var body = element('div', 'max-width:78%;min-width:0;padding:8px 10px;border-radius:12px;background:' + (sm ? 'rgba(' + TONES[sTone][2] + ',.14)' : (tones[r.kind] || tones.member)));
    var who = r.kind === 'owner' ? w.chatYou + ' \u2192 ' + agentParts(to).service : r.kind === 'assign' ? agentParts(from).service + ' \u2192 ' + agentParts(to).service + ' · ' + w.chatAssign + ' #' + r.task : r.kind === 'report' ? agentParts(from).service + ' · ' + w.chatReport + ' #' + r.task : agentParts(from).service + ' \u2192 ' + w.chatYou;
    var hdr = element('div', 'font-size:11px;font-weight:600;margin-bottom:3px;word-break:break-word', who);
    if (r.kind === 'report') {
      var sp = pill(sm ? (sTone === 'green' ? w.statusDone : w.statusFailed) : w.waitOwner, sTone);
      sp.style.marginLeft = '8px';
      hdr.appendChild(sp);
    }
    body.appendChild(hdr);
    var key = 'f' + room + ':' + r.n;
    var long = text.length > 360;
    var expanded = !!roomUi.shown[key];
    body.appendChild(element('div', 'white-space:pre-wrap;word-break:break-word', long && !expanded ? text.slice(0, 360) + '\u2026' : text));
    var foot = element('div', 'display:flex;justify-content:space-between;gap:10px;margin-top:4px;font-size:11px;opacity:.6');
    if (long) {
      var more = element('span', 'cursor:pointer;text-decoration:underline', expanded ? w.chatLess : w.chatMore);
      more.onclick = function () { roomUi.shown[key] = !expanded; feedPaint(room); };
      foot.appendChild(more);
    } else foot.appendChild(element('span', '', ''));
    foot.appendChild(element('span', '', clock(r.at)));
    body.appendChild(foot);
    row.appendChild(body);
    return row;
  }
  function feedPaint(room) {
    var view = feedViews[room];
    if (!view) return;
    var w = rwords();
    var rows = feedState(room).rows;
    var box = view.box;
    var stick = box.scrollTop + box.clientHeight >= box.scrollHeight - 24;
    while (box.firstChild) box.removeChild(box.firstChild);
    if (!rows.length) { box.appendChild(muted(w.chatEmpty, 'text-align:center;padding:14px 0')); return; }
    rows.forEach(function (r) { box.appendChild(bubble(room, r, w)); });
    if (stick) box.scrollTop = box.scrollHeight;
  }
  function chatComposer(room, w) {
    var joined = (room.members || []).filter(function (m) { return m.state === 'joined' && m.name; });
    var wrap = element('div', 'display:flex;gap:6px;align-items:flex-end;margin-top:8px;flex-wrap:wrap');
    if (!joined.length) { wrap.appendChild(muted(w.chatNobody)); return wrap; }
    var who = element('select', FIELD + ';max-width:220px');
    joined.forEach(function (m) { var o = element('option', '', String(m.name)); o.value = String(m.name); who.appendChild(o); });
    var text = element('textarea', FIELD + ';flex:1;min-width:180px;min-height:34px;max-height:120px;resize:vertical');
    text.placeholder = w.chatPlaceholder;
    text.maxLength = 2000;
    text.rows = 1;
    var err = element('div', 'flex-basis:100%;color:#ffb0b0;font-size:12px', '');
    function send() {
      var typed = text.value.trim();
      if (!typed) return;
      roomAsk({ type: 'room:say', room: room.room, to: who.value, text: typed }, function (answer) {
        if (answer.ok) { text.value = ''; err.textContent = ''; feedPull(room.room); } else err.textContent = roomFailure(answer);
      });
    }
    text.onkeydown = function (e) { if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); send(); } };
    wrap.appendChild(who);
    wrap.appendChild(text);
    wrap.appendChild(iconButton('send', w.chatSend, send, 'green'));
    wrap.appendChild(err);
    return wrap;
  }
  // SPEC-022 FR-17, FR-18: the grants of a room. What the coordinator proposed waits for the owner, who may give a
  // lower level or decline; what is granted can be taken back.
  function grantsBlock(room, w) {
    var g = room.grants || {};
    var waiting = g.proposed || [];
    var live = g.live || [];
    if (!waiting.length && !live.length) return null;
    var rank = { read: 0, write: 1, full: 2 };
    var box = element('div', 'display:flex;flex-direction:column;gap:6px;margin-top:8px');
    box.appendChild(element('div', 'font-size:12px;opacity:.7', w.grants));
    waiting.forEach(function (p) {
      var row = line('gap:8px;flex-wrap:wrap');
      row.appendChild(dot('amber'));
      row.appendChild(element('div', 'flex:1;min-width:200px;font-size:13px;word-break:break-word', w.gWaiting + ': ' + grantLine(p, w)));
      var level = element('select', FIELD);
      ['read', 'write', 'full'].filter(function (l) { return rank[l] <= rank[p.access]; }).forEach(function (l) {
        var option = element('option', '', l);
        option.value = l;
        if (l === p.access) option.selected = true;
        level.appendChild(option);
      });
      row.appendChild(level);
      row.appendChild(textButton(w.gAllow, function () { roomDo({ type: 'room:grant', room: room.room, proposal: p.id, access: level.value }); }));
      row.appendChild(textButton(w.gDecline, function () { roomDo({ type: 'room:grant_decline', room: room.room, proposal: p.id }); }));
      box.appendChild(row);
    });
    live.forEach(function (x) {
      var row = line('gap:8px');
      row.appendChild(dot('green'));
      row.appendChild(element('div', 'flex:1;min-width:0;font-size:13px;word-break:break-word', grantLine(x, w)));
      row.appendChild(iconButton('x', w.gRevoke, function () { roomDo({ type: 'room:grant_revoke', room: room.room, worker: x.id }); }, 'red'));
      box.appendChild(row);
    });
    return box;
  }
  var advisorMode = 'allowed';
  // SPEC-022 FR-17: the setting of the advisor for all rooms, and the grant of the advisor for one room.
  function advisorModeFrame(mode) {
    return mode === 'allowed' || mode === 'confirm' || mode === 'off' ? { type: 'room:advisor_mode', mode: mode } : null;
  }
  function advisorRoomFrame(room, on) { return { type: 'room:advisor', room: room, grant: on === true }; }
  function advisorRow(room, w) {
    if (typeof room.advisor !== 'boolean') return null;
    var row = line('gap:8px;margin-top:8px');
    var box = element('input', '');
    box.type = 'checkbox';
    box.checked = room.advisor;
    box.onchange = function () { roomDo(advisorRoomFrame(room.room, box.checked)); };
    row.appendChild(box);
    row.appendChild(element('div', 'font-size:13px', w.advisorRoom));
    return row;
  }
  var providerList = null;
  function providerLoad() {
    roomAsk({ type: 'provider:list' }, function (frame) {
      if (frame.ok) providerList = frame.providers || [];
      drawRooms();
    });
  }
  // SPEC-022 FR-2: the providers of the owner: the list, one line each, and a form to add or change one.
  function providersCard(w) {
    var card = panelCard();
    var top = line('gap:10px');
    top.appendChild(badgeBox('bot', 'green'));
    var title = element('div', 'flex:1;min-width:0');
    title.appendChild(element('div', 'font-size:15px;font-weight:600', w.providers));
    title.appendChild(muted(w.providersHint));
    top.appendChild(title);
    card.appendChild(top);
    var advisor = line('gap:8px;margin-top:10px;flex-wrap:wrap');
    advisor.appendChild(element('div', 'font-size:13px;flex:1;min-width:200px', w.advisorMode));
    var pick = element('select', FIELD);
    [['allowed', w.advisorAllowed], ['confirm', w.advisorConfirm], ['off', w.advisorOff]].forEach(function (o) {
      var opt = element('option', '', o[1]);
      opt.value = o[0];
      if (o[0] === advisorMode) opt.selected = true;
      pick.appendChild(opt);
    });
    pick.onchange = function () { var f = advisorModeFrame(pick.value); if (f) roomDo(f); };
    advisor.appendChild(pick);
    card.appendChild(advisor);
    var rows = element('div', 'display:flex;flex-direction:column;gap:6px;margin-top:10px');
    (providerList || []).forEach(function (p) {
      var row = line('gap:8px');
      row.appendChild(dot(p.trouble ? 'amber' : (p.has_key ? 'green' : 'red')));
      var said = element('div', 'flex:1;min-width:0;font-size:13px;word-break:break-word;cursor:pointer', providerLine(p, w));
      said.title = w.pFill;
      said.onclick = function () {
        var f = providerForm(p);
        Object.keys(f).forEach(function (k) { fields[k].value = f[k]; });
        fields.key.value = '';
      };
      row.appendChild(said);
      row.appendChild(iconButton('x', w.pRemove, function () { roomDo({ type: 'provider:remove', id: p.id }); }, 'red'));
      rows.appendChild(row);
    });
    if (providerList && !providerList.length) rows.appendChild(muted(w.pNone));
    card.appendChild(rows);
    var form = line('flex-wrap:wrap;margin-top:10px');
    var fields = {};
    [['id', w.pId, 'text'], ['base_url', w.pUrl, 'text'], ['key', w.pKey, 'password'], ['models', w.pModels, 'text'], ['rpm', w.pRpm, 'text'], ['rph', w.pRph, 'text']].forEach(function (spec) {
      var input = element('input', FIELD + ';flex:1;min-width:180px;min-height:32px');
      input.type = spec[2];
      input.placeholder = spec[1];
      input.title = spec[1];
      input.maxLength = spec[0] === 'models' ? 1500 : 2600;
      fields[spec[0]] = input;
      form.appendChild(input);
    });
    form.appendChild(primaryButton('plus', w.pSave, function () {
      var frame = providerFrame({ id: fields.id.value, base_url: fields.base_url.value, key: fields.key.value, models: fields.models.value, rpm: fields.rpm.value, rph: fields.rph.value });
      if (frame.error) { roomNote = w.pBad; drawRooms(); return; }
      fields.key.value = '';
      roomDo(frame);
    }));
    card.appendChild(form);
    var limitRow = line('gap:8px;margin-top:10px;flex-wrap:wrap');
    limitRow.appendChild(element('div', 'font-size:13px;flex:1;min-width:200px', w.pHourly));
    var hourly = element('input', FIELD + ';min-width:120px;min-height:32px');
    hourly.type = 'text';
    hourly.placeholder = w.pHourlyField;
    hourly.title = w.pHourlyField;
    hourly.value = providerLimit ? String(providerLimit) : '';
    limitRow.appendChild(hourly);
    limitRow.appendChild(textButton(w.pHourlySave, function () {
      var f = limitFrame(hourly.value);
      if (!f) { roomNote = w.pBad; drawRooms(); return; }
      roomDo(f);
    }));
    card.appendChild(limitRow);
    return card;
  }
  function drawRooms() {    if (!document.body) { document.addEventListener('DOMContentLoaded', drawRooms, { once: true }); return; }
    var old = document.getElementById('mcp-rooms');
    var keepTop = old ? old.scrollTop : 0;
    var keepFields = [];
    if (old) [].forEach.call(old.querySelectorAll('input,textarea'), function (f) { if (f.type !== 'checkbox' && f.value) keepFields.push([f.tagName + '|' + f.placeholder, f.value]); });
    if (old) old.remove();
    if (!roomsOpen) { showDashboard(); markRoomsButton(); return; }
    var w = rwords();
    var lang = String(document.documentElement.lang || 'ru').slice(0, 2);
    var veil = element('div', 'display:flex;flex-direction:column;gap:12px;min-height:0;flex:1;overflow:auto;font:13px system-ui,sans-serif;color:#e6edf7');
    veil.id = 'mcp-rooms';

    var head = panelCard();
    var top = line('gap:12px');
    top.appendChild(badgeBox('swarm', 'green'));
    var title = element('div', 'flex:1;min-width:0');
    title.appendChild(element('div', 'font-size:17px;font-weight:600', w.title));
    title.appendChild(muted(w.sub));
    top.appendChild(title);
    top.appendChild(iconButton('x', w.close, function () { roomsOpen = false; roomCode = ''; roomPhrases = []; roomReport = null; drawRooms(); }));
    head.appendChild(top);
    if (roomNote) head.appendChild(element('div', 'margin-top:10px;padding:8px 10px;border-radius:10px;background:rgba(255,107,107,.12);color:#ffb0b0;word-break:break-word', roomNote));
    var modes = element('div', 'margin-top:12px');
    drawModes(modes, w);
    head.appendChild(modes);
    veil.appendChild(head);
    if (modeState(modesCfg).subagents) veil.appendChild(providersCard(w));

    if (roomCode) {
      var shownCode = panelCard();
      var codeTop = line();
      codeTop.appendChild(badgeBox('key', 'amber'));
      codeTop.appendChild(element('div', 'flex:1;min-width:0;font-weight:600', w.code));
      codeTop.appendChild(iconButton('copy', w.copy, function () { if (navigator.clipboard) navigator.clipboard.writeText(roomCode); }));
      codeTop.appendChild(iconButton('x', w.hide, function () { roomCode = ''; drawRooms(); }));
      shownCode.appendChild(codeTop);
      shownCode.appendChild(element('div', 'margin-top:8px;font-family:Consolas,monospace;word-break:break-all', roomCode));
      veil.appendChild(shownCode);
    }

    // A new room: a name (or none) and one button; the rest is folded.
    var canOpen = modeCanOpen(modesCfg);
    var fresh = panelCard();
    if (!canOpen) fresh.appendChild(element('div', 'margin-bottom:10px;color:#f5a524', w.off));
    var form = line('flex-wrap:wrap');
    var goal = element('input', FIELD + ';flex:1;min-width:220px;min-height:32px');
    goal.placeholder = w.goal;
    goal.maxLength = 80;
    var coordinator = tokenSelect(true);
    coordinator.title = w.coordinator;
    var names = element('input', FIELD);
    names.placeholder = w.names;
    names.maxLength = 300;
    var count = element('input', FIELD);
    count.type = 'number';
    count.min = '1';
    count.max = '63';
    count.value = '';
    count.title = w.rolesCount;
    count.placeholder = w.rolesCount;
    var checks = element('textarea', FIELD + ';min-height:54px;resize:vertical');
    checks.placeholder = w.checks;
    checks.maxLength = 3000;
    var task = element('textarea', FIELD + ';min-height:54px;resize:vertical;width:100%;box-sizing:border-box;margin-top:10px');
    task.placeholder = w.taskPlaceholder;
    task.title = w.taskLabel;
    task.maxLength = 1500;
    var open = primaryButton('plus', w.open, function () {
      roomTask = task.value.trim();
      roomDo(roomFrame(goal.value, names.value, count.value, lang, coordinator.value, checks.value));
    });
    open.disabled = !canOpen;
    if (!canOpen) open.style.opacity = '.5';
    form.appendChild(goal);
    form.appendChild(open);
    fresh.appendChild(form);
    var adv = fold('adv', 'sliders', w.advanced, w.advHint);
    var advBody = element('div', 'display:flex;flex-wrap:wrap;gap:10px');
    var taskBox = labelled(w.taskLabel, task);
    taskBox.style.flexBasis = '100%';
    advBody.appendChild(taskBox);
    if (roomTokens.length) advBody.appendChild(labelled(w.coordLabel, coordinator));
    advBody.appendChild(labelled(w.names, names));
    advBody.appendChild(labelled(w.rolesCount, count));
    var checkBox = labelled(w.checksLabel, checks);
    var autoBox = element('label', 'display:flex;align-items:center;gap:8px;margin-top:8px;font-size:13px;cursor:pointer');
    var autoCheck = element('input', '');
    autoCheck.type = 'checkbox';
    autoCheck.checked = roomAuto;
    autoCheck.onchange = function () { roomAuto = autoCheck.checked; };
    autoBox.appendChild(autoCheck);
    autoBox.appendChild(element('span', '', w.autoAccept));
    checkBox.appendChild(autoBox);
    checkBox.style.flexBasis = '100%';
    checkBox.appendChild(muted(w.checksHint));
    
    adv.appendChild(advBody);
    fresh.appendChild(adv);
    veil.appendChild(fresh);

    if (!roomList.length) {
      var none = panelCard();
      none.appendChild(muted(w.empty));
      veil.appendChild(none);
    }
    var saved = loadPhrases();
    roomList.forEach(function (room) {
      var card = panelCard();
      var lines = roomLines(room, String(document.documentElement.lang || 'ru'));
      var rt = line('gap:10px');
      rt.appendChild(dot(room.closed ? 'grey' : 'green'));
      rt.appendChild(element('div', 'flex:1;min-width:0;font-weight:600;font-size:15px;word-break:break-word', '#' + room.room + ' · ' + String(room.goal || '')));
      rt.appendChild(pill(w.chatsWord + ': ' + (room.members || []).length, 'grey'));
      if (room.closed) rt.appendChild(pill(w.closedPill, 'grey'));
      else rt.appendChild(iconButton('power', w.closeTip, function () { roomDo({ type: 'room:close', room: room.room }); }, 'red'));
      card.appendChild(rt);
      var spend = roomSpend(room, document.documentElement.lang);
      if (spend) card.appendChild(muted(spend, 'margin-top:6px'));
      var advisorEl = advisorRow(room, w); if (advisorEl) card.appendChild(advisorEl);
      var given = grantsBlock(room, w); if (given) card.appendChild(given);
      var crew = workersBlock(room, w);
      if (crew) card.appendChild(crew);

      // phrases of the room: two lines, the text hidden by default
      var list = saved[String(room.room)];
      if (!list && !roomList.some(function (r) { return saved[String(r.room)]; }) && roomPhrases.length && room === roomList[roomList.length - 1]) list = roomPhrases;
      if (!room.closed) {
        if (list && list.length) phraseRows(card, String(room.room), list, w);
        else card.appendChild(muted(w.phrasesMissing, 'margin-top:8px'));
      }

      // members: a card with an avatar for each chat, the service and the model it gave itself
      if ((room.members || []).length) {
        var grid = element('div', 'display:grid;grid-template-columns:repeat(auto-fill,minmax(260px,1fr));gap:8px;margin-top:10px');
        var stateWords = roomText(String(document.documentElement.lang || 'ru'));
        (room.members || []).forEach(function (m) { grid.appendChild(agentCard(m, room, w, stateWords)); });
        card.appendChild(grid);
      }
      if ((room.plan || []).length) card.appendChild(planBlock(room, w));
      if (!room.closed || feedState(room.room).rows.length) {
        var chatKey = 'feed' + room.room;
        if (roomUi.open[chatKey] === undefined) roomUi.open[chatKey] = true;
        var chatBox = fold(chatKey, 'chat', w.chatTitle, w.chatHint);
        var feedBox = element('div', 'max-height:300px;min-height:60px;overflow:auto;display:flex;flex-direction:column;gap:8px;padding:8px;border-radius:12px;background:rgba(0,0,0,.18)');
        chatBox.appendChild(feedBox);
        feedViews[room.room] = { box: feedBox };
        if (!room.closed) chatBox.appendChild(chatComposer(room, w));
        card.appendChild(chatBox);
        feedPaint(room.room);
        if (!room.closed) feedPull(room.room);
      }
      var freeText = lines.free.concat(room.more ? [w.noLimit] : []);
      if (freeText.length && !room.closed) card.appendChild(muted(w.free + ': ' + freeText.join(', '), 'margin-top:8px'));
      (room.handoffs || []).forEach(function (h) {
        var pass = line('margin-top:8px');
        pass.appendChild(ico('send', 14));
        pass.appendChild(element('div', 'flex:1;min-width:0', '#' + h.source + ' → #' + h.next + ' → ' + String(h.to)));
        pass.appendChild(pill(String(h.state), h.state === 'pending' ? 'amber' : 'grey'));
        if (h.state === 'pending') pass.appendChild(iconButton('x', w.cancel, function () { roomDo({ type: 'room:cancel', room: room.room, next: Number(h.next) }); }));
        card.appendChild(pass);
      });

      // tasks
      if (!(room.tasks || []).length && !room.closed) card.appendChild(muted(w.noTasks, 'margin-top:10px'));
      (room.tasks || []).forEach(function (t) {
        var item = element('div', SUB + ';margin-top:8px');
        var tl = line('flex-wrap:wrap');
        tl.appendChild(element('div', 'font-weight:600', '#' + t.id));
        tl.appendChild(ico('send', 14));
        tl.appendChild(element('div', 'flex:1;min-width:80px;word-break:break-word', String(t.to)));
        tl.appendChild(taskPlate(room, t, w));
          if (t.check) tl.appendChild(pill((w.checkNames && w.checkNames[t.check]) || String(t.check), CHECK_TONE[t.check] || 'grey'));
        tl.appendChild(iconButton('file', w.readReport, function () { roomDo({ type: 'room:report', room: room.room, id: t.id }); }));
        var accept = iconButton('check', w.acceptTip, function () { roomDo({ type: 'room:accept', room: room.room, id: t.id }); }, t.phase === 'reported' ? 'green' : null);
        accept.disabled = t.phase !== 'reported';
        if (accept.disabled) accept.style.opacity = '.4';
        tl.appendChild(accept);
        item.appendChild(tl);
        if (t.result === 'failed' && t.reason) item.appendChild(muted(String(t.reason), 'margin-top:6px'));
        if (roomReport && Number(roomReport.room) === Number(room.room) && Number(roomReport.id) === Number(t.id)) {
          var rep = element('div', 'margin-top:8px;padding:10px;border-radius:10px;background:rgba(0,0,0,.2)');
          var repHead = line('margin-bottom:6px');
          repHead.appendChild(ico('file', 14));
          repHead.appendChild(element('div', 'flex:1;font-weight:600', w.report + ' #' + t.id));
          repHead.appendChild(iconButton('x', w.hide, function () { roomReport = null; drawRooms(); }));
          rep.appendChild(repHead);
          rep.appendChild(element('div', 'white-space:pre-wrap;word-break:break-word', roomReport.body == null ? w.noreport : String(roomReport.body)));
          item.appendChild(rep);
        }
        card.appendChild(item);
      });

      // handoff of a part of a report, folded
      var seats = (room.members || []).filter(function (m) { return m.token && m.state === 'joined'; });
      if ((room.tasks || []).length && seats.length && !room.closed) {
        var hand = element('div', 'display:flex;flex-wrap:wrap;gap:6px;align-items:center');
        var source = element('select', FIELD);
        source.title = w.from;
        room.tasks.forEach(function (t) { var o = element('option', '', '#' + t.id); o.value = String(t.id); source.appendChild(o); });
        var target = element('select', FIELD);
        target.title = w.to;
        seats.forEach(function (m) { var o = element('option', '', String(m.name) + ' · ' + String(m.role)); o.value = String(m.token); target.appendChild(o); });
        var topId = 0;
        (room.tasks || []).forEach(function (t) { topId = Math.max(topId, Number(t.id) || 0); });
        (room.handoffs || []).forEach(function (h) { topId = Math.max(topId, Number(h.next) || 0); });
        var next = element('input', FIELD + ';width:70px');
        next.type = 'number';
        next.min = '1';
        next.title = w.next;
        next.value = String(topId + 1);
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
        var extra = fold('hand' + room.room, 'send', w.handoffTitle, w.handoffHelp);
        extra.appendChild(hand);
        card.appendChild(extra);
      }

      // invitation by a named token, folded
      if (canInvite(roomTokens) && !room.closed) {
        var who = tokenSelect();
        var role = element('input', FIELD + ';width:140px');
        role.placeholder = w.role;
        role.maxLength = 96;
        var invite = element('button', BUTTON, w.invite);
        invite.onclick = function () { if (who.value && role.value.trim()) roomDo({ type: 'room:invite', room: room.room, token: who.value, role: role.value.trim() }); };
        var inv = fold('inv' + room.room, 'key', w.inviteTitle, w.inviteHint);
        var invRow = line('flex-wrap:wrap');
        invRow.appendChild(who);
        invRow.appendChild(role);
        invRow.appendChild(invite);
        inv.appendChild(invRow);
        card.appendChild(inv);
      }
      veil.appendChild(card);
    });
    mountRooms(veil);
    veil.scrollTop = keepTop;
    keepFields.forEach(function (kv) {
      var same = [].filter.call(veil.querySelectorAll('input,textarea'), function (f) { return f.tagName + '|' + f.placeholder === kv[0] && !f.value; });
      if (same.length) same[0].value = kv[1];
    });
    markRoomsButton();
  }
  function roomAnswer(message) {
    if (message && message.type === 'room:changed') { roomPulse(); return; }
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
