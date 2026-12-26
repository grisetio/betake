"use strict";

const PROTOCOL = "betake-firefox";
const VERSIONS = [1];
const CHANNEL_ENV = "BETAKE_FIREFOX_CHANNEL";
const WINDOW_ENV = "BETAKE_FIREFOX_WINDOW";
const PATCH_MANIFEST = "betake-patches.json";
const MESSAGE_FRAME = 1;
const BINARY_FRAME = 2;
const HEADER_BYTES = 5;
const MAX_FRAME_BYTES = 64 * 1024 * 1024;
const ERROR_PAGE_GRACE_MS = 2000;
const DOWNLOAD_START_GRACE_MS = 2000;
const BLANK_PAGE = "about:blank";
const BROWSER_WINDOW_TYPE = "navigator:browser";
const XHTML_NAMESPACE = "http://www.w3.org/1999/xhtml";
const WINDOW_READY_TOPIC = "browser-delayed-startup-finished";
const WINDOW_ACTIVATED_EVENT = "activate";
const USER_CONTEXT_ARGUMENT = 5;
const DEFAULT_USER_CONTEXT = Ci.nsIScriptSecurityManager.DEFAULT_USER_CONTEXT_ID;
const RETARGETED_STATUS = "NS_BINDING_RETARGETED";
const IGNORED_STATUSES = ["NS_BINDING_ABORTED"];
const ERROR_PAGES = ["about:neterror", "about:certerror", "about:blocked"];
const ERROR_PAGE_STATUSES = {
  dnsNotFound: "NS_ERROR_UNKNOWN_HOST",
  connectionFailure: "NS_ERROR_CONNECTION_REFUSED",
  netTimeout: "NS_ERROR_NET_TIMEOUT",
  netReset: "NS_ERROR_NET_RESET",
  netInterrupt: "NS_ERROR_NET_INTERRUPT",
  redirectLoop: "NS_ERROR_REDIRECT_LOOP",
  nssFailure2: "NS_ERROR_SSL",
  nssBadCert: "SEC_ERROR_UNKNOWN_ISSUER",
  proxyResolveFailure: "NS_ERROR_UNKNOWN_PROXY_HOST",
  proxyConnectFailure: "NS_ERROR_PROXY_CONNECTION_REFUSED",
  netOffline: "NS_ERROR_OFFLINE",
  deniedPortAccess: "NS_ERROR_PORT_ACCESS_NOT_ALLOWED",
  blockedByPolicy: "NS_ERROR_BLOCKED_BY_POLICY",
};

Cu.importGlobalProperties(["TextDecoder", "TextEncoder", "URLSearchParams"]);

const lazy = {};
ChromeUtils.defineESModuleGetters(lazy, {
  AddonSettings: "resource://gre/modules/addons/AddonSettings.sys.mjs",
  BrowserWindowTracker: "resource:///modules/BrowserWindowTracker.sys.mjs",
  WebNavigation: "resource://gre/modules/WebNavigation.sys.mjs",
  clearTimeout: "resource://gre/modules/Timer.sys.mjs",
  setTimeout: "resource://gre/modules/Timer.sys.mjs",
});

class DriverError extends Error {
  constructor(errorClass, extra = {}) {
    super(errorClass);
    this.errorClass = errorClass;
    this.extra = extra;
  }
}

function statusName(status) {
  const name = new Components.Exception("", status).name;
  if (/^(NS_|SSL_|SEC_|MOZILLA_PKIX_)/.test(name)) {
    return name;
  }
  return `0x${(status >>> 0).toString(16)}`;
}

function errorPageStatus(url) {
  const query = url.split("?", 2)[1] || "";
  const code = new URLSearchParams(query).get("e");
  return ERROR_PAGE_STATUSES[code] || "NS_ERROR_FAILURE";
}

function isErrorPage(url) {
  return ERROR_PAGES.some(prefix => url.startsWith(prefix));
}

function service(contract, iface) {
  const factory = Cc[contract];
  return factory ? factory.getService(iface) : null;
}

