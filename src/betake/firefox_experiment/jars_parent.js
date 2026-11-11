"use strict";

const betakeJarsModule = (() => {
  const JAR_POLICY = "jar";

  const lazy = {};
  ChromeUtils.defineESModuleGetters(lazy, {
    ContextualIdentityService:
      "moz-src:///toolkit/components/contextualidentity/ContextualIdentityService.sys.mjs",
  });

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
      const win = await tabs.openWindow({ userContextId });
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
        return { betakeJars: {} };
      }
    },
  };
})();

function betakeJarCommands(tabs, DriverError) {
  return betakeJarsModule.commandsFor(tabs, DriverError);
}

this.betakeJars = betakeJarsModule.api;
