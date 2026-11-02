"use strict";

const livewebDialogsModule = (() => {
  const PROMPT_PARENT = "resource:///actors/PromptParent.sys.mjs";
  const KINDS = {
    alert: "alert",
    alertCheck: "alert",
    confirm: "confirm",
    confirmCheck: "confirm",
    prompt: "prompt",
  };

  const state = { tabs: null, emit: null, next: 1, open: new Map() };

  const held = (actor, args) => {
    const kind = KINDS[args.promptType];
    if (!kind || args.inPermitUnload || !state.tabs || !state.emit) {
      return null;
    }
    const tab = state.tabs.idOf(actor.browsingContext.top.browserId);
    if (tab === null) {
      return null;
    }
    const dialog = String(state.next++);
    const answered = new Promise(resolve => {
      state.open.set(dialog, { tab, kind, args, resolve });
    });
    actor.registerDialog(
      {
        abort() {
          if (settle(dialog, { promptAborted: true })) {
            state.emit({ name: "dialog_closed", tab, dialog });
          }
        },
      },
      args._remoteId
    );
    state.emit({
      name: "dialog_opened",
      tab,
      dialog,
      kind,
      message: String(args.text ?? ""),
      default: kind === "prompt" ? String(args.value ?? "") : "",
    });
    return answered.finally(() => actor.unregisterPrompt(args._remoteId));
  };

  const settle = (dialog, answer) => {
    const entry = state.open.get(dialog);
    if (!entry) {
      return false;
    }
    state.open.delete(dialog);
    entry.resolve({ ...entry.args, ...answer });
    return true;
  };

  const interceptPrompts = () => {
    const { PromptParent } = ChromeUtils.importESModule(PROMPT_PARENT);
    const original = PromptParent.prototype.openPromptWithTabDialogBox;
    PromptParent.prototype.openPromptWithTabDialogBox = function (args) {
      return held(this, args) ?? original.call(this, args);
    };
    return () => {
      PromptParent.prototype.openPromptWithTabDialogBox = original;
      for (const dialog of [...state.open.keys()]) {
        settle(dialog, { promptAborted: true });
      }
    };
  };

  const commandsFor = (tabs, DriverError, emit) => {
    state.tabs = tabs;
    state.emit = emit;
    return {
      async dialog_answer({ dialog, accept, text }) {
        const entry = state.open.get(String(dialog));
        if (!entry) {
          return { answered: false };
        }
        const answer = { ok: Boolean(accept) };
        if (entry.kind === "prompt" && accept && typeof text === "string") {
          answer.value = text;
        }
        return { answered: settle(String(dialog), answer) };
      },
    };
  };

  return {
    commandsFor,
    api: class extends ExtensionAPI {
      onStartup() {
        this.restore = interceptPrompts();
      }

      onShutdown(isAppShutdown) {
        if (this.restore && !isAppShutdown) {
          this.restore();
        }
      }

      getAPI() {
        return { livewebDialogs: {} };
      }
    },
  };
})();

function livewebDialogsCommands(tabs, DriverError, emit) {
  return livewebDialogsModule.commandsFor(tabs, DriverError, emit);
}

this.livewebDialogs = livewebDialogsModule.api;