class Channel {
  constructor(path, onRequest, onClosed) {
    this.onRequest = onRequest;
    this.onClosed = onClosed;
    this.version = null;
    this.closed = false;
    this.header = new Uint8Array(HEADER_BYTES);
    this.pending = this.header;
    this.filled = 0;
    this.queue = [];
    this.writing = false;
    this.encoder = new TextEncoder();
    this.decoder = new TextDecoder("utf-8", { fatal: true });
    const file = Cc["@mozilla.org/file/local;1"].createInstance(Ci.nsIFile);
    file.initWithPath(path);
    const transports = Cc[
      "@mozilla.org/network/socket-transport-service;1"
    ].getService(Ci.nsISocketTransportService);
    this.transport = transports.createUnixDomainTransport(file);
    this.input = this.transport
      .openInputStream(0, 0, 0)
      .QueryInterface(Ci.nsIAsyncInputStream);
    this.output = this.transport
      .openOutputStream(0, 0, 0)
      .QueryInterface(Ci.nsIAsyncOutputStream);
    this.reader = Cc["@mozilla.org/binaryinputstream;1"].createInstance(
      Ci.nsIBinaryInputStream
    );
    this.reader.setInputStream(this.input);
    this.send({ type: "hello", protocol: PROTOCOL, versions: VERSIONS });
    this.awaitInput();
  }

  awaitInput() {
    if (this.closed) {
      return;
    }
    this.input.asyncWait(
      { onInputStreamReady: () => this.readAvailable() },
      0,
      0,
      Services.tm.mainThread
    );
  }

  readAvailable() {
    let available;
    try {
      available = this.input.available();
    } catch (error) {
      this.close();
      return;
    }
    if (available > 0) {
      const chunk = new ArrayBuffer(available);
      const read = this.reader.readArrayBuffer(available, chunk);
      try {
        this.takeFrames(new Uint8Array(chunk, 0, read));
      } catch (error) {
        this.close();
        return;
      }
    }
    this.awaitInput();
  }

  takeFrames(chunk) {
    while (chunk.byteLength) {
      const count = Math.min(chunk.byteLength, this.pending.byteLength - this.filled);
      this.pending.set(chunk.subarray(0, count), this.filled);
      this.filled += count;
      chunk = chunk.subarray(count);
      if (this.filled < this.pending.byteLength) {
        return;
      }
      this.filled = 0;
      if (this.pending === this.header) {
        const view = new DataView(this.header.buffer);
        const length = view.getUint32(0);
        if (!length || length > MAX_FRAME_BYTES) {
          throw new Error("invalid frame length");
        }
        if (view.getUint8(4) !== MESSAGE_FRAME) {
          throw new Error("unexpected frame kind");
        }
        this.pending = new Uint8Array(length);
      } else {
        const body = this.pending;
        this.pending = this.header;
        this.receive(JSON.parse(this.decoder.decode(body)));
      }
    }
  }

  receive(message) {
    if (this.version === null) {
      if (message.type !== "welcome" || !VERSIONS.includes(message.version)) {
        this.close();
        return;
      }
      this.version = message.version;
      return;
    }
    if (message.type === "request") {
      this.onRequest(message);
    }
  }

  send(message) {
    const body = this.encoder.encode(JSON.stringify(message));
    this.enqueue(MESSAGE_FRAME, body);
  }

  sendBinary(header, payload) {
    const head = this.encoder.encode(JSON.stringify(header));
    const body = new Uint8Array(4 + head.byteLength + payload.byteLength);
    new DataView(body.buffer).setUint32(0, head.byteLength);
    body.set(head, 4);
    body.set(payload, 4 + head.byteLength);
    this.enqueue(BINARY_FRAME, body);
  }

  enqueue(kind, body) {
    if (this.closed) {
      return;
    }
    const frame = new Uint8Array(HEADER_BYTES + body.byteLength);
    const view = new DataView(frame.buffer);
    view.setUint32(0, body.byteLength);
    view.setUint8(4, kind);
    frame.set(body, HEADER_BYTES);
    this.queue.push(frame);
    if (!this.writing) {
      this.flush();
    }
  }

