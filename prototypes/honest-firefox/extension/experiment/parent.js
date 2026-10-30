"use strict";

/* global ExtensionAPI, ExtensionCommon, Services, ChromeUtils, Cc, Ci, Cr, Components */

const { setTimeout } = ChromeUtils.importESModule(
  "resource://gre/modules/Timer.sys.mjs"
);
const { ExtensionUtils } = ChromeUtils.importESModule(
  "resource://gre/modules/ExtensionUtils.sys.mjs"
);

function reported(api) {
  return Object.fromEntries(
    Object.entries(api).map(([name, fn]) => [
      name,
      async (...args) => {
        try {
          return await fn(...args);
        } catch (error) {
          throw new ExtensionUtils.ExtensionError(`${name}: ${error && error.message || error}`);
        }
      },
    ])
  );
}

const MAC_KEY_CODES = {
  a: 0x00, s: 0x01, d: 0x02, f: 0x03, h: 0x04, g: 0x05, z: 0x06, x: 0x07,
  c: 0x08, v: 0x09, b: 0x0b, q: 0x0c, w: 0x0d, e: 0x0e, r: 0x0f, y: 0x10,
  t: 0x11, 1: 0x12, 2: 0x13, 3: 0x14, 4: 0x15, 6: 0x16, 5: 0x17, 9: 0x19,
  7: 0x1a, 8: 0x1c, 0: 0x1d, o: 0x1f, u: 0x20, i: 0x22, p: 0x23, l: 0x25,
  j: 0x26, k: 0x28, n: 0x2d, m: 0x2e, " ": 0x31, Enter: 0x24, Backspace: 0x33,
};

const NATIVE_MESSAGES = { move: 3, down: 1, up: 2 };
const MOUSE_TYPES = { move: "mousemove", down: "mousedown", up: "mouseup" };

const delay = ms => new Promise(resolve => setTimeout(resolve, ms));

function browserFor(context, tabId) {
  const tab = context.extension.tabManager.get(tabId).nativeTab;
  const browser = tab.linkedBrowser;
  return { browser, win: tab.ownerDocument.defaultView };
}

function geometry({ browser, win }) {
  const rect = browser.getBoundingClientRect();
  return {
    win,
    utils: win.windowUtils,
    left: rect.left,
    top: rect.top,
    screenLeft: win.mozInnerScreenX + rect.left,
    screenTop: win.mozInnerScreenY + rect.top,
    scale: win.devicePixelRatio,
  };
}

function nativeObserver(resolve) {
  return { observe: () => resolve() };
}

function requireHeadless(mode) {
  const headless = Cc["@mozilla.org/gfx/info;1"].getService(Ci.nsIGfxInfo).isHeadless;
  if (mode === "native" && !headless) {
    throw new Error("native synthesis warps the system cursor outside headless mode");
  }
}

async function sendMouse(geo, mode, step, buttons) {
  const button = step.button || 0;
  if (mode === "native") {
    const x = Math.round((geo.screenLeft + step.x) * geo.scale);
    const y = Math.round((geo.screenTop + step.y) * geo.scale);
    const done = new Promise(resolve =>
      geo.utils.sendNativeMouseEvent(
        x, y, NATIVE_MESSAGES[step.type], button, 0, null,
        step.awaitAck ? nativeObserver(resolve) : null
      )
    );
    if (step.awaitAck) {
      await done;
    }
    return;
  }
  geo.win.synthesizeMouseEvent(
    MOUSE_TYPES[step.type],
    geo.left + step.x,
    geo.top + step.y,
    {
      button,
      buttons,
      clickCount: step.clickCount || 1,
      inputSource: 1,
    },
    {
      isDOMEventSynthesized: false,
      isWidgetEventSynthesized: false,
      isAsyncEnabled: mode === "synth-async",
    }
  );
}

function tipFor(win) {
  const tip = Cc["@mozilla.org/text-input-processor;1"].createInstance(
    Ci.nsITextInputProcessor
  );
  const callback = {
    onNotify: () => true,
  };
  if (!tip.beginInputTransaction(win, callback)) {
    throw new Error("input transaction refused");
  }
  return tip;
}

