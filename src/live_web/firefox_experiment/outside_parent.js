"use strict";

const livewebOutsideModule = (() => {
  const DISPATCH_CHOOSER_CONTRACT = "@mozilla.org/content-dispatch-chooser;1";
  const DISPATCH_CHOOSER_CID = Components.ID("{cba4c1cf-0cab-4590-8578-3b213b379890}");
  const BROWSER_WINDOW_TYPE = "navigator:browser";
  const WINDOW_READY_TOPIC = "browser-delayed-startup-finished";
  const PRINT_ANSWER_MIN_MS = 1000;
  const PRINT_ANSWER_SPREAD_MS = 1000;
  const UNKNOWN_PROTOCOL_ERROR = `Error code ${Cr.NS_ERROR_UNKNOWN_PROTOCOL}`;

  const modules = {};
  ChromeUtils.defineESModuleGetters(modules, {
    setTimeout: "resource://gre/modules/Timer.sys.mjs",
    WebNavigation: "resource://gre/modules/WebNavigation.sys.mjs",
  });

  const state = { tabs: null, emit: null };

  const report = (browsingContext, event) => {
    const browserId = browsingContext?.top?.browserId;
    if (browserId === undefined || !state.tabs || !state.emit) {
      return;
    }
    const tab = state.tabs.idOf(browserId);
    if (tab !== null) {
      state.emit({ ...event, tab });
    }
  };

  class RefusingDispatchChooser {
    QueryInterface = ChromeUtils.generateQI(["nsIContentDispatchChooser"]);

    handleURI(handler, uri, principal, browsingContext) {
      report(browsingContext, { name: "external_app_requested", scheme: uri.scheme });
    }
  }

  const refuseExternalApps = () => {
    const registrar = Components.manager.QueryInterface(Ci.nsIComponentRegistrar);
    const original = registrar.contractIDToCID(DISPATCH_CHOOSER_CONTRACT);
    const factory = {
      QueryInterface: ChromeUtils.generateQI(["nsIFactory"]),
      createInstance(iid) {
        return new RefusingDispatchChooser().QueryInterface(iid);
      },
    };
    registrar.registerFactory(
      DISPATCH_CHOOSER_CID,
      "live-web dispatch chooser",
      DISPATCH_CHOOSER_CONTRACT,
      factory
    );
    return () => {
      registrar.unregisterFactory(DISPATCH_CHOOSER_CID, factory);
      registrar.registerFactory(original, "", DISPATCH_CHOOSER_CONTRACT, null);
    };
  };

  const reportUnknownSchemes = () => {
    const listener = ({ browser, error, url }) => {
      if (error !== UNKNOWN_PROTOCOL_ERROR || !browser || !state.tabs || !state.emit) {
        return;
      }
      const tab = state.tabs.idOf(browser.browserId);
      const scheme = String(url).split(":", 1)[0].toLowerCase();
      if (tab !== null && scheme) {
        state.emit({ name: "external_app_requested", tab, scheme });
      }
    };
    modules.WebNavigation.onErrorOccurred.addListener(listener);
    return () => modules.WebNavigation.onErrorOccurred.removeListener(listener);
  };

  const closePreview = (printUtils, sourceBrowser) => {
    const manager = printUtils.getTabDialogBox(sourceBrowser).getTabDialogManager();
    for (const dialog of manager._dialogs) {
      if (dialog._box.querySelector(".printPreviewBrowser")) {
        dialog.close();
      }
    }
  };

  const cancelPrints = win => {
    const printUtils = win.PrintUtils;
    const original = printUtils.handleStaticCloneCreatedForPrint;
    if (original.liveWebCancelsPrints) {
      return () => {};
    }
    const cancelling = function (openWindowInfo) {
      const browser = original.call(this, openWindowInfo);
      if (openWindowInfo?.isForWindowDotPrint) {
        const source = openWindowInfo.parent;
        report(source, { name: "print_requested" });
        const sourceBrowser = source?.top?.embedderElement;
        if (sourceBrowser) {
          modules.setTimeout(
            () => closePreview(printUtils, sourceBrowser),
            PRINT_ANSWER_MIN_MS + Math.random() * PRINT_ANSWER_SPREAD_MS
          );
        }
      }
      return browser;
    };
    cancelling.liveWebCancelsPrints = true;
    printUtils.handleStaticCloneCreatedForPrint = cancelling;
    return () => {
      if (printUtils.handleStaticCloneCreatedForPrint === cancelling) {
        printUtils.handleStaticCloneCreatedForPrint = original;
      }
    };
  };

  const cancelPrintsInEveryWindow = () => {
    const restores = [];
    const patch = win => {
      if (win.PrintUtils) {
        restores.push(cancelPrints(win));
      }
    };
    for (const win of Services.wm.getEnumerator(BROWSER_WINDOW_TYPE)) {
      patch(win);
    }
    Services.obs.addObserver(patch, WINDOW_READY_TOPIC);
    return () => {
      Services.obs.removeObserver(patch, WINDOW_READY_TOPIC);
      for (const restore of restores) {
        restore();
      }
    };
  };

  const commandsFor = (tabs, DriverError, emit) => {
    state.tabs = tabs;
    state.emit = emit;
    return {};
  };

  return {
    commandsFor,
    api: class extends ExtensionAPI {
      onStartup() {
        this.restoreExternalApps = refuseExternalApps();
        this.unwatchUnknownSchemes = reportUnknownSchemes();
        this.restorePrints = cancelPrintsInEveryWindow();
      }

      onShutdown(isAppShutdown) {
        if (isAppShutdown) {
          return;
        }
        this.restoreExternalApps?.();
        this.unwatchUnknownSchemes?.();
        this.restorePrints?.();
      }

      getAPI() {
        return { livewebOutside: {} };
      }
    },
  };
})();

function livewebOutsideCommands(tabs, DriverError, emit) {
  return livewebOutsideModule.commandsFor(tabs, DriverError, emit);
}

this.livewebOutside = livewebOutsideModule.api;