  flush() {
    const frame = this.queue.shift();
    if (!frame || this.closed) {
      this.writing = false;
      return;
    }
    this.writing = true;
    const source = Cc[
      "@mozilla.org/io/arraybuffer-input-stream;1"
    ].createInstance(Ci.nsIArrayBufferInputStream);
    source.setData(frame.buffer, 0, frame.byteLength);
    const copier = Cc[
      "@mozilla.org/network/async-stream-copier;1"
    ].createInstance(Ci.nsIAsyncStreamCopier2);
    copier.init(source, this.output, null, 0, true, false);
    copier.asyncCopy(
      {
        onStartRequest() {},
        onStopRequest: (request, status) => {
          if (Components.isSuccessCode(status)) {
            this.flush();
          } else {
            this.close();
          }
        },
      },
      null
    );
  }

  close() {
    if (this.closed) {
      return;
    }
    this.closed = true;
    this.queue = [];
    try {
      this.input.close();
      this.output.close();
      this.transport.close(Cr.NS_OK);
    } catch (error) {}
    this.onClosed();
  }
}

class Tabs {
  constructor(placement = null) {
    this.placement = placement;
    this.next = 1;
    this.entries = new Map();
    this.closing = new Set();
    this.onClosed = null;
    this.onOpened = null;
    this.onNavigated = null;
    this.watched = new WeakSet();
    this.ownWindows = new WeakSet();
    this.unvisited = new WeakSet();
    this.preparing = new WeakSet();
    this.addresses = new WeakMap();
  }

  async openWindow({ userContextId = DEFAULT_USER_CONTEXT } = {}) {
    await Promise.all(
      [...Services.wm.getEnumerator(BROWSER_WINDOW_TYPE)]
        .filter(win => !win.closed)
        .map(startedUp)
    );
    const args = Cc["@mozilla.org/array;1"].createInstance(Ci.nsIMutableArray);
    const context = Cc["@mozilla.org/supports-PRUint32;1"].createInstance(
      Ci.nsISupportsPRUint32
    );
    context.data = userContextId;
    for (let index = 0; index < USER_CONTEXT_ARGUMENT; index++) {
      args.appendElement(null);
    }
    args.appendElement(context);
    const win = lazy.BrowserWindowTracker.openWindow({ args });
    this.ownWindows.add(win);
    await startedUp(win);
    this.place(win);
    await activated(win);
    return win;
  }

  place(win) {
    if (this.placement) {
      const [x, y, width, height] = this.placement;
      win.docShell.treeOwner
        .QueryInterface(Ci.nsIBaseWindow)
        .setPositionAndSize(x, y, width, height, Ci.nsIBaseWindow.eRepaint);
    }
  }

  add(win, tab = win.gBrowser.selectedTab) {
    const id = String(this.next++);
    const browserId = tab.linkedBrowser?.browserId;
    this.entries.set(id, { win, tab });
    const gone = () => {
      if (!this.entries.delete(id)) {
        return;
      }
      if (typeof betakeDownloadsTabClosed === "function") {
        betakeDownloadsTabClosed(tab.linkedBrowser?.browserId || browserId);
      }
      if (!this.closing.delete(id) && this.onClosed) {
        this.onClosed(id);
      }
    };
    tab.addEventListener("TabClose", gone, { once: true });
    win.addEventListener("unload", gone, { once: true });
    return id;
  }

  idOf(browserId) {
    for (const [id, entry] of this.entries) {
      if (entry.tab.linkedBrowser.browserId === browserId) {
        return id;
      }
    }
    return null;
  }

  openerOf(tab, requester = null) {
    const opener = tab.linkedBrowser.browsingContext?.opener?.top ?? requester;
    if (opener) {
      return this.idOf(opener.browserId);
    }
    const openerTab = tab.openerTab;
    return openerTab ? this.idOf(openerTab.linkedBrowser.browserId) : null;
  }