function keyInit(key) {
  if (key.length === 1) {
    const upper = key.toUpperCase();
    const isLetter = upper >= "A" && upper <= "Z";
    const isDigit = key >= "0" && key <= "9";
    return {
      key,
      code: isLetter ? `Key${upper}` : isDigit ? `Digit${key}` : key === " " ? "Space" : "",
      keyCode: isLetter || isDigit ? upper.charCodeAt(0) : key === " " ? 32 : 0,
    };
  }
  const named = { Enter: 13, Backspace: 8, Tab: 9, Escape: 27 };
  return { key, code: key, keyCode: named[key] || 0 };
}

const NAMED_KEYS = {
  Space: { key: " ", code: "Space", keyCode: 32 },
  Shift: { key: "Shift", code: "ShiftLeft", keyCode: 16, location: 1 },
  Enter: { key: "Enter", code: "Enter", keyCode: 13 },
  Backspace: { key: "Backspace", code: "Backspace", keyCode: 8 },
};
const PUNCTUATION_KEYS = {
  ".": ["Period", 190], ",": ["Comma", 188], "'": ["Quote", 222], ";": ["Semicolon", 59],
  "-": ["Minus", 173], "/": ["Slash", 191], "!": ["Digit1", 49], "?": ["Slash", 191],
};

function heldKeyInit(key) {
  if (NAMED_KEYS[key]) {
    return NAMED_KEYS[key];
  }
  if (PUNCTUATION_KEYS[key]) {
    const [code, keyCode] = PUNCTUATION_KEYS[key];
    return { key, code, keyCode };
  }
  return keyInit(key);
}

const heldTips = new WeakMap();

function heldTipFor(win) {
  let tip = heldTips.get(win);
  if (!tip) {
    tip = tipFor(win);
    heldTips.set(win, tip);
  }
  return tip;
}

const dialogs = { policy: "accept", seen: [] };
const uploads = { files: [] };

function handleDialog(subject) {
  const doc = subject.document;
  const dialog = doc && doc.querySelector("dialog");
  const info = doc && doc.getElementById("infoBody");
  dialogs.seen.push({
    text: info ? info.textContent : "",
    policy: dialogs.policy,
  });
  if (!dialog) {
    return;
  }
  if (dialogs.policy === "accept") {
    dialog.acceptDialog();
  } else {
    dialog.cancelDialog();
  }
}

const dialogObserver = {
  observe(subject, topic) {
    if (topic === "common-dialog-loaded") {
      setTimeout(() => handleDialog(subject), 0);
    }
  },
};

const PICKER_CID = Components.ID("{6f5e2c9e-5a2b-4e0f-9d1e-5b0c0e1a7f31}");
const PICKER_CONTRACT = "@mozilla.org/filepicker;1";
let originalPickerCid = null;

function makePicker() {
  let mode = 0;
  let chosen = [];
  return {
    QueryInterface: ChromeUtils.generateQI(["nsIFilePicker"]),
    init(browsingContext, title, pickerMode) {
      mode = pickerMode;
    },
    appendFilters() {},
    appendFilter() {},
    appendRawFilter() {},
    get domFileOrDirectory() {
      return null;
    },
    get domFileOrDirectoryEnumerator() {
      return null;
    },
    get file() {
      return chosen[0] || null;
    },
    get files() {
      return chosen[Symbol.iterator]();
    },
    defaultString: "",
    defaultExtension: "",
    filterIndex: 0,
    displayDirectory: null,
    displaySpecialDirectory: "",
    addToRecentDocs: false,
    okButtonLabel: "",
    get mode() {
      return mode;
    },
    async open(callback) {
      uploads.opened = (uploads.opened || 0) + 1;
      const paths = uploads.files.splice(0);
      if (!paths.length) {
        return;
      }
      try {
        chosen = paths.map(path => {
          const file = Cc["@mozilla.org/file/local;1"].createInstance(Ci.nsIFile);
          file.initWithPath(path);
          return file;
        });
        callback.done(Ci.nsIFilePicker.returnOK);
      } catch (error) {
        uploads.error = String(error);
      }
    },
    close() {},
  };
}

