"use strict";

const SERVER_PREF = "liveweb.person.server";
const LOAD_TIMEOUT_MS = 20000;
const NEW_TAB_SETTLE_MS = 5000;
const POLL_MS = 50;
const COMMANDS = ["back", "forward"];

const lazy = {};
ChromeUtils.defineESModuleGetters(lazy, {
  BrowserWindowTracker: "resource:///modules/BrowserWindowTracker.sys.mjs",
  WebNavigation: "resource://gre/modules/WebNavigation.sys.mjs",
  clearTimeout: "resource://gre/modules/Timer.sys.mjs",
  setTimeout: "resource://gre/modules/Timer.sys.mjs",
});

const delay = ms => new Promise(resolve => lazy.setTimeout(resolve, ms));

function loaded(browser, url) {
  return new Promise((resolve, reject) => {
    const listener = details => {
      if (details.browser === browser && details.frameId === 0 && details.url === url) {
        finish();
        resolve();
      }
    };
    const timer = lazy.setTimeout(() => {
      finish();
      reject(
        new ExtensionUtils.ExtensionError(
          `no load of ${url}; at ${browser.currentURI.spec}, urlbar ${browser.ownerDocument.defaultView.gURLBar.value}`
        )
      );
    }, LOAD_TIMEOUT_MS);
    const finish = () => {
      lazy.clearTimeout(timer);
      lazy.WebNavigation.onCompleted.removeListener(listener);
    };
    lazy.WebNavigation.onCompleted.addListener(listener);
  });
}

async function settledNewTab(browser) {
  const deadline = ChromeUtils.now() + NEW_TAB_SETTLE_MS;
  while (ChromeUtils.now() < deadline) {
    if (browser.currentURI.spec !== "about:blank" && !browser.webProgress?.isLoadingDocument) {
      return;
    }
    await delay(POLL_MS);
  }
}

function press(win, key, keyCode) {
  const tip = Cc["@mozilla.org/text-input-processor;1"].createInstance(Ci.nsITextInputProcessor);
  if (!tip.beginInputTransactionForTests(win)) {
    throw new ExtensionUtils.ExtensionError(`the window refused ${key}`);
  }
  const event = new win.KeyboardEvent("", { key, code: key, keyCode });
  tip.keydown(event);
  tip.keyup(event);
}

function typeInto(win, url) {
  win.gURLBar.focus();
  win.gURLBar.value = url;
  press(win, "Enter", win.KeyEvent.DOM_VK_RETURN);
}

function reported(api) {
  return Object.fromEntries(
    Object.entries(api).map(([name, call]) => [
      name,
      async (...args) => {
        try {
          return await call(...args);
        } catch (error) {
          if (error instanceof ExtensionUtils.ExtensionError) {
            throw error;
          }
          throw new ExtensionUtils.ExtensionError(`${name}: ${error}\n${error?.stack ?? ""}`);
        }
      },
    ])
  );
}

this.person = class extends ExtensionAPI {
  getAPI(context) {
    const nativeTab = tabId => context.extension.tabManager.get(tabId).nativeTab;
    const selected = tabId => {
      const tab = nativeTab(tabId);
      const win = tab.ownerDocument.defaultView;
      win.gBrowser.selectedTab = tab;
      return { win, browser: tab.linkedBrowser };
    };
    return {
      person: reported({
        async server() {
          return Services.prefs.getStringPref(SERVER_PREF, "");
        },
        async openTabAndType(url) {
          const win = lazy.BrowserWindowTracker.getTopWindow();
          win.BrowserCommands.openTab();
          const browser = win.gBrowser.selectedBrowser;
          await settledNewTab(browser);
          const done = loaded(browser, url);
          typeInto(win, url);
          await done;
          return browser.currentURI.spec;
        },
        async type(tabId, url) {
          const { win, browser } = selected(tabId);
          const done = loaded(browser, url);
          typeInto(win, url);
          await done;
        },
        async reload(tabId, url) {
          const { win, browser } = selected(tabId);
          const done = loaded(browser, url);
          browser.focus();
          press(win, "F5", win.KeyEvent.DOM_VK_F5);
          await done;
        },
        async command(tabId, name, url) {
          if (!COMMANDS.includes(name)) {
            throw new Error(`no command ${name}`);
          }
          const { win, browser } = selected(tabId);
          const done = loaded(browser, url);
          win.BrowserCommands[name]();
          await done;
        },
        awaitLoad(tabId, url) {
          return loaded(nativeTab(tabId).linkedBrowser, url);
        },
      }),
    };
  }
};
