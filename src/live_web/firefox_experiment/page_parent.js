"use strict";

const livewebPageModule = (() => {
  const LIBRARY_FILES = ["aria.js", "page.js"];
  const MISSING = "live-web:page-missing";
  const GONE_MESSAGES = [/^Invalid frame IDs/, /^Missing host permission/, /^Frame not found/];
  const BACKGROUND = "white";
  const PNG_CHUNK = 0x8000;

  Cu.importGlobalProperties(["fetch"]);
  const { clearTimeout, setTimeout } = ChromeUtils.importESModule(
    "resource://gre/modules/Timer.sys.mjs"
  );

  const state = { extension: null, library: null };

  const libraryCode = () => {
    state.library ??= Promise.all(
      LIBRARY_FILES.map(async name => {
        const response = await fetch(state.extension.baseURI.resolve(name));
        return response.text();
      })
    ).then(parts => parts.join("\n;\n"));
    return state.library;
  };

  const execute = async (nativeTab, frame, code) => {
    const extension = state.extension;
    const wrapper = extension.tabManager.getWrapper(nativeTab);
    try {
      const [result] = await wrapper.queryContent("Execute", {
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
      });
      return { result };
    } catch (error) {
      const message = String((error && error.message) || error);
      if (GONE_MESSAGES.some(pattern => pattern.test(message))) {
        return { gone: true };
      }
      return { thrown: message };
    }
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
    const call = `liveWebPage.run((${source}), ${JSON.stringify(receiver ?? null)}, ${JSON.stringify(arg ?? null)})`;
    const first = await execute(
      nativeTab,
      frame,
      `typeof liveWebPage === "object" ? ${call} : ${JSON.stringify(MISSING)}`
    );
    if (first.result !== MISSING) {
      return first.result === undefined ? first : first.result;
    }
    const second = await execute(nativeTab, frame, `${await libraryCode()}\n;\n${call}`);
    return second.result === undefined ? second : second.result;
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
    page_image(params) {
      const { win, tab } = tabs.get(params.tab);
      return deadline(image(win, tab, params), params.timeoutMs, DriverError);
    },
  });

  return {
    commandsFor,
    documentTitle,
    api: class extends ExtensionAPI {
      onStartup() {
        state.extension = this.extension;
      }

      getAPI() {
        return { livewebPage: {} };
      }
    },
  };
})();

function livewebPageCommands(tabs, DriverError) {
  return livewebPageModule.commandsFor(tabs, DriverError);
}

function livewebDocumentTitle(nativeTab, timeoutMs) {
  return livewebPageModule.documentTitle(nativeTab, timeoutMs);
}

this.livewebPage = livewebPageModule.api;