function installPicker() {
  const registrar = Components.manager.QueryInterface(Ci.nsIComponentRegistrar);
  if (originalPickerCid) {
    return;
  }
  originalPickerCid = registrar.contractIDToCID(PICKER_CONTRACT);
  registrar.registerFactory(PICKER_CID, "honest picker", PICKER_CONTRACT, {
    createInstance: (iid) => {
      uploads.created = (uploads.created || 0) + 1;
      try {
        return makePicker().QueryInterface(iid);
      } catch (error) {
        uploads.error = String(error);
        throw error;
      }
    },
  });
}

function uninstallPicker() {
  if (!originalPickerCid) {
    return;
  }
  const registrar = Components.manager.QueryInterface(Ci.nsIComponentRegistrar);
  registrar.unregisterFactory(PICKER_CID, registrar.getClassObject(PICKER_CID, Ci.nsIFactory));
  registrar.registerFactory(originalPickerCid, "", PICKER_CONTRACT, null);
  originalPickerCid = null;
}

const XHTML = "http://www.w3.org/1999/xhtml";

function blobFrom(canvas, quality) {
  if (canvas.convertToBlob) {
    return canvas.convertToBlob({ type: "image/jpeg", quality });
  }
  return new Promise(resolve => canvas.toBlob(resolve, "image/jpeg", quality));
}

async function captureFrame({ browser, win }, method, width, quality) {
  const rect = browser.getBoundingClientRect();
  const scale = width / rect.width;
  const started = win.performance.now();
  let canvas;
  if (method === "snapshot") {
    const image = await browser.browsingContext.currentWindowGlobal.drawSnapshot(null, scale, "white");
    canvas = new win.OffscreenCanvas(image.width, image.height);
    canvas.getContext("bitmaprenderer", { alpha: false }).transferFromImageBitmap(image);
  } else if (method === "widget") {
    canvas = win.document.createElementNS(XHTML, "canvas");
    canvas.width = Math.round(rect.width * scale);
    canvas.height = Math.round(rect.height * scale);
    const ctx = canvas.getContext("2d", { alpha: false });
    ctx.scale(scale, scale);
    ctx.drawWindow(
      win, rect.left, rect.top, rect.width, rect.height, "white",
      ctx.DRAWWINDOW_USE_WIDGET_LAYERS | ctx.DRAWWINDOW_DRAW_VIEW | ctx.DRAWWINDOW_DO_NOT_FLUSH
    );
  } else {
    throw new Error(`unknown capture method ${method}`);
  }
  const captured = win.performance.now();
  const blob = await blobFrom(canvas, quality / 100);
  const data = await blob.arrayBuffer();
  return {
    data,
    width: canvas.width,
    height: canvas.height,
    captureMs: captured - started,
    encodeMs: win.performance.now() - captured,
  };
}

