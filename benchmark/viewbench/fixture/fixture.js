"use strict";

const DATA_BITS = 24;
const CHECK_BITS = 4;
const CELLS = 2 + DATA_BITS + CHECK_BITS + 2;
const STRIP_COUNT = 3;
const CLOCK_MODULUS = 2 ** DATA_BITS;
const FLUSH_MS = 200;
const MIN_CELL = 8;
const MIN_STRIP_HEIGHT = 16;
const MAX_STRIP_HEIGHT = 32;

const canvas = document.getElementById("strips");
const drawing = canvas.getContext("2d", { alpha: false });
const field = document.getElementById("field");
const log = [];
let eventSeq = 0;
let lastTarget = 0;
let frame = 0;
let animate = true;
let delegated = false;
let drawn = null;

function epochNow() {
  return performance.timeOrigin + performance.now();
}

function check(value) {
  return Number((BigInt(value) * 2654435761n) >> 20n) & (2 ** CHECK_BITS - 1);
}

function cells(value) {
  const gray = value ^ (value >>> 1);
  const bits = [0, 1];
  for (let bit = DATA_BITS - 1; bit >= 0; bit -= 1) {
    bits.push((gray >>> bit) & 1);
  }
  const sum = check(value);
  for (let bit = CHECK_BITS - 1; bit >= 0; bit -= 1) {
    bits.push((sum >>> bit) & 1);
  }
  bits.push(0, 1);
  return bits;
}

function layout() {
  const cell = Math.max(MIN_CELL, Math.floor(innerWidth / CELLS));
  const height = Math.max(MIN_STRIP_HEIGHT, Math.min(MAX_STRIP_HEIGHT, cell));
  if (canvas.width !== cell * CELLS || canvas.height !== height * STRIP_COUNT) {
    canvas.width = cell * CELLS;
    canvas.height = height * STRIP_COUNT;
    canvas.style.width = `${canvas.width}px`;
    canvas.style.height = `${canvas.height}px`;
  }
  return { cell, height };
}

function drawStrip(row, value, { cell, height }) {
  cells(value).forEach((bit, index) => {
    drawing.fillStyle = bit ? "#fff" : "#000";
    drawing.fillRect(index * cell, row * height, cell, height);
  });
}

function eventValue() {
  return ((eventSeq & 0xfff) << 12) | ((lastTarget & 0x1f) << 7) | Math.min(field.value.length, 127);
}

let rafCount = 0;
let rafSince = epochNow();
setInterval(() => {
  const now = epochNow();
  log.push({ k: "raf", t: now, n: rafCount, ms: now - rafSince, visibility: document.visibilityState });
  rafCount = 0;
  rafSince = now;
}, 500);

function paint() {
  rafCount += 1;
  const size = layout();
  const now = epochNow();
  const clock = Math.floor(now) % CLOCK_MODULUS;
  const scroll = Math.round(scrollY);
  const shown = `${scroll} ${eventValue()} ${size.cell}`;
  if (!animate && drawn === shown) {
    requestAnimationFrame(paint);
    return;
  }
  drawn = shown;
  drawStrip(0, clock, size);
  drawStrip(1, scroll, size);
  drawStrip(2, eventValue(), size);
  frame += 1;
  log.push({ k: "paint", t: now, clock, scroll, ev: eventValue() });
  requestAnimationFrame(paint);
}

function record(kind, event, extra = {}) {
  const entry = { k: kind, t: epochNow(), ts: event ? event.timeStamp : null, ...extra };
  if (event && "clientX" in event) {
    entry.x = event.clientX;
    entry.y = event.clientY;
  }
  log.push(entry);
  return entry;
}

function targetOf(node) {
  const target = node instanceof Element ? node.closest("[data-target]") : null;
  return target ? Number(target.dataset.target) : 0;
}

function hit(kind, event) {
  const target = targetOf(event.target);
  eventSeq += 1;
  lastTarget = target;
  record(kind, event, { target, seq: eventSeq, ev: eventValue() });
}

for (const kind of ["mousemove", "mousedown", "mouseup", "pointerdown", "pointerup"]) {
  addEventListener(kind, (event) => record(kind, event, { target: targetOf(event.target), buttons: event.buttons }), { capture: true, passive: true });
}
addEventListener("click", (event) => {
  if (event.target instanceof HTMLAnchorElement) {
    event.preventDefault();
  }
  hit("click", event);
}, { capture: true });
addEventListener("wheel", (event) => record("wheel", event, { dx: event.deltaX, dy: event.deltaY, mode: event.deltaMode }), { capture: true, passive: true });
addEventListener("scroll", () => record("scroll", null, { scroll: scrollY }), { passive: true });
addEventListener("keydown", (event) => record("keydown", event, { key: event.key, code: event.code, shift: event.shiftKey }), { capture: true });
addEventListener("keyup", (event) => record("keyup", event, { key: event.key }), { capture: true });
field.addEventListener("input", (event) => {
  eventSeq += 1;
  lastTarget = 10;
  record("input", event, { length: field.value.length, seq: eventSeq, ev: eventValue() });
});

