"use strict";

var liveWebInput = (() => {
  const { setTimeout: inputSetTimeout } = ChromeUtils.importESModule(
    "resource://gre/modules/Timer.sys.mjs"
  );
  const CONTENT_FILE = "input_content.js";
  const NATIVE_MOUSE = { move: 3, down: 1, up: 2 };
  const SPIN_LEAD_MS = 3;
  const DISPATCH_WAIT_MS = 1000;
  const ABSORBING_GAP_MS = 30;
  const ABSORBED_SHARE = 1 / 3;
  const DISPATCH_SHARE = 0.1;
  const RELEASES = new Set(["up", "keyup"]);
  const ACTIVATION_CHECKS = 200;
  const DROPDOWN_IDS = ["ContentSelectDropdownPopup"];
  const ACTIVATION_CHECK_MS = 10;
  const FILE_PICKER_CONTRACT = "@mozilla.org/filepicker;1";
  const FILE_PICKER_CID = Components.ID(
    "{7340433f-48c3-47a7-96ad-c3e9ed44418f}"
  );
  const FILE_PICKER_CANCEL_MS = [1500, 4000];
  const PLAN_STEP_KINDS = new Set([
    "move",
    "down",
    "up",
    "wheel",
    "keydown",
    "keyup",
    "compose",
    "copy",
  ]);

  const sleep = ms => new Promise(resolve => inputSetTimeout(resolve, ms));
  const yieldToEvents = () =>
    new Promise(resolve => Services.tm.dispatchToMainThread(resolve));

  function requireHeadless() {
    const graphics = Cc["@mozilla.org/gfx/info;1"].getService(Ci.nsIGfxInfo);
    if (!graphics.isHeadless) {
      throw new DriverError("not_headless");
    }
  }

  function between([low, high]) {
    return low + Math.random() * (high - low);
  }

  function devicePoint(scale, x, y) {
    return [Math.round(x * scale), Math.round(y * scale)];
  }

  class Keys {
    constructor() {
      this.processors = new WeakMap();
    }

    processor(win) {
      let tip = this.processors.get(win);
      if (!tip) {
        tip = Cc["@mozilla.org/text-input-processor;1"].createInstance(
          Ci.nsITextInputProcessor
        );
        if (!tip.beginInputTransaction(win, { onNotify: () => true })) {
          throw new DriverError("input_refused");
        }
        this.processors.set(win, tip);
      }
      return tip;
    }

    event(win, step) {
      return new win.KeyboardEvent("", {
        key: step.key,
        code: step.code,
        keyCode: step.keyCode || 0,
        location: step.location || 0,
      });
    }

    send(win, step) {
      const tip = this.processor(win);
      if (step.kind === "keydown") {
        tip.keydown(this.event(win, step));
      } else if (step.kind === "keyup") {
        tip.keyup(this.event(win, step));
      } else {
        tip.commitCompositionWith(step.text);
      }
    }
  }

  function copy(win, text) {
    const data = Cc["@mozilla.org/supports-string;1"].createInstance(
      Ci.nsISupportsString
    );
    data.data = text;
    const transferable = Cc["@mozilla.org/widget/transferable;1"].createInstance(
      Ci.nsITransferable
    );
    transferable.init(win.docShell.QueryInterface(Ci.nsILoadContext));
    transferable.addDataFlavor("text/plain");
    transferable.setTransferData("text/plain", data);
    Services.clipboard.setData(
      transferable,
      null,
      Ci.nsIClipboard.kGlobalClipboard
    );
  }

  function validPlan(steps) {
    let previous = 0;
    for (const step of steps) {
      if (
        !step ||
        !PLAN_STEP_KINDS.has(step.kind) ||
        !Number.isFinite(step.at) ||
        step.at < previous
      ) {
        return false;
      }
      previous = step.at;
    }
    return true;
  }

  class CancellingFilePicker {
    constructor() {
      this.QueryInterface = ChromeUtils.generateQI(["nsIFilePicker"]);
      this.defaultString = "";
      this.defaultExtension = "";
      this.filterIndex = 0;
      this.displayDirectory = null;
      this.displaySpecialDirectory = "";
      this.okButtonLabel = "";
      this.addToRecentDocs = false;
      this.capture = Ci.nsIFilePicker.captureNone;
      this.mode = Ci.nsIFilePicker.modeOpen;
    }

    init(_browsingContext, _title, mode) {
      this.mode = mode;
    }

    appendFilter() {}

    appendFilters() {}

    appendRawFilter() {}

    isModeSupported() {
      return true;
    }

    get file() {
      return null;
    }

    get fileURL() {
      return null;
    }

    get domFileOrDirectory() {
      return null;
    }

    get files() {
      return [].values();
    }

    get domFileOrDirectoryEnumerator() {
      return [].values();
    }

    open(callback) {
      inputSetTimeout(
        () => callback?.done(Ci.nsIFilePicker.returnCancel),
        between(FILE_PICKER_CANCEL_MS)
      );
    }

    close() {}
  }

  function blockFilePickers() {
    const registrar = Components.manager.QueryInterface(Ci.nsIComponentRegistrar);
    const original = registrar.contractIDToCID(FILE_PICKER_CONTRACT);
    const factory = {
      QueryInterface: ChromeUtils.generateQI(["nsIFactory"]),
      createInstance(iid) {
        return new CancellingFilePicker().QueryInterface(iid);
      },
    };
    registrar.registerFactory(
      FILE_PICKER_CID,
      "live-web file picker",
      FILE_PICKER_CONTRACT,
      factory
    );
    return () => {
      registrar.unregisterFactory(FILE_PICKER_CID, factory);
      registrar.registerFactory(original, "", FILE_PICKER_CONTRACT, null);
    };
  }

  function anchor(step, previous, gap) {
    if (RELEASES.has(step.kind)) {
      return previous.done;
    }
    const dispatch = previous.done - previous.sent;
    return previous.done - Math.min(dispatch, gap * DISPATCH_SHARE);
  }

  function kept(step, gap) {
    return gap > ABSORBING_GAP_MS && !RELEASES.has(step.kind)
      ? gap * (1 - ABSORBED_SHARE)
      : gap;
  }

  async function untilDue(due) {
    const wait = due - ChromeUtils.now();
    await (wait > SPIN_LEAD_MS ? sleep(wait - SPIN_LEAD_MS) : yieldToEvents());
    while (ChromeUtils.now() < due) {}
  }

  function commands(tabs, extension) {
    const keys = new Keys();
    const contentUrl = extension.baseURI.resolve(CONTENT_FILE);
    let busy = Promise.resolve();

    const exclusive = run => {
      const next = busy.then(run, run);
      busy = next.catch(() => {});
      return next;
    };

    async function inContent(entry, frameId, code, allFrames = false) {
      const wrapper = extension.tabManager.getWrapper(entry.tab);
      const options = {
        jsExecuteScriptSources: [{ file: contentUrl }, { code }],
        cssPaths: [],
        removeCSS: false,
        extensionId: extension.id,
        hasActiveTabPermission: false,
        matches: extension.allowedOrigins.patterns.map(host => host.pattern),
        runAt: "document_start",
        cssOrigin: "author",
        wantReturnValue: true,
      };
      if (allFrames) {
        options.allFrames = true;
        options.returnResultsWithFrameIds = true;
      } else {
        options.frameIds = [frameId || 0];
      }
      let results;
      try {
        results = await wrapper.queryContent("Execute", options);
      } catch (error) {
        throw new DriverError("content_unavailable", {
          detail: String((error && error.message) || error),
        });
      }
      return allFrames ? results : results[0];
    }

    function call(name, args) {
      return `liveWebInputContent.run(${JSON.stringify(name)}, ${JSON.stringify(args || {})})`;
    }

    async function contentValue(entry, frameId, name, args) {
      const reply = await inContent(entry, frameId, call(name, args));
      if (!reply || !("value" in reply)) {
        throw new DriverError("content_unavailable", {
          detail: reply && reply.stale ? "stale" : String(reply && reply.thrown),
        });
      }
      return reply.value;
    }

    function dismissDropdowns(win) {
      for (const id of DROPDOWN_IDS) {
        const popup = win.document.getElementById(id);
        if (popup && popup.state !== "closed") {
          popup.hidePopup();
        }
      }
    }

    async function activate(entry) {
      const { win, tab } = entry;
      dismissDropdowns(win);
      if (win.gBrowser.selectedTab !== tab) {
        win.gBrowser.selectedTab = tab;
      }
      if (Services.focus.activeWindow !== win) {
        win.focus();
      }
      const browser = tab.linkedBrowser;
      if (Services.focus.focusedElement !== browser) {
        Services.focus.setFocus(browser, Services.focus.FLAG_NOSCROLL);
      }
      for (let check = 0; check < ACTIVATION_CHECKS; check++) {
        if (
          Services.focus.activeWindow === win &&
          (await contentValue(entry, 0, "focused"))
        ) {
          return;
        }
        await sleep(ACTIVATION_CHECK_MS);
      }
      throw new DriverError("not_focused", { holder: focusHolder(win) });
    }

    function focusHolder(win) {
      const active = Services.focus.activeWindow;
      const element = Services.focus.focusedElement;
      return {
        driverWindowActive: active === win,
        activeWindowType:
          active?.document.documentElement.getAttribute("windowtype") ?? null,
        focusedChrome:
          element && element.ownerGlobal === active
            ? `${element.localName}#${element.id}`
            : null,
        windows: [...Services.wm.getEnumerator(null)].map(
          other =>
            other.document.documentElement.getAttribute("windowtype") ||
            other.document.documentURI.split("?")[0]
        ),
      };
    }

    async function run(entry, steps) {
      const { win } = entry;
      const utils = win.windowUtils;
      const scale = win.devicePixelRatio;
      const late = [];
      const dispatched = [];
      const begun = ChromeUtils.now();
      let previous = null;
      for (const step of steps) {
        const gap = previous ? step.at - previous.at : 0;
        const due = previous
          ? Math.max(
              begun + step.at,
              anchor(step, previous, gap) + kept(step, gap)
            )
          : begun + step.at;
        await untilDue(due);
        const started = ChromeUtils.now();
        late.push(started - due);
        let sent;
        if (step.kind in NATIVE_MOUSE) {
          const [x, y] = devicePoint(scale, step.x, step.y);
          sent = new Promise(resolve =>
            utils.sendNativeMouseEvent(
              x,
              y,
              NATIVE_MOUSE[step.kind],
              step.button || 0,
              0,
              null,
              { onCompleteDispatch: resolve }
            )
          );
        } else if (step.kind === "wheel") {
          const [x, y] = devicePoint(scale, step.x, step.y);
          sent = new Promise(resolve =>
            utils.sendNativeMouseScrollEvent(
              x,
              y,
              0,
              -(step.dx || 0),
              -(step.dy || 0),
              0,
              0,
              0,
              null,
              { onCompleteDispatch: resolve }
            )
          );
        } else if (step.kind === "copy") {
          copy(win, step.text);
        } else {
          keys.send(win, step);
        }
        if (sent) {
          await Promise.race([sent, sleep(DISPATCH_WAIT_MS)]);
        }
        const done = ChromeUtils.now();
        dispatched.push(done - due);
        previous = { at: step.at, sent: started, done };
      }
      return {
        late,
        dispatched,
        scale,
        durationMs: ChromeUtils.now() - begun,
      };
    }

    return {
      async input_read({ tab, frame, name, args }) {
        return inContent(tabs.get(tab), frame, call(name, args));
      },
      async input_frames({ tab, name, args }) {
        return inContent(tabs.get(tab), 0, call(name, args), true);
      },
      async input_run({ tab, frames, steps, timeoutMs }) {
        requireHeadless();
        if (!Array.isArray(steps) || !validPlan(steps)) {
          throw new DriverError("invalid_plan");
        }
        const entry = tabs.get(tab);
        return exclusive(async () => {
          await activate(entry);
          for (const frame of new Set([0, ...(frames || [])])) {
            await contentValue(entry, frame, "inputAllowed", { timeoutMs });
          }
          const ran = await run(entry, steps);
          for (const frame of new Set([0, ...(frames || [])])) {
            await contentValue(entry, frame, "focused");
          }
          return ran;
        });
      },
    };
  }

  return { commands, blockFilePickers };
})();
