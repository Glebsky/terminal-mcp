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

  // WebView2 does not act on -webkit-app-region, so the title bar is dragged from here: a press of
  // the main button on .drag-region outside .no-drag moves the window, a double click maximises it.
  document.addEventListener('mousedown', function (event) {
    var target = event.target;
    if (event.button !== 0 || !target || typeof target.closest !== 'function') return;
    if (target.closest('.no-drag') || !target.closest('.drag-region')) return;
    send(event.detail === 2 ? 'window_toggle_maximize' : 'window_start_drag');
  });
})();
