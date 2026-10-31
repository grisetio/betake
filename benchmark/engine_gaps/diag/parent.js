"use strict";

const { setInterval, clearInterval } = ChromeUtils.importESModule("resource://gre/modules/Timer.sys.mjs");

const SNAPSHOT_MS = 100;
const SNAPSHOT_FOR_MS = 60000;
const MOVE_LIMIT = 400;
const WINDOW_EVENTS = [
  "mousemove", "mousedown", "mouseup", "click", "pointerdown", "activate", "deactivate",
  "focus", "blur", "popupshown", "popuphidden", "resize", "sizemodechange", "TabSelect", "MozAfterPaint",
];
const OBSERVER_TOPICS = [
  "domwindowopened", "xul-window-visible", "browser-delayed-startup-finished",
  "sessionstore-windows-restored", "widget-first-paint", "browser-idle-startup-tasks-finished",
];

const ids = new WeakMap();
const watched = new WeakSet();
const moves = new WeakMap();
const paints = new WeakMap();
const journal = [];
let nextId = 1;
let lastSnapshot = "";
let path = null;
let timer = null;

function idOf(win) {
  if (!win) {
    return null;
  }
  if (!ids.has(win)) {
    ids.set(win, nextId++);
  }
  return ids.get(win);
}

function describe(node) {
  if (!node || !node.localName) {
    return node && node.document ? ["window", idOf(node)] : null;
  }
  const doc = node.ownerDocument;
  return [node.localName, node.id || null, doc && doc.documentURI ? doc.documentURI.slice(0, 48) : null];
}

function record(entry) {
  journal.push({ at: Date.now(), ...entry });
}

function onWindowEvent(event) {
  const win = event.currentTarget;
  const entry = { kind: "event", win: idOf(win), type: event.type, target: describe(event.originalTarget || event.target), trusted: event.isTrusted };
  if (event.type === "mousemove") {
    const count = (moves.get(win) || 0) + 1;
    moves.set(win, count);
    if (count > MOVE_LIMIT) {
      return;
    }
  }
  if (event.type === "MozAfterPaint") {
    const count = (paints.get(win) || 0) + 1;
    paints.set(win, count);
    if (count > 3) {
      return;
    }
  }
  if ("screenX" in event) {
    Object.assign(entry, { screen: [event.screenX, event.screenY], client: [event.clientX, event.clientY], button: event.button, buttons: event.buttons, prevented: event.defaultPrevented });
  }
  record(entry);
}

function watch(win) {
  if (watched.has(win)) {
    return;
  }
  watched.add(win);
  for (const type of WINDOW_EVENTS) {
    win.addEventListener(type, onWindowEvent, { capture: true, mozSystemGroup: true });
  }
  record({ kind: "watch", win: idOf(win), url: win.location && win.location.href });
}

function openPopups(win) {
  const doc = win.document;
  if (!doc) {
    return [];
  }
  return Array.from(doc.querySelectorAll("panel, menupopup, tooltip"))
    .filter(popup => popup.state && popup.state !== "closed")
    .map(popup => [popup.localName, popup.id || null, popup.state]);
}

function windowDialog(win) {
  const box = win.gDialogBox;
  if (!box || !box.isOpen) {
    return null;
  }
  const frame = box.dialog && box.dialog._frame;
  const content = frame && frame.contentWindow && frame.contentWindow.arguments ? frame.contentWindow.arguments[0] : null;
  return {
    url: frame && frame.contentWindow ? frame.contentWindow.location.href : null,
    id: content && content.id,
    template: content && content.template,
    screens: content && Array.isArray(content.screens) ? content.screens.map(screen => screen.id) : null,
  };
}

function snapshot() {
  const windows = [];
  for (const win of Services.wm.getEnumerator(null)) {
    watch(win);
    const rect = win.gBrowser && win.gBrowser.selectedBrowser ? win.gBrowser.selectedBrowser.getBoundingClientRect() : null;
    windows.push({
      id: idOf(win),
      type: win.document && win.document.documentElement ? win.document.documentElement.getAttribute("windowtype") : null,
      url: win.location && win.location.href.slice(0, 48),
      inner: [win.mozInnerScreenX, win.mozInnerScreenY, win.innerWidth, win.innerHeight],
      outer: [win.screenX, win.screenY, win.outerWidth, win.outerHeight],
      dpr: win.devicePixelRatio,
      state: win.windowState,
      browser: rect ? [rect.left, rect.top, rect.width, rect.height] : null,
      remote: win.gBrowser && win.gBrowser.selectedBrowser ? win.gBrowser.selectedBrowser.isRemoteBrowser : null,
      tabs: win.gBrowser ? win.gBrowser.tabs.length : null,
      popups: openPopups(win),
      dialog: windowDialog(win),
      moves: moves.get(win) || 0,
    });
  }
  const focus = Services.focus;
  const state = {
    windows,
    active: idOf(focus.activeWindow),
    focusedWindow: describe(focus.focusedWindow),
    focused: describe(focus.focusedElement),
  };
  const text = JSON.stringify(state);
  if (text !== lastSnapshot) {
    lastSnapshot = text;
    record({ kind: "snapshot", ...state });
  }
}

function flush() {
  if (path) {
    IOUtils.writeJSON(path, journal).catch(() => null);
  }
}

const observer = {
  observe(subject, topic) {
    record({ kind: "topic", topic, win: subject && subject.document ? idOf(subject) : null });
  },
};

this.e14journal = class extends ExtensionAPI {
  onStartup() {
    path = Services.prefs.getStringPref("e14journal.path", "");
    for (const topic of OBSERVER_TOPICS) {
      Services.obs.addObserver(observer, topic);
    }
    record({ kind: "startup" });
    const until = Date.now() + SNAPSHOT_FOR_MS;
    timer = setInterval(() => {
      if (Date.now() < until) {
        snapshot();
      }
      flush();
    }, SNAPSHOT_MS);
  }

  onShutdown() {
    if (timer) {
      clearInterval(timer);
    }
    for (const topic of OBSERVER_TOPICS) {
      Services.obs.removeObserver(observer, topic);
    }
    flush();
  }

  getAPI() {
    return { e14journal: {} };
  }
};