this.honest = class extends ExtensionAPI {
  onStartup() {
    Services.obs.addObserver(dialogObserver, "common-dialog-loaded");
    installPicker();
  }

  onShutdown() {
    Services.obs.removeObserver(dialogObserver, "common-dialog-loaded");
    uninstallPicker();
  }

  getAPI(context) {
    return {
      honest: reported({
        async driverPort() {
          return Services.prefs.getIntPref("honestfirefox.driver.port", 0);
        },
        async mouse(tabId, mode, steps) {
          requireHeadless(mode);
          const geo = geometry(browserFor(context, tabId));
          let buttons = 0;
          for (const step of steps) {
            if (step.type === "down") {
              buttons |= 1;
            }
            await sendMouse(geo, mode, step, buttons);
            if (step.type === "up") {
              buttons &= ~1;
            }
            if (step.delayMs) {
              await delay(step.delayMs);
            }
          }
          return { scale: geo.scale, screenLeft: geo.screenLeft, screenTop: geo.screenTop };
        },
        async keys(tabId, mode, keys, delayMs) {
          requireHeadless(mode);
          const { win } = browserFor(context, tabId);
          if (mode === "native") {
            for (const key of keys) {
              await new Promise(resolve =>
                win.windowUtils.sendNativeKeyEvent(
                  0, MAC_KEY_CODES[key], 0, key.length === 1 ? key : "\r",
                  key.length === 1 ? key : "\r", nativeObserver(resolve)
                )
              );
              if (delayMs) {
                await delay(delayMs);
              }
            }
            return keys.length;
          }
          const tip = tipFor(win);
          for (const key of keys) {
            const event = new win.KeyboardEvent("", keyInit(key));
            tip.keydown(event);
            if (delayMs) {
              await delay(delayMs / 2);
            }
            tip.keyup(event);
            if (delayMs) {
              await delay(delayMs / 2);
            }
          }
          return keys.length;
        },
        async key(tabId, key, down) {
          const { win } = browserFor(context, tabId);
          const tip = heldTipFor(win);
          const event = new win.KeyboardEvent("", heldKeyInit(key));
          return down ? tip.keydown(event) : tip.keyup(event);
        },
        async wheel(tabId, mode, x, y, deltaY, steps, delayMs) {
          requireHeadless(mode);
          const geo = geometry(browserFor(context, tabId));
          for (let index = 0; index < steps; index++) {
            if (mode === "native") {
              const sx = Math.round((geo.screenLeft + x) * geo.scale);
              const sy = Math.round((geo.screenTop + y) * geo.scale);
              geo.utils.sendNativeMouseScrollEvent(sx, sy, 0, 0, -deltaY, 0, 0, 0, null, null);
            } else {
              geo.utils.sendWheelEvent(
                geo.left + x, geo.top + y, 0, deltaY, 0, 0, 0, 0, 0, 0
              );
            }
            if (delayMs) {
              await delay(delayMs);
            }
          }
          return steps;
        },
        async activate(tabId) {
          const { browser, win } = browserFor(context, tabId);
          win.focus();
          Services.focus.setFocus(browser, Services.focus.FLAG_NOSCROLL);
          return {
            active: Services.focus.activeWindow === win,
            focusedElement: Services.focus.focusedElement && Services.focus.focusedElement.localName,
          };
        },
        async answerDialogs(tabId, accept) {
          const { browser, win } = browserFor(context, tabId);
          const managers = [
            win.gBrowser.getTabDialogBox(browser).getTabDialogManager(),
            win.gBrowser.getTabDialogBox(browser).getContentDialogManager(),
          ];
          const answered = [];
          for (const manager of managers) {
            for (const dialog of manager._dialogs.slice()) {
              const doc = dialog._frame.contentDocument;
              const element = doc && doc.querySelector("dialog");
              const body = doc && doc.getElementById("infoBody");
              answered.push({ text: body ? body.textContent : null, ready: Boolean(element) });
              if (element) {
                if (accept) {
                  element.acceptDialog();
                } else {
                  element.cancelDialog();
                }
              }
            }
          }
          return answered;
        },
        async setDialogPolicy(policy) {
          dialogs.policy = policy;
          return dialogs.seen.splice(0);
        },
        async setUploadFiles(paths) {
          uploads.files = paths.slice();
          const opened = uploads.opened || 0;
          uploads.opened = 0;
          return opened;
        },
        async capture(tabId, method, width, quality) {
          return captureFrame(browserFor(context, tabId), method, width, quality);
        },
        async processInfo() {
          return {
            parentPid: Services.appinfo.processID,
            headless: Cc["@mozilla.org/gfx/info;1"].getService(Ci.nsIGfxInfo).isHeadless,
            version: Services.appinfo.version,
            remoteAgent: Services.prefs.getBoolPref("remote.enabled", false),
            marionette: Services.prefs.getBoolPref("marionette.enabled", false),
            pickerInstalled: Boolean(originalPickerCid),
            dialogsSeen: dialogs.seen.length,
            pickersCreated: uploads.created || 0,
            pickersOpened: uploads.opened || 0,
            pickerError: uploads.error || null,
          };
        },
      }),
    };
  }
};