const DELEGATED_EVENTS = [
  "wheel", "touchstart", "touchmove", "touchend", "touchcancel",
  "pointerdown", "pointermove", "pointerup", "pointercancel", "pointerover", "pointerout",
  "mousedown", "mousemove", "mouseup", "mouseover", "mouseout",
];
const PASSIVE_EVENTS = new Set(["wheel", "touchstart", "touchmove"]);
const delegateRoot = document.getElementById("prose");

function ignore() {}

function delegate(on) {
  for (const kind of DELEGATED_EVENTS) {
    for (const capture of [true, false]) {
      if (on) {
        delegateRoot.addEventListener(kind, ignore, { capture, passive: PASSIVE_EVENTS.has(kind) });
      } else {
        delegateRoot.removeEventListener(kind, ignore, { capture });
      }
    }
  }
}

function measureClock() {
  const perfSteps = new Set();
  const dateSteps = new Set();
  let perf = performance.now();
  let date = Date.now();
  const until = perf + 200;
  while (perf < until) {
    const nextPerf = performance.now();
    const nextDate = Date.now();
    if (nextPerf > perf) {
      perfSteps.add(Math.round((nextPerf - perf) * 1000) / 1000);
    }
    if (nextDate > date) {
      dateSteps.add(nextDate - date);
    }
    perf = nextPerf;
    date = nextDate;
  }
  const offsets = [];
  for (let i = 0; i < 50; i += 1) {
    offsets.push(Date.now() - epochNow());
  }
  offsets.sort((a, b) => a - b);
  return {
    perf_step_ms: Math.min(...perfSteps),
    date_step_ms: Math.min(...dateSteps),
    date_minus_epoch_ms: offsets[25],
  };
}

function rectOf(element) {
  const box = element.getBoundingClientRect();
  return { x: box.left + scrollX, y: box.top + scrollY, width: box.width, height: box.height };
}

let clockResolution = null;

function describe() {
  const size = layout();
  clockResolution = clockResolution || measureClock();
  const targets = {};
  for (const element of document.querySelectorAll("[data-target]")) {
    targets[element.id || element.getAttribute("href").slice(1)] = { id: Number(element.dataset.target), ...rectOf(element) };
  }
  const sample = document.querySelector("#prose p");
  return {
    k: "layout",
    t: epochNow(),
    inner: { width: innerWidth, height: innerHeight },
    outer: { width: outerWidth, height: outerHeight },
    screen: { width: screen.width, height: screen.height },
    device_pixel_ratio: devicePixelRatio,
    document_height: document.documentElement.scrollHeight,
    strips: {
      cells: CELLS, cell: size.cell, height: size.height, count: STRIP_COUNT, data_bits: DATA_BITS, check_bits: CHECK_BITS,
      min_cell: MIN_CELL, min_height: MIN_STRIP_HEIGHT, max_height: MAX_STRIP_HEIGHT,
    },
    targets,
    text_line_px: sample ? sample.getBoundingClientRect().height : null,
    clock: clockResolution,
    user_agent: navigator.userAgent,
  };
}

async function flush() {
  const batch = log.splice(0, log.length);
  try {
    const reply = await fetch("log", { method: "POST", body: JSON.stringify(batch), headers: { "Content-Type": "application/json" }, keepalive: batch.length < 400 });
    const state = await reply.json();
    if (animate !== state.animate) {
      animate = state.animate;
      log.push({ k: "animate", t: epochNow(), animate });
    }
    if (delegated !== state.delegated) {
      delegated = state.delegated;
      delegate(delegated);
      log.push({ k: "delegated", t: epochNow(), delegated });
    }
  } catch {
    log.unshift(...batch);
  }
  setTimeout(flush, FLUSH_MS);
}

const words = "the handoff view carries a desktop tab to a phone so a person can finish a sign in step that the agent cannot do alone".split(" ");
const prose = document.getElementById("prose");
for (let paragraph = 0; paragraph < 300; paragraph += 1) {
  const p = document.createElement("p");
  p.textContent = `${paragraph + 1}. ` + Array.from({ length: 60 }, (_, i) => words[(i * 7 + paragraph) % words.length]).join(" ");
  prose.appendChild(p);
}
addEventListener("resize", () => log.push(describe()));
log.push(describe());
requestAnimationFrame(paint);
flush();
