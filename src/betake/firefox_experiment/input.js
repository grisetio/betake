"use strict";

var betakeInput = (() => {
  const { setTimeout: inputSetTimeout, clearTimeout: inputClearTimeout } =
    ChromeUtils.importESModule("resource://gre/modules/Timer.sys.mjs");
  const CONTENT_FILE = "input_content.js";
  const CLICKABLE_FILE = "clickable.js";
  const FOCUS_FILE = "focus.js";
  const EDITOR_FILE = "editor.js";
  const COVER_FILE = "cover.js";
  const NATIVE_MOUSE = { move: 3, down: 1, up: 2 };
  const SPIN_LEAD_MS = 3;
  const DISPATCH_WAIT_MS = 1000;
  const ABSORBING_GAP_MS = 30;
  const ABSORBED_SHARE = 1 / 3;
  const DISPATCH_SHARE = 0.1;
  const RELEASES = new Set(["up", "keyup"]);
  const ACTIVATION_CHECKS = 200;
  const DROPDOWN_IDS = ["ContentSelectDropdownPopup"];
  const PRESS_DROPDOWN_IDS = [...DROPDOWN_IDS, "DateTimePickerPanel"];
  const ACTIVATION_CHECK_MS = 10;
  const PASTE_SETTLE_MS = 2000;
  const PASTE_CHECK_MS = 10;
  const CAPTURE_WAIT_MS = 1500;
  const CAPTURE_MAX_MS = 5000;
  const CAPTURE_CHECK_MS = 25;
  const MOVED_TOLERANCE_PX = 1;
  const FILE_PICKER_CONTRACT = "@mozilla.org/filepicker;1";
  const FILE_PICKER_CID = Components.ID(
    "{7340433f-48c3-47a7-96ad-c3e9ed44418f}"
  );
  const DROPDOWN_DISMISS_MS = [600, 900];
  const ADMIT_FACTOR = 1.1;
  const ADMIT_MARGIN_MS = 250;
  const BARRIER_MS = 250;
  const PRESS_CHECK_LEAD_MS = 20;
  const ESCAPE = { key: "Escape", code: "Escape", keyCode: 27, location: 0 };
  const BACKSPACE = { key: "Backspace", code: "Backspace", keyCode: 8, location: 0 };
  const KEY_STARTS = new Set(["keydown", "compose"]);
  const POINTER_STEPS = new Set(["move", "down", "up", "wheel", "pan"]);
  const PAN_PHASES = new Set(["begin", "update", "end"]);
  const FRAME_STEPS = new Set(["copy", "clear"]);
  const PLAN_STEP_KINDS = new Set([
    ...POINTER_STEPS,
    ...FRAME_STEPS,
    "keydown",
    "keyup",
    "compose",
    "replaceEditor",
  ]);

  const sleep = ms => new Promise(resolve => inputSetTimeout(resolve, ms));
  const yieldToEvents = () =>
    new Promise(resolve => Services.tm.dispatchToMainThread(resolve));
  const queuedInputRan = () =>
    new Promise(resolve =>
      Services.tm.dispatchToMainThread(
        () => resolve(ChromeUtils.now()),
        Ci.nsIRunnablePriority.PRIORITY_INPUT_HIGH
      )
    );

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

  function textTransferable(win) {
    const transferable = Cc["@mozilla.org/widget/transferable;1"].createInstance(
      Ci.nsITransferable
    );
    transferable.init(win.docShell.QueryInterface(Ci.nsILoadContext));
    transferable.addDataFlavor("text/plain");
    return transferable;
  }

  function copy(win, text) {
    const data = Cc["@mozilla.org/supports-string;1"].createInstance(
      Ci.nsISupportsString
    );
    data.data = text;
    const transferable = textTransferable(win);
    transferable.setTransferData("text/plain", data);
    Services.clipboard.setData(
      transferable,
      null,
      Ci.nsIClipboard.kGlobalClipboard
    );
  }

  function clearClipboard() {
    Services.clipboard.emptyClipboard(Ci.nsIClipboard.kGlobalClipboard);
  }

  function readClipboardText(win) {
    try {
      const clipboard = Ci.nsIClipboard.kGlobalClipboard;
      if (!Services.clipboard.hasDataMatchingFlavors(["text/plain"], clipboard)) {
        return null;
      }
      const transferable = textTransferable(win);
      Services.clipboard.getData(transferable, clipboard);
      const data = {};
      transferable.getTransferData("text/plain", data);
      return data.value?.QueryInterface(Ci.nsISupportsString).data ?? null;
    } catch (error) {
      if (error?.result === Cr.NS_ERROR_FAILURE || error instanceof Ci.nsIException) {
        return null;
      }
      throw error;
    }
  }

  function validPlan(steps) {
    if (!Array.isArray(steps)) {
      return false;
    }
    let previous = 0;
    for (const step of steps) {
      if (
        !step ||
        !PLAN_STEP_KINDS.has(step.kind) ||
        !Number.isFinite(step.at) ||
        step.at < previous ||
        (FRAME_STEPS.has(step.kind) &&
          !(Number.isInteger(step.frame) || step.frame === null)) ||
        ((step.kind === "copy" || step.kind === "replaceEditor") &&
          typeof step.text !== "string") ||
        (step.kind === "pan" &&
          (!PAN_PHASES.has(step.phase) ||
            ![step.x, step.y, step.dx, step.dy].every(Number.isFinite)))
      ) {
        return false;
      }
      previous = step.at;
    }
    return true;
  }

  const openFileChoosers = [];
  let fileChooserListener = null;

  class UnansweredFilePicker {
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

    init(browsingContext, _title, mode) {
      this.browsingContext = browsingContext;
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
      const context = this.browsingContext;
      if (!context || context.isDiscarded) {
        return;
      }
      openFileChoosers.push({
        context,
        window: context.currentWindowGlobal?.innerWindowId,
        callback,
      });
      fileChooserListener?.(context.top.browserId);
    }

    close() {}
  }

  function stillOpen({ context, window }) {
    return !context.isDiscarded && context.currentWindowGlobal?.innerWindowId === window;
  }

  function countOpenFileChoosers() {
    const open = openFileChoosers.filter(stillOpen);
    openFileChoosers.splice(0, openFileChoosers.length, ...open);
    return open.length;
  }

  function closeFileChoosers(contextId) {
    const closing = openFileChoosers.filter(
      chooser => stillOpen(chooser) && chooser.context.id === contextId
    );
    openFileChoosers.splice(
      0,
      openFileChoosers.length,
      ...openFileChoosers.filter(chooser => !closing.includes(chooser))
    );
    for (const { callback } of closing) {
      callback?.done(Ci.nsIFilePicker.returnOK);
    }
    return closing.length;
  }

  function watchFileChoosers(listener) {
    fileChooserListener = listener;
  }

  function blockFilePickers() {
    const registrar = Components.manager.QueryInterface(Ci.nsIComponentRegistrar);
    const original = registrar.contractIDToCID(FILE_PICKER_CONTRACT);
    const factory = {
      QueryInterface: ChromeUtils.generateQI(["nsIFactory"]),
      createInstance(iid) {
        return new UnansweredFilePicker().QueryInterface(iid);
      },
    };
    registrar.registerFactory(
      FILE_PICKER_CID,
      "betake file picker",
      FILE_PICKER_CONTRACT,
      factory
    );
    return () => {
      fileChooserListener = null;
      openFileChoosers.length = 0;
      registrar.unregisterFactory(FILE_PICKER_CID, factory);
      registrar.registerFactory(original, "", FILE_PICKER_CONTRACT, null);
    };
  }

  function anchor(step, previous, gap) {
    if (RELEASES.has(step.kind) || previous.stamped) {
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

  function checkDeadline(deadline) {
    if (Date.now() >= deadline) {
      throw new DriverError("timeout");
    }
  }

  function bounded(pending, deadline) {
    pending.catch(() => {});
    let timer;
    const expired = new Promise((_, reject) => {
      timer = inputSetTimeout(
        () => reject(new DriverError("timeout")),
        Math.max(0, deadline - Date.now())
      );
    });
    return Promise.race([pending, expired]).finally(() => inputClearTimeout(timer));
  }

  function planLength(steps) {
    return steps.length ? steps[steps.length - 1].at : 0;
  }

  function admit(steps, deadline, extraMs = 0) {
    const paste = steps.some(step => step.kind === "clear") ? PASTE_SETTLE_MS : 0;
    const needed = planLength(steps) * ADMIT_FACTOR + ADMIT_MARGIN_MS + paste + extraMs;
    if (Date.now() + needed >= deadline) {
      throw new DriverError("timeout");
    }
  }

  function inside([x, y, width, height], [px, py]) {
    return x <= px && px <= x + width - 1 && y <= py && py <= y + height - 1;
  }

  function commands(tabs, extension) {
    const keys = new Keys();
    const pointers = new WeakMap();
    const devicePointers = new WeakMap();
    const closeChoosersOnPress = new WeakMap();
    const heldInput = new WeakMap();
    const stops = new Map();
    const contentUrl = extension.baseURI.resolve(CONTENT_FILE);
    const clickableUrl = extension.baseURI.resolve(CLICKABLE_FILE);
    const focusUrl = extension.baseURI.resolve(FOCUS_FILE);
    const editorUrl = extension.baseURI.resolve(EDITOR_FILE);
    const coverUrl = extension.baseURI.resolve(COVER_FILE);
    let busy = Promise.resolve();

    const exclusive = run => {
      const next = busy.then(run, run);
      busy = next.catch(() => {});
      return next;
    };

    async function inContent(entry, frameId, code, allFrames = false) {
      const wrapper = extension.tabManager.getWrapper(entry.tab);
      const options = {
        jsExecuteScriptSources: [
          { file: clickableUrl },
          { file: focusUrl },
          { file: editorUrl },
          { file: coverUrl },
          { file: contentUrl },
          { code },
        ],
        cssPaths: [],
        removeCSS: false,
        extensionId: extension.id,
        hasActiveTabPermission: false,
        matches: extension.allowedOrigins.patterns.map(host => host.pattern),
        matchAboutBlank: true,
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
      const { results, viewer, unavailable, thrown } = await betakeWhileCurrent(
        entry.tab,
        frameId || 0,
        () => wrapper.queryContent("Execute", options)
      );
      if (viewer) {
        throw new DriverError("viewer");
      }
      if (unavailable) {
        throw new DriverError("content_unavailable");
      }
      if (thrown !== undefined) {
        throw new DriverError("content_failed", { detail: thrown });
      }
      if (!results) {
        throw new DriverError("document_gone");
      }
      return allFrames ? results : results[0];
    }

    function call(name, args) {
      return `betakeInputContent.run(${JSON.stringify(name)}, ${JSON.stringify(args || {})})`;
    }

    async function contentValue(entry, frameId, name, args, deadline = Infinity) {
      const asked = inContent(entry, frameId, call(name, args));
      const reply = await (Number.isFinite(deadline) ? bounded(asked, deadline) : asked);
      if (reply && reply.stale) {
        throw new DriverError("stale");
      }
      if (!reply || !("value" in reply)) {
        throw new DriverError("content_failed", {
          detail: String(reply && reply.thrown),
        });
      }
      return reply.value;
    }

    function frameChain(entry, frameId) {
      const top = entry.tab.linkedBrowser.browsingContext;
      if (!frameId || !top) {
        return [0];
      }
      let context = top
        .getAllBrowsingContextsInSubtree()
        .find(candidate => candidate.id === frameId);
      if (!context) {
        throw new DriverError("stale");
      }
      const chain = [];
      while (context && context !== top) {
        chain.push(context.id);
        context = context.parent;
      }
      chain.push(0);
      return chain;
    }

    const inFrame = (cover, frame) => cover && { ...cover, frame };

    async function framesCovering(entry, frameId, box, point, deadline) {
      const chain = frameChain(entry, frameId);
      for (let index = 1; index < chain.length; index++) {
        const view = await contentValue(entry, chain[index - 1], "viewport", {}, deadline);
        const hit = await contentValue(
          entry,
          chain[index],
          "frameCovering",
          {
            point,
            frame: [view.screenX, view.screenY, view.clientWidth, view.clientHeight],
            box,
            child: chain[index - 1],
          },
          deadline
        );
        if (hit !== null) {
          return inFrame(hit, chain[index]);
        }
      }
      return null;
    }

    async function covered(entry, { frame, target }, point, deadline) {
      const state = await contentValue(
        entry,
        frame,
        "actionable",
        { target, states: [], point },
        deadline
      );
      return {
        state,
        by:
          inFrame(state.covered, frame) ??
          (await framesCovering(entry, frame, state.box, point, deadline)),
      };
    }

    async function recheck(entry, check, deadline) {
      if (!check) {
        return;
      }
      const { state, by } = await covered(entry, check, check.point, deadline);
      if (
        check.box &&
        state.box.some(
          (value, index) => Math.abs(value - check.box[index]) > MOVED_TOLERANCE_PX
        )
      ) {
        throw new DriverError("target_moved");
      }
      if (check.uncovered && by !== null) {
        throw new DriverError("target_covered", { by });
      }
    }

    async function pressable(entry, check, point, deadline) {
      let state;
      let by;
      try {
        ({ state, by } = await covered(entry, check, point, deadline));
      } catch (error) {
        if (!(error instanceof DriverError && error.errorClass === "stale")) {
          throw error;
        }
        const args = { target: check.target, point, box: check.box };
        if (
          !(await contentValue(entry, check.frame, "replaced", args, deadline)) ||
          (await framesCovering(entry, check.frame, check.box, point, deadline)) !== null
        ) {
          throw error;
        }
        return;
      }
      if (check.uncovered ? by !== null : !inside(state.box, point)) {
        throw new DriverError("target_moved");
      }
    }

    async function settlePaste(entry, frame, deadline) {
      const until = Math.min(deadline, Date.now() + PASTE_SETTLE_MS);
      while (Date.now() < until) {
        let settled;
        try {
          settled = await contentValue(entry, frame, "pasteSettled", {}, until);
        } catch (error) {
          if (error instanceof DriverError && error.errorClass === "timeout") {
            throw error;
          }
          return false;
        }
        if (settled) {
          return true;
        }
        await sleep(PASTE_CHECK_MS);
      }
      return false;
    }

    function nativeMouse(utils, [deviceX, deviceY], kind, button) {
      return new Promise(resolve =>
        utils.sendNativeMouseEvent(
          deviceX,
          deviceY,
          NATIVE_MOUSE[kind],
          button || 0,
          0,
          null,
          { onCompleteDispatch: resolve }
        )
      );
    }

    async function release(entry, scale, held, buttons, dragged) {
      const { win } = entry;
      for (const step of [...held.values()].reverse()) {
        try {
          keys.send(win, { ...step, kind: "keyup" });
        } catch {}
      }
      const point = pointers.get(entry.tab);
      if (buttons.size && point && dragged) {
        try {
          keys.send(win, { ...ESCAPE, kind: "keydown" });
          keys.send(win, { ...ESCAPE, kind: "keyup" });
        } catch {}
      }
      for (const button of buttons) {
        if (!point) {
          break;
        }
        try {
          await Promise.race([
            nativeMouse(
              win.windowUtils,
              devicePoint(scale, point[0], point[1]),
              "up",
              button
            ),
            sleep(DISPATCH_WAIT_MS),
          ]);
        } catch {}
      }
    }

    function openDropdowns(win, ids = DROPDOWN_IDS) {
      return ids.map(id => win.document.getElementById(id)).filter(
        popup => popup && popup.state !== "closed"
      );
    }

    function dismissDropdowns(win, ids = DROPDOWN_IDS) {
      const open = openDropdowns(win, ids);
      for (const popup of open) {
        popup.hidePopup();
      }
      return open.length > 0;
    }

    async function activate(entry, deadline) {
      const { win, tab } = entry;
      if (win.gBrowser.selectedTab !== tab) {
        const dropdown = openDropdowns(win).length > 0;
        win.gBrowser.selectedTab = tab;
        if (dropdown) {
          await bounded(sleep(between(DROPDOWN_DISMISS_MS)), deadline);
          dismissDropdowns(win);
        }
      }
      if (Services.focus.activeWindow !== win) {
        win.focus();
      }
      const browser = tab.linkedBrowser;
      if (Services.focus.focusedElement !== browser) {
        Services.focus.setFocus(browser, Services.focus.FLAG_NOSCROLL);
      }
      for (let check = 0; check < ACTIVATION_CHECKS; check++) {
        checkDeadline(deadline);
        if (
          Services.focus.activeWindow === win &&
          (await contentValue(entry, 0, "focused", {}, deadline))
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

    function keyTarget(entry) {
      return {
        document:
          entry.tab.linkedBrowser.browsingContext?.currentWindowGlobal?.innerWindowId ??
          null,
        focused: Services.focus.focusedContentBrowsingContext,
      };
    }

    function requireKeyTarget(entry, started) {
      const now = keyTarget(entry);
      if (now.document !== started.document) {
        throw new DriverError("focus_changed", { document: true });
      }
      if (now.focused !== started.focused) {
        throw new DriverError("focus_changed", { document: false });
      }
    }

    let clipboardOwner = null;

    function focusedFrame(entry) {
      const top = entry.tab.linkedBrowser.browsingContext;
      const focused = Services.focus.focusedContentBrowsingContext;
      return focused && focused !== top && focused.top === top ? focused.id : 0;
    }

    function clearOwnedClipboard(owner) {
      if (clipboardOwner === owner) {
        clipboardOwner = null;
        clearClipboard();
      }
    }

    function heldBy(tab) {
      let persisted = heldInput.get(tab);
      if (!persisted) {
        persisted = { keys: new Map(), buttons: new Set(), dragged: false };
        heldInput.set(tab, persisted);
      }
      return persisted;
    }

    async function dispatchedAll(pending) {
      await Promise.race([
        Promise.all(pending.splice(0)),
        sleep(DISPATCH_WAIT_MS),
      ]);
    }

    async function run(
      entry,
      steps,
      deadline,
      scale,
      check,
      hold = false,
      queue = false,
      dropdown = false,
      stop = null,
      noteFocus = null,
      focus = null,
      highlight = null
    ) {
      const { win } = entry;
      const utils = win.windowUtils;
      const late = [];
      const dispatched = [];
      const queued = [];
      const persisted = hold ? heldBy(entry.tab) : null;
      const held = persisted ? persisted.keys : new Map();
      const buttons = persisted ? persisted.buttons : new Set();
      const started = keyTarget(entry);
      const owner = {};
      let dragged = persisted ? persisted.dragged : false;
      let begun = ChromeUtils.now();
      let previous = null;
      let dropdownChecked = false;
      let stopped = false;
      let watched = 0;
      let pasted = null;
      let edited = null;
      let focusBefore;
      let focusChecked = false;
      try {
        for (const step of steps) {
          if (stop !== null && stops.get(stop) === true) {
            stopped = true;
            break;
          }
          if (step.kind !== "move") {
            await dispatchedAll(queued);
          }
          const free = held.size === 0 && buttons.size === 0;
          if (!dropdown && !dropdownChecked && step.kind !== "move") {
            dropdownChecked = true;
            await untilDue(begun + step.at);
            checkDeadline(deadline);
            if (
              dismissDropdowns(
                win,
                step.kind === "down" ? PRESS_DROPDOWN_IDS : DROPDOWN_IDS
              )
            ) {
              const pause = between(DROPDOWN_DISMISS_MS);
              await sleep(pause);
              begun += pause;
              if (previous) {
                previous = {
                  ...previous,
                  sent: previous.sent + pause,
                  done: previous.done + pause,
                };
              }
            }
          }
          const gap = previous ? step.at - previous.at : 0;
          const due = previous
            ? Math.max(
                begun + step.at,
                anchor(step, previous, gap) + kept(step, gap)
              )
            : begun + step.at;
          if (step.kind === "down" && check && free) {
            await untilDue(due - PRESS_CHECK_LEAD_MS);
            await pressable(entry, check, [step.x, step.y], deadline);
          }
          if (step.kind === "down" && noteFocus !== null && focusBefore === undefined) {
            focusBefore = await contentValue(entry, noteFocus, "focusedElement", {}, deadline);
          }
          await untilDue(due);
          if (stop !== null && stops.get(stop) === true) {
            stopped = true;
            break;
          }
          if (free) {
            checkDeadline(deadline);
            if (KEY_STARTS.has(step.kind)) {
              requireKeyTarget(entry, started);
            }
          }
          if (focus !== null && !focusChecked && KEY_STARTS.has(step.kind)) {
            focusChecked = true;
            const args = { target: focus.target, exact: Boolean(focus.exact) };
            if (!(await contentValue(entry, focus.frame, "holdsFocus", args, deadline))) {
              throw new DriverError("focus_moved");
            }
          }
          if (
            highlight !== null &&
            step.kind === "keydown" &&
            step.key === "Enter" &&
            highlighted(entry) !== highlight
          ) {
            throw new DriverError("highlight_moved");
          }
          const sentAt = ChromeUtils.now();
          late.push(sentAt - due);
          let sent;
          if (step.kind in NATIVE_MOUSE) {
            const device = devicePoint(scale, step.x, step.y);
            const last = devicePointers.get(entry.tab);
            if (
              step.kind !== "move" ||
              !last ||
              last[0] !== device[0] ||
              last[1] !== device[1]
            ) {
              sent = nativeMouse(utils, device, step.kind, step.button);
            }
            devicePointers.set(entry.tab, device);
            if (step.kind === "move" && buttons.size) {
              dragged = true;
            }
          } else if (step.kind === "wheel") {
            const [x, y] = devicePoint(scale, step.x, step.y);
            devicePointers.set(entry.tab, [x, y]);
            sent = new Promise(resolve =>
              utils.sendNativeMouseScrollEvent(
                x,
                y,
                0,
                -(step.dx || 0) * scale,
                -(step.dy || 0) * scale,
                0,
                0,
                0,
                null,
                { onCompleteDispatch: resolve }
              )
            );
          } else if (step.kind === "pan") {
            const [x, y] = devicePoint(scale, step.x, step.y);
            devicePointers.set(entry.tab, [x, y]);
            const phase = {
              begin: utils.PHASE_BEGIN,
              update: utils.PHASE_UPDATE,
              end: utils.PHASE_END,
            }[step.phase];
            sent = new Promise(resolve =>
              utils.sendNativeTouchpadPan(
                phase,
                x,
                y,
                step.dx * scale,
                step.dy * scale,
                0,
                { onCompleteDispatch: resolve }
              )
            );
          } else if (step.kind === "replaceEditor") {
            const context = Services.focus.focusedContentBrowsingContext;
            const top = entry.tab.linkedBrowser.browsingContext;
            if (!context || context.top !== top || focusedFrame(entry) !== focus.frame) {
              throw new DriverError("focus_moved");
            }
            const actor = context.currentWindowGlobal.getActor("BetakeField");
            edited = await bounded(
              actor.sendQuery("replaceEditor", {
                extensionId: extension.id,
                target: focus.target,
                text: step.text,
                deadline,
              }),
              deadline
            );
            if (edited === "backspace") {
              checkDeadline(deadline);
              requireKeyTarget(entry, started);
              keys.send(win, { ...BACKSPACE, kind: "keydown" });
              keys.send(win, { ...BACKSPACE, kind: "keyup" });
              edited = await contentValue(entry, focus.frame, "editorCleared", {
                target: focus.target,
              }, deadline);
            }
          } else if (step.kind === "copy") {
            watched = step.frame ?? focusedFrame(entry);
            copy(win, step.text);
            clipboardOwner = owner;
            inputSetTimeout(
              () => clearOwnedClipboard(owner),
              Math.max(0, deadline - Date.now())
            );
            await contentValue(entry, watched, "watchPaste", {}, deadline);
          } else if (step.kind === "clear") {
            pasted = await settlePaste(entry, step.frame ?? watched, deadline);
            clearOwnedClipboard(owner);
          } else {
            keys.send(win, step);
          }
          if (step.kind === "keydown") {
            held.set(step.code, step);
          } else if (step.kind === "keyup") {
            held.delete(step.code);
          } else if (step.kind === "down") {
            buttons.add(step.button || 0);
          } else if (step.kind === "up") {
            buttons.delete(step.button || 0);
          }
          if (POINTER_STEPS.has(step.kind)) {
            pointers.set(entry.tab, [step.x, step.y]);
          }
          let stamped = null;
          if (sent && queue && step.kind === "move") {
            queued.push(sent);
            stamped = await Promise.race([
              queuedInputRan(),
              sleep(DISPATCH_WAIT_MS).then(() => ChromeUtils.now()),
            ]);
          } else if (sent) {
            await Promise.race([sent, sleep(DISPATCH_WAIT_MS)]);
          }
          if (step.kind === "down" && closeChoosersOnPress.has(entry.tab)) {
            closeFileChoosers(closeChoosersOnPress.get(entry.tab));
            closeChoosersOnPress.delete(entry.tab);
          }
          const done = stamped ?? ChromeUtils.now();
          dispatched.push(done - due);
          previous = { at: step.at, sent: sentAt, done, stamped: stamped !== null };
        }
        await dispatchedAll(queued);
      } finally {
        clearOwnedClipboard(owner);
        if (persisted) {
          persisted.dragged = buttons.size > 0 && dragged;
        } else {
          await release(entry, scale, held, buttons, dragged);
        }
      }
      const ran = {
        late,
        dispatched,
        scale,
        durationMs: ChromeUtils.now() - begun,
      };
      if (pasted !== null) {
        ran.pasted = pasted;
      }
      if (edited !== null) {
        ran.edited = edited;
      }
      if (focusBefore !== undefined) {
        ran.focusBefore = focusBefore;
      }
      if (stop !== null) {
        ran.stopped = stopped;
        ran.pointer = pointers.get(entry.tab) || null;
      }
      return ran;
    }

    function dropdownOf(entry) {
      const [popup] = openDropdowns(entry.win);
      if (!popup || popup.state !== "open" || entry.win.gBrowser.selectedTab !== entry.tab) {
        return null;
      }
      return popup;
    }

    function highlighted(entry) {
      const active = dropdownOf(entry)?.parentNode.activeChild?.getAttribute("value");
      return active == null ? null : Number(active);
    }

    async function barrier(entry, frames) {
      await Promise.race([
        Promise.all(
          frames.map(frame => contentValue(entry, frame, "focused").catch(() => {}))
        ),
        sleep(BARRIER_MS),
      ]);
    }

    async function dispatchPlan(entry, plan, token) {
      const {
        steps,
        deadline,
        frames,
        check,
        hold,
        queue,
        dropdown,
        noteFocus,
        focus,
        highlight,
      } = plan;
      checkDeadline(deadline);
      const targets = [...new Set([0, ...(frames || [])])];
      await activate(entry, deadline);
      if (dropdown === true && !dropdownOf(entry)) {
        throw new DriverError("dropdown_closed");
      }
      for (const frame of targets) {
        await contentValue(entry, frame, "inputAllowed", {}, deadline);
      }
      await recheck(entry, check, deadline);
      const scale = await contentValue(entry, 0, "scale", {}, deadline);
      admit(
        steps,
        deadline,
        dropdown !== true && openDropdowns(entry.win, PRESS_DROPDOWN_IDS).length
          ? DROPDOWN_DISMISS_MS[1]
          : 0
      );
      const ran = await run(
        entry,
        steps,
        deadline,
        scale,
        check,
        hold === true,
        queue === true,
        dropdown === true,
        token,
        noteFocus ?? null,
        focus ?? null,
        highlight ?? null
      );
      await barrier(entry, targets);
      return ran;
    }

    async function captureClipboard(entry, plan, token) {
      try {
        requireHeadless();
      } catch (error) {
        if (error instanceof DriverError && error.errorClass === "not_headless") {
          return { ok: false, not_headless: true };
        }
        throw error;
      }
      const owner = Symbol("capture");
      clipboardOwner = owner;
      try {
        clearClipboard();
        if (!stops.get(token)) {
          await dispatchPlan(entry, plan, token);
        }
        const until = Math.min(plan.deadline, Date.now() + plan.waitMs);
        do {
          if (stops.get(token) || Date.now() >= plan.deadline) {
            break;
          }
          const text = readClipboardText(entry.win);
          if (typeof text === "string" && text.length > 0) {
            return { ok: true, text };
          }
          const remaining = until - Date.now();
          if (remaining <= 0) {
            break;
          }
          await sleep(Math.min(CAPTURE_CHECK_MS, remaining));
        } while (Date.now() < until);
        return stops.get(token) ? { ok: false, cancelled: true } : { ok: true, text: null };
      } finally {
        if (clipboardOwner === owner) {
          clipboardOwner = null;
        }
        clearClipboard();
      }
    }

    async function schedulePlan(plan, token, perform) {
      const { tab, steps, deadline } = plan;
      if (
        !Number.isFinite(deadline) ||
        (token !== null && (typeof token !== "string" || stops.has(token)))
      ) {
        throw new DriverError("invalid_plan");
      }
      tabs.get(tab);
      admit(steps, deadline);
      if (token !== null) {
        stops.set(token, false);
      }
      try {
        return await exclusive(() => perform(tabs.get(tab), plan, token));
      } finally {
        if (token !== null) {
          stops.delete(token);
        }
      }
    }

    return {
      async input_read({ tab, frame, name, args }) {
        return inContent(tabs.get(tab), frame, call(name, args));
      },
      async input_segments({ tab, frame, target }) {
        return inContent(
          tabs.get(tab),
          frame,
          call("segments", { target, locales: Services.locale.webExposedLocales })
        );
      },
      async input_frames({ tab, name, args }) {
        return inContent(tabs.get(tab), 0, call(name, args), true);
      },
      async input_close_choosers_on_press({ tab, frame }) {
        const { tab: nativeTab } = tabs.get(tab);
        const top = nativeTab.linkedBrowser.browsingContext;
        const context = frame
          ? top?.getAllBrowsingContextsInSubtree().find(candidate => candidate.id === frame)
          : top;
        if (!context) {
          throw new DriverError("stale");
        }
        closeChoosersOnPress.set(nativeTab, context.id);
        return {};
      },
      async input_keep_choosers({ tab }) {
        closeChoosersOnPress.delete(tabs.get(tab).tab);
        return {};
      },
      async input_dropdown({ tab }) {
        const entry = tabs.get(tab);
        return { open: Boolean(dropdownOf(entry)), active: highlighted(entry) };
      },
      async input_pointer({ tab }) {
        return pointers.get(tabs.get(tab).tab) || null;
      },
      async input_covered({ tab, frame, target, point }) {
        return (await covered(tabs.get(tab), { frame, target }, point, Infinity)).by;
      },
      async input_release({ tab }) {
        return exclusive(async () => {
          const entry = tabs.get(tab);
          const persisted = heldInput.get(entry.tab);
          heldInput.delete(entry.tab);
          if (!persisted || (!persisted.keys.size && !persisted.buttons.size)) {
            return { released: 0 };
          }
          const scale = await contentValue(entry, 0, "scale", {});
          await release(
            entry,
            scale,
            persisted.keys,
            persisted.buttons,
            persisted.dragged
          );
          return { released: persisted.keys.size + persisted.buttons.size };
        });
      },
      async input_activate({ tab, deadline }) {
        requireHeadless();
        if (!Number.isFinite(deadline)) {
          throw new DriverError("invalid_plan");
        }
        tabs.get(tab);
        return exclusive(async () => {
          await activate(tabs.get(tab), deadline);
          return {};
        });
      },
      async input_stop({ token }) {
        if (stops.has(token)) {
          stops.set(token, true);
        }
        return {};
      },
      async input_run(plan) {
        requireHeadless();
        const { steps, stop, noteFocus, focus, highlight } = plan;
        if (
          !validPlan(steps) ||
          (steps.some(step => step.kind === "replaceEditor") &&
            (focus == null || steps.length !== 1)) ||
          (stop != null && steps.some(step => step.kind !== "move")) ||
          !(noteFocus == null || Number.isInteger(noteFocus)) ||
          !(highlight == null || Number.isInteger(highlight)) ||
          !(
            focus == null ||
            (typeof focus === "object" &&
              Number.isInteger(focus.frame) &&
              typeof focus.target === "object" &&
              focus.target !== null)
          )
        ) {
          throw new DriverError("invalid_plan");
        }
        return schedulePlan(plan, stop ?? null, dispatchPlan);
      },
      async input_capture_clipboard({
        tab,
        steps,
        frames,
        check,
        token = null,
        deadline,
        waitMs = CAPTURE_WAIT_MS,
      }) {
        if (
          !validPlan(steps) ||
          steps.some(step => FRAME_STEPS.has(step.kind) || step.kind === "replaceEditor") ||
          !Number.isFinite(waitMs)
        ) {
          throw new DriverError("invalid_plan");
        }
        const plan = {
          tab,
          steps,
          frames,
          check,
          deadline,
          waitMs: Math.max(0, Math.min(waitMs, CAPTURE_MAX_MS)),
        };
        return schedulePlan(plan, token, captureClipboard);
      },
    };
  }

  return {
    commands,
    blockFilePickers,
    watchFileChoosers,
    countOpenFileChoosers,
  };
})();
