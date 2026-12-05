"use strict";

function handoffInput({ surface, stage, keys, controls, notice, send, area, shown, toPage, toFrame }) {
  const buttonNames = ["left", "middle", "right"];
  const wheelLinePixels = 16;
  const longPressMs = 500;
  const tapSlopPx = 10;
  const doubleTapMs = 300;
  const doubleTapSlopPx = 24;
  const touchMouseMs = 1000;
  const flingWindowMs = 100;
  const flingMinimum = 0.05;
  const flingStop = 0.02;
  const flingFriction = 0.95;
  const flingFrameMs = 1000 / 60;
  const flingLimitMs = 3000;
  const maxScale = 4;
  const textLinePx = 28;
  const fieldMarginPx = 12;
  const maxTypedChars = 2048;
  const maxPastedChars = 32768;
  const unpastedControls = /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]+/g;
  const loneSurrogate = /[\ud800-\udfff]/u;
  const noticeMs = 6000;
  const pasteMisses = {
    too_long: `Not pasted: a paste can hold at most ${maxPastedChars.toLocaleString("en-US")} characters.`,
    characters: "Not pasted: the copied text holds characters a page cannot take.",
    empty: "Not pasted: only text can be pasted here.",
    not_sent: "Not pasted: the view is not connected to the tab.",
    not_taken: "The paste did not reach the page. Click or tap the field, then paste again.",
  };
  const maxFilledChars = 1024;
  const areaSettleMs = 250;
  const rippleLimitMs = 1000;
  const touchFirst = matchMedia("(pointer: coarse)");
  const historyReach = 4;
  const appleKeys = /Mac|iPhone|iPad|iPod/.test(navigator.platform);
  const strokes = {
    deleteContentBackward: "Backspace",
    deleteWordBackward: "Backspace",
    deleteSoftLineBackward: "Backspace",
    deleteHardLineBackward: "Backspace",
    deleteContentForward: "Delete",
    deleteWordForward: "Delete",
    deleteSoftLineForward: "Delete",
    deleteHardLineForward: "Delete",
    insertLineBreak: "Enter",
    insertParagraph: "Enter",
  };
  const loginSlots = {
    username: "username",
    "current-password": "password",
    "new-password": "password",
    "one-time-code": "code",
  };
  const partners = { username: "password", password: "username" };
  const login = keys.form;
  const pair = login ? [login.elements.namedItem("username"), login.elements.namedItem("password")] : [];
  const heldKeys = new Set();
  const heldButtons = new Set();
  const touches = new Map();
  let namedKeys = new Set();
  let pathPoints = 1;
  let mouseAt = null;
  let view = { scale: 1, x: 0, y: 0 };
  let fitted = true;
  let chose = false;
  let size = { width: 0, height: 0 };
  let gesture = null;
  let lastTap = null;
  let touchReleased = -Infinity;
  let touchDown = false;
  let fieldReleased = -Infinity;
  let fling = null;
  let rightArmed = false;
  let field = null;
  let fieldMove = "stay";
  let composed = null;
  let reportedArea = null;
  let focusAsked = false;
  let areaTimer = 0;
  let historyAt = 0;
  let historyMiddle = 0;
  let historyOwed = 0;
  let historyArmed = false;
  let historyReleased = false;
  let historyFailed = false;
  let historyWatcher = null;
  let noticeTimer = 0;
  let pasteChord = false;

  function tell(text) {
    notice.textContent = text;
    notice.hidden = false;
    clearTimeout(noticeTimer);
    noticeTimer = setTimeout(() => {
      notice.hidden = true;
      notice.textContent = "";
    }, noticeMs);
  }

  function pasteMissed(reason) {
    tell(pasteMisses[reason] || pasteMisses.not_taken);
  }
  let edited = false;
  let filled = {};
  let fillTimer = 0;

  function box() {
    return surface.getBoundingClientRect();
  }

  function visible() {
    const rect = box();
    const viewport = window.visualViewport;
    const top = viewport ? Math.max(rect.top, viewport.offsetTop) : rect.top;
    const bottom = viewport
      ? Math.min(rect.bottom, viewport.offsetTop + viewport.height)
      : rect.bottom;
    return { top: top - rect.top, height: Math.max(bottom - top, 1), width: rect.width };
  }

  function fitScale() {
    const rect = box();
    if (size.width === 0 || size.height === 0) {
      return 1;
    }
    const across = rect.width / size.width;
    return touchFirst.matches ? across : Math.min(across, rect.height / size.height);
  }

  function clampView() {
    const rect = box();
    const low = fitScale();
    view.scale = Math.min(Math.max(view.scale, low), Math.max(low, maxScale));
    const width = size.width * view.scale;
    const height = size.height * view.scale;
    if (width <= rect.width) {
      view.x = (rect.width - width) / 2;
    } else {
      view.x = Math.min(0, Math.max(rect.width - width, view.x));
    }
    const area = visible();
    const reach = Math.min(rect.height, area.top + area.height);
    if (height <= reach && !touchFirst.matches) {
      view.y = (rect.height - height) / 2;
    } else if (height <= reach) {
      view.y = 0;
    } else {
      view.y = Math.min(0, Math.max(reach - height, view.y));
    }
  }

  function apply() {
    stage.style.width = `${size.width}px`;
    stage.style.height = `${size.height}px`;
    stage.style.transform = `translate(${view.x}px, ${view.y}px) scale(${view.scale})`;
    place();
  }

  function fieldBox() {
    if (field === null || !field.editable || field.rect === null || size.width === 0) {
      return null;
    }
    const rect = box();
    const target = frameRect(field.rect);
    const left = Math.max(view.x + target.x * view.scale, 0);
    const top = Math.max(view.y + target.y * view.scale, 0);
    const right = Math.min(view.x + (target.x + target.width) * view.scale, rect.width);
    const bottom = Math.min(view.y + (target.y + target.height) * view.scale, rect.height);
    if (right - left < 1 || bottom - top < 1) {
      return null;
    }
    return { left, top, width: right - left, height: bottom - top };
  }

  function place() {
    const at = fieldBox();
    for (const input of [keys, ...pair]) {
      const over = at !== null && !input.disabled;
      input.classList.toggle("over", over);
      for (const side of ["left", "top", "width", "height"]) {
        if (over) {
          input.style[side] = `${at[side]}px`;
        } else {
          input.style.removeProperty(side);
        }
      }
    }
  }

  function onField(event) {
    return event.target === keys || pair.includes(event.target);
  }

  function fieldTouched() {
    return (gesture !== null && gesture.onField) || performance.now() - fieldReleased < touchMouseMs;
  }

  function fit() {
    fitted = true;
    view = { scale: fitScale(), x: 0, y: 0 };
    clampView();
    apply();
  }

  function refit() {
    const now = shown();
    if (now.width !== size.width || now.height !== size.height) {
      size = { width: now.width, height: now.height };
      fit();
    }
    place();
  }

  function relayout() {
    if (fitted) {
      fit();
    } else {
      clampView();
      apply();
    }
  }

  function framePoint(clientX, clientY) {
    const rect = box();
    return {
      x: (clientX - rect.left - view.x) / view.scale,
      y: (clientY - rect.top - view.y) / view.scale,
    };
  }

  function pagePoint(event) {
    if (size.width === 0 || size.height === 0) {
      return null;
    }
    const point = framePoint(event.clientX, event.clientY);
    return toPage(
      Math.min(Math.max(point.x, 0), size.width),
      Math.min(Math.max(point.y, 0), size.height),
    );
  }

  function pageDelta(clientDx, clientDy) {
    const origin = toPage(0, 0);
    const moved = toPage(clientDx / view.scale, clientDy / view.scale);
    return { dx: moved.x - origin.x, dy: moved.y - origin.y };
  }

  function pageHeight() {
    return toPage(0, size.height).y - toPage(0, 0).y;
  }

  function pathOf(event) {
    const samples = event.getCoalescedEvents ? event.getCoalescedEvents() : [];
    const points = [];
    for (const sample of samples.length ? samples : [event]) {
      const point = pagePoint(sample);
      if (point !== null) {
        points.push({ ...point, t: sample.timeStamp });
      }
    }
    for (let start = 0; start < points.length; start += pathPoints) {
      send({ type: "moves", points: points.slice(start, start + pathPoints) });
    }
  }

  function pressPoint(event) {
    const rounded =
      mouseAt !== null &&
      Math.abs(mouseAt.clientX - event.clientX) < 1 &&
      Math.abs(mouseAt.clientY - event.clientY) < 1;
    return pagePoint(rounded ? mouseAt : event);
  }

  function press(kind, event) {
    const point = pressPoint(event);
    const button = buttonNames[event.button];
    if (point === null || button === undefined) {
      return;
    }
    if (kind === "down") {
      heldButtons.add(button);
    } else if (!heldButtons.delete(button)) {
      return;
    }
    event.preventDefault();
    send({
      type: kind,
      ...point,
      button,
      clicks: Math.min(Math.max(event.detail, 1), 3),
    });
  }

  surface.addEventListener("pointermove", (event) => {
    if (event.pointerType !== "touch") {
      mouseAt = { clientX: event.clientX, clientY: event.clientY };
      pathOf(event);
    }
  });
  window.addEventListener(
    "pointerdown",
    (event) => {
      touchDown = event.pointerType === "touch";
    },
    true,
  );
  function fromTouch() {
    return touchDown && performance.now() - touchReleased < touchMouseMs;
  }

  surface.addEventListener("mousedown", (event) => {
    if (fromTouch()) {
      if (!onField(event)) {
        event.preventDefault();
      }
      return;
    }
    focusKeys();
    fieldMove = "press";
    press("down", event);
  });
  window.addEventListener("mouseup", (event) => {
    if (!fromTouch()) {
      press("up", event);
    }
  });
  surface.addEventListener("contextmenu", (event) => {
    if (gesture === null || !gesture.onField) {
      event.preventDefault();
    }
  });
  surface.addEventListener(
    "wheel",
    (event) => {
      const point = pagePoint(event);
      if (point === null) {
        return;
      }
      event.preventDefault();
      fieldMove = "stay";
      const unit =
        event.deltaMode === 1 ? wheelLinePixels : event.deltaMode === 2 ? pageHeight() : 1;
      send({ type: "wheel", ...point, dx: event.deltaX * unit, dy: event.deltaY * unit });
    },
    { passive: false },
  );

  function distance(a, b) {
    return Math.hypot(a.x - b.x, a.y - b.y);
  }

  function pinchOf() {
    const [a, b] = [...touches.values()];
    return { mid: { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 }, span: Math.max(distance(a, b), 1) };
  }

  function stopFling() {
    if (fling !== null) {
      cancelAnimationFrame(fling.frame);
      send({ type: "pan", phase: "end", ...fling.anchor, dx: 0, dy: 0 });
      fling = null;
    }
  }

  function startFling(anchor, samples, now) {
    const first = samples.findIndex((sample) => now - sample.t <= flingWindowMs);
    const recent = first > 0 ? samples.slice(first) : [];
    const span = recent.length ? now - samples[first - 1].t : 0;
    let vx = span > 0 ? recent.reduce((sum, sample) => sum + sample.dx, 0) / span : 0;
    let vy = span > 0 ? recent.reduce((sum, sample) => sum + sample.dy, 0) / span : 0;
    if (Math.hypot(vx, vy) < flingMinimum) {
      send({ type: "pan", phase: "end", ...anchor, dx: 0, dy: 0 });
      return;
    }
    const began = performance.now();
    let last = began;
    const step = (time) => {
      const elapsed = Math.max(time - last, 0);
      last = time;
      const decay = Math.pow(flingFriction, elapsed / flingFrameMs);
      vx *= decay;
      vy *= decay;
      if (Math.hypot(vx, vy) < flingStop || time - began > flingLimitMs) {
        stopFling();
        return;
      }
      send({ type: "pan", phase: "update", ...anchor, dx: vx * elapsed, dy: vy * elapsed });
      fling.frame = requestAnimationFrame(step);
    };
    fling = { anchor, frame: requestAnimationFrame(step) };
  }

  function endOneFinger(lifted, event) {
    if (gesture === null) {
      return;
    }
    clearTimeout(gesture.timer);
    if (gesture.kind === "pending" && lifted) {
      tap(gesture.start, event.timeStamp);
      if (gesture.onField) {
        focusKeys();
      }
    } else if (gesture.kind === "pan") {
      if (lifted) {
        startFling(gesture.anchor, gesture.samples, event.timeStamp);
      } else {
        send({ type: "pan", phase: "end", ...gesture.anchor, dx: 0, dy: 0 });
      }
    } else if (gesture.kind === "drag" && heldButtons.delete("left")) {
      const point = pagePoint(gesture.last);
      if (point !== null) {
        send({ type: "up", ...point, button: "left", clicks: 1 });
      }
    }
  }

  function doublesLastTap(start, time) {
    return (
      lastTap !== null &&
      lastTap.button === "left" &&
      !rightArmed &&
      time - lastTap.time <= doubleTapMs &&
      distance(lastTap.client, start) <= doubleTapSlopPx
    );
  }

  function aim(start, time) {
    if (doublesLastTap(start, time)) {
      return;
    }
    const point = pagePoint({ clientX: start.x, clientY: start.y });
    if (point !== null) {
      send({ type: "aim", ...point });
    }
  }

  function ripple(at) {
    const rect = box();
    const mark = document.createElement("span");
    mark.className = "tap-ripple";
    mark.setAttribute("aria-hidden", "true");
    mark.style.left = `${at.x - rect.left}px`;
    mark.style.top = `${at.y - rect.top}px`;
    mark.addEventListener("animationend", () => mark.remove());
    setTimeout(() => mark.remove(), rippleLimitMs);
    surface.append(mark);
  }

  function tap(start, time) {
    const point = pagePoint({ clientX: start.x, clientY: start.y });
    if (point === null) {
      return;
    }
    ripple(start);
    fieldMove = "press";
    if (doublesLastTap(start, time)) {
      send({ type: "tap", ...lastTap.point, button: "left", clicks: 2 });
      lastTap = null;
      return;
    }
    const button = rightArmed ? "right" : "left";
    send({ type: "tap", ...point, button, clicks: 1 });
    lastTap = { point, client: start, time, button };
    armRight(false);
  }

  function startDrag() {
    const point = pagePoint({ clientX: gesture.start.x, clientY: gesture.start.y });
    if (point === null) {
      return false;
    }
    gesture.kind = "drag";
    fieldMove = "press";
    gesture.last = { clientX: gesture.start.x, clientY: gesture.start.y };
    heldButtons.add("left");
    send({ type: "down", ...point, button: "left", clicks: 1 });
    return true;
  }

  function longPress() {
    if (gesture === null || gesture.kind !== "pending") {
      return;
    }
    if (gesture.onField) {
      gesture.kind = "hold";
      return;
    }
    if (!startDrag()) {
      return;
    }
    if (navigator.vibrate) {
      navigator.vibrate(10);
    }
  }

  surface.addEventListener("pointerdown", (event) => {
    if (event.pointerType !== "touch") {
      return;
    }
    if (!onField(event)) {
      event.preventDefault();
      surface.setPointerCapture(event.pointerId);
    }
    stopFling();
    touches.set(event.pointerId, { x: event.clientX, y: event.clientY });
    if (touches.size === 1) {
      gesture = {
        kind: "pending",
        id: event.pointerId,
        onField: onField(event),
        start: { x: event.clientX, y: event.clientY },
        timer: setTimeout(longPress, longPressMs),
      };
      aim(gesture.start, event.timeStamp);
    } else if (touches.size === 2) {
      endOneFinger(false, event);
      const pinch = pinchOf();
      gesture = { kind: "pinch", ...pinch, view: { ...view } };
      fieldMove = "stay";
    }
  });

  surface.addEventListener("pointermove", (event) => {
    const touch = touches.get(event.pointerId);
    if (event.pointerType !== "touch" || touch === undefined || gesture === null) {
      return;
    }
    const previous = { ...touch };
    touch.x = event.clientX;
    touch.y = event.clientY;
    if (gesture.kind === "pinch") {
      if (touches.size < 2) {
        return;
      }
      const { mid, span } = pinchOf();
      const scale = Math.min(Math.max(gesture.view.scale * (span / gesture.span), fitScale()), maxScale);
      const rect = box();
      const anchorX = (gesture.mid.x - rect.left - gesture.view.x) / gesture.view.scale;
      const anchorY = (gesture.mid.y - rect.top - gesture.view.y) / gesture.view.scale;
      view = { scale, x: mid.x - rect.left - anchorX * scale, y: mid.y - rect.top - anchorY * scale };
      fitted = false;
      chose = true;
      clampView();
      apply();
      return;
    }
    if (event.pointerId !== gesture.id) {
      return;
    }
    let from = previous;
    if (gesture.kind === "pending") {
      if (distance(gesture.start, touch) <= tapSlopPx) {
        return;
      }
      clearTimeout(gesture.timer);
      const anchor = pagePoint({ clientX: gesture.start.x, clientY: gesture.start.y });
      if (anchor === null) {
        gesture = null;
        return;
      }
      from = gesture.start;
      gesture = {
        kind: "pan",
        id: event.pointerId,
        anchor,
        samples: [{ dx: 0, dy: 0, t: event.timeStamp }],
      };
      fieldMove = "stay";
      send({ type: "pan", phase: "begin", ...anchor, dx: 0, dy: 0 });
    } else if (gesture.kind === "hold") {
      if (distance(gesture.start, touch) <= tapSlopPx) {
        return;
      }
      if (!startDrag()) {
        gesture = null;
        return;
      }
    }
    if (gesture.kind === "pan") {
      const { dx, dy } = pageDelta(from.x - touch.x, from.y - touch.y);
      gesture.samples.push({ dx, dy, t: event.timeStamp });
      if (gesture.samples.length > 64) {
        gesture.samples.shift();
      }
      send({ type: "pan", phase: "update", ...gesture.anchor, dx, dy });
    } else if (gesture.kind === "drag") {
      gesture.last = event;
      pathOf(event);
    }
  });

  for (const name of ["pointerup", "pointercancel"]) {
    surface.addEventListener(name, (event) => {
      if (event.pointerType === "touch") {
        touchReleased = performance.now();
      }
      if (event.pointerType !== "touch" || !touches.delete(event.pointerId)) {
        return;
      }
      if (gesture !== null && gesture.kind !== "pinch" && event.pointerId === gesture.id) {
        if (gesture.onField) {
          fieldReleased = performance.now();
        }
        if (gesture.kind === "drag") {
          gesture.last = event;
        }
        endOneFinger(name === "pointerup", event);
        gesture = null;
      } else if (gesture !== null && gesture.kind === "pinch" && touches.size === 0) {
        gesture = null;
      }
    });
  }

  function forwardable(key) {
    return namedKeys.has(key) || (key.length === 1 && key >= " " && key <= "~");
  }

  function typedText(text) {
    return text.replace(/[\u0000-\u001f\u007f]+/g, " ");
  }

  function zoomAsked() {
    return fieldMove === "zoom" || fieldMove === "press";
  }

  function typed(message) {
    if (!zoomAsked()) {
      fieldMove = "caret";
    }
    return send(message);
  }

  function stroke(key, count = 1) {
    if (count > 0) {
      typed({ type: "key", key, count });
    }
  }

  function typeText(text) {
    const lines = text.split(/\r\n|\r|\n/);
    lines.forEach((line, index) => {
      if (index) {
        stroke("Enter");
      }
      const clean = typedText(line);
      for (let start = 0; start < clean.length; start += maxTypedChars) {
        typed({ type: "text", text: clean.slice(start, start + maxTypedChars) });
      }
    });
  }

  function paste(text) {
    const chord = pasteChord;
    pasteChord = false;
    const pasted = (text || "").replace(unpastedControls, " ");
    if (!pasted) {
      pasteMissed("empty");
    } else if (loneSurrogate.test(pasted)) {
      pasteMissed("characters");
    } else if ([...pasted].length > maxPastedChars) {
      pasteMissed("too_long");
    } else if (!typed({ type: "paste", text: pasted, chord })) {
      pasteMissed("not_sent");
    }
  }

  function slotOf(input) {
    if (input !== keys) {
      return input.name;
    }
    return Object.hasOwn(loginSlots, keys.autocomplete) ? loginSlots[keys.autocomplete] : null;
  }

  function sendFill() {
    fillTimer = 0;
    send({ type: "fill", ...filled });
    filled = {};
  }

  function takeFill(input) {
    const slot = slotOf(input);
    if (slot !== null && input.value && input.value.length <= maxFilledChars) {
      filled[slot] = input.value;
      if (!fillTimer) {
        fillTimer = setTimeout(sendFill, 0);
      }
    }
    input.value = "";
  }

  function retype(from, to) {
    let same = 0;
    while (same < from.length && same < to.length && from[same] === to[same]) {
      same += 1;
    }
    stroke("Backspace", from.length - same);
    if (to.length > same) {
      typeText(to.slice(same));
    }
  }

  function replacedLength(event) {
    const [range] = event.getTargetRanges ? event.getTargetRanges() : [];
    if (range && range.startContainer === range.endContainer) {
      return range.endOffset - range.startOffset;
    }
    return Math.max((keys.selectionEnd || 0) - (keys.selectionStart || 0), 0);
  }

  function browserHistoryKey(event) {
    if (event.key === "BrowserBack" || event.key === "BrowserForward") {
      return true;
    }
    if (event.shiftKey || event.ctrlKey) {
      return false;
    }
    if (appleKeys) {
      return event.metaKey && !event.altKey && (event.key === "[" || event.key === "]");
    }
    return event.altKey && !event.metaKey && (event.key === "ArrowLeft" || event.key === "ArrowRight");
  }

  keys.addEventListener("keydown", (event) => {
    if (
      browserHistoryKey(event) ||
      event.isComposing ||
      event.keyCode === 229 ||
      event.key === "Process" ||
      event.key === "Dead" ||
      event.key === "Unidentified"
    ) {
      return;
    }
    pasteChord = (event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "v";
    if (pasteChord) {
      return;
    }
    event.preventDefault();
    if (forwardable(event.key)) {
      heldKeys.add(event.key);
      typed({ type: "keydown", key: event.key });
    } else if (event.key.length === 1 && !event.metaKey && !event.ctrlKey) {
      typed({ type: "text", text: event.key });
    }
  });

  keys.addEventListener("keyup", (event) => {
    pasteChord = false;
    if (heldKeys.delete(event.key)) {
      event.preventDefault();
      typed({ type: "keyup", key: event.key });
    }
  });

  keys.addEventListener("beforeinput", (event) => {
    const type = event.inputType;
    if (type === "insertCompositionText") {
      if (composed !== null) {
        retype(composed, event.data || "");
        composed = event.data || "";
      }
      return;
    }
    event.preventDefault();
    if (type === "insertText" || type === "insertReplacementText") {
      const text =
        event.data ?? (event.dataTransfer ? event.dataTransfer.getData("text/plain") : "");
      stroke("Backspace", replacedLength(event));
      typeText(text || "");
    } else if (Object.hasOwn(strokes, type)) {
      stroke(strokes[type], Math.max(replacedLength(event), 1));
    } else if (type === "insertFromPaste") {
      paste(event.dataTransfer ? event.dataTransfer.getData("text/plain") : event.data);
    }
  });

  keys.addEventListener("beforeinput", (event) => {
    edited = !event.defaultPrevented;
  });

  keys.addEventListener("compositionstart", () => {
    composed = touchFirst.matches ? "" : null;
  });

  keys.addEventListener("compositionend", (event) => {
    const data = event.data || "";
    if (composed !== null) {
      retype(composed, data);
    } else if (data) {
      typed({ type: "text", text: typedText(data) });
    }
    composed = null;
    edited = false;
    keys.value = "";
  });

  keys.addEventListener("paste", (event) => {
    event.preventDefault();
    paste(event.clipboardData.getData("text/plain"));
  });

  keys.addEventListener("input", (event) => {
    if (!event.isComposing && (!edited || keys.matches(":-webkit-autofill"))) {
      takeFill(keys);
    }
    edited = false;
    if (!event.isComposing) {
      keys.value = "";
    }
  });

  for (const input of pair) {
    input.addEventListener("input", () => takeFill(input));
    input.addEventListener("focus", focusKeys);
  }
  if (login) {
    login.addEventListener("submit", (event) => event.preventDefault());
  }

  window.addEventListener("blur", () => {
    pasteChord = false;
    for (const key of heldKeys) {
      send({ type: "keyup", key });
    }
    heldKeys.clear();
  });

  function focusKeys() {
    focusAsked = true;
    keys.focus({ preventScroll: true });
    focusAsked = false;
  }

  function keyboardOpen() {
    return document.activeElement === keys;
  }

  function showKeyboardState() {
    controls.keyboard.setAttribute("aria-pressed", String(keyboardOpen()));
    controls.keyboard.classList.toggle(
      "wanted",
      field !== null && field.editable && !keyboardOpen(),
    );
  }

  function armRight(armed) {
    rightArmed = armed;
    controls.right.setAttribute("aria-pressed", String(armed));
  }

  function frameRect(rect) {
    const start = toFrame(rect.x, rect.y);
    const end = toFrame(rect.x + rect.width, rect.y + rect.height);
    return { x: start.x, y: start.y, width: end.x - start.x, height: end.y - start.y };
  }

  function zoomToField(follow) {
    if (field === null || !field.editable || field.rect === null || !touchFirst.matches) {
      return;
    }
    const area = visible();
    const target = frameRect(field.rect);
    const caret = field.caret === null ? null : frameRect(field.caret);
    const line = caret !== null && caret.height > 0 ? caret.height : Math.min(target.height, 40);
    if (!follow) {
      chose = false;
      view.scale = Math.min(Math.max(textLinePx / Math.max(line, 1), fitScale()), maxScale);
      const across = target.width * view.scale + 2 * fieldMarginPx;
      view.x = across <= area.width
        ? (area.width - target.width * view.scale) / 2 - target.x * view.scale
        : fieldMarginPx - target.x * view.scale;
      view.y = target.height * view.scale + 2 * fieldMarginPx <= area.height
        ? area.top + fieldMarginPx - target.y * view.scale
        : area.top + area.height / 2 - (caret || target).y * view.scale;
    }
    if (caret !== null) {
      const left = view.x + caret.x * view.scale;
      const top = view.y + caret.y * view.scale;
      const bottom = top + Math.max(caret.height, 1) * view.scale;
      if (left < fieldMarginPx) {
        view.x += fieldMarginPx - left;
      } else if (left > area.width - fieldMarginPx) {
        view.x -= left - (area.width - fieldMarginPx);
      }
      if (top < area.top + fieldMarginPx) {
        view.y += area.top + fieldMarginPx - top;
      } else if (bottom > area.top + area.height - fieldMarginPx) {
        view.y -= bottom - (area.top + area.height - fieldMarginPx);
      }
    }
    fitted = false;
    clampView();
    apply();
  }

  function sameSpot(before, now) {
    return (
      before !== null &&
      before.editable &&
      before.rect !== null &&
      now.rect !== null &&
      Math.abs(before.rect.x - now.rect.x) < 1 &&
      Math.abs(before.rect.y - now.rect.y) < 1
    );
  }

  function report(message) {
    const before = field;
    field = {
      editable: message.editable === true,
      password: message.password === true,
      rect: message.rect || null,
      caret: message.caret || null,
    };
    const role = field.editable && Object.hasOwn(loginSlots, message.login) ? message.login : "off";
    const type = field.password || loginSlots[role] === "password" ? "password" : "text";
    if (keys.type !== type) {
      keys.type = type;
    }
    keys.autocomplete = role;
    for (const input of pair) {
      input.disabled = !(message.paired === true && partners[slotOf(keys)] === input.name);
      input.setAttribute("aria-hidden", String(input.disabled));
    }
    if (!field.editable && keyboardOpen() && touchFirst.matches) {
      keys.blur();
    }
    const answered = fieldMove !== "press" || message.pressed === true;
    if (field.editable && keyboardOpen() && fieldMove !== "stay" && answered) {
      zoomToField(fieldMove === "caret" || sameSpot(before, field));
    }
    if (answered) {
      fieldMove = "stay";
    }
    place();
    showKeyboardState();
  }

  for (const control of Object.values(controls)) {
    for (const name of ["pointerdown", "mousedown"]) {
      control.addEventListener(name, (event) => event.preventDefault());
    }
  }
  controls.keyboard.addEventListener("click", () => {
    if (keyboardOpen()) {
      keys.blur();
    } else {
      focusKeys();
      zoomToField(false);
      fieldMove = "zoom";
    }
    showKeyboardState();
  });
  keys.addEventListener("focus", () => {
    if (!focusAsked && touchFirst.matches && !fieldTouched()) {
      keys.blur();
      return;
    }
    chose = false;
    showKeyboardState();
  });
  keys.addEventListener("blur", () => {
    if (touchFirst.matches) {
      fit();
    }
    showKeyboardState();
  });
  controls.right.addEventListener("click", () => armRight(!rightArmed));
  controls.fit.addEventListener("click", fit);
  controls.dismiss.addEventListener("click", () => {
    controls.dismiss.closest(".limits").hidden = true;
    relayout();
    areaChanged();
  });

  function resized() {
    if (keyboardOpen() && field !== null && field.editable) {
      zoomToField(chose && !zoomAsked());
    } else {
      relayout();
    }
  }

  function usableArea() {
    const root = document.documentElement;
    return {
      width: Math.round(root.clientWidth),
      height: Math.round(root.clientHeight - (box().top + window.scrollY)),
    };
  }

  function sendArea(always) {
    const now = usableArea();
    if (now.width < 1 || now.height < 1) {
      return;
    }
    if (!always && reportedArea !== null && now.width === reportedArea.width) {
      if (now.height === reportedArea.height || (touchFirst.matches && keyboardOpen())) {
        return;
      }
    }
    reportedArea = now;
    area({ type: "area", ...now });
  }

  function areaChanged() {
    clearTimeout(areaTimer);
    areaTimer = setTimeout(() => sendArea(false), areaSettleMs);
  }

  function historyEntry(state) {
    return state !== null &&
      typeof state === "object" &&
      Number.isSafeInteger(state.handoffAt) &&
      Number.isSafeInteger(state.handoffMiddle)
      ? state
      : null;
  }

  function historyState(at, middle, armed) {
    return { handoffAt: at, handoffMiddle: middle, handoffArmed: armed };
  }

  function stepHistory(delta) {
    historyOwed += delta;
    history.go(delta);
  }

  function settleHistory() {
    const home = historyReleased ? 0 : historyMiddle;
    if (historyOwed === 0 && historyAt !== home) {
      stepHistory(home - historyAt);
    }
  }

  function dropWatcher() {
    if (historyWatcher !== null) {
      const watcher = historyWatcher;
      historyWatcher = null;
      watcher.destroy();
    }
  }

  function failHistory() {
    historyFailed = true;
    historyReleased = true;
    dropWatcher();
    if (historyAt === 0) {
      return;
    }
    try {
      history.go(-historyAt);
    } catch {
      return;
    }
  }

  function keepHistory(action) {
    if (historyFailed) {
      return;
    }
    try {
      action();
    } catch {
      failHistory();
    }
  }

  function guardHistory() {
    dropWatcher();
    if (
      historyReleased ||
      historyArmed ||
      !touchFirst.matches ||
      typeof CloseWatcher !== "function"
    ) {
      return;
    }
    const watcher = new CloseWatcher();
    watcher.addEventListener("close", () => {
      if (historyWatcher === watcher) {
        historyWatcher = null;
        send({ type: "history", direction: "back" });
        keepHistory(guardHistory);
      }
    });
    historyWatcher = watcher;
  }

  function buildHistory(armed) {
    const middle = historyAt + historyReach;
    history.replaceState(historyState(historyAt, middle, armed), "");
    while (historyAt < middle + historyReach) {
      history.pushState(historyState(historyAt + 1, middle, armed), "");
      historyAt += 1;
    }
    historyMiddle = middle;
    historyArmed = armed;
    guardHistory();
    stepHistory(-historyReach);
  }

  function takeHistory() {
    const entry = historyEntry(history.state);
    historyOwed = 0;
    if (entry === null) {
      historyAt = 0;
      if (!historyReleased) {
        buildHistory(false);
      }
      return;
    }
    historyAt = entry.handoffAt;
    historyMiddle = entry.handoffMiddle;
    historyArmed = entry.handoffArmed === true;
    guardHistory();
    settleHistory();
  }

  function armHistory() {
    const active = navigator.userActivation ? navigator.userActivation.isActive : true;
    if (
      active &&
      !historyArmed &&
      !historyReleased &&
      historyOwed === 0 &&
      historyAt === historyMiddle
    ) {
      keepHistory(() => buildHistory(true));
    }
  }

  function releaseHistory() {
    historyReleased = true;
    keepHistory(() => {
      guardHistory();
      settleHistory();
    });
  }

  window.addEventListener("popstate", (event) => {
    const entry = historyEntry(event.state);
    if (historyFailed || entry === null) {
      return;
    }
    let moved = entry.handoffAt - historyAt;
    historyAt = entry.handoffAt;
    if (historyOwed !== 0 && moved === historyOwed) {
      historyOwed = 0;
      moved = 0;
    }
    if (!historyArmed) {
      moved = Math.sign(moved);
    }
    if (!historyReleased) {
      for (let step = 0; step < Math.abs(moved); step += 1) {
        send({ type: "history", direction: moved < 0 ? "back" : "forward" });
      }
    }
    keepHistory(settleHistory);
  });
  window.addEventListener("pageshow", (event) => {
    if (event.persisted) {
      keepHistory(takeHistory);
    }
  });
  for (const name of ["pointerup", "touchend", "mousedown", "keydown"]) {
    window.addEventListener(name, armHistory, true);
  }
  keepHistory(takeHistory);

  window.addEventListener("resize", resized);
  window.addEventListener("resize", areaChanged);
  if (window.visualViewport) {
    window.visualViewport.addEventListener("resize", resized);
  }
  touchFirst.addEventListener("change", fit);

  return {
    configure(handoff) {
      namedKeys = new Set(handoff.named_keys);
      pathPoints = handoff.path_points;
    },
    report,
    pasteMissed(message) {
      pasteMissed(message.reason);
    },
    refit,
    releaseHistory,
    announceArea() {
      clearTimeout(areaTimer);
      sendArea(true);
    },
  };
}
