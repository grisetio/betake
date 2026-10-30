"use strict";

const pointer = new Map();
let activeTab = null;

async function activate(tabId) {
  if (activeTab !== tabId) {
    await browser.honest.activate(tabId);
    activeTab = tabId;
  }
}
const captureTabs = new Set();
const bodies = [];
const streams = new Map();
const STREAM_BACKLOG_BYTES = 1 << 20;
let driver = null;

async function frameFor(tabId, { capture, width, quality }) {
  if (capture !== "captureTab") {
    return browser.honest.capture(tabId, capture, width, quality);
  }
  const started = performance.now();
  const { width: cssWidth } = await browser.tabs.get(tabId);
  const url = await browser.tabs.captureTab(tabId, { format: "jpeg", quality, scale: width / cssWidth });
  const captured = performance.now();
  const data = await (await fetch(url)).arrayBuffer();
  return { data, width, height: 0, captureMs: captured - started, encodeMs: performance.now() - captured };
}

async function streamLoop(tabId, stream) {
  let sequence = 0;
  while (streams.get(tabId) === stream) {
    const started = performance.now();
    const frame = await frameFor(tabId, stream);
    const loopMs = performance.now() - started;
    if (driver && driver.bufferedAmount < STREAM_BACKLOG_BYTES) {
      const header = new Float64Array([sequence, frame.width, frame.height, frame.captureMs, frame.encodeMs, loopMs]);
      driver.send(new Blob([header, frame.data]));
    } else {
      stream.dropped += 1;
    }
    sequence += 1;
    stream.frames = sequence;
    const wait = stream.intervalMs - (performance.now() - started);
    if (wait > 0) {
      await new Promise(resolve => setTimeout(resolve, wait));
    }
  }
}

function waitForLoad(tabId, url) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      browser.webNavigation.onCompleted.removeListener(done);
      reject(new Error("load timeout"));
    }, 30000);
    function done(details) {
      if (details.tabId === tabId && details.frameId === 0 && details.url === url) {
        clearTimeout(timer);
        browser.webNavigation.onCompleted.removeListener(done);
        resolve();
      }
    }
    browser.webNavigation.onCompleted.addListener(done);
  });
}

async function inPage(tabId, code) {
  await browser.tabs.executeScript(tabId, { file: "/observe.js", runAt: "document_start" });
  const [result] = await browser.tabs.executeScript(tabId, { code });
  return result;
}

const inputReadyTabs = new Set();
browser.webNavigation.onCommitted.addListener(details => {
  if (details.frameId === 0) {
    inputReadyTabs.delete(details.tabId);
  }
});

async function inputReady(tabId) {
  if (inputReadyTabs.has(tabId)) {
    return;
  }
  await inPage(tabId, "hf.inputReady()").catch(() => null);
  inputReadyTabs.add(tabId);
}

function path(from, to, moves, spacingMs) {
  const steps = [];
  for (let index = 1; index <= moves; index++) {
    const t = index / moves;
    const eased = t * t * (3 - 2 * t);
    steps.push({
      type: "move",
      x: from.x + (to.x - from.x) * eased,
      y: from.y + (to.y - from.y) * eased,
      delayMs: spacingMs,
    });
  }
  return steps;
}

