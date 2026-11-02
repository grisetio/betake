"use strict";

const livewebAddonsModule = (() => {
  const DRIVER_ID = "driver@live-web.invalid";
  const BROWSER_WINDOW = "navigator:browser";
  const WINDOW_SHOWN_TOPIC = "browser-window-before-show";

  const refused = new WeakMap();

  const refuseAddonTabs = win => {
    const tabbrowser = win.gBrowser;
    if (!tabbrowser || refused.has(win)) {
      return;
    }
    const addTab = tabbrowser.addTab;
    refused.set(win, addTab);
    tabbrowser.addTab = function (uri, options = {}) {
      const addonId = options?.triggeringPrincipal?.addonId;
      if (addonId && addonId !== DRIVER_ID) {
        throw new Error("add-on tabs are refused");
      }
      return addTab.call(this, uri, options);
    };
  };

  const restore = win => {
    const addTab = refused.get(win);
    if (addTab && win.gBrowser) {
      win.gBrowser.addTab = addTab;
    }
    refused.delete(win);
  };

  const observer = { observe: win => refuseAddonTabs(win) };

  return {
    api: class extends ExtensionAPI {
      onStartup() {
        Services.obs.addObserver(observer, WINDOW_SHOWN_TOPIC);
        for (const win of Services.wm.getEnumerator(BROWSER_WINDOW)) {
          refuseAddonTabs(win);
        }
      }

      onShutdown(isAppShutdown) {
        if (isAppShutdown) {
          return;
        }
        Services.obs.removeObserver(observer, WINDOW_SHOWN_TOPIC);
        for (const win of Services.wm.getEnumerator(BROWSER_WINDOW)) {
          restore(win);
        }
      }

      getAPI() {
        return { livewebAddons: {} };
      }
    },
  };
})();

this.livewebAddons = livewebAddonsModule.api;
