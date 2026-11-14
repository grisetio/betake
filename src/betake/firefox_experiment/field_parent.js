"use strict";

const betakeFieldModule = (() => {
  const ACTOR = "BetakeField";
  const RESOURCE_HOST = "betake-field";
  const ACTOR_MODULE = `resource://${RESOURCE_HOST}/field_actor.sys.mjs`;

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

  const ask = async (context, name, data) => {
    try {
      return await context.currentWindowGlobal.getActor(ACTOR).sendQuery(name, data);
    } catch (error) {
      return null;
    }
  };

  const commandsFor = tabs => ({
    async pan_alike({ tab, pointer, finger }) {
      const top = tabs.get(tab).tab.linkedBrowser.browsingContext;
      return Boolean(top) && (await ask(top, "pan", { points: [pointer, finger] })) === true;
    },
    async field_focused({ tab }) {
      const top = tabs.get(tab).tab.linkedBrowser.browsingContext;
      let context = Services.focus.focusedContentBrowsingContext;
      if (!top || !context || context.top !== top) {
        return null;
      }
      const field = await ask(context, "focused", {});
      if (!field) {
        return null;
      }
      while (context !== top) {
        const offset = await ask(context.parent, "frame", { id: context.id });
        if (!offset) {
          return null;
        }
        for (const rect of [field.rect, field.caret]) {
          if (rect) {
            rect[0] += offset[0];
            rect[1] += offset[1];
          }
        }
        context = context.parent;
      }
      return field;
    },
    async field_paste({ tab, text }) {
      const top = tabs.get(tab).tab.linkedBrowser.browsingContext;
      const focused = Services.focus.focusedContentBrowsingContext;
      if (!top || typeof text !== "string") {
        return false;
      }
      const context = focused && focused.top === top ? focused : top;
      return (await ask(context, "paste", { text })) === true;
    },
    async field_fill({ tab, username, password, code }) {
      const top = tabs.get(tab).tab.linkedBrowser.browsingContext;
      const context = Services.focus.focusedContentBrowsingContext;
      if (!top || !context || context.top !== top) {
        return false;
      }
      return (await ask(context, "fill", { username, password, code })) === true;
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
        return { betakeField: {} };
      }
    },
  };
})();

function betakeFieldCommands(tabs) {
  return betakeFieldModule.commandsFor(tabs);
}

this.betakeField = betakeFieldModule.api;
