"use strict";

const livewebDownloadsModule = (() => {
  const SAVER_CONTRACT = "@mozilla.org/helperapplauncherdialog;1";
  const SAVER_CID = Components.ID("{98c9549f-bc72-46a2-8098-8df44620fc50}");
  const FOLDER = "live-web-downloads";
  const REFUSED_LAUNCHES = ["launchDownload", "launchFile", "showContainingDirectory"];

  const modules = {};
  ChromeUtils.defineESModuleGetters(modules, {
    DownloadIntegration: "resource://gre/modules/DownloadIntegration.sys.mjs",
    Downloads: "resource://gre/modules/Downloads.sys.mjs",
    FileUtils: "resource://gre/modules/FileUtils.sys.mjs",
  });

  const state = {
    tabs: null,
    emit: null,
    next: 1,
    folder: null,
    maxBytes: null,
    ready: null,
    list: null,
    entries: new Map(),
    watchers: new Set(),
  };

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
    registrar.registerFactory(SAVER_CID, "live-web download saver", SAVER_CONTRACT, factory);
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
        throw new Error("live-web opens no downloaded file");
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
    api: class extends ExtensionAPI {
      onStartup() {
        state.folder = PathUtils.join(PathUtils.profileDir, FOLDER);
        state.ready = prepareFolder(state.folder);
        this.restoreSaver = replaceSaver();
        this.restoreLaunches = refuseLaunches();
        this.unwatchList = watchList();
      }

      onShutdown(isAppShutdown) {
        if (isAppShutdown) {
          return;
        }
        this.restoreSaver?.();
        this.restoreLaunches?.();
        this.unwatchList?.then(unwatch => unwatch());
      }

      getAPI() {
        return { livewebDownloads: {} };
      }
    },
  };
})();

function livewebDownloadsCommands(tabs, DriverError, emit) {
  return livewebDownloadsModule.commandsFor(tabs, DriverError, emit);
}

function livewebWatchDownloadStarts(watcher) {
  return livewebDownloadsModule.watchStarts(watcher);
}

this.livewebDownloads = livewebDownloadsModule.api;