  adopt(win, tab, requester = null) {
    if (this.idOf(tab.linkedBrowser.browserId) !== null) {
      return;
    }
    const opener = this.openerOf(tab, requester);
    const id = this.add(win, tab);
    if (opener !== null && typeof betakeDownloadsPopupOpened === "function") {
      betakeDownloadsPopupOpened(
        tab.linkedBrowser.browserId,
        this.entries.get(opener)?.tab.linkedBrowser.browserId
      );
    }
    if (this.onOpened) {
      this.onOpened({ opener, ...this.describe(id) });
    }
  }

  watchWindow(win) {
    if (this.watched.has(win)) {
      return;
    }
    this.watched.add(win);
    win.addEventListener("TabOpen", event => this.adopt(win, event.target));
  }

  adoptWindow(win) {
    const tab = win.gBrowser.tabs[0];
    const requester = win.docShell.treeOwner
      .QueryInterface(Ci.nsIInterfaceRequestor)
      .getInterface(Ci.nsIAppWindow).initialOpenWindowInfo?.parent?.top;
    if (tab && (requester || tab.linkedBrowser.browsingContext?.opener)) {
      this.adopt(win, tab, requester ?? null);
    }
  }

  windowReady(win) {
    if (win.closed) {
      return;
    }
    this.watchWindow(win);
    if (!this.ownWindows.has(win)) {
      this.adoptWindow(win);
    }
  }

  watch() {
    for (const win of Services.wm.getEnumerator(BROWSER_WINDOW_TYPE)) {
      this.watchWindow(win);
    }
    Services.obs.addObserver(win => this.windowReady(win), WINDOW_READY_TOPIC);
    for (const name of NAVIGATION_EVENTS) {
      lazy.WebNavigation[name].addListener(details =>
        this.navigated(details, SAME_DOCUMENT_EVENTS.includes(name))
      );
    }
  }

  navigated({ browser, frameId, url }, sameDocument) {
    if (
      frameId !== 0 ||
      !browser ||
      isErrorPage(url) ||
      this.preparing.has(browser) ||
      !this.onNavigated
    ) {
      return;
    }
    const kept = this.addresses.get(browser) === url;
    this.addresses.set(browser, url);
    if (
      sameDocument &&
      kept &&
      typeof betakeShowsViewer === "function" &&
      betakeShowsViewer(browser)
    ) {
      return;
    }
    const id = this.idOf(browser.browserId);
    if (id !== null) {
      this.onNavigated({ tab: id, url });
    }
  }

  get(id) {
    const entry = this.entries.get(String(id));
    if (!entry || entry.win.closed || entry.tab.closing) {
      throw new DriverError("no_tab");
    }
    return entry;
  }

  describe(id) {
    const { tab } = this.get(id);
    const browser = tab.linkedBrowser;
    return {
      tab: id,
      url: browser.currentURI.spec,
      title: browser.contentTitle,
      jar: tab.userContextId,
    };
  }

  async close(id) {
    const { win, tab } = this.get(id);
    this.closing.add(id);
    const closed = new Promise(resolve => {
      tab.addEventListener("TabClose", resolve, { once: true });
      win.addEventListener("unload", resolve, { once: true });
    });
    win.gBrowser.removeTab(tab, { skipPermitUnload: true, animate: false });
    await closed;
  }
}

const LOCATION_CHECKS = 100;
const LOCATION_CHECK_MS = 10;
const DOCUMENT_EVENTS = ["onDOMContentLoaded", "onCompleted"];
const SAME_DOCUMENT_EVENTS = ["onReferenceFragmentUpdated", "onHistoryStateUpdated"];
const NAVIGATION_EVENTS = ["onCommitted", ...SAME_DOCUMENT_EVENTS];

function awaitLocation(browser, url) {
  return new Promise(resolve => {
    let checks = 0;
    const check = () => {
      checks += 1;
      if (browser.currentURI.spec === url || checks > LOCATION_CHECKS) {
        resolve();
      } else {
        lazy.setTimeout(check, LOCATION_CHECK_MS);
      }
    };
    check();
  });
}

const HISTORY_CHECKS = 100;
const HISTORY_CHECK_MS = 10;
const historyRequests = new WeakMap();

