"use strict";

const surface = document.getElementById("surface");
const canvas = document.getElementById("view");
const drawing = canvas.getContext("2d");
const keys = document.getElementById("keys");
const statusLine = document.getElementById("status");
const doneButton = document.getElementById("done");
const cancelButton = document.getElementById("cancel");
const closeReplaced = 4002;
const reconnectStepMs = 500;
const reconnectCapMs = 4000;
const handshakeMs = 6000;
const probeMs = 5000;
const pingEveryMs = 5000;
const pongWithinMs = 4000;
const resumePongWithinMs = 1500;
const lateMs = 3000;
const viewerId = Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) =>
  byte.toString(16).padStart(2, "0"),
).join("");
let frameWidth = 0;
let frameHeight = 0;
let pendingFrame = null;
let painting = false;
let open = false;
let ended = false;
let socket = null;
let attempt = 0;
let probing = false;
let reconnectTimer = 0;
let handshakeTimer = 0;
let pongTimer = 0;
let pongDue = 0;
let lastBeat = Date.now();

function send(message) {
  if (open && socket !== null && socket.readyState === WebSocket.OPEN) {
    socket.send(JSON.stringify(message));
    return true;
  }
  return false;
}

const input = handoffInput({
  surface,
  stage: document.getElementById("stage"),
  keys,
  controls: {
    keyboard: document.getElementById("keyboard"),
    right: document.getElementById("right"),
    fit: document.getElementById("fit"),
    dismiss: document.getElementById("dismiss"),
  },
  notice: document.getElementById("notice"),
  send,
  area: send,
  shown: () => ({ width: frameWidth, height: frameHeight }),
  toPage: (x, y) => ({ x, y }),
  toFrame: (x, y) => ({ x, y }),
});

function finish(text) {
  open = false;
  ended = true;
  doneButton.disabled = true;
  cancelButton.disabled = true;
  statusLine.textContent = text;
  document.body.classList.remove("reconnecting");
  clearTimeout(reconnectTimer);
  clearTimeout(handshakeTimer);
  clearTimeout(pongTimer);
  input.releaseHistory();
  const last = socket;
  socket = null;
  if (last !== null) {
    last.close();
  }
}

function ready() {
  open = true;
  document.body.classList.remove("reconnecting");
  doneButton.disabled = false;
  cancelButton.disabled = false;
  statusLine.textContent = "Connected";
  input.announceArea();
}

function after(ms, action) {
  const due = Date.now() + ms;
  return setTimeout(() => {
    if (Date.now() - due > lateMs) {
      resume();
    } else {
      action();
    }
  }, ms);
}

function connect() {
  clearTimeout(reconnectTimer);
  const address = new URL("ws", location.href);
  address.protocol = "ws:";
  address.searchParams.set("viewer", viewerId);
  const current = new WebSocket(address);
  current.binaryType = "arraybuffer";
  socket = current;
  clearTimeout(handshakeTimer);
  handshakeTimer = after(handshakeMs, () => {
    if (socket === current) {
      abandon();
    }
  });
  current.addEventListener("message", (event) => {
    if (socket === current) {
      receive(event);
    }
  });
  current.addEventListener("close", (event) => {
    if (socket !== current) {
      return;
    }
    if (event.code === closeReplaced) {
      finish("Opened in another tab. Reload to take it back here.");
    } else {
      abandon();
    }
  });
}

function abandon(immediately = false) {
  const dead = socket;
  socket = null;
  clearTimeout(handshakeTimer);
  clearTimeout(pongTimer);
  pongTimer = 0;
  if (dead !== null) {
    dead.close();
  }
  if (ended) {
    return;
  }
  open = false;
  doneButton.disabled = true;
  cancelButton.disabled = true;
  statusLine.textContent = "Reconnecting…";
  document.body.classList.add("reconnecting");
  clearTimeout(reconnectTimer);
  const wait = immediately || attempt === 0 ? 0 : Math.min(reconnectStepMs * 2 ** (attempt - 1), reconnectCapMs);
  reconnectTimer = setTimeout(reconnect, wait);
}

