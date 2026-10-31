"use strict";

/* global ExtensionAPI, Services, ChromeUtils, Cc, Ci */

const { setTimeout } = ChromeUtils.importESModule(
  "resource://gre/modules/Timer.sys.mjs"
);

const NATIVE_MESSAGES = { move: 3, down: 1, up: 2 };
const CONFIG_PREF = "liveweb.probe.config";
const MANIFEST_NAME = "live-web-patches.json";

const delay = ms => new Promise(resolve => setTimeout(resolve, ms));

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
        async mouse(tabId, steps) {
          const headless = Cc["@mozilla.org/gfx/info;1"].getService(Ci.nsIGfxInfo).isHeadless;
          if (!headless) {
            throw new Error("native mouse synthesis needs headless mode");
          }
          const tab = context.extension.tabManager.get(tabId).nativeTab;
          const browser = tab.linkedBrowser;
          const win = tab.ownerDocument.defaultView;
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
      },
    };
  }
};