function historyTarget(browser) {
  const history = browser.browsingContext.sessionHistory;
  if (!history) {
    return null;
  }
  return history.requestedIndex >= 0 ? history.requestedIndex : history.index;
}

function canStep(browser, back) {
  const history = browser.browsingContext.sessionHistory;
  if (!history) {
    return back ? browser.canGoBack : browser.canGoForward;
  }
  const target = historyTarget(browser) + (back ? -1 : 1);
  return target >= 0 && target < history.count;
}

function awaitHistoryRequest(browser, before) {
  return new Promise(resolve => {
    let checks = 0;
    const check = () => {
      checks += 1;
      if (historyTarget(browser) !== before || checks > HISTORY_CHECKS) {
        resolve();
      } else {
        lazy.setTimeout(check, HISTORY_CHECK_MS);
      }
    };
    check();
  });
}

function loadTrusted(browser, uri, { pressed }) {
  browser.loadURI(uri, {
    triggeringPrincipal: Services.scriptSecurityManager.getSystemPrincipal(),
    hasValidUserGestureActivation: pressed,
  });
}

function reloadPressed(browser) {
  const flags = Ci.nsIWebNavigation.LOAD_FLAGS_USER_ACTIVATION;
  const { browsingContext } = browser;
  if (browsingContext.sessionHistory) {
    browsingContext.sessionHistory.reload(flags);
  } else {
    browsingContext.reload(flags);
  }
}

async function openNewTabPage(tabs, win, browser, timeoutMs) {
  const url = win.BROWSER_NEW_TAB_URL;
  if (url === BLANK_PAGE) {
    return;
  }
  const uri = Services.io.newURI(url);
  tabs.preparing.add(browser);
  try {
    await awaitDocument(
      browser,
      timeoutMs,
      () => loadTrusted(browser, uri, { pressed: false }),
      uri.spec
    );
  } finally {
    tabs.preparing.delete(browser);
  }
}

function awaitDocument(browser, timeoutMs, start, expectedUrl = null) {
  return new Promise((resolve, reject) => {
    let started = false;
    let committedUrl = null;
    let settled = false;
    let retargeted = false;
    let downloaded = false;
    let timer = null;
    let errorPageTimer = null;
    let downloadTimer = null;
    const priorUrl = browser.currentURI?.spec ?? null;
    const navigation = lazy.WebNavigation;
    const listeners = [];
    const unwatchDownloads =
      typeof betakeWatchDownloadStarts === "function"
        ? betakeWatchDownloadStarts(browserId => {
            if (browserId === browser.browserId) {
              downloaded = true;
              if (retargeted) {
                finish(resolve);
              }
            }
          })
        : () => {};
    const listen = (name, listener) => {
      navigation[name].addListener(listener);
      listeners.push([name, listener]);
    };
    const finish = (settle, value) => {
      if (settled) {
        return;
      }
      settled = true;
      lazy.clearTimeout(timer);
      lazy.clearTimeout(errorPageTimer);
      lazy.clearTimeout(downloadTimer);
      for (const [name, listener] of listeners) {
        navigation[name].removeListener(listener);
      }
      unwatchDownloads();
      settle(value);
    };
    const ours = details => details.browser === browser && details.frameId === 0;
    const expected = details => expectedUrl === null || details.url === expectedUrl;
    const isStaleBlank = details =>
      expectedUrl !== null && expectedUrl !== BLANK_PAGE && details.url === BLANK_PAGE;
    const isStalePrior = details =>
      priorUrl !== null &&
      expectedUrl !== null &&
      expectedUrl !== priorUrl &&
      details.url === priorUrl;
    const onBeforeNavigate = details => {
      if (ours(details) && (started || expected(details))) {
        started = true;
      }
    };
    const onCommitted = details => {
      if (!ours(details) || (!started && !expected(details))) {
        return;
      }
      if (isStaleBlank(details)) {
        return;
      }
      started = true;
      committedUrl = details.url;
    };
    const onDocument = details => {
      if (!ours(details) || !started) {
        return;
      }
      if (isErrorPage(details.url)) {
        const status = errorPageStatus(details.url);
        lazy.clearTimeout(errorPageTimer);
        errorPageTimer = lazy.setTimeout(
          () => finish(reject, new DriverError("navigation_failed", { status })),
          ERROR_PAGE_GRACE_MS
        );
        return;
      }
      if (isStaleBlank(details) || (isStalePrior(details) && committedUrl !== priorUrl)) {
        return;
      }
      const current = browser.currentURI?.spec ?? null;
      if (
        committedUrl !== null &&
        details.url !== current &&
        (current === BLANK_PAGE || current === priorUrl)
      ) {
        awaitLocation(browser, details.url).then(() => finish(resolve));
        return;
      }
      finish(resolve);
    };
    const onSameDocument = details => {
      if (ours(details) && !started && expected(details)) {
        started = true;
        awaitLocation(browser, details.url).then(() => finish(resolve));
      }
    };
    const onError = details => {
      if (!ours(details) || !started) {
        return;
      }
      const status = statusName(Number(String(details.error).replace(/^\D+/, "")));
      if (status === RETARGETED_STATUS) {
        retargeted = true;
        if (downloaded) {
          finish(resolve);
        } else {
          downloadTimer ??= lazy.setTimeout(
            () => finish(reject, new DriverError("navigation_failed", { status })),
            DOWNLOAD_START_GRACE_MS
          );
        }
        return;
      }
      if (IGNORED_STATUSES.includes(status)) {
        return;
      }
      finish(reject, new DriverError("navigation_failed", { status }));
    };
    listen("onBeforeNavigate", onBeforeNavigate);
    listen("onCommitted", onCommitted);
    for (const name of DOCUMENT_EVENTS) {
      listen(name, onDocument);
    }
    for (const name of SAME_DOCUMENT_EVENTS) {
      listen(name, onSameDocument);
    }
    listen("onErrorOccurred", onError);
    timer = lazy.setTimeout(
      () => finish(reject, new DriverError("timeout")),
      timeoutMs
    );
    try {
      start();
    } catch (error) {
      finish(reject, new DriverError("invalid_url"));
    }
  });
}

