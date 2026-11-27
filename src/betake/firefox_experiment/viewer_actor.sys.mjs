const lazy = {};
ChromeUtils.defineESModuleGetters(lazy, {
  clearTimeout: "resource://gre/modules/Timer.sys.mjs",
  setTimeout: "resource://gre/modules/Timer.sys.mjs",
});

const VIEWER_ORIGIN = "resource://pdf.js";
const POLL_MS = 50;
const PAGE_BREAK = "\n\n";
const LATE = Symbol("late");

const within = (promise, waitMs) => {
  let timer;
  const late = new Promise(resolve => {
    timer = lazy.setTimeout(() => resolve(LATE), Math.max(0, waitMs));
  });
  return Promise.race([promise, late]).finally(() => lazy.clearTimeout(timer));
};

const settled = value => Promise.resolve(Cu.unwaiveXrays(value));

export class BetakeViewerParent extends JSWindowActorParent {}

export class BetakeViewerChild extends JSWindowActorChild {
  receiveMessage({ name, data }) {
    if (this.document?.nodePrincipal?.originNoSuffix !== VIEWER_ORIGIN) {
      return null;
    }
    if (name === "text") {
      return this.text(data);
    }
    if (name === "view") {
      return this.view(data);
    }
    return null;
  }

  application() {
    return this.contentWindow?.wrappedJSObject?.PDFViewerApplication ?? null;
  }

  async loaded(waitMs) {
    const until = Date.now() + waitMs;
    let app = this.application();
    while (!app?.pdfDocument) {
      if (Date.now() >= until) {
        return null;
      }
      await new Promise(resolve => lazy.setTimeout(resolve, POLL_MS));
      app = this.application();
    }
    const document = app.pdfDocument;
    const whole = await within(settled(document.getDownloadInfo()), until - Date.now());
    return whole === LATE ? null : document;
  }

  async text({ waitMs, maxChars, budgetMs }) {
    const until = Date.now() + budgetMs;
    const document = await this.loaded(waitMs);
    if (!document) {
      return { loading: true };
    }
    const pages = document.numPages;
    const parts = [];
    let room = maxChars;
    let whole = true;
    let read = 0;
    while (read < pages && room > 0 && Date.now() < until) {
      read += 1;
      const page = await within(settled(document.getPage(read)), until - Date.now());
      if (page === LATE) {
        return { text: parts.join(PAGE_BREAK), whole: false };
      }
      const content = await within(
        settled(Cu.waiveXrays(page).getTextContent()),
        until - Date.now()
      );
      if (content === LATE) {
        return { text: parts.join(PAGE_BREAK), whole: false };
      }
      const items = Cu.waiveXrays(content).items;
      let text = "";
      for (let index = 0; index < items.length; index += 1) {
        const item = items[index];
        if (typeof item.str === "string") {
          text += item.str + (item.hasEOL ? "\n" : "");
        }
      }
      text = text.trim();
      whole = whole && text.length <= room;
      parts.push(text.slice(0, room));
      room -= text.length + PAGE_BREAK.length;
    }
    return { text: parts.join(PAGE_BREAK), whole: whole && read === pages };
  }

  async view({ waitMs = 0 } = {}) {
    const until = Date.now() + Math.max(0, waitMs);
    let app = this.application();
    while (Date.now() < until) {
      if (app?.pdfDocument) {
        const viewer = app.pdfViewer;
        const ready = viewer?.onePageRendered ?? viewer?.pagesPromise;
        if (ready) {
          await within(
            settled(ready).catch(() => LATE),
            until - Date.now()
          );
        }
        break;
      }
      const loading = app?.pdfLoadingTask?.promise;
      if (loading) {
        const outcome = await within(
          settled(loading).then(
            () => "loaded",
            () => "failed"
          ),
          Math.min(POLL_MS, until - Date.now())
        );
        if (outcome === "failed") {
          break;
        }
      } else {
        await new Promise(resolve =>
          lazy.setTimeout(resolve, Math.min(POLL_MS, until - Date.now()))
        );
      }
      app = this.application();
    }
    const win = this.contentWindow;
    const container = win.document.getElementById("viewerContainer");
    return {
      viewport: [win.innerWidth, win.innerHeight],
      scale: win.devicePixelRatio,
      scroll: [container?.scrollLeft ?? 0, container?.scrollTop ?? 0],
    };
  }
}
