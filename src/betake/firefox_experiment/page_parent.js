"use strict";

const betakePageModule = (() => {
  const LIBRARY_FILES = ["aria.js", "page.js"];
  const MISSING = "betake:page-missing";
  const GONE_MESSAGES = [/^Invalid frame IDs/, /^Missing host permission/, /^Frame not found/];
  const BACKGROUND = "white";
  const PNG_CHUNK = 0x8000;
  const LEAVING_TOPICS = [
    "window-global-created",
    "window-global-destroyed",
    "browsing-context-active-change",
    "browsing-context-discarded",
  ];
  const LEFT = Symbol("left");
  const BLANK_DOCUMENTS = new Set(["about:blank", "about:srcdoc"]);
  const VIEWER_ORIGIN = "resource://pdf.js";
  const VIEWER_ACTOR = "BetakeViewer";
  const RESOURCE_HOST = "betake-viewer";
  const VIEWER_MODULE = `resource://${RESOURCE_HOST}/viewer_actor.sys.mjs`;
  const VIEW_WAIT_MS = 1500;

  Cu.importGlobalProperties(["fetch"]);
  const { clearTimeout, setTimeout } = ChromeUtils.importESModule(
    "resource://gre/modules/Timer.sys.mjs"
  );

  const state = { extension: null, library: null };
  const leaving = new Set();

  const noticeLeaving = {
    observe() {
      for (const check of leaving) {
        check();
      }
      Services.tm.dispatchToMainThread(() => {
        for (const check of leaving) {
          check();
        }
      });
    },
  };

  const untilLeft = global => {
    let check;
    const left = new Promise(resolve => {
      check = () => {
        if (!global.isCurrentGlobal) {
          resolve(LEFT);
        }
      };
    });
    if (leaving.size === 0) {
      for (const topic of LEAVING_TOPICS) {
        Services.obs.addObserver(noticeLeaving, topic);
      }
    }
    leaving.add(check);
    check();
    return {
      left,
      stop() {
        leaving.delete(check);
        if (leaving.size === 0) {
          for (const topic of LEAVING_TOPICS) {
            Services.obs.removeObserver(noticeLeaving, topic);
          }
        }
      },
    };
  };

  const frameContext = (nativeTab, frame) => {
    const top = nativeTab.linkedBrowser.browsingContext;
    return frame === 0
      ? top
      : top?.getAllBrowsingContextsInSubtree().find(context => context.id === frame);
  };

  const libraryCode = () => {
    state.library ??= Promise.all(
      LIBRARY_FILES.map(async name => {
        const response = await fetch(state.extension.baseURI.resolve(name));
        return response.text();
      })
    ).then(parts => parts.join("\n;\n"));
    return state.library;
  };

  const resources = () =>
    Services.io.getProtocolHandler("resource").QueryInterface(Ci.nsIResProtocolHandler);

  const register = extension => {
    resources().setSubstitution(RESOURCE_HOST, extension.rootURI);
    ChromeUtils.registerWindowActor(VIEWER_ACTOR, {
      parent: { esModuleURI: VIEWER_MODULE },
      child: { esModuleURI: VIEWER_MODULE },
      safeForUntrustedWebProcess: true,
    });
    return () => {
      ChromeUtils.unregisterWindowActor(VIEWER_ACTOR);
      resources().setSubstitution(RESOURCE_HOST, null);
    };
  };

  const viewerIn = browser => {
    const global = browser.browsingContext?.currentWindowGlobal;
    return global?.documentPrincipal?.originNoSuffix === VIEWER_ORIGIN ? global : null;
  };

  const viewerOf = nativeTab => viewerIn(nativeTab.linkedBrowser);

  const askViewer = async (nativeTab, name, data) => {
    const global = viewerOf(nativeTab);
    if (!global) {
      return { gone: true };
    }
    try {
      return (await global.getActor(VIEWER_ACTOR).sendQuery(name, data)) ?? { gone: true };
    } catch (error) {
      return { gone: true };
    }
  };

  const unreadable = (nativeTab, frame) => {
    const uri = nativeTab.linkedBrowser.browsingContext?.currentWindowGlobal?.documentURI;
    return (
      frame === 0 &&
      Boolean(uri) &&
      !BLANK_DOCUMENTS.has(uri.specIgnoringRef) &&
      !state.extension.policy.canAccessURI(uri)
    );
  };

  const whileCurrent = async (nativeTab, frame, query) => {
    const global = frameContext(nativeTab, frame)?.currentWindowGlobal;
    const watch = global ? untilLeft(global) : null;
    try {
      const running = query();
      const results = watch ? await Promise.race([running, watch.left]) : await running;
      if (results === LEFT) {
        running.catch(() => {});
        return { left: true };
      }
      return { results };
    } catch (error) {
      const message = String((error && error.message) || error);
      if (GONE_MESSAGES.some(pattern => pattern.test(message))) {
        if (viewerOf(nativeTab)) {
          return { viewer: true };
        }
        return unreadable(nativeTab, frame) ? { unavailable: true } : { gone: true };
      }
      return { thrown: message };
    } finally {
      watch?.stop();
    }
  };

  const execute = async (nativeTab, frame, code) => {
    const extension = state.extension;
    const wrapper = extension.tabManager.getWrapper(nativeTab);
    const outcome = await whileCurrent(nativeTab, frame, () =>
      wrapper.queryContent("Execute", {
        jsExecuteScriptSources: [{ code }],
        cssPaths: [],
        removeCSS: false,
        extensionId: extension.id,
        hasActiveTabPermission: false,
        matches: extension.allowedOrigins.patterns.map(host => host.pattern),
        frameIds: [frame],
        matchAboutBlank: true,
        runAt: "document_start",
        cssOrigin: "author",
        wantReturnValue: true,
      })
    );
    return outcome.results ? { result: outcome.results[0] } : outcome;
  };

  const deadline = (promise, timeoutMs, DriverError) =>
    new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new DriverError("timeout")), timeoutMs);
      promise.then(
        value => {
          clearTimeout(timer);
          resolve(value);
        },
        error => {
          clearTimeout(timer);
          reject(error);
        }
      );
    });

  const run = async (nativeTab, { frame, source, receiver, arg }) => {
    const call = `betakePage.run((${source}), ${JSON.stringify(receiver ?? null)}, ${JSON.stringify(arg ?? null)})`;
    const reply = outcome => {
      if (outcome.left) {
        return receiver ? { stale: true } : { gone: true };
      }
      return outcome.result === undefined ? outcome : outcome.result;
    };
    const first = await execute(
      nativeTab,
      frame,
      `typeof betakePage === "object" ? ${call} : ${JSON.stringify(MISSING)}`
    );
    if (first.result !== MISSING) {
      return reply(first);
    }
    return reply(await execute(nativeTab, frame, `${await libraryCode()}\n;\n${call}`));
  };

  const documentTitle = (nativeTab, timeoutMs) =>
    new Promise(resolve => {
      const timer = setTimeout(() => resolve(null), Math.max(0, timeoutMs));
      execute(nativeTab, 0, "document.title").then(({ result }) => {
        clearTimeout(timer);
        resolve(typeof result === "string" ? result : null);
      });
    });

  const frames = nativeTab => {
    const found = [];
    const visit = (context, parent) => {
      const frame = context.parent ? context.id : 0;
      found.push({
        frame,
        parent,
        url: context.currentWindowGlobal?.documentURI?.spec ?? null,
        sandboxed: context.sandboxFlags !== 0,
      });
      for (const child of context.children) {
        visit(child, frame);
      }
    };
    visit(nativeTab.linkedBrowser.browsingContext, null);
    return found;
  };

  const base64 = (win, bytes) => {
    let binary = "";
    for (let start = 0; start < bytes.length; start += PNG_CHUNK) {
      binary += String.fromCharCode(...bytes.subarray(start, start + PNG_CHUNK));
    }
    return win.btoa(binary);
  };

  const image = async (win, nativeTab, { rect, scale }) => {
    const browser = nativeTab.linkedBrowser;
    browser.getBoundingClientRect();
    const global = browser.browsingContext.currentWindowGlobal;
    const bitmap = await global.drawSnapshot(
      rect ? new win.DOMRect(rect.x, rect.y, rect.width, rect.height) : null,
      scale,
      BACKGROUND
    );
    const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
    canvas.getContext("bitmaprenderer", { alpha: false }).transferFromImageBitmap(bitmap);
    const blob = await canvas.convertToBlob({ type: "image/png" });
    const bytes = new Uint8Array(await blob.arrayBuffer());
    return { png: base64(win, bytes), width: canvas.width, height: canvas.height };
  };

  const commandsFor = (tabs, DriverError) => ({
    page_run(params) {
      const { tab } = tabs.get(params.tab);
      return deadline(run(tab, params), params.timeoutMs, DriverError);
    },
    async page_frames({ tab }) {
      return frames(tabs.get(tab).tab);
    },
    viewer_text({ tab, waitMs, maxChars, timeoutMs }) {
      const { tab: nativeTab } = tabs.get(tab);
      return deadline(
        askViewer(nativeTab, "text", { waitMs, maxChars, budgetMs: timeoutMs }),
        timeoutMs,
        DriverError
      );
    },
    viewer_view({ tab, timeoutMs }) {
      const { tab: nativeTab } = tabs.get(tab);
      const waitMs =
        typeof timeoutMs === "number"
          ? Math.min(VIEW_WAIT_MS, Math.max(0, Math.floor(timeoutMs / 2)))
          : 0;
      const call = askViewer(nativeTab, "view", { waitMs });
      return typeof timeoutMs === "number" ? deadline(call, timeoutMs, DriverError) : call;
    },
    page_image(params) {
      const { win, tab } = tabs.get(params.tab);
      return deadline(image(win, tab, params), params.timeoutMs, DriverError);
    },
  });

  return {
    commandsFor,
    documentTitle,
    viewing: browser => viewerIn(browser) !== null,
    whileCurrent,
    api: class extends ExtensionAPI {
      onStartup() {
        state.extension = this.extension;
        this.unregister = register(this.extension);
      }

      onShutdown(isAppShutdown) {
        if (this.unregister && !isAppShutdown) {
          this.unregister();
        }
      }

      getAPI() {
        return { betakePage: {} };
      }
    },
  };
})();

function betakePageCommands(tabs, DriverError) {
  return betakePageModule.commandsFor(tabs, DriverError);
}

function betakeDocumentTitle(nativeTab, timeoutMs) {
  return betakePageModule.documentTitle(nativeTab, timeoutMs);
}

function betakeShowsViewer(browser) {
  return betakePageModule.viewing(browser);
}

function betakeWhileCurrent(nativeTab, frame, query) {
  return betakePageModule.whileCurrent(nativeTab, frame, query);
}

this.betakePage = betakePageModule.api;