async function describeLoaded(tabs, id, deadline) {
  const { tab } = tabs.get(id);
  const title =
    typeof betakeDocumentTitle === "function"
      ? await betakeDocumentTitle(tab, deadline - ChromeUtils.now())
      : null;
  const described = tabs.describe(id);
  return typeof title === "string" ? { ...described, title } : described;
}

async function readPatchManifest() {
  const file = Services.dirsvc.get("GreD", Ci.nsIFile);
  file.append(PATCH_MANIFEST);
  if (!file.exists()) {
    return null;
  }
  try {
    return await IOUtils.readJSON(file.path);
  } catch (error) {
    return { unreadable: true };
  }
}

async function startupReport() {
  const updates = service(
    "@mozilla.org/updates/update-service;1",
    Ci.nsIApplicationUpdateService
  );
  const marionette = service("@mozilla.org/remote/marionette;1", Ci.nsIMarionette);
  const remoteAgent = service("@mozilla.org/remote/agent;1", Ci.nsIRemoteAgent);
  const graphics = Cc["@mozilla.org/gfx/info;1"].getService(Ci.nsIGfxInfo);
  return {
    pid: Services.appinfo.processID,
    version: Services.appinfo.version,
    buildId: Services.appinfo.appBuildID,
    experimentsEnabled: Boolean(lazy.AddonSettings.EXPERIMENTS_ENABLED),
    updaterDisabled: updates === null || Boolean(updates.disabled),
    updatesCheckable: updates !== null && Boolean(updates.canCheckForUpdates),
    marionetteRunning: marionette !== null && Boolean(marionette.running),
    remoteAgentRunning: remoteAgent !== null && Boolean(remoteAgent.running),
    inAutomation: Boolean(Cu.isInAutomation),
    headless: Boolean(graphics.isHeadless),
    patches: await readPatchManifest(),
  };
}

