"use strict";

if (typeof betakeInputContent === "undefined") {
  var betakeInputContent = (() => {
    const { parentOf, holds, deepActive, rendered, labelledControl } = betakeFocus;
    const GUARD_TICKS = 3;
    const UNDRAWN_MS = 1000;
    const REPLACED_TOLERANCE_PX = 1;
    const IDENTITY_ATTRIBUTES = ["role", "aria-label", "type", "name", "href"];
    const POPUP_ATTRIBUTES = ["aria-controls", "aria-owns"];
    const POPUP_ROLES = new Set(["listbox", "tree", "grid", "dialog"]);
    const GUARD_MS = 100;
    const GUARD_MARGIN_MS = 20;
    const SCROLLER_SCAN_LIMIT = 5000;
    const CHECKBOX_SELECTORS = ['input[type="checkbox"]', '[role="checkbox"]'];
    const SCROLLABLE = new Set(["auto", "scroll", "overlay"]);
    const UNCHAINED = new Set(["contain", "none"]);
    const LOCKED = new Set(["hidden", "clip"]);
    const FRAME_NAMES = ["iframe", "frame", "object", "embed"];
    const FIXED_CONTAINMENT = /\b(layout|paint|strict|content)\b/;
    const FIXED_WILL_CHANGE = /\b(transform|perspective|filter|translate|rotate|scale)\b/;
    const WHEEL_SEARCH_STEP_PX = 24;
    const WHEEL_AIM_MARGIN = 0.15;
    const WHEEL_AIM_DEPTH_PX = [6, 40];
    const WHEEL_SWEEP_STEP_PX = 8;
    const EDGE_SHARE = 0.1;
    const TEXT_TYPES = new Set([
      "text",
      "search",
      "url",
      "tel",
      "email",
      "password",
      "number",
    ]);
    const SEGMENTED_TYPES = new Set(["date", "time", "datetime-local"]);
    const LINE_TYPES = new Set(["text", "search", "url", "tel", "email"]);
    const LEAD_EM = 0.9;
    const scrollers = new Map();
    let nextScroller = 1;
    let wheeled = null;
    let allowedDocument = null;
    let restoredAt = null;
    let paste = null;

    window.addEventListener("pageshow", event => {
      if (event.persisted) {
        allowedDocument = null;
        restoredAt = event.timeStamp;
      }
    });

    const frame = () =>
      new Promise(resolve => window.requestAnimationFrame(() => resolve()));

    const editor = betakeEditor(deepActive, visible, enabled, frame);

    function screenOrigin() {
      return [window.mozInnerScreenX, window.mozInnerScreenY];
    }

    function viewportBox() {
      const quirks = document.compatMode === "BackCompat";
      const sized = quirks ? document.body : document.documentElement;
      return sized
        ? [sized.clientWidth, sized.clientHeight]
        : [window.innerWidth, window.innerHeight];
    }

    function viewport() {
      const [screenX, screenY] = screenOrigin();
      const [clientWidth, clientHeight] = viewportBox();
      return {
        width: window.innerWidth,
        height: window.innerHeight,
        clientWidth,
        clientHeight,
        scrollX: window.scrollX,
        scrollY: window.scrollY,
        screenX,
        screenY,
      };
    }

    function resolve(target) {
      if (typeof betakePage !== "object" || !target) {
        return null;
      }
      let found = null;
      const reply = betakePage.run(
        element => {
          found = element;
        },
        target,
        null
      );
      return reply.stale ? null : found;
    }

    class Detached extends Error {}

    function element(target) {
      const found = resolve(target);
      if (!found || !found.isConnected) {
        throw new Detached();
      }
      return found;
    }

    function deepestAt(x, y) {
      let found = document.elementFromPoint(x, y);
      while (found && found.shadowRoot) {
        const inner = found.shadowRoot.elementFromPoint(x, y);
        if (!inner || inner === found) {
          break;
        }
        found = inner;
      }
      return found;
    }

    function box(found) {
      const rect = found.getBoundingClientRect();
      const [screenX, screenY] = screenOrigin();
      return [screenX + rect.left, screenY + rect.top, rect.width, rect.height];
    }

    function visible(found) {
      if (found.getClientRects().length === 0) {
        return false;
      }
      const rect = found.getBoundingClientRect();
      return (
        rect.width > 0 &&
        rect.height > 0 &&
        getComputedStyle(found).visibility === "visible"
      );
    }

    function enabled(found) {
      for (let node = found; node; node = parentOf(node)) {
        if (node.getAttribute && node.getAttribute("aria-disabled") === "true") {
          return false;
        }
      }
      return !found.matches(":disabled");
    }

    function editable(found) {
      if (found.isContentEditable) {
        return true;
      }
      const name = found.localName;
      if (name === "textarea") {
        return !found.readOnly;
      }
      if (name === "input") {
        return !found.readOnly && typableInput(found);
      }
      return false;
    }

    function typableInput(found) {
      return TEXT_TYPES.has(found.type) || SEGMENTED_TYPES.has(found.type);
    }

    function typableKind(found) {
      if (editor.isEditor(found)) {
        return "editor";
      }
      if (found.localName === "textarea") {
        return "lines";
      }
      if (found.localName !== "input" || !typableInput(found)) {
        return null;
      }
      return LINE_TYPES.has(found.type) ? "line" : found.type;
    }

    function typable({ target }) {
      return typableKind(element(target));
    }

    function comboboxOf(found) {
      for (let node = found; node; node = parentOf(node)) {
        if (node.getAttribute && node.getAttribute("role") === "combobox") {
          return node;
        }
      }
      return null;
    }

    function popupRole(popup) {
      const [role] = (popup.getAttribute("role") || "").trim().split(/\s+/);
      return role || (popup.localName === "dialog" ? "dialog" : null);
    }

    function comboboxPopup(found) {
      const combobox = found && found.isConnected ? comboboxOf(found) : null;
      if (!combobox || combobox.getAttribute("aria-expanded") !== "true") {
        return null;
      }
      const ids = new Set(
        POPUP_ATTRIBUTES.flatMap(name =>
          (combobox.getAttribute(name) || "").split(/\s+/).filter(Boolean)
        )
      );
      if (ids.size !== 1) {
        return null;
      }
      const [id] = ids;
      const popup = combobox.getRootNode().getElementById(id);
      if (!popup || holds(popup, combobox) || !POPUP_ROLES.has(popupRole(popup))) {
        return null;
      }
      return popup;
    }

    function focusedElement() {
      return betakePage.run(() => deepActive(), null, null).value;
    }

    function holdsFocus({ target, exact = false }) {
      const found = resolve(target);
      return Boolean(
        found &&
          found.isConnected &&
          (betakeFocus.focused(found, Boolean(exact)) || (!exact && editor.focused(found)))
      );
    }

    function typingFocus({ target, point, standIn }) {
      const found = resolve(target);
      const connected = Boolean(found && found.isConnected);
      const active = deepActive();
      if (connected && (betakeFocus.focused(found) || editor.focused(found))) {
        return { focused: true };
      }
      const missed = { focused: false, detached: !connected };
      if (
        standIn === null ||
        !document.hasFocus() ||
        !active ||
        !editable(active) ||
        !editor.compatible(typableKind(active), standIn.kind)
      ) {
        return missed;
      }
      if (resolve(standIn.before) === active) {
        return { ...missed, kept: true };
      }
      const [screenX, screenY] = screenOrigin();
      const hit = deepestAt(point[0] - screenX, point[1] - screenY);
      const popup = comboboxPopup(found);
      if ((hit && holds(active, hit)) || (popup && holds(popup, active))) {
        return {
          focused: true,
          replacement: betakePage.run(() => active, null, null).value,
        };
      }
      return missed;
    }

    function partOrder(locales, options) {
      return new Intl.DateTimeFormat(locales, options)
        .formatToParts(Date.now())
        .map(part => part.type);
    }

    function segments({ target, locales }) {
      const found = element(target);
      if (found.localName !== "input" || !SEGMENTED_TYPES.has(found.type)) {
        return null;
      }
      const options = {};
      if (found.type !== "date") {
        options.hour = options.minute = "numeric";
        options.hour12 = new Intl.DateTimeFormat(locales, {
          hour: "numeric",
        }).resolvedOptions().hour12;
      }
      if (found.type !== "time") {
        options.year = options.month = options.day = "numeric";
      }
      const withSeconds =
        found.type === "date" ? options : { ...options, second: "numeric" };
      const style = getComputedStyle(found);
      const px = name => parseFloat(style[name]) || 0;
      return {
        type: found.type,
        value: found.value,
        min: found.getAttribute("min"),
        defaultValue: found.getAttribute("value"),
        step: found.getAttribute("step"),
        minutes: partOrder(locales, options),
        seconds: partOrder(locales, withSeconds),
        insets: [
          px("borderLeftWidth") + px("paddingLeft"),
          px("borderTopWidth") + px("paddingTop"),
          px("borderRightWidth") + px("paddingRight"),
          px("borderBottomWidth") + px("paddingBottom"),
        ],
        lead: px("fontSize") * LEAD_EM,
        rtl: style.direction === "rtl",
      };
    }

    function covering(found, x, y) {
      const [screenX, screenY] = screenOrigin();
      const hit = deepestAt(x - screenX, y - screenY);
      if (hit === null) {
        return "nothing";
      }
      const control = found.localName === "label" ? found.control : found;
      if (control && holds(control, hit)) {
        return null;
      }
      const labels = found.localName === "label" ? [found] : found.labels || [];
      for (const label of labels) {
        if (holds(label, hit)) {
          const instead = control ? pressedInstead(label, control, hit) : null;
          return instead ? instead.localName : null;
        }
      }
      return holds(found, hit) ? null : hit.localName;
    }

    function clickable(found) {
      return found.matches(betakeClickable.controls) || betakeClickable.handles(found);
    }

    function pressedInstead(label, control, node) {
      for (let up = node; up && up !== label; up = parentOf(up)) {
        if (up !== control && clickable(up)) {
          return up;
        }
      }
      return null;
    }

    function pressedInsteadBoxes(label, control) {
      const [screenX, screenY] = screenOrigin();
      const boxes = [];
      for (const inner of label.querySelectorAll("*")) {
        if (holds(control, inner) || !pressedInstead(label, control, inner)) {
          continue;
        }
        for (const rect of inner.getClientRects()) {
          boxes.push([screenX + rect.left, screenY + rect.top, rect.width, rect.height]);
        }
      }
      return boxes;
    }

    function sameControl(found, other) {
      return (
        other.localName === found.localName &&
        other.textContent.trim() === found.textContent.trim() &&
        IDENTITY_ATTRIBUTES.every(
          name => other.getAttribute(name) === found.getAttribute(name)
        )
      );
    }

    function replaced({ target, point, box: expected }) {
      const found = resolve(target);
      if (!found || found.isConnected || !expected) {
        return false;
      }
      const [screenX, screenY] = screenOrigin();
      for (
        let hit = deepestAt(point[0] - screenX, point[1] - screenY);
        hit;
        hit = parentOf(hit)
      ) {
        if (sameControl(found, hit)) {
          return box(hit).every(
            (value, index) => Math.abs(value - expected[index]) <= REPLACED_TOLERANCE_PX
          );
        }
      }
      return false;
    }

    function frameCovering({ point, frame }) {
      const [screenX, screenY] = screenOrigin();
      const hit = deepestAt(point[0] - screenX, point[1] - screenY);
      if (hit === null) {
        return "nothing";
      }
      if (FRAME_NAMES.includes(hit.localName)) {
        const [x, y, width, height] = box(hit);
        const [left, top, frameWidth, frameHeight] = frame;
        if (
          x <= left + 1 &&
          y <= top + 1 &&
          x + width >= left + frameWidth - 1 &&
          y + height >= top + frameHeight - 1
        ) {
          return null;
        }
      }
      return hit.localName;
    }

    async function actionable({ target, states, point }) {
      const found = element(target);
      const wanted = new Set(states || []);
      if ((wanted.has("visible") || wanted.has("stable")) && !visible(found)) {
        return { ready: false, state: "visible" };
      }
      if (wanted.has("enabled") && !enabled(found)) {
        return { ready: false, state: "enabled" };
      }
      if (wanted.has("editable") && !editable(found)) {
        return { ready: false, state: "editable" };
      }
      let measured = box(found);
      if (wanted.has("stable")) {
        await frame();
        await frame();
        const again = box(found);
        if (again.some((value, index) => Math.abs(value - measured[index]) > 0.5)) {
          return { ready: false, state: "stable" };
        }
        measured = again;
      }
      const result = { ready: true, box: measured, view: viewport() };
      if (point) {
        result.covered = covering(found, point[0], point[1]);
      }
      return result;
    }

    function focused() {
      return document.hasFocus();
    }

    function scale() {
      return window.devicePixelRatio;
    }

    function watchPaste() {
      if (paste) {
        paste.stop();
      }
      const listeners = [];
      const state = {
        settled: false,
        stop() {
          for (const [type, listener] of listeners) {
            window.removeEventListener(type, listener, true);
          }
        },
      };
      const settle = () => {
        state.settled = true;
        state.stop();
      };
      const settleIfCancelled = event =>
        setTimeout(() => {
          if (event.defaultPrevented) {
            settle();
          }
        }, 0);
      const on = (type, listener) => {
        window.addEventListener(type, listener, true);
        listeners.push([type, listener]);
      };
      on("keydown", event => {
        if (event.key === "v" && event.getModifierState("Accel")) {
          settleIfCancelled(event);
        }
      });
      on("paste", settleIfCancelled);
      on("beforeinput", event => {
        if (event.inputType === "insertFromPaste") {
          settleIfCancelled(event);
        }
      });
      on("input", event => {
        if (event.inputType === "insertFromPaste") {
          settle();
        }
      });
      paste = state;
      return true;
    }

    function pasteSettled() {
      return Boolean(paste && paste.settled);
    }

    function guardStart() {
      const timing = performance.timing;
      const loading = Math.max(0, timing.domLoading - timing.navigationStart);
      if (restoredAt !== null) {
        return Math.max(loading, restoredAt);
      }
      const [navigation] = performance.getEntriesByType("navigation");
      if (allowedDocument === null && navigation?.type === "back_forward") {
        return performance.now();
      }
      return loading;
    }

    async function guardTicked() {
      for (let tick = 0; tick < GUARD_TICKS; tick++) {
        const drawn = await Promise.race([
          frame().then(() => true),
          new Promise(resolve => setTimeout(() => resolve(false), UNDRAWN_MS)),
        ]);
        if (!drawn) {
          return false;
        }
      }
      return true;
    }

    async function inputAllowed() {
      if (allowedDocument === document) {
        return true;
      }
      const start = guardStart();
      if (!(await guardTicked())) {
        return true;
      }
      const remaining = start + GUARD_MS + GUARD_MARGIN_MS - performance.now();
      if (remaining > 0) {
        await new Promise(done => setTimeout(done, remaining));
      }
      allowedDocument = document;
      return true;
    }

    function overflowOf(node, horizontal) {
      const style = getComputedStyle(node);
      return horizontal ? style.overflowX : style.overflowY;
    }

    function scrolling(horizontal) {
      const root = document.scrollingElement || document.documentElement;
      const room = node =>
        horizontal
          ? node.scrollWidth - node.clientWidth
          : node.scrollHeight - node.clientHeight;
      const position = node => (horizontal ? node.scrollLeft : node.scrollTop);
      const htmlOverflow = overflowOf(document.documentElement, horizontal);
      const bodyPropagates = htmlOverflow === "visible";
      const viewportOverflow =
        bodyPropagates && document.body
          ? overflowOf(document.body, horizontal)
          : htmlOverflow;
      const rootScrolls = room(root) >= 1 && !LOCKED.has(viewportOverflow);
      const scrolls = node => {
        if (node === root) {
          return rootScrolls;
        }
        if (node === document.documentElement) {
          return false;
        }
        if (node === document.body && bodyPropagates) {
          return false;
        }
        return SCROLLABLE.has(overflowOf(node, horizontal)) && room(node) >= 1;
      };
      const moves = (node, sign) =>
        sign < 0 ? position(node) > 0 : position(node) < room(node) - 0.5;
      const keepsWheel = (node, sign) => {
        const style = getComputedStyle(node);
        return (
          moves(node, sign) ||
          UNCHAINED.has(horizontal ? style.overscrollBehaviorX : style.overscrollBehaviorY)
        );
      };
      return { root, room, position, rootScrolls, scrolls, moves, keepsWheel };
    }

    function scrollState(scroller, horizontal) {
      if (!scroller || !scroller.isConnected) {
        throw new Detached();
      }
      return horizontal
        ? [
            scroller.scrollLeft,
            scroller.scrollWidth - scroller.clientWidth,
            scroller.clientWidth,
          ]
        : [
            scroller.scrollTop,
            scroller.scrollHeight - scroller.clientHeight,
            scroller.clientHeight,
          ];
    }

    function scrollerState({ token, horizontal }) {
      return scrollState(scrollers.get(token), horizontal);
    }

    function forgetScroller({ token }) {
      scrollers.delete(token);
      return true;
    }

    function scrollerOf(found, horizontal, area) {
      const { root, rootScrolls, scrolls } = scrolling(horizontal);
      if (
        found === root ||
        found === document.documentElement ||
        found === document.body
      ) {
        return rootScrolls ? root : null;
      }
      for (let node = found; node; node = parentOf(node)) {
        if (node === root || node === document.documentElement) {
          break;
        }
        if (scrolls(node)) {
          return node;
        }
      }
      const half = area(found) / 2;
      let best = null;
      let bestArea = 0;
      const walker = document.createTreeWalker(found, NodeFilter.SHOW_ELEMENT);
      for (
        let node = walker.nextNode(), seen = 0;
        node && seen < SCROLLER_SCAN_LIMIT;
        node = walker.nextNode(), seen += 1
      ) {
        if (!scrolls(node)) {
          continue;
        }
        const shown = area(node);
        if (shown > bestArea && shown >= half) {
          best = node;
          bestArea = shown;
        }
      }
      if (best) {
        return best;
      }
      return rootScrolls ? root : null;
    }

    function visibleArea(node) {
      const rect = node.getBoundingClientRect();
      const width = Math.min(rect.right, innerWidth) - Math.max(rect.left, 0);
      const height = Math.min(rect.bottom, innerHeight) - Math.max(rect.top, 0);
      return width > 0 && height > 0 ? width * height : 0;
    }

    function holdsFixed(style) {
      return (
        style.transform !== "none" ||
        style.translate !== "none" ||
        style.rotate !== "none" ||
        style.scale !== "none" ||
        style.perspective !== "none" ||
        style.filter !== "none" ||
        style.backdropFilter !== "none" ||
        style.containerType !== "normal" ||
        FIXED_CONTAINMENT.test(style.contain) ||
        FIXED_WILL_CHANGE.test(style.willChange)
      );
    }

    function viewportFixed(node) {
      let fixed = null;
      for (
        let up = node;
        up && up !== document.documentElement;
        up = parentOf(up)
      ) {
        const style = getComputedStyle(up);
        if (fixed && holdsFixed(style)) {
          fixed = null;
        }
        if (!fixed && style.position === "fixed") {
          fixed = up;
        }
      }
      return fixed;
    }

    function clip(area, rect) {
      return {
        left: Math.max(area.left, rect.left),
        top: Math.max(area.top, rect.top),
        right: Math.min(area.right, rect.right),
        bottom: Math.min(area.bottom, rect.bottom),
      };
    }

    function viewArea() {
      const inset = 2;
      const [width, height] = viewportBox();
      return {
        left: inset,
        top: inset,
        right: width - inset - 1,
        bottom: height - inset - 1,
      };
    }

    function scrollerArea(scroller, root) {
      const area = viewArea();
      return scroller === root ? area : clip(area, scroller.getBoundingClientRect());
    }

    function inArea(area, [x, y]) {
      return (
        x >= area.left && x <= area.right && y >= area.top && y <= area.bottom
      );
    }

    function wheelAnchor(area, pointer, aim) {
      const [low, high] = WHEEL_AIM_DEPTH_PX;
      const aimed = (from, to, share) =>
        from +
        (to - from) * (WHEEL_AIM_MARGIN + (1 - 2 * WHEEL_AIM_MARGIN) * share);
      const into = (value, from, to, share) => {
        if (value >= from && value <= to) {
          return value;
        }
        const inset = Math.min((to - from) / 2, low + (high - low) * share);
        return value < from ? from + inset : to - inset;
      };
      if (!pointer) {
        return [
          aimed(area.left, area.right, aim[0]),
          aimed(area.top, area.bottom, aim[1]),
        ];
      }
      return [
        into(pointer[0], area.left, area.right, aim[0]),
        into(pointer[1], area.top, area.bottom, aim[1]),
      ];
    }

    function sweepOf(horizontal, sign, distance) {
      const along = sign * distance;
      return horizontal ? [along, 0] : [0, along];
    }

    function gridThrough([x, y], area) {
      const step = WHEEL_SEARCH_STEP_PX;
      const points = [];
      for (
        let row = Math.ceil((area.top - y) / step);
        y + row * step <= area.bottom;
        row++
      ) {
        for (
          let column = Math.ceil((area.left - x) / step);
          x + column * step <= area.right;
          column++
        ) {
          points.push([x + column * step, y + row * step]);
        }
      }
      return points;
    }

    function wheelPoint(scroller, area, routes, { pointer, aim, sweep, open }) {
      if (area.right < area.left || area.bottom < area.top) {
        return null;
      }
      const [screenX, screenY] = screenOrigin();
      const resting = pointer && [pointer[0] - screenX, pointer[1] - screenY];
      const routesAt = ([x, y]) => {
        const hit = deepestAt(x, y);
        return Boolean(hit && routes(hit));
      };
      const [sweepX, sweepY] = sweep;
      const sweepLength = Math.hypot(sweepX, sweepY);
      const keepsRouting = point => {
        if (!routesAt(point)) {
          return false;
        }
        for (
          let along = WHEEL_SWEEP_STEP_PX;
          along <= sweepLength;
          along += WHEEL_SWEEP_STEP_PX
        ) {
          const passing = [
            point[0] + (sweepX / sweepLength) * along,
            point[1] + (sweepY / sweepLength) * along,
          ];
          if (!inArea(area, passing)) {
            return true;
          }
          if (!routesAt(passing)) {
            return false;
          }
        }
        return true;
      };
      const found = (point, still) => {
        const same = Boolean(wheeled && wheeled.deref() === scroller);
        wheeled = new WeakRef(scroller);
        return { point, still, same };
      };
      const rests = resting && inArea(area, resting);
      if (rests && keepsRouting(resting)) {
        return found(pointer, true);
      }
      const [x, y] = wheelAnchor(area, resting, aim);
      const candidates = open ? open.slice() : gridThrough([x, y], area);
      const distance = ([cx, cy]) => Math.hypot(cx - x, cy - y);
      candidates.sort((first, second) => distance(first) - distance(second));
      const clear = candidates.find(keepsRouting);
      if (!clear && rests && routesAt(resting)) {
        return found(pointer, true);
      }
      const routed = clear || candidates.find(routesAt);
      if (!routed) {
        return null;
      }
      const fits = clear ? keepsRouting : routesAt;
      const reach = distance(routed);
      const [low, high] = WHEEL_AIM_DEPTH_PX;
      const depth = low + (high - low) * aim[2];
      const beyond = open
        ? null
        : [depth, depth / 2]
            .map(extra => [
              routed[0] + ((routed[0] - x) / reach) * extra,
              routed[1] + ((routed[1] - y) / reach) * extra,
            ])
            .find(point => reach > 0 && inArea(area, point) && fits(point));
      const [px, py] = beyond || routed;
      return found([screenX + px, screenY + py], false);
    }

    function routedPoint(scroller, area, horizontal, sign, distance, aiming) {
      const { root, scrolls, keepsWheel } = scrolling(horizontal);
      const routes = hit => {
        for (let node = hit; node; node = parentOf(node)) {
          if (node === scroller) {
            return true;
          }
          if (node === root || node === document.documentElement) {
            return scroller === root;
          }
          if (FRAME_NAMES.includes(node.localName)) {
            return false;
          }
          if (scrolls(node) && keepsWheel(node, sign)) {
            return false;
          }
        }
        return scroller === root;
      };
      return wheelPoint(scroller, area, routes, {
        ...aiming,
        sweep: sweepOf(horizontal, sign, distance),
      });
    }

    function keep(scroller) {
      const token = nextScroller++;
      scrollers.set(token, scroller);
      return token;
    }

    function frameIdOf(node) {
      if (!FRAME_NAMES.includes(node.localName)) {
        return null;
      }
      const id = browser.runtime.getFrameId(node);
      return id > 0 ? id : null;
    }

    function pageScrollRoute({
      horizontal,
      sign,
      distance,
      pointer,
      aim,
      within,
      open,
      passed,
    }) {
      if (!document.documentElement) {
        throw new Detached();
      }
      const { root, rootScrolls, scrolls, moves, keepsWheel } = scrolling(horizontal);
      const [screenX, screenY] = screenOrigin();
      const area = within
        ? clip(viewArea(), {
            left: within[0] - screenX,
            top: within[1] - screenY,
            right: within[2] - screenX,
            bottom: within[3] - screenY,
          })
        : viewArea();
      const takers = new Map();
      const takerOf = hit => {
        let last = null;
        for (let node = hit; node; node = parentOf(node)) {
          if (node === root || node === document.documentElement) {
            break;
          }
          const frame = frameIdOf(node);
          if (frame !== null && !passed.includes(frame)) {
            return node;
          }
          if (scrolls(node)) {
            if (keepsWheel(node, sign)) {
              return node;
            }
            last = node;
          }
        }
        return last && !rootScrolls ? last : root;
      };
      const taker = hit => {
        if (!takers.has(hit)) {
          takers.set(hit, takerOf(hit));
        }
        return takers.get(hit);
      };
      const samplePoints = open
        ? open
            .map(([sx, sy]) => [sx - screenX, sy - screenY])
            .filter(point => inArea(area, point))
        : gridThrough([area.left, area.top], area);
      const sampled = samplePoints
        .map(point => [point, deepestAt(point[0], point[1])])
        .filter(([, hit]) => Boolean(hit));
      const shares = new Map();
      for (const [, hit] of sampled) {
        shares.set(taker(hit), (shares.get(taker(hit)) || 0) + 1);
      }
      const isFrame = node => {
        const frame = frameIdOf(node);
        return frame !== null && !passed.includes(frame);
      };
      const canMove = node =>
        isFrame(node) ||
        (node === root ? rootScrolls && moves(root, sign) : moves(node, sign));
      const isPage = node =>
        node === root && rootScrolls && shares.get(root) >= sampled.length * EDGE_SHARE;
      const ranked = [...shares.keys()].sort(
        (first, second) =>
          canMove(second) - canMove(first) ||
          isPage(second) - isPage(first) ||
          shares.get(second) - shares.get(first)
      );
      const resting = pointer && [pointer[0] - screenX, pointer[1] - screenY];
      for (const scroller of ranked) {
        const shown =
          scroller === root ? area : clip(area, scroller.getBoundingClientRect());
        const frame = frameIdOf(scroller);
        if (frame !== null && !passed.includes(frame)) {
          const childOpen = sampled
            .filter(([, hit]) => taker(hit) === scroller)
            .map(([point]) => [screenX + point[0], screenY + point[1]]);
          if (childOpen.length === 0) {
            continue;
          }
          const restHit =
            resting && inArea(shown, resting)
              ? deepestAt(resting[0], resting[1])
              : null;
          const pointerOk = Boolean(restHit && taker(restHit) === scroller);
          return {
            frame,
            within: [
              shown.left + screenX,
              shown.top + screenY,
              shown.right + screenX,
              shown.bottom + screenY,
            ],
            open: childOpen,
            pointerOk,
          };
        }
        const stays = !moves(scroller, sign) || (scroller === root && !rootScrolls);
        if (within && stays) {
          continue;
        }
        const wheel = wheelPoint(scroller, shown, hit => taker(hit) === scroller, {
          pointer,
          aim,
          sweep: sweepOf(horizontal, sign, distance),
          open: open
            ? sampled
                .filter(([, hit]) => taker(hit) === scroller)
                .map(([point]) => point)
            : null,
        });
        if (wheel) {
          return { token: keep(scroller), wheel, document: scroller === root };
        }
      }
      return null;
    }

    function scrollRoute({ target, horizontal, sign, distance, pointer, aim }) {
      const found = element(target);
      const scroller = scrollerOf(found, horizontal, visibleArea);
      if (!scroller) {
        return null;
      }
      const { root } = scrolling(horizontal);
      let area = scrollerArea(scroller, root);
      if (holds(scroller, found)) {
        area = clip(area, found.getBoundingClientRect());
      }
      return {
        token: keep(scroller),
        wheel: routedPoint(scroller, area, horizontal, sign, distance, {
          pointer,
          aim,
        }),
      };
    }

    function ancestorScroller(node, horizontal) {
      const { root, scrolls } = scrolling(horizontal);
      for (let up = parentOf(node); up; up = parentOf(up)) {
        if (up === root || up === document.documentElement) {
          break;
        }
        if (scrolls(up)) {
          return up;
        }
      }
      return root;
    }

    function revealAxis(found, horizontal, aiming) {
      const { root, room, position } = scrolling(horizontal);
      const anchor = viewportFixed(found);
      const moves = scroller =>
        !anchor || scroller === anchor || !holds(scroller, anchor);
      let current = found;
      let scroller = ancestorScroller(current, horizontal);
      let area = scrollerArea(scroller, root);
      while (
        scroller !== root &&
        moves(scroller) &&
        (area.right <= area.left || area.bottom <= area.top)
      ) {
        current = scroller;
        scroller = ancestorScroller(current, horizontal);
        area = scrollerArea(scroller, root);
      }
      if (!moves(scroller)) {
        return null;
      }
      const rect = current.getBoundingClientRect();
      const [low, high] = horizontal
        ? [rect.left, rect.right]
        : [rect.top, rect.bottom];
      const [floor, ceiling] = horizontal
        ? [area.left, area.right]
        : [area.top, area.bottom];
      if (low >= floor && high <= ceiling) {
        return null;
      }
      const delta =
        high - low > ceiling - floor
          ? low - floor
          : (low + high) / 2 - (floor + ceiling) / 2;
      const sign = delta > 0 ? 1 : -1;
      const travel = sign < 0 ? position(scroller) : room(scroller) - position(scroller);
      if (travel < 1 && high > floor && low < ceiling) {
        return null;
      }
      return {
        horizontal,
        sign,
        distance: Math.abs(delta),
        token: keep(scroller),
        wheel: routedPoint(
          scroller,
          area,
          horizontal,
          sign,
          Math.abs(delta),
          aiming,
        ),
      };
    }

    function revealRoute({ target, pointer, aim }) {
      const found = element(target);
      const anchor = viewportFixed(found);
      if (anchor && !visibleArea(anchor)) {
        return { stranded: true };
      }
      const aiming = { pointer, aim };
      return revealAxis(found, false, aiming) || revealAxis(found, true, aiming);
    }

    function choice({ target }) {
      const found = element(target);
      const control =
        found.localName === "label" && found.control ? found.control : found;
      const native =
        control.localName === "input" &&
        (control.type === "checkbox" || control.type === "radio");
      const role = found.getAttribute("role");
      let hidden = null;
      if (native) {
        const style = getComputedStyle(control);
        const rect = control.getBoundingClientRect();
        if (
          style.opacity === "0" ||
          style.pointerEvents === "none" ||
          rect.width < 2 ||
          rect.height < 2
        ) {
          hidden = control.type;
        }
      }
      let checked = null;
      if (native) {
        checked = control.checked;
      } else if (role === "checkbox" || role === "radio" || role === "switch") {
        checked = found.getAttribute("aria-checked") === "true";
      }
      return {
        checkable: native || ["checkbox", "radio", "switch"].includes(role),
        type: native ? control.type : role,
        hidden,
        labelled: found !== control,
        checked,
        focused: deepActive() === control,
      };
    }

    function control({ target }) {
      const found = element(target);
      const name = found.localName;
      const html = found.namespaceURI === "http://www.w3.org/1999/xhtml";
      const result = {
        tag: name,
        type: name === "input" ? found.type : null,
        select: html && name === "select",
        multiple: Boolean(found.multiple),
        focused: holds(found, deepActive()),
        documentFocused: document.hasFocus(),
        value: "value" in found ? String(found.value) : null,
        text: found.isContentEditable ? found.textContent : null,
      };
      if (result.select) {
        result.options = Array.from(found.options, option => ({
          value: option.value,
          label: option.label,
          text: option.text,
          selected: option.selected,
          disabled: option.disabled,
        }));
        result.selectedIndex = found.selectedIndex;
        result.size = found.size;
      }
      return result;
    }

    function shownOption(option) {
      const group = option.parentElement;
      return [option, ...(group && group.localName === "optgroup" ? [group] : [])].every(
        node => !node.hidden && getComputedStyle(node).display !== "none"
      );
    }

    function option({ target, value }) {
      const found = element(target);
      if (found.localName !== "select" || found.namespaceURI !== "http://www.w3.org/1999/xhtml") {
        return { select: false };
      }
      const options = Array.from(found.options);
      const choosable = options.map(
        candidate => !candidate.matches(":disabled") && shownOption(candidate)
      );
      const named = matches =>
        options.findIndex((candidate, at) => choosable[at] && matches(candidate));
      const byValue = named(candidate => candidate.value === value);
      const index =
        byValue >= 0
          ? byValue
          : named(candidate => candidate.label === value || candidate.text === value);
      const listbox = found.multiple || found.size > 1;
      const result = {
        select: true,
        listbox,
        index,
        selectedIndex: found.selectedIndex,
        value: found.value,
      };
      if (listbox && index >= 0) {
        result.box = box(options[index]);
      }
      if (!listbox) {
        result.choices = options.flatMap((candidate, at) =>
          choosable[at] ? [{ index: at, label: candidate.label }] : []
        );
      }
      return result;
    }

    function tabbable(found) {
      if (found.tabIndex < 0 || found.matches(":disabled") || found.inert) {
        return false;
      }
      if (!rendered(found)) {
        return false;
      }
      if (found.localName === "input" && found.type === "hidden") {
        return false;
      }
      const group = radioGroup(found);
      if (group) {
        const checked = group.find(radio => radio.checked);
        return checked ? checked === found : group[0] === found;
      }
      return true;
    }

    function radioGroup(found) {
      if (found.localName !== "input" || found.type !== "radio" || !found.name) {
        return null;
      }
      return Array.from(
        (found.form || document).querySelectorAll(
          `input[type="radio"][name="${CSS.escape(found.name)}"]`
        )
      ).filter(radio => radio.form === found.form);
    }

    function tabOrder() {
      const all = Array.from(document.querySelectorAll("*")).filter(tabbable);
      const positive = all
        .filter(found => found.tabIndex > 0)
        .sort((left, right) => left.tabIndex - right.tabIndex);
      return [...positive, ...all.filter(found => found.tabIndex === 0)];
    }

    function tabDistance({ target }) {
      const control = labelledControl(element(target));
      if (betakeFocus.focused(control)) {
        return { distance: 0, holder: betakePage.run(() => control, null, null).value };
      }
      const order = tabOrder();
      const goal = order.indexOf(control);
      if (goal < 0 || !document.hasFocus()) {
        return null;
      }
      const current = order.indexOf(document.activeElement);
      return current < 0 ? goal + 1 : goal - current;
    }

    async function takeFocus({ target, around }) {
      const found = element(target);
      const { holder, exact, ...blocked } = await betakeFocus.take(found, around);
      if (!found.isConnected) {
        throw new Detached();
      }
      return holder
        ? {
            holder: betakePage.run(() => holder, null, null).value,
            exact: Boolean(exact),
          }
        : blocked;
    }

    function choiceTargets({ target }) {
      const control = labelledControl(element(target));
      if (!enabled(control)) {
        return [];
      }
      const areas = Array.from(control.labels || [])
        .filter(visible)
        .map(label => ({ box: box(label), avoid: pressedInsteadBoxes(label, control) }));
      if (visible(control)) {
        areas.push({ box: box(control), avoid: [] });
      }
      return areas;
    }

    function usable(found) {
      const rect = found.getBoundingClientRect();
      return rect.width >= 4 && rect.height >= 4;
    }

    function checkbox() {
      for (const selector of CHECKBOX_SELECTORS) {
        for (const found of document.querySelectorAll(selector)) {
          if (usable(found) && visible(found)) {
            return { box: box(found), view: viewport() };
          }
        }
      }
      return null;
    }

    function widgets({ pattern }) {
      const matcher = new RegExp(pattern);
      return Array.from(document.querySelectorAll("iframe"))
        .filter(found => matcher.test(found.src) && usable(found))
        .map(found => ({ box: box(found), view: viewport() }));
    }

    const api = {
      viewport,
      actionable,
      focused,
      scale,
      watchPaste,
      pasteSettled,
      frameCovering,
      replaced,
      choiceTargets,
      inputAllowed,
      pageScrollRoute,
      scrollRoute,
      revealRoute,
      scrollerState,
      forgetScroller,
      choice,
      control,
      checkbox,
      widgets,
      option,
      tabDistance,
      takeFocus,
      typable,
      editorFocused: ({ target }) => editor.focused(element(target)),
      editorCleared: ({ target }) => editor.cleared(element(target)),
      typingFocus,
      focusedElement,
      holdsFocus,
      segments,
    };

    async function run(name, args) {
      if (!Object.hasOwn(api, name)) {
        return { thrown: "unknown" };
      }
      try {
        return { value: await api[name](args) };
      } catch (error) {
        if (error instanceof Detached) {
          return { stale: true };
        }
        return { thrown: String((error && error.message) || error) };
      }
    }

    function replaceEditor(target, value, paste) {
      return editor.replace(element(target), value, ({ found, text }) => {
        if (found.localName === "textarea") {
          return paste(null, false);
        }
        const collapseSpaces = getComputedStyle(found).whiteSpaceCollapse === "collapse";
        const paragraphs = editor.paragraphs(
          found,
          collapseSpaces ? text.replaceAll("\t", "    ") : text
        );
        const trailingBreak = text.endsWith("\n");
        const preserve = trailingBreak || /\t|  |^ | $/m.test(text);
        const inlineBreak = trailingBreak && Array.from(found.children).every(child =>
          getComputedStyle(child).display === "inline"
        );
        if (inlineBreak || (preserve && collapseSpaces)) {
          const html = paragraphs ?? editor.preserved(found, text, collapseSpaces);
          return paste(html, Boolean(html));
        }
        return paste(paragraphs, false);
      });
    }

    return { run, replaceEditor };
  })();
}
