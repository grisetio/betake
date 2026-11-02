"use strict";

const livewebJarsModule = (() => {
  const JAR_POLICY = "jar";
  const FIRST_PAGE = "about:blank";
  const USER_CONTEXT_ARGUMENT = 5;
  const TRIGGERING_PRINCIPAL_ARGUMENT = 8;

  const lazy = {};
  ChromeUtils.defineESModuleGetters(lazy, {
    ContextualIdentityService:
      "moz-src:///toolkit/components/contextualidentity/ContextualIdentityService.sys.mjs",
  });

  const windowArguments = userContextId => {
    const args = Cc["@mozilla.org/array;1"].createInstance(Ci.nsIMutableArray);
    const page = Cc["@mozilla.org/supports-string;1"].createInstance(
      Ci.nsISupportsString
    );
    page.data = FIRST_PAGE;
    const context = Cc["@mozilla.org/supports-PRUint32;1"].createInstance(
      Ci.nsISupportsPRUint32
    );
    context.data = userContextId;
    const values = new Map([
      [0, page],
      [USER_CONTEXT_ARGUMENT, context],
      [
        TRIGGERING_PRINCIPAL_ARGUMENT,
        Services.scriptSecurityManager.getSystemPrincipal(),
      ],
    ]);
    for (let index = 0; index <= TRIGGERING_PRINCIPAL_ARGUMENT; index++) {
      args.appendElement(values.get(index) ?? null);
    }
    return args;
  };

  const jarOf = (DriverError, jar) => {
    if (!Number.isInteger(jar) || jar <= 0) {
      throw new DriverError("no_jar");
    }
    return jar;
  };

  const commandsFor = (tabs, DriverError) => ({
    async open_jar() {
      const identity = lazy.ContextualIdentityService.createForPolicy(JAR_POLICY);
      return { jar: identity.userContextId };
    },
    async open_jar_tab({ jar }) {
      const userContextId = jarOf(DriverError, jar);
      const win = await tabs.openWindow({ args: windowArguments(userContextId) });
      const tab = win.gBrowser.selectedTab;
      if (tab.userContextId !== userContextId) {
        win.close();
        throw new DriverError("no_jar");
      }
      const id = tabs.add(win, tab);
      tabs.unvisited.add(tab);
      return tabs.describe(id);
    },
    async close_jar({ jar }) {
      const userContextId = jarOf(DriverError, jar);
      return { closed: lazy.ContextualIdentityService.removePolicyIdentity(userContextId) };
    },
  });

  return {
    commandsFor,
    api: class extends ExtensionAPI {
      onStartup() {}

      getAPI() {
        return { livewebJars: {} };
      }
    },
  };
})();

function livewebJarCommands(tabs, DriverError) {
  return livewebJarsModule.commandsFor(tabs, DriverError);
}

this.livewebJars = livewebJarsModule.api;