function webglRenderer() {
  const win =
    Services.wm.getMostRecentWindow(BROWSER_WINDOW_TYPE) ??
    Services.appShell.hiddenDOMWindow;
  const canvas = win.document.createElementNS(XHTML_NAMESPACE, "canvas");
  const gl = canvas.getContext("webgl");
  const info = gl?.getExtension("WEBGL_debug_renderer_info");
  if (!info) {
    return null;
  }
  const found = {
    vendor: gl.getParameter(info.UNMASKED_VENDOR_WEBGL),
    renderer: gl.getParameter(info.UNMASKED_RENDERER_WEBGL),
  };
  gl.getExtension("WEBGL_lose_context")?.loseContext();
  return found;
}

function startedUp(win) {
  if (win.gBrowserInit?.delayedStartupFinished) {
    return Promise.resolve();
  }
  return new Promise(resolve => {
    const ready = subject => {
      if (subject === win) {
        Services.obs.removeObserver(ready, WINDOW_READY_TOPIC);
        resolve();
      }
    };
    Services.obs.addObserver(ready, WINDOW_READY_TOPIC);
  });
}

function activated(win) {
  if (Services.focus.activeWindow === win) {
    return Promise.resolve();
  }
  const activation = new Promise(resolve =>
    win.addEventListener(WINDOW_ACTIVATED_EVENT, resolve, { once: true })
  );
  win.focus();
  return activation;
}

function quit() {
  Services.startup.quit(Ci.nsIAppStartup.eForceQuit);
}

function commandsFor(tabs) {
  const browserOf = id => tabs.get(id).tab.linkedBrowser;
  return {
    startup_report: startupReport,
    webgl_renderer: webglRenderer,
    async ping() {
      return {
        tabs: tabs.entries.size,
        windows: [...Services.wm.getEnumerator(BROWSER_WINDOW_TYPE)].length,
        file_choosers: betakeInput.countOpenFileChoosers(),
      };
    },
    async open_tab() {
      const win = await tabs.openWindow();
      const id = tabs.add(win);
      tabs.unvisited.add(win.gBrowser.selectedTab);
      return tabs.describe(id);
    },
    async navigate({ tab, url, timeoutMs }) {
      const deadline = ChromeUtils.now() + timeoutMs;
      const { win, tab: nativeTab } = tabs.get(tab);
      const browser = nativeTab.linkedBrowser;
      let uri;
      try {
        uri = Services.io.newURI(url);
      } catch (error) {
        throw new DriverError("invalid_url");
      }
      if (tabs.unvisited.delete(nativeTab)) {
        await openNewTabPage(tabs, win, browser, timeoutMs);
      }
      await awaitDocument(
        browser,
        deadline - ChromeUtils.now(),
        () => loadTrusted(browser, uri, { pressed: true }),
        uri.spec
      );
      return describeLoaded(tabs, tab, deadline);
    },
    async traverse({ tab, direction, timeoutMs }) {
      const deadline = ChromeUtils.now() + timeoutMs;
      const browser = browserOf(tab);
      const back = direction === "back";
      const previous = historyRequests.get(browser);
      let registered;
      historyRequests.set(
        browser,
        new Promise(resolve => {
          registered = resolve;
        })
      );
      try {
        await previous;
        if (canStep(browser, back)) {
          const before = historyTarget(browser);
          await awaitDocument(browser, deadline - ChromeUtils.now(), () => {
            if (back) {
              browser.goBack();
            } else {
              browser.goForward();
            }
            awaitHistoryRequest(browser, before).then(registered);
          });
        }
      } finally {
        registered();
      }
      return describeLoaded(tabs, tab, deadline);
    },
    async reload({ tab, timeoutMs }) {
      const deadline = ChromeUtils.now() + timeoutMs;
      const browser = browserOf(tab);
      await awaitDocument(browser, timeoutMs, () => reloadPressed(browser));
      return describeLoaded(tabs, tab, deadline);
    },
    async describe_tab({ tab }) {
      return tabs.describe(tab);
    },
    async close_tab({ tab }) {
      await tabs.close(tab);
      return {};
    },
    async quit() {
      lazy.setTimeout(quit, 0);
      return {};
    },
  };
}

