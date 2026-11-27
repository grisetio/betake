globalThis.betakeLabInput = (() => {
  const SCROLLER_SCAN_LIMIT = 5000;
  const SCROLLABLE = new Set(["auto", "scroll", "overlay"]);
  const LOCKED = new Set(["hidden", "clip"]);
  const FRAME_NAMES = ["iframe", "frame", "object", "embed"];
  const FIXED_CONTAINMENT = /\b(layout|paint|strict|content)\b/;
  const FIXED_WILL_CHANGE = /\b(transform|perspective|filter|translate|rotate|scale)\b/;
  const WHEEL_SEARCH_STEP_PX = 24;
  const WHEEL_AIM_MARGIN = 0.15;
  const WHEEL_AIM_DEPTH_PX = [6, 40];
  const WHEEL_SWEEP_STEP_PX = 8;
  const POPUP_ATTRIBUTES = ["aria-controls", "aria-owns"];
  const POPUP_ROLES = new Set(["listbox", "tree", "grid", "dialog"]);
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

  const frame = () =>
    new Promise(resolve => window.requestAnimationFrame(() => resolve()));

  function viewportBox() {
    const quirks = document.compatMode === "BackCompat";
    const sized = quirks ? document.body : document.documentElement;
    return sized
      ? [sized.clientWidth, sized.clientHeight]
      : [window.innerWidth, window.innerHeight];
  }

  function viewport() {
    const [clientWidth, clientHeight] = viewportBox();
    return {
      width: window.innerWidth,
      height: window.innerHeight,
      clientWidth,
      clientHeight,
      scrollX: window.scrollX,
      scrollY: window.scrollY,
    };
  }

  function parentOf(node) {
    if (node.assignedSlot) {
      return node.assignedSlot;
    }
    if (node.parentElement) {
      return node.parentElement;
    }
    const parent = node.parentNode;
    return parent && parent.host ? parent.host : null;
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

  function deepActive() {
    let active = document.activeElement;
    while (active && active.shadowRoot && active.shadowRoot.activeElement) {
      active = active.shadowRoot.activeElement;
    }
    return active;
  }

  function holds(outer, inner) {
    for (let node = inner; node; node = parentOf(node)) {
      if (node === outer) {
        return true;
      }
    }
    return false;
  }

  function box(found) {
    const rect = found.getBoundingClientRect();
    return [rect.left, rect.top, rect.width, rect.height];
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

  function rendered(found) {
    return (
      found.getClientRects().length > 0 &&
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

  function typableInput(found) {
    return TEXT_TYPES.has(found.type) || SEGMENTED_TYPES.has(found.type);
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

  function typableKind(found) {
    if (found.isContentEditable || found.localName === "textarea") {
      return "lines";
    }
    if (found.localName !== "input" || !typableInput(found)) {
      return null;
    }
    return LINE_TYPES.has(found.type) ? "line" : found.type;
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
    const boxes = [];
    for (const inner of label.querySelectorAll("*")) {
      if (holds(control, inner) || !pressedInstead(label, control, inner)) {
        continue;
      }
      for (const rect of inner.getClientRects()) {
        boxes.push([rect.left, rect.top, rect.width, rect.height]);
      }
    }
    return boxes;
  }

  function covering(found, point) {
    if (!found.isConnected) {
      throw new Error("detached");
    }
    const [x, y] = point;
    const hit = deepestAt(x, y);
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

  function frameCovering({ point, frame: frameRect }) {
    const [x, y] = point;
    const hit = deepestAt(x, y);
    if (hit === null) {
      return "nothing";
    }
    if (FRAME_NAMES.includes(hit.localName)) {
      const [bx, by, bw, bh] = box(hit);
      const [left, top, frameWidth, frameHeight] = frameRect;
      if (
        bx <= left + 1 &&
        by <= top + 1 &&
        bx + bw >= left + frameWidth - 1 &&
        by + bh >= top + frameHeight - 1
      ) {
        return null;
      }
    }
    return hit.localName;
  }

  async function actionable(found, { states }) {
    if (!found.isConnected) {
      throw new Error("detached");
    }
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
      if (!found.isConnected) {
        throw new Error("detached");
      }
      const again = box(found);
      if (again.some((value, index) => Math.abs(value - measured[index]) > 0.5)) {
        return { ready: false, state: "stable" };
      }
      measured = again;
    }
    return { ready: true, box: measured, view: viewport() };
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

  function visibleArea(node) {
    const rect = node.getBoundingClientRect();
    const width = Math.min(rect.right, window.innerWidth) - Math.max(rect.left, 0);
    const height = Math.min(rect.bottom, window.innerHeight) - Math.max(rect.top, 0);
    return width > 0 && height > 0 ? width * height : 0;
  }

  function reveal(found) {
    if (!found.isConnected) {
      throw new Error("detached");
    }
    const anchor = viewportFixed(found);
    if (anchor && !visibleArea(anchor)) {
      return { stranded: true };
    }
    const rect = found.getBoundingClientRect();
    const [width, height] = viewportBox();
    const inside =
      rect.left >= 0 &&
      rect.top >= 0 &&
      rect.right <= width &&
      rect.bottom <= height;
    if (!inside) {
      found.scrollIntoView({
        block: "center",
        inline: "center",
        behavior: "instant",
      });
    }
    return { stranded: false };
  }

  function revealFrame(frameIndex) {
    const holder = betakePage
      .frameElements()
      .find(element => betakePage.frameIdOf(element) === frameIndex);
    if (!holder) {
      return false;
    }
    holder.scrollIntoView({
      block: "center",
      inline: "center",
      behavior: "instant",
    });
    return true;
  }

  function choice(found) {
    if (!found.isConnected) {
      throw new Error("detached");
    }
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

  function labelledControl(found) {
    return found.localName === "label" && found.control ? found.control : found;
  }

  function choiceTargets(found) {
    if (!found.isConnected) {
      throw new Error("detached");
    }
    const control = labelledControl(found);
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

  function control(found) {
    if (!found.isConnected) {
      throw new Error("detached");
    }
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

  function typable(found) {
    if (!found.isConnected) {
      throw new Error("detached");
    }
    return typableKind(found);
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
    const active = deepActive();
    return active instanceof Element ? active : null;
  }

  function typingFocus({ target, point, standIn }) {
    const found = target instanceof Element ? target : null;
    const connected = Boolean(found && found.isConnected);
    const active = deepActive();
    if (connected && document.hasFocus() && holds(found, active)) {
      return { focused: true };
    }
    const missed = { focused: false, detached: !connected };
    if (
      standIn === null ||
      !document.hasFocus() ||
      !active ||
      !editable(active) ||
      typableKind(active) !== standIn.kind
    ) {
      return missed;
    }
    if (standIn.before instanceof Element && standIn.before === active) {
      return { ...missed, kept: true };
    }
    const hit = deepestAt(point[0], point[1]);
    const popup = comboboxPopup(found);
    if ((hit && holds(active, hit)) || (popup && holds(popup, active))) {
      return { focused: true, replacement: active };
    }
    return missed;
  }

  function partOrder(locales, options) {
    return new Intl.DateTimeFormat(locales, options)
      .formatToParts(Date.now())
      .map(part => part.type);
  }

  function inheritedLocale(found) {
    let current = found;
    while (current) {
      if (current.lang) {
        try {
          const canonical = Intl.getCanonicalLocales(
            String(current.lang).trim().replace(/_/g, "-")
          );
          if (canonical.length) {
            return canonical[0];
          }
        } catch {
          return undefined;
        }
      }
      if (current.parentElement) {
        current = current.parentElement;
      } else {
        const root = current.getRootNode ? current.getRootNode() : null;
        current = root && root.host ? root.host : null;
      }
    }
    return undefined;
  }

  function segments(found) {
    if (!found.isConnected) {
      throw new Error("detached");
    }
    if (found.localName !== "input" || !SEGMENTED_TYPES.has(found.type)) {
      return null;
    }
    const locales = inheritedLocale(found);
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

  function shownOption(option) {
    const group = option.parentElement;
    return [option, ...(group && group.localName === "optgroup" ? [group] : [])].every(
      node => !node.hidden && getComputedStyle(node).display !== "none"
    );
  }

  function option(found, { value }) {
    if (!found.isConnected) {
      throw new Error("detached");
    }
    if (
      found.localName !== "select" ||
      found.namespaceURI !== "http://www.w3.org/1999/xhtml"
    ) {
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
    return result;
  }

  function selectOption(found, { index }) {
    if (!found.isConnected) {
      throw new Error("detached");
    }
    if (
      found.localName !== "select" ||
      found.namespaceURI !== "http://www.w3.org/1999/xhtml"
    ) {
      return false;
    }
    if (index < 0 || index >= found.options.length) {
      return false;
    }
    found.focus();
    found.selectedIndex = index;
    found.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    found.dispatchEvent(new Event("change", { bubbles: true }));
    return found.selectedIndex === index;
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

  function tabOrder() {
    const all = Array.from(document.querySelectorAll("*")).filter(tabbable);
    const positive = all
      .filter(found => found.tabIndex > 0)
      .sort((left, right) => left.tabIndex - right.tabIndex);
    return [...positive, ...all.filter(found => found.tabIndex === 0)];
  }

  function tabDistance(found) {
    if (!found.isConnected) {
      throw new Error("detached");
    }
    const control = labelledControl(found);
    const group = radioGroup(control);
    const active = document.activeElement;
    if (active === control || (group && group.includes(active))) {
      return 0;
    }
    const order = tabOrder();
    const goal = group
      ? order.findIndex(item => group.includes(item))
      : order.indexOf(control);
    if (goal < 0) {
      return null;
    }
    const current = order.indexOf(active);
    return current < 0 ? goal + 1 : goal - current;
  }

  function radioSteps(found) {
    if (!found.isConnected) {
      throw new Error("detached");
    }
    const control = labelledControl(found);
    const group = radioGroup(control);
    if (!group) {
      return 0;
    }
    const reachable = group.filter(
      radio => radio === control || (!radio.disabled && rendered(radio))
    );
    const from = reachable.indexOf(document.activeElement);
    return from < 0 ? null : reachable.indexOf(control) - from;
  }

  function focused() {
    return document.hasFocus();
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
    return { root, room, position, rootScrolls, scrolls };
  }

  function scrollState(scroller, horizontal) {
    if (!scroller || !scroller.isConnected) {
      throw new Error("the scroller is gone");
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

  function pageScrollState({ horizontal }) {
    return scrollState(document.scrollingElement || document.documentElement, horizontal);
  }

  function scrollerState({ token, horizontal }) {
    return scrollState(scrollers.get(token), horizontal);
  }

  function forgetScroller({ token }) {
    scrollers.delete(token);
    return true;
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

  function wheelPoint(scroller, area, routes, { pointer, aim, sweep }) {
    if (area.right < area.left || area.bottom < area.top) {
      return null;
    }
    const resting = pointer;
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
    const step = WHEEL_SEARCH_STEP_PX;
    const candidates = [];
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
        candidates.push([x + column * step, y + row * step]);
      }
    }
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
    const beyond = [depth, depth / 2]
      .map(extra => [
        routed[0] + ((routed[0] - x) / reach) * extra,
        routed[1] + ((routed[1] - y) / reach) * extra,
      ])
      .find(point => reach > 0 && inArea(area, point) && fits(point));
    const [px, py] = beyond || routed;
    return found([px, py], false);
  }

  function routedPoint(scroller, area, horizontal, sign, distance, aiming) {
    const { root, room, position, scrolls } = scrolling(horizontal);
    const canMove = node =>
      sign < 0 ? position(node) > 0 : position(node) < room(node) - 0.5;
    const routes = hit => {
      for (let node = hit; node; node = parentOf(node)) {
        if (node === scroller) {
          return true;
        }
        if (node === root || node === document.documentElement) {
          return false;
        }
        if (FRAME_NAMES.includes(node.localName)) {
          return false;
        }
        if (scrolls(node) && canMove(node)) {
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

  function pageScrollPoint({ horizontal, sign, distance, pointer, aim }) {
    const documentScroller = document.scrollingElement || document.documentElement;
    if (!documentScroller) {
      return null;
    }
    const toInner = found => {
      for (let node = found; node; node = parentOf(node)) {
        if (node === documentScroller) {
          return false;
        }
        if (FRAME_NAMES.includes(node.localName)) {
          return true;
        }
        const style = getComputedStyle(node);
        if (
          horizontal &&
          SCROLLABLE.has(style.overflowX) &&
          node.scrollWidth > node.clientWidth
        ) {
          return true;
        }
        if (
          !horizontal &&
          SCROLLABLE.has(style.overflowY) &&
          node.scrollHeight > node.clientHeight
        ) {
          return true;
        }
      }
      return true;
    };
    const routes = found => !toInner(found);
    return wheelPoint(documentScroller, viewArea(), routes, {
      pointer,
      aim,
      sweep: sweepOf(horizontal, sign, distance),
    });
  }

  function scrollerOf(found, horizontal) {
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
    const half = visibleArea(found) / 2;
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
      const shown = visibleArea(node);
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

  function scrollRoute(found, { horizontal, sign, distance, pointer, aim }) {
    if (!found.isConnected) {
      throw new Error("detached");
    }
    const scroller = scrollerOf(found, horizontal);
    if (!scroller) {
      return null;
    }
    const { root } = scrolling(horizontal);
    let area = scrollerArea(scroller, root);
    if (holds(scroller, found)) {
      area = clip(area, found.getBoundingClientRect());
    }
    const token = nextScroller++;
    scrollers.set(token, scroller);
    return {
      token,
      wheel: routedPoint(scroller, area, horizontal, sign, distance, {
        pointer,
        aim,
      }),
    };
  }

  return {
    viewport,
    actionable,
    covering,
    frameCovering,
    reveal,
    revealFrame,
    choice,
    choiceTargets,
    control,
    typable,
    focusedElement,
    typingFocus,
    segments,
    option,
    selectOption,
    tabDistance,
    radioSteps,
    focused,
    pageScrollPoint,
    pageScrollState,
    scrollRoute,
    scrollerState,
    forgetScroller,
  };
})();
