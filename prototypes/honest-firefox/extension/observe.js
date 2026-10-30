"use strict";

var hf = typeof hf === "object" ? hf : (() => {
  const INTERACTIVE =
    "a[href],button,input,select,textarea,summary,[role=button],[role=link]," +
    "[role=checkbox],[role=tab],[role=menuitem],[contenteditable=true],[tabindex]";
  const BLOCKS = "h1,h2,h3,h4,p,li,td,th,label,pre";
  const refs = new Map();
  const elementRefs = new WeakMap();
  let nextRef = 1;

  function refFor(element) {
    let ref = elementRefs.get(element);
    if (!ref) {
      ref = `e${nextRef++}`;
      elementRefs.set(element, ref);
      refs.set(ref, new WeakRef(element));
    }
    return ref;
  }

  function visible(element) {
    const rect = element.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0 && element.checkVisibility({ visibilityProperty: true });
  }

  function label(element) {
    const aria = element.getAttribute("aria-label");
    if (aria) {
      return aria;
    }
    if (element.labels && element.labels.length) {
      return element.labels[0].textContent.trim();
    }
    return (element.innerText || element.value || element.getAttribute("placeholder") || "")
      .trim()
      .replace(/\s+/g, " ")
      .slice(0, 80);
  }

  function role(element) {
    const explicit = element.getAttribute("role");
    if (explicit) {
      return explicit;
    }
    const tag = element.localName;
    if (tag === "a") return "link";
    if (tag === "input") return element.type === "submit" ? "button" : element.type || "textbox";
    if (tag === "textarea") return "textbox";
    if (tag === "select") return "combobox";
    return tag;
  }

  function bounds(element) {
    const rect = element.getBoundingClientRect();
    return [Math.round(rect.x), Math.round(rect.y), Math.round(rect.width), Math.round(rect.height)];
  }

  function observe(options = {}) {
    const started = performance.now();
    const maxLines = options.maxLines || 400;
    const lines = [];
    const seen = new Set();
    for (const element of document.querySelectorAll(`${INTERACTIVE},${BLOCKS}`)) {
      if (lines.length >= maxLines) {
        break;
      }
      if (!visible(element)) {
        continue;
      }
      const interactive = element.matches(INTERACTIVE);
      const text = label(element);
      if (!interactive && (!text || seen.has(text))) {
        continue;
      }
      seen.add(text);
      if (interactive) {
        lines.push(`- ${role(element)} "${text}" [ref=${refFor(element)}] @${bounds(element).join(",")}`);
      } else {
        lines.push(`- ${element.localName}: ${text}`);
      }
    }
    return {
      title: document.title,
      url: location.href,
      text: lines.join("\n"),
      lines: lines.length,
      ms: performance.now() - started,
    };
  }

  function element(ref) {
    const held = refs.get(ref);
    const found = held && held.deref();
    if (!found || !found.isConnected) {
      throw new Error(`stale ref ${ref}`);
    }
    return found;
  }

  function find(query) {
    const needle = query.toLowerCase();
    const matches = [];
    for (const candidate of document.querySelectorAll(INTERACTIVE)) {
      if (visible(candidate) && label(candidate).toLowerCase().includes(needle)) {
        matches.push({ ref: refFor(candidate), role: role(candidate), label: label(candidate) });
      }
    }
    return matches;
  }

  function target(ref) {
    const found = element(ref);
    const rect = found.getBoundingClientRect();
    return {
      x: rect.x + rect.width / 2,
      y: rect.y + rect.height / 2,
      inViewport:
        rect.bottom > 0 && rect.right > 0 &&
        rect.top < window.innerHeight && rect.left < window.innerWidth,
      bounds: bounds(found),
    };
  }

  function state(ref) {
    const found = element(ref);
    return {
      value: found.value,
      checked: found.checked,
      focused: document.activeElement === found,
      files: found.files ? Array.from(found.files, file => file.name) : null,
    };
  }

  function settled(frames = 4, minimumMs = 150) {
    return new Promise(resolve => {
      let seen = 0;
      const tick = () => {
        seen += 1;
        if (seen >= frames && performance.now() >= minimumMs) {
          resolve(seen);
        } else {
          window.requestAnimationFrame(tick);
        }
      };
      window.requestAnimationFrame(tick);
    });
  }

  const INPUT_GUARD_MS = 100;
  const INPUT_GUARD_FRAMES = 3;
  const INPUT_GUARD_MARGIN_MS = 20;
  let inputAllowed = false;

  function inputReady() {
    if (inputAllowed) {
      return Promise.resolve(0);
    }
    const [navigation] = performance.getEntriesByType("navigation");
    const loadingStart = navigation ? navigation.responseStart : 0;
    return settled(INPUT_GUARD_FRAMES, loadingStart + INPUT_GUARD_MS + INPUT_GUARD_MARGIN_MS).then(seen => {
      inputAllowed = true;
      return seen;
    });
  }

  function hovered(ref) {
    return element(ref).matches(":hover");
  }

  function text(selector) {
    const found = document.querySelector(selector);
    return found ? found.textContent : null;
  }

  function synthetic(ref) {
    const found = element(ref);
    const { x, y } = target(ref);
    const init = { bubbles: true, cancelable: true, composed: true, clientX: x, clientY: y, view: window };
    for (const type of ["pointerover", "pointerenter", "pointermove"]) {
      found.dispatchEvent(new PointerEvent(type, { ...init, pointerType: "mouse", isPrimary: true }));
    }
    found.dispatchEvent(new MouseEvent("mousemove", init));
    found.dispatchEvent(new PointerEvent("pointerdown", { ...init, pointerType: "mouse", isPrimary: true, buttons: 1 }));
    found.dispatchEvent(new MouseEvent("mousedown", { ...init, buttons: 1 }));
    found.focus();
    found.dispatchEvent(new PointerEvent("pointerup", { ...init, pointerType: "mouse", isPrimary: true }));
    found.dispatchEvent(new MouseEvent("mouseup", init));
    found.click();
    found.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "a", code: "KeyA" }));
    found.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText", data: "a" }));
    found.dispatchEvent(new KeyboardEvent("keyup", { bubbles: true, key: "a", code: "KeyA" }));
    found.dispatchEvent(new WheelEvent("wheel", { ...init, deltaY: 100 }));
    return true;
  }

  return { observe, find, target, state, hovered, settled, inputReady, text, synthetic };
})();