async function handoffGone() {
  try {
    const response = await fetch(location.href, { cache: "no-store", signal: AbortSignal.timeout(probeMs) });
    return response.status === 404;
  } catch (error) {
    return error.name !== "TimeoutError";
  }
}

async function reconnect() {
  if (ended || socket !== null || probing) {
    return;
  }
  if (attempt > 0) {
    probing = true;
    const gone = await handoffGone();
    probing = false;
    if (gone) {
      finish("Ended. You can close this tab.");
      return;
    }
    if (ended || socket !== null) {
      return;
    }
  }
  attempt += 1;
  connect();
}

function checkLiveness(within) {
  if (ended || socket === null || socket.readyState !== WebSocket.OPEN) {
    return;
  }
  if (pongTimer !== 0 && pongDue <= Date.now() + within) {
    return;
  }
  clearTimeout(pongTimer);
  pongDue = Date.now() + within;
  socket.send(JSON.stringify({ type: "ping" }));
  pongTimer = setTimeout(() => {
    pongTimer = 0;
    if (Date.now() - pongDue > lateMs) {
      checkLiveness(resumePongWithinMs);
    } else {
      abandon();
    }
  }, within);
}

function resume() {
  lastBeat = Date.now();
  if (ended) {
    return;
  }
  if (socket === null) {
    clearTimeout(reconnectTimer);
    reconnect();
    return;
  }
  checkLiveness(resumePongWithinMs);
}

function beat() {
  const now = Date.now();
  const frozen = now - lastBeat > pingEveryMs + lateMs;
  lastBeat = now;
  if (frozen) {
    resume();
  } else {
    checkLiveness(pongWithinMs);
  }
}

async function paint() {
  painting = true;
  while (pendingFrame !== null) {
    const frame = pendingFrame;
    pendingFrame = null;
    const bitmap = await createImageBitmap(frame.image);
    if (canvas.width !== frame.width || canvas.height !== frame.height) {
      canvas.width = frame.width;
      canvas.height = frame.height;
    }
    frameWidth = frame.width;
    frameHeight = frame.height;
    input.refit();
    drawing.drawImage(bitmap, 0, 0, frame.width, frame.height);
    bitmap.close();
  }
  painting = false;
}

function receive(event) {
  clearTimeout(pongTimer);
  pongTimer = 0;
  if (typeof event.data === "string") {
    const message = JSON.parse(event.data);
    if (message.type === "handoff") {
      document.getElementById("site").textContent = message.site;
      document.getElementById("reason").textContent = message.reason;
      document.title = `betake: ${message.site}`;
      input.configure(message);
      attempt = 0;
      clearTimeout(handshakeTimer);
      ready();
    } else if (message.type === "field") {
      input.report(message);
    } else if (message.type === "paste_missed") {
      input.pasteMissed(message);
    } else if (message.type === "ended") {
      const endings = {
        done: "Handed back. You can close this tab.",
        cancelled: "Cancelled. You can close this tab.",
        timed_out: "The handoff timed out. You can close this tab.",
        closed: "The tab closed. You can close this tab.",
      };
      finish(endings[message.outcome] || "Ended. You can close this tab.");
    } else if (message.type === "replaced") {
      finish("Opened in another tab. Reload to take it back here.");
    }
    return;
  }
  const header = new DataView(event.data, 0, 8);
  pendingFrame = {
    width: header.getUint32(0),
    height: header.getUint32(4),
    image: new Blob([event.data.slice(8)], { type: "image/jpeg" }),
  };
  if (!painting) {
    paint();
  }
}

document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "visible") {
    resume();
  }
});
addEventListener("pageshow", (event) => {
  if (event.persisted && socket !== null) {
    abandon();
  }
  resume();
});
addEventListener("online", () => {
  if (socket !== null && socket.readyState === WebSocket.CONNECTING) {
    abandon(true);
  }
  resume();
});
setInterval(beat, pingEveryMs);
connect();

doneButton.addEventListener("click", () => send({ type: "done" }));
cancelButton.addEventListener("click", () => send({ type: "cancel" }));
