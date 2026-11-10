"use strict";

const livewebUploadModule = (() => {
  const ACTOR = "LiveWebUpload";
  const RESOURCE_HOST = "live-web-driver";
  const ACTOR_MODULE = `resource://${RESOURCE_HOST}/upload_actor.sys.mjs`;

  const resources = () =>
    Services.io.getProtocolHandler("resource").QueryInterface(Ci.nsIResProtocolHandler);

  const register = extension => {
    resources().setSubstitution(RESOURCE_HOST, extension.rootURI);
    ChromeUtils.registerWindowActor(ACTOR, {
      parent: { esModuleURI: ACTOR_MODULE },
      child: { esModuleURI: ACTOR_MODULE },
      allFrames: true,
      safeForUntrustedWebProcess: true,
    });
    return () => {
      ChromeUtils.unregisterWindowActor(ACTOR);
      resources().setSubstitution(RESOURCE_HOST, null);
    };
  };

  const contextOf = (tabs, DriverError, tab, frame) => {
    const top = tabs.get(tab).tab.linkedBrowser.browsingContext;
    const context = frame
      ? top?.getAllBrowsingContextsInSubtree().find(candidate => candidate.id === frame)
      : top;
    const global = context?.currentWindowGlobal;
    if (!global) {
      throw new DriverError("stale");
    }
    return global;
  };

  const ask = async (global, name, data) => {
    try {
      return await global.getActor(ACTOR).sendQuery(name, data);
    } catch (error) {
      return null;
    }
  };

  const commandsFor = (tabs, DriverError) => ({
    async upload_arm({ tab, frame, name, content }) {
      const global = contextOf(tabs, DriverError, tab, frame);
      const armed = await ask(global, "arm", {
        name,
        bytes: Uint8Array.fromBase64(content),
      });
      if (armed !== true) {
        throw new DriverError("stale");
      }
      return { window: global.innerWindowId };
    },
    async upload_answered({ tab, frame, window }) {
      const global = contextOf(tabs, DriverError, tab, frame);
      if (global.innerWindowId !== window) {
        return "unarmed";
      }
      return (await ask(global, "answered", {})) ?? "unarmed";
    },
    async upload_disarm({ tab, frame }) {
      await ask(contextOf(tabs, DriverError, tab, frame), "disarm", {});
      return {};
    },
  });

  return {
    commandsFor,
    api: class extends ExtensionAPI {
      onStartup() {
        this.unregister = register(this.extension);
      }

      onShutdown(isAppShutdown) {
        if (this.unregister && !isAppShutdown) {
          this.unregister();
        }
      }

      getAPI() {
        return { livewebUpload: {} };
      }
    },
  };
})();

function livewebUploadCommands(tabs, DriverError) {
  return livewebUploadModule.commandsFor(tabs, DriverError);
}

this.livewebUpload = livewebUploadModule.api;