function describeError(error) {
  if (error instanceof DriverError) {
    return { class: error.errorClass, ...error.extra };
  }
  return { class: "internal" };
}

function takeWindowPlacement() {
  const value = Services.env.get(WINDOW_ENV);
  Services.env.set(WINDOW_ENV, "");
  const placement = value.split(",").map(Number);
  return placement.length === 4 && placement.every(Number.isSafeInteger)
    ? placement
    : null;
}

function connect(extension) {
  const path = Services.env.get(CHANNEL_ENV);
  if (!path) {
    return null;
  }
  Services.env.set(CHANNEL_ENV, "");
  const tabs = new Tabs(takeWindowPlacement());
  const commands = {
    ...commandsFor(tabs),
    ...betakeInput.commands(tabs, extension),
  };
  let channel = null;
  const emit = event => channel.send({ type: "event", ...event });
  const onRequest = async ({ id, method, params }) => {
    let reply;
    try {
      const page = {
        ...(typeof betakePageCommands === "function" ? betakePageCommands(tabs, DriverError) : {}),
        ...(typeof betakeSignalsCommands === "function"
          ? betakeSignalsCommands(tabs, DriverError, emit)
          : {}),
        ...(typeof betakeJarCommands === "function"
          ? betakeJarCommands(tabs, DriverError)
          : {}),
        ...(typeof betakeDialogsCommands === "function"
          ? betakeDialogsCommands(tabs, DriverError, emit)
          : {}),
        ...(typeof betakeUploadCommands === "function"
          ? betakeUploadCommands(tabs, DriverError)
          : {}),
        ...(typeof betakeFieldCommands === "function" ? betakeFieldCommands(tabs) : {}),
        ...(typeof betakeDownloadsCommands === "function"
          ? betakeDownloadsCommands(tabs, DriverError, emit)
          : {}),
        ...(typeof betakeOutsideCommands === "function"
          ? betakeOutsideCommands(tabs, DriverError, emit)
          : {}),
        ...(typeof betakeDataCommands === "function"
          ? betakeDataCommands(tabs, DriverError, emit)
          : {}),
        ...(typeof betakeStreamCommands === "function"
          ? betakeStreamCommands(tabs, DriverError, channel)
          : {}),
        ...(typeof betakeCredentialsCommands === "function"
          ? betakeCredentialsCommands(tabs, DriverError)
          : {}),
      };
      const command = Object.hasOwn(commands, method)
        ? commands[method]
        : Object.hasOwn(page, method)
          ? page[method]
          : null;
      if (!command) {
        throw new DriverError("unsupported");
      }
      const result = await command(params || {});
      reply = { type: "response", id, result: result === undefined ? null : result };
    } catch (error) {
      reply = { type: "response", id, error: describeError(error) };
    }
    channel.send(reply);
  };
  channel = new Channel(path, onRequest, quit);
  tabs.onClosed = id => channel.send({ type: "event", name: "tab_closed", tab: id });
  tabs.onOpened = described => emit({ name: "tab_opened", ...described });
  tabs.onNavigated = described => emit({ name: "tab_navigated", ...described });
  betakeInput.watchFileChoosers(browserId => {
    const tab = tabs.idOf(browserId);
    if (tab !== null) {
      emit({ name: "file_chooser_opened", tab });
    }
  });
  tabs.watch();
  return channel;
}

this.betake = class extends ExtensionAPI {
  onStartup() {
    Services.scriptloader.loadSubScriptWithOptions(
      this.extension.rootURI.resolve("input.js"),
      { target: globalThis, allowUnsafeURL: true }
    );
    this.restoreFilePickers = betakeInput.blockFilePickers();
    this.channel = connect(this.extension);
  }

  onShutdown(isAppShutdown) {
    if (this.channel && !isAppShutdown) {
      this.channel.close();
    }
    if (this.restoreFilePickers && !isAppShutdown) {
      this.restoreFilePickers();
    }
  }

  getAPI() {
    return { betake: { async loaded() {} } };
  }
};