const commands = {
  async open({ url, incognito = false, width = 1280, height = 800, left, top }) {
    const placement = left === undefined ? {} : { left, top };
    const window = await browser.windows.create({ url: "about:blank", incognito, width, height, ...placement });
    const tabId = window.tabs[0].id;
    activeTab = null;
    await activate(tabId);
    if (url) {
      const loaded = waitForLoad(tabId, url);
      await browser.tabs.update(tabId, { url });
      await loaded;
      await inPage(tabId, "hf.settled()");
    }
    return { tabId, windowId: window.id };
  },
  async navigate({ tabId, url, settle = true }) {
    const loaded = waitForLoad(tabId, url);
    await browser.tabs.update(tabId, { url });
    await loaded;
    if (settle) {
      await inPage(tabId, "hf.settled()");
    }
    return { url };
  },
  async close({ tabId }) {
    const tab = await browser.tabs.get(tabId);
    await browser.windows.remove(tab.windowId);
    pointer.delete(tabId);
    return {};
  },
  observe({ tabId }) {
    return inPage(tabId, "hf.observe()");
  },
  find({ tabId, query }) {
    return inPage(tabId, `hf.find(${JSON.stringify(query)})`);
  },
  target({ tabId, ref }) {
    return inPage(tabId, `hf.target(${JSON.stringify(ref)})`);
  },
  state({ tabId, ref }) {
    return inPage(tabId, `hf.state(${JSON.stringify(ref)})`);
  },
  text({ tabId, selector }) {
    return inPage(tabId, `hf.text(${JSON.stringify(selector)})`);
  },
  synthetic({ tabId, ref }) {
    return inPage(tabId, `hf.synthetic(${JSON.stringify(ref)})`);
  },
  async mouse({ tabId, mode = "native", steps }) {
    if (steps.some(step => step.type !== "move")) {
      await inputReady(tabId);
    }
    await activate(tabId);
    return browser.honest.mouse(tabId, mode, steps);
  },
  async click({ tabId, ref, mode = "native", moves = 12, spacingMs = 8, holdMs = 60 }) {
    const goal = await commands.target({ tabId, ref });
    const from = pointer.get(tabId) || { x: goal.x - 120, y: goal.y + 80 };
    await activate(tabId);
    await browser.honest.mouse(tabId, mode, path(from, goal, moves, spacingMs));
    let hoverAttempts = 0;
    while (!(await inPage(tabId, `hf.hovered(${JSON.stringify(ref)})`)) && hoverAttempts < 20) {
      hoverAttempts += 1;
      const nudge = { x: goal.x + (hoverAttempts % 2 ? 1 : -1), y: goal.y };
      await browser.honest.mouse(tabId, mode, [{ type: "move", ...nudge, delayMs: 50 }]);
    }
    await inputReady(tabId);
    await browser.honest.mouse(tabId, mode, [
      { type: "down", x: goal.x, y: goal.y, delayMs: holdMs },
      { type: "up", x: goal.x, y: goal.y },
    ]);
    pointer.set(tabId, goal);
    return { ...goal, hoverAttempts };
  },
  async drag({ tabId, from, to, mode = "native", moves = 20, spacingMs = 8 }) {
    const start = await commands.target({ tabId, ref: from });
    const end = await commands.target({ tabId, ref: to });
    await inputReady(tabId);
    await activate(tabId);
    const steps = path(pointer.get(tabId) || { x: start.x - 50, y: start.y }, start, 6, spacingMs);
    steps.push({ type: "down", x: start.x, y: start.y, delayMs: 50 });
    steps.push(...path(start, end, moves, spacingMs));
    steps.push({ type: "up", x: end.x, y: end.y });
    await browser.honest.mouse(tabId, mode, steps);
    pointer.set(tabId, end);
    return { start, end };
  },
  async query({ tabId, selector, fn, arg = null }) {
    const code = `(${fn})(document.querySelector(${JSON.stringify(selector)}), ${JSON.stringify(arg)})`;
    const [result] = await browser.tabs.executeScript(tabId, { code });
    return result === undefined ? null : result;
  },
  async key({ tabId, key, down }) {
    await inputReady(tabId);
    await activate(tabId);
    return browser.honest.key(tabId, key, down);
  },
  async keys({ tabId, mode = "tip", keys, delayMs = 0 }) {
    await inputReady(tabId);
    await activate(tabId);
    return browser.honest.keys(tabId, mode, keys, delayMs);
  },
  async type({ tabId, ref, text, mode = "tip", delayMs = 0 }) {
    if (ref) {
      await commands.click({ tabId, ref });
      for (let attempt = 0; attempt < 20; attempt++) {
        if ((await commands.state({ tabId, ref })).focused) {
          break;
        }
        await new Promise(resolve => setTimeout(resolve, 25));
      }
    }
    await inputReady(tabId);
    await activate(tabId);
    return browser.honest.keys(tabId, mode, Array.from(text), delayMs);
  },
  async wheel({ tabId, mode = "native", x = 400, y = 300, deltaY = 100, steps = 1, delayMs = 16 }) {
    await activate(tabId);
    return browser.honest.wheel(tabId, mode, x, y, deltaY, steps, delayMs);
  },
  async capture({ tabId, rect, format = "png", scale }) {
    const url = await browser.tabs.captureTab(tabId, { rect, format, scale });
    return { bytes: Math.round((url.length - url.indexOf(",") - 1) * 0.75), prefix: url.slice(0, 22) };
  },
  answerDialogs({ tabId, accept = true }) {
    return browser.honest.answerDialogs(tabId, accept);
  },
  dialogPolicy({ policy }) {
    return browser.honest.setDialogPolicy(policy);
  },
  uploadFiles({ paths }) {
    return browser.honest.setUploadFiles(paths);
  },
  captureBodies({ tabId }) {
    captureTabs.add(tabId);
    return {};
  },
  takeBodies() {
    return bodies.splice(0);
  },
  downloads() {
    return browser.downloads.search({});
  },
  processInfo() {
    return browser.honest.processInfo();
  },
  async activate({ tabId }) {
    activeTab = null;
    await activate(tabId);
    return {};
  },
  streamStart({ tabId, capture, width, quality = 70, intervalMs = 0 }) {
    const stream = { capture, width, quality, intervalMs, frames: 0, dropped: 0 };
    streams.set(tabId, stream);
    stream.done = streamLoop(tabId, stream).catch(error => {
      stream.error = String(error && error.message || error);
    });
    return {};
  },
  async streamStop({ tabId }) {
    const stream = streams.get(tabId);
    streams.delete(tabId);
    await stream.done;
    return { frames: stream.frames, dropped: stream.dropped, error: stream.error || null };
  },
  async windows() {
    const all = await browser.windows.getAll({ populate: true });
    return all.map(window => ({ id: window.id, incognito: window.incognito, tabs: window.tabs.map(tab => tab.id) }));
  },
};

