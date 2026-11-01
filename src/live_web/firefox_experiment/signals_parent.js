"use strict";

const livewebSignalsModule = (() => {
  const RESPONSE_TOPICS = [
    "http-on-examine-response",
    "http-on-examine-cached-response",
    "http-on-examine-merged-response",
  ];
  const COMMIT_EVENTS = ["onCommitted", "onReferenceFragmentUpdated", "onHistoryStateUpdated"];
  const WEB_SCHEMES = ["http", "https"];
  const ABSENT = "absent";
  const UNKNOWN = "unknown";

  const lazy = {};
  ChromeUtils.defineESModuleGetters(lazy, {
    WebNavigation: "resource://gre/modules/WebNavigation.sys.mjs",
  });

  const state = { tabs: null, emit: null, watching: false, staged: new WeakMap() };

  const documentKey = url => url.split("#", 1)[0];

  const tabOf = browser => {
    for (const [id, entry] of state.tabs.entries) {
      if (entry.tab.linkedBrowser === browser) {
        return id;
      }
    }
    return null;
  };

  const browserOf = channel => {
    const loadInfo = channel.loadInfo;
    if (loadInfo.externalContentPolicyType !== Ci.nsIContentPolicy.TYPE_DOCUMENT) {
      return null;
    }
    const context = loadInfo.targetBrowsingContext || loadInfo.browsingContext;
    return context?.top?.embedderElement ?? null;
  };

  const responseObserver = {
    observe(subject) {
      if (!(subject instanceof Ci.nsIHttpChannel)) {
        return;
      }
      const browser = browserOf(subject);
      if (browser === null) {
        return;
      }
      let status;
      try {
        status = subject.responseStatus;
      } catch (error) {
        return;
      }
      state.staged.set(browser, { url: subject.URI.spec, status });
    },
  };

  const onCommit = details => {
    if (details.frameId !== 0 || !details.browser) {
      return;
    }
    const staged = state.staged.get(details.browser);
    state.staged.delete(details.browser);
    if (!staged || documentKey(staged.url) !== documentKey(details.url)) {
      return;
    }
    const tab = tabOf(details.browser);
    if (tab !== null) {
      state.emit({ name: "page_load", tab, url: details.url, status: staged.status });
    }
  };

  const watch = () => {
    if (state.watching) {
      return;
    }
    state.watching = true;
    for (const topic of RESPONSE_TOPICS) {
      Services.obs.addObserver(responseObserver, topic);
    }
    for (const name of COMMIT_EVENTS) {
      lazy.WebNavigation[name].addListener(onCommit);
    }
  };

  const unwatch = () => {
    if (!state.watching) {
      return;
    }
    state.watching = false;
    for (const topic of RESPONSE_TOPICS) {
      Services.obs.removeObserver(responseObserver, topic);
    }
    for (const name of COMMIT_EVENTS) {
      lazy.WebNavigation[name].removeListener(onCommit);
    }
  };

  const globPattern = glob =>
    new RegExp(
      `^${glob
        .replace(/[.+^${}()|[\]\\]/g, "\\$&")
        .replace(/\*/g, ".*")
        .replace(/\?/g, ".")}$`,
      "s"
    );

  const sentTo = (cookie, url) => {
    const host = url.asciiHost;
    const domain = cookie.host.startsWith(".") ? cookie.host : `.${cookie.host}`;
    if (!`.${host}`.endsWith(domain)) {
      return false;
    }
    if (!url.pathQueryRef.split(/[?#]/, 1)[0].startsWith(cookie.path)) {
      return false;
    }
    const local = host === "localhost" || host.endsWith(".localhost");
    return !cookie.isSecure || url.schemeIs("https") || local;
  };

  const abckState = (value, markers) => {
    if (value === null) {
      return ABSENT;
    }
    const found = markers.find(([marker]) => value.includes(marker));
    return found ? found[1] : UNKNOWN;
  };

  const protectionCookies = (nativeTab, { patterns, abck }) => {
    const browser = nativeTab.linkedBrowser;
    const url = browser.currentURI;
    const cookies = WEB_SCHEMES.some(scheme => url.schemeIs(scheme))
      ? Services.cookies.getCookiesFromHost(
          url.asciiHost,
          browser.contentPrincipal.originAttributes
        )
      : [];
    const sent = cookies.filter(cookie => sentTo(cookie, url));
    const matchers = patterns.map(globPattern);
    const names = [
      ...new Set(
        sent
          .map(cookie => cookie.name)
          .filter(name => matchers.some(matcher => matcher.test(name)))
      ),
    ].sort();
    const abckCookie = sent.find(cookie => cookie.name === abck.name);
    return {
      names,
      abck: abckState(abckCookie ? abckCookie.value : null, abck.markers),
    };
  };

  const commandsFor = (tabs, DriverError, emit) => {
    state.tabs = tabs;
    state.emit = emit;
    watch();
    return {
      async page_cookies(params) {
        return protectionCookies(tabs.get(params.tab).tab, params);
      },
    };
  };

  return {
    commandsFor,
    api: class extends ExtensionAPI {
      onStartup() {}

      onShutdown() {
        unwatch();
      }

      getAPI() {
        return { livewebSignals: {} };
      }
    },
  };
})();

function livewebSignalsCommands(tabs, DriverError, emit) {
  return livewebSignalsModule.commandsFor(tabs, DriverError, emit);
}

this.livewebSignals = livewebSignalsModule.api;
