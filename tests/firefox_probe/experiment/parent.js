"use strict";

/* global ExtensionAPI, Services, ChromeUtils, Cc, Ci */

const { setTimeout } = ChromeUtils.importESModule(
  "resource://gre/modules/Timer.sys.mjs"
);

const NATIVE_MESSAGES = { move: 3, down: 1, up: 2 };
const CONFIG_PREF = "liveweb.probe.config";
const MANIFEST_NAME = "live-web-patches.json";
const CAPTURE_CONTRACT = "@mozilla.org/widget/headless-frame-capture;1";
const CAPTURE_WAIT_MS = 5000;
const CAPTURE_POINTS = { source: [100, 70], accept: [400, 100], page: [250, 300] };
const TAB_SWITCH_POLL_MS = 20;

const PREF_READERS = {
  [Ci.nsIPrefBranch.PREF_STRING]: name => Services.prefs.getStringPref(name),
  [Ci.nsIPrefBranch.PREF_INT]: name => Services.prefs.getIntPref(name),
  [Ci.nsIPrefBranch.PREF_BOOL]: name => Services.prefs.getBoolPref(name),
};
const REPORTED_PREF_BRANCHES = ["termsofuse.", "datareporting.policy."];

const delay = ms => new Promise(resolve => setTimeout(resolve, ms));

async function shown(win, browser) {
  while (win.gBrowser._switcher || win.gBrowser.selectedBrowser !== browser) {
    await delay(TAB_SWITCH_POLL_MS);
  }
}

this.probe = class extends ExtensionAPI {
  getAPI(context) {
    return {
      probe: {
        async config() {
          return Services.prefs.getStringPref(CONFIG_PREF, "{}");
        },
        async manifest() {
          const file = Services.dirsvc.get("GreD", Ci.nsIFile);
          file.append(MANIFEST_NAME);
          if (!file.exists()) {
            return null;
          }
          return IOUtils.readUTF8(file.path);
        },
        async dialogs() {
          const windows = [];
          for (const win of Services.wm.getEnumerator(null)) {
            const doc = win.document;
            const modal = doc.getElementById("window-modal-dialog");
            windows.push({
              href: doc.location.href,
              modalOpen: Boolean(modal && modal.open),
              frames: Array.from(
                doc.querySelectorAll("#window-modal-dialog browser, browser.dialogFrame"),
                frame => (frame.currentURI && frame.currentURI.spec) || frame.getAttribute("src")
              ),
            });
          }
          const prefs = {};
          for (const branch of REPORTED_PREF_BRANCHES) {
            for (const name of Services.prefs.getChildList(branch)) {
              const read = PREF_READERS[Services.prefs.getPrefType(name)];
              if (read) {
                prefs[name] = read(name);
              }
            }
          }
          return { version: Services.appinfo.version, windows, prefs };
        },
        async mouse(tabId, steps) {
          const headless = Cc["@mozilla.org/gfx/info;1"].getService(Ci.nsIGfxInfo).isHeadless;
          if (!headless) {
            throw new Error("native mouse synthesis needs headless mode");
          }
          const tab = context.extension.tabManager.get(tabId).nativeTab;
          const browser = tab.linkedBrowser;
          const win = tab.ownerDocument.defaultView;
          await shown(win, browser);
          let sent = 0;
          for (const step of steps) {
            if (step.delayMs) {
              await delay(step.delayMs);
            }
            const rect = browser.getBoundingClientRect();
            const scale = win.devicePixelRatio;
            const x = Math.round((win.mozInnerScreenX + rect.left + step.x) * scale);
            const y = Math.round((win.mozInnerScreenY + rect.top + step.y) * scale);
            win.windowUtils.sendNativeMouseEvent(
              x, y, NATIVE_MESSAGES[step.type], step.button || 0, 0, null, null
            );
            sent += 1;
          }
          return sent;
        },
        async capture(tabId) {
          const tab = context.extension.tabManager.get(tabId).nativeTab;
          const browser = tab.linkedBrowser;
          const win = tab.ownerDocument.defaultView;
          const factory = Cc[CAPTURE_CONTRACT];
          if (!factory || !Ci.nsIHeadlessFrameCapture) {
            return { error: "absent" };
          }
          let deliver;
          const delivered = new Promise(resolve => {
            deliver = resolve;
          });
          let session;
          try {
            session = factory
              .getService(Ci.nsIHeadlessFrameCapture)
              .start(win, (jpeg, width, height) => deliver({ jpeg, width, height }), 90);
          } catch (error) {
            return { error: error.name || String(error) };
          }
          try {
            const box = browser.getBoundingClientRect();
            const ratio = win.devicePixelRatio;
            session.setRegion(
              Math.round(box.left * ratio),
              Math.round(box.top * ratio),
              Math.round(box.width * ratio),
              Math.round(box.height * ratio),
              Math.round(box.width),
              Math.round(box.height)
            );
            const frame = await Promise.race([
              delivered,
              delay(CAPTURE_WAIT_MS).then(() => null),
            ]);
            if (!frame) {
              return { error: "no frame" };
            }
            const input = Cc["@mozilla.org/binaryinputstream;1"].createInstance(
              Ci.nsIBinaryInputStream
            );
            input.setInputStream(frame.jpeg);
            const length = frame.jpeg.available();
            const buffer = new ArrayBuffer(length);
            input.readArrayBuffer(length, buffer);
            const bitmap = await win.createImageBitmap(
              new win.Blob([buffer], { type: "image/jpeg" })
            );
            const canvas = new win.OffscreenCanvas(bitmap.width, bitmap.height);
            const drawing = canvas.getContext("2d");
            drawing.drawImage(bitmap, 0, 0);
            const pixels = {};
            for (const [name, [x, y]] of Object.entries(CAPTURE_POINTS)) {
              pixels[name] = Array.from(drawing.getImageData(x, y, 1, 1).data.slice(0, 3));
            }
            const { children } = await ChromeUtils.requestProcInfo();
            return {
              frame: [frame.width, frame.height],
              box: [Math.round(box.width), Math.round(box.height)],
              pixels,
              gpuProcess: children.some(child => child.type === "gpu"),
            };
          } finally {
            session.stop();
          }
        },
      },
    };
  }
};
