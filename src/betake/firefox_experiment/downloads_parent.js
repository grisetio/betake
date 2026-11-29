"use strict";

const betakeDownloadsModule = (() => {
  const SAVER_CONTRACT = "@mozilla.org/helperapplauncherdialog;1";
  const SAVER_CID = Components.ID("{98c9549f-bc72-46a2-8098-8df44620fc50}");
  const FOLDER = "betake-downloads";
  const REFUSED_LAUNCHES = ["launchDownload", "launchFile", "showContainingDirectory"];
  const RETARGETED_STATUS = Cr.NS_BINDING_RETARGETED;
  const OPENING = "opening";
  const OPENING_MS = 1000;
  const CLOSED_RETARGET_MS = 10000;
  const BLANK = "about:blank";
  const CONTENT_TURN_MS = 250;

  const modules = {};
  ChromeUtils.defineESModuleGetters(modules, {
    DownloadIntegration: "resource://gre/modules/DownloadIntegration.sys.mjs",
    Downloads: "resource://gre/modules/Downloads.sys.mjs",
    FileUtils: "resource://gre/modules/FileUtils.sys.mjs",
    WebNavigation: "resource://gre/modules/WebNavigation.sys.mjs",
    setTimeout: "resource://gre/modules/Timer.sys.mjs",
    clearTimeout: "resource://gre/modules/Timer.sys.mjs",
  });

  const state = {
    extension: null,
    tabs: null,
    emit: null,
    next: 1,
    folder: null,
    maxBytes: null,
    ready: null,
    list: null,
    entries: new Map(),
    watchers: new Set(),
    loads: new Map(),
    popups: new Map(),
    started: new Map(),
    changed: new Set(),
  };

  const loadsOf = browserId => {
    let loads = state.loads.get(browserId);
    if (!loads) {
      loads = new Map();
      state.loads.set(browserId, loads);
    }
    return loads;
  };

  const loadsChanged = () => {
    for (const notify of state.changed) {
      notify();
    }
  };

  const forgetClosed = browserId => {
    const popup = state.popups.get(browserId);
    if (popup && !popup.open && !state.loads.get(browserId)?.size) {
      modules.clearTimeout(popup.openingTimer);
      modules.clearTimeout(popup.retargetTimer);
      state.popups.delete(browserId);
      state.loads.delete(browserId);
    }
  };

  const popupOpened = (browserId, opener) => {
    if (!browserId || !opener) {
      return;
    }
    const existing = state.popups.get(browserId);
    if (existing) {
      modules.clearTimeout(existing.openingTimer);
      modules.clearTimeout(existing.retargetTimer);
    }
    const opening = { at: ChromeUtils.now(), retargeted: false, top: false, url: null };
    loadsOf(browserId).set(OPENING, opening);
    const openingTimer = modules.setTimeout(() => {
      const loads = state.loads.get(browserId);
      if (loads?.get(OPENING) === opening) {
        loads.delete(OPENING);
        forgetClosed(browserId);
        loadsChanged();
      }
    }, OPENING_MS);
    state.popups.set(browserId, { opener, open: true, openingTimer, retargetTimer: null });
    loadsChanged();
  };

  const tabClosed = browserId => {
    if (!browserId) {
      return;
    }
    state.started.delete(browserId);
    const popup = state.popups.get(browserId);
    if (popup) {
      popup.open = false;
      modules.clearTimeout(popup.openingTimer);
      popup.openingTimer = null;
      const loads = state.loads.get(browserId);
      for (const [frameId, load] of loads ?? []) {
        if (!load.retargeted) {
          loads.delete(frameId);
        }
      }
      if (loads?.size) {
        modules.clearTimeout(popup.retargetTimer);
        popup.retargetTimer = modules.setTimeout(() => {
          const current = state.popups.get(browserId);
          if (current === popup && !popup.open) {
            state.loads.delete(browserId);
            forgetClosed(browserId);
            loadsChanged();
          }
        }, CLOSED_RETARGET_MS);
      } else {
        forgetClosed(browserId);
      }
    } else {
      state.loads.delete(browserId);
    }
    for (const [id, child] of [...state.popups]) {
      if (child.opener === browserId) {
        modules.clearTimeout(child.openingTimer);
        modules.clearTimeout(child.retargetTimer);
        state.popups.delete(id);
        if (child.open) {
          state.loads.get(id)?.delete(OPENING);
        } else {
          state.loads.delete(id);
        }
      }
    }
    loadsChanged();
  };

  const popupsOf = browserId =>
    [...state.popups].filter(([, popup]) => popup.opener === browserId).map(([id]) => id);

  const loadBegan = ({ browser, frameId, url }) => {
    if (browser?.browserId) {
      const loads = loadsOf(browser.browserId);
      if (frameId === 0 && url !== BLANK) {
        loads.delete(OPENING);
      }
      loads.set(frameId, {
        at: ChromeUtils.now(),
        retargeted: false,
        top: frameId === 0,
        url,
      });
      loadsChanged();
    }
  };

  const loadEnded = ({ browser, frameId, url }) => {
    const browserId = browser?.browserId;
    const loads = state.loads.get(browserId);
    const opened = frameId === 0 && url !== BLANK && loads?.delete(OPENING);
    if (loads?.delete(frameId) || opened) {
      forgetClosed(browserId);
      loadsChanged();
    }
  };

  const loadFailed = details => {
    const load = state.loads.get(details.browser?.browserId)?.get(details.frameId);
    if (!load) {
      return;
    }
    if (Number(String(details.error).replace(/^\D+/, "")) === RETARGETED_STATUS) {
      load.retargeted = true;
    } else {
      loadEnded(details);
    }
  };

  const downloadBegan = browserId => {
    state.started.set(browserId, ChromeUtils.now());
    for (const id of [browserId, ...popupsOf(browserId)]) {
      const loads = state.loads.get(id);
      for (const [frameId, load] of loads ?? []) {
        if (load.retargeted) {
          loads.delete(frameId);
        }
      }
      forgetClosed(id);
    }
    loadsChanged();
  };

  const navigationListeners = [
    ["onBeforeNavigate", loadBegan],
    ["onCommitted", loadEnded],
    ["onErrorOccurred", loadFailed],
  ];

  const watchNavigations = () => {
    for (const [name, listener] of navigationListeners) {
      modules.WebNavigation[name].addListener(listener);
    }
    return () => {
      for (const [name, listener] of navigationListeners) {
        modules.WebNavigation[name].removeListener(listener);
      }
    };
  };

  const contentTurn = async nativeTab => {
    const extension = state.extension;
    let timer = null;
    const waited = new Promise(resolve => {
      timer = modules.setTimeout(resolve, CONTENT_TURN_MS);
    });
    try {
      const query = extension.tabManager.getWrapper(nativeTab).queryContent("Execute", {
        jsExecuteScriptSources: [{ code: "0" }],
        cssPaths: [],
        removeCSS: false,
        extensionId: extension.id,
        hasActiveTabPermission: false,
        matches: extension.allowedOrigins.patterns.map(host => host.pattern),
        frameIds: [0],
        matchAboutBlank: true,
        runAt: "document_start",
        cssOrigin: "author",
        wantReturnValue: true,
      });
      query.catch(() => {});
      await Promise.race([query, waited]);
    } catch (error) {
    } finally {
      modules.clearTimeout(timer);
    }
  };

  const awaitDownload = (browserId, since, waitMs, turned) =>
    new Promise(resolve => {
      let reached = false;
      let done = false;
      const loadsSince = id =>
        [...(state.loads.get(id)?.values() ?? [])].filter(load => load.at >= since);
      const pending = () => [browserId, ...popupsOf(browserId)].flatMap(loadsSince);
      const check = () => {
        if ((state.started.get(browserId) ?? -Infinity) >= since) {
          finish(true);
        } else if (reached && !pending().length) {
          finish(false);
        }
      };
      const finish = started => {
        if (done) {
          return;
        }
        done = true;
        modules.clearTimeout(timer);
        state.changed.delete(check);
        const top = started
          ? undefined
          : loadsSince(browserId).find(load => load.top && !load.retargeted);
        resolve({ started, loading: top?.url ?? null });
      };
      const timer = modules.setTimeout(() => finish(false), waitMs);
      state.changed.add(check);
      check();
      turned.then(() => {
        reached = true;
        check();
      });
    });

  const tabOf = browsingContextId => {
    if (!state.tabs || !state.emit) {
      return null;
    }
    for (const [tab, { tab: nativeTab }] of state.tabs.entries) {
      const top = nativeTab.linkedBrowser.browsingContext;
      const contexts = top?.getAllBrowsingContextsInSubtree() ?? [];
      if (contexts.some(context => context.id === browsingContextId)) {
        return { tab, browserId: top.browserId };
      }
    }
    return null;
  };

  const entryOf = download =>
    [...state.entries.values()].find(entry => entry.path === download.target.path);

  const finish = (entry, outcome) => {
    if (entry.finished) {
      return;
    }
    entry.finished = true;
    state.emit({ name: "download_finished", tab: entry.tab, download: entry.id, ...outcome });
  };

  const drop = async entry => {
    const { download } = entry;
    if (download) {
      await download.finalize(true).catch(() => {});
      await state.list?.remove(download).catch(() => {});
    }
    await IOUtils.remove(entry.path, { ignoreAbsent: true }).catch(() => {});
  };

  const follow = download => {
    download.launchWhenSucceeded = false;
    const entry = entryOf(download);
    if (!entry) {
      if (!download.stopped) {
        download.finalize(true).catch(() => {});
      }
      return;
    }
    if (!entry.download) {
      entry.download = download;
      if (entry.discarded) {
        state.entries.delete(entry.id);
        drop(entry);
        return;
      }
    }
    if (entry.finished) {
      return;
    }
    const size = Math.max(download.currentBytes, download.target.size ?? 0);
    if (size > state.maxBytes) {
      finish(entry, { failure: "too_large" });
      download.finalize(true).catch(() => {});
    } else if (download.succeeded) {
      finish(entry, { path: entry.path });
    } else if (download.stopped && (download.error || download.canceled)) {
      finish(entry, { failure: "failed" });
    }
  };

  const save = (launcher, defaultName) => {
    launcher.MIMEInfo.preferredAction = Ci.nsIMIMEInfo.saveToDisk;
    const owner = tabOf(launcher.browsingContextId);
    if (!owner || !state.folder || state.maxBytes === null) {
      Services.tm.dispatchToMainThread(() => launcher.saveDestinationAvailable(null));
      return;
    }
    const id = String(state.next++);
    const path = PathUtils.join(state.folder, `download-${id}`);
    const entry = {
      id,
      tab: owner.tab,
      path,
      download: null,
      finished: false,
      discarded: false,
    };
    state.entries.set(id, entry);
    state.emit({
      name: "download_started",
      tab: owner.tab,
      download: id,
      filename: String(defaultName || launcher.suggestedFileName || ""),
      declared: String(launcher.MIMEInfo.type || ""),
    });
    downloadBegan(owner.browserId);
    for (const watcher of state.watchers) {
      watcher(owner.browserId);
    }
    state.ready.then(
      () => launcher.saveDestinationAvailable(new modules.FileUtils.File(path)),
      () => launcher.saveDestinationAvailable(null)
    );
  };

  class SilentSaver {
    QueryInterface = ChromeUtils.generateQI(["nsIHelperAppLauncherDialog"]);

    show(launcher) {
      launcher.MIMEInfo.preferredAction = Ci.nsIMIMEInfo.saveToDisk;
      Services.tm.dispatchToMainThread(() => launcher.promptForSaveDestination());
    }

    promptForSaveToFileAsync(launcher, context, defaultName) {
      save(launcher, defaultName);
    }
  }

  const replaceSaver = () => {
    const registrar = Components.manager.QueryInterface(Ci.nsIComponentRegistrar);
    const original = registrar.contractIDToCID(SAVER_CONTRACT);
    const factory = {
      QueryInterface: ChromeUtils.generateQI(["nsIFactory"]),
      createInstance(iid) {
        return new SilentSaver().QueryInterface(iid);
      },
    };
    registrar.registerFactory(SAVER_CID, "betake download saver", SAVER_CONTRACT, factory);
    return () => {
      registrar.unregisterFactory(SAVER_CID, factory);
      registrar.registerFactory(original, "", SAVER_CONTRACT, null);
    };
  };

  const refuseLaunches = () => {
    const integration = modules.DownloadIntegration;
    const originals = REFUSED_LAUNCHES.map(name => [name, integration[name]]);
    for (const name of REFUSED_LAUNCHES) {
      integration[name] = async () => {
        throw new Error("betake opens no downloaded file");
      };
    }
    return () => {
      for (const [name, original] of originals) {
        integration[name] = original;
      }
    };
  };

  const prepareFolder = async folder => {
    await IOUtils.remove(folder, { recursive: true, ignoreAbsent: true });
    await IOUtils.makeDirectory(folder, { permissions: 0o700 });
  };

  const watchList = async () => {
    const list = await modules.Downloads.getList(modules.Downloads.ALL);
    const view = { onDownloadAdded: follow, onDownloadChanged: follow };
    await list.addView(view);
    state.list = list;
    return () => list.removeView(view);
  };

  const commandsFor = (tabs, DriverError, emit) => {
    state.tabs = tabs;
    state.emit = emit;
    return {
      async download_limit({ maxBytes }) {
        if (!Number.isSafeInteger(maxBytes) || maxBytes <= 0) {
          throw new DriverError("invalid_download_limit");
        }
        state.maxBytes = maxBytes;
        return {};
      },
      async download_await({ tab, sinceMs, waitMs }) {
        if (
          !Number.isSafeInteger(sinceMs) ||
          sinceMs < 0 ||
          !Number.isSafeInteger(waitMs) ||
          waitMs < 0
        ) {
          throw new DriverError("invalid_download_wait");
        }
        const { tab: nativeTab } = tabs.get(tab);
        const browserId = nativeTab.linkedBrowser.browsingContext?.browserId;
        if (!browserId) {
          return { started: false, loading: null };
        }
        return awaitDownload(
          browserId,
          ChromeUtils.now() - sinceMs,
          waitMs,
          contentTurn(nativeTab)
        );
      },
      async download_discard({ download }) {
        const entry = state.entries.get(String(download));
        if (!entry || entry.discarded) {
          return { discarded: false };
        }
        entry.discarded = true;
        if (entry.download) {
          state.entries.delete(entry.id);
          await drop(entry);
        }
        return { discarded: true };
      },
    };
  };

  const watchStarts = watcher => {
    state.watchers.add(watcher);
    return () => state.watchers.delete(watcher);
  };

  return {
    commandsFor,
    watchStarts,
    popupOpened,
    tabClosed,
    api: class extends ExtensionAPI {
      onStartup() {
        state.extension = this.extension;
        state.folder = PathUtils.join(PathUtils.profileDir, FOLDER);
        state.ready = prepareFolder(state.folder);
        this.restoreSaver = replaceSaver();
        this.restoreLaunches = refuseLaunches();
        this.unwatchList = watchList();
        this.unwatchNavigations = watchNavigations();
      }

      onShutdown(isAppShutdown) {
        if (isAppShutdown) {
          return;
        }
        this.restoreSaver?.();
        this.restoreLaunches?.();
        this.unwatchList?.then(unwatch => unwatch());
        this.unwatchNavigations?.();
        for (const popup of state.popups.values()) {
          modules.clearTimeout(popup.openingTimer);
          modules.clearTimeout(popup.retargetTimer);
        }
        state.loads.clear();
        state.popups.clear();
        state.started.clear();
      }

      getAPI() {
        return { betakeDownloads: {} };
      }
    },
  };
})();

function betakeDownloadsCommands(tabs, DriverError, emit) {
  return betakeDownloadsModule.commandsFor(tabs, DriverError, emit);
}

function betakeWatchDownloadStarts(watcher) {
  return betakeDownloadsModule.watchStarts(watcher);
}

function betakeDownloadsPopupOpened(browserId, opener) {
  betakeDownloadsModule.popupOpened(browserId, opener);
}

function betakeDownloadsTabClosed(browserId) {
  betakeDownloadsModule.tabClosed(browserId);
}

this.betakeDownloads = betakeDownloadsModule.api;