browser.webRequest.onBeforeRequest.addListener(
  details => {
    if (!captureTabs.has(details.tabId)) {
      return {};
    }
    const filter = browser.webRequest.filterResponseData(details.requestId);
    const chunks = [];
    filter.ondata = event => {
      chunks.push(event.data);
      filter.write(event.data);
    };
    filter.onstop = () => {
      filter.close();
      const body = concat(chunks);
      const text = new TextDecoder().decode(body);
      bodies.push({ url: details.url, type: details.type, size: body.byteLength, head: text.slice(0, 64) });
    };
    return {};
  },
  { urls: ["<all_urls>"] },
  ["blocking"]
);

function concat(chunks) {
  const total = chunks.reduce((sum, chunk) => sum + chunk.byteLength, 0);
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(new Uint8Array(chunk), offset);
    offset += chunk.byteLength;
  }
  return out;
}

async function connect() {
  const port = await browser.honest.driverPort();
  const socket = new WebSocket(`ws://127.0.0.1:${port}/`);
  driver = socket;
  socket.onopen = async () => {
    socket.send(JSON.stringify({ hello: await browser.honest.processInfo() }));
  };
  socket.onmessage = async message => {
    const { id, method, params } = JSON.parse(message.data);
    try {
      const result = await commands[method](params || {});
      socket.send(JSON.stringify({ id, result: result === undefined ? null : result }));
    } catch (error) {
      socket.send(JSON.stringify({ id, error: String(error && error.message || error) }));
    }
  };
  socket.onclose = () => setTimeout(connect, 500);
}

connect();
