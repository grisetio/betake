"use strict";

const canvas = document.getElementById("view");
const drawing = canvas.getContext("2d");
const keys = document.getElementById("keys");
const statusLine = document.getElementById("status");
const doneButton = document.getElementById("done");
const cancelButton = document.getElementById("cancel");
const releaseButton = document.getElementById("release");
const buttonNames = ["left", "middle", "right"];
const wheelLinePixels = 16;
const heldKeys = new Set();
const heldButtons = new Set();
let namedKeys = new Set();
let pathPoints = 1;
let frameWidth = 0;
let frameHeight = 0;
let pendingFrame = null;
let painting = false;
let open = false;

const address = new URL("ws", location.href);
address.protocol = "ws:";
const socket = new WebSocket(address);
socket.binaryType = "arraybuffer";

function send(message) {
  if (open && socket.readyState === WebSocket.OPEN) {
    socket.send(JSON.stringify(message));
  }
}

function finish(text) {
  open = false;
  doneButton.disabled = true;
  cancelButton.disabled = true;
  releaseButton.hidden = true;
  statusLine.textContent = text;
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
    drawing.drawImage(bitmap, 0, 0, frame.width, frame.height);
    bitmap.close();
  }
  painting = false;
}

socket.addEventListener("open", () => {
  open = true;
  doneButton.disabled = false;
  cancelButton.disabled = false;
  statusLine.textContent = "Connected";
});

socket.addEventListener("message", (event) => {
  if (typeof event.data === "string") {
    const message = JSON.parse(event.data);
    if (message.type === "handoff") {
      document.getElementById("site").textContent = message.site;
      document.getElementById("reason").textContent = message.reason;
      document.title = `betake: ${message.site}`;
      namedKeys = new Set(message.named_keys);
      pathPoints = message.path_points;
      releaseButton.hidden = !message.release;
    } else if (message.type === "ended") {
      const endings = {
        done: "Handed back. You can close this tab.",
        cancelled: "Cancelled. You can close this tab.",
        timed_out: "The handoff timed out. You can close this tab.",
        closed: "The tab closed. You can close this tab.",
      };
      finish(endings[message.outcome] || "Ended. You can close this tab.");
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
});

releaseButton.addEventListener("click", async () => {
  releaseButton.disabled = true;
  await fetch("release", {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json" },
    body: "{}",
  }).catch(() => null);
  location.reload();
});

socket.addEventListener("close", () => {
  if (open) {
    finish("Disconnected. Reload to reconnect.");
  }
});

function pagePoint(event) {
  if (frameWidth === 0 || frameHeight === 0) {
    return null;
  }
  const box = canvas.getBoundingClientRect();
  const scale = Math.min(box.width / frameWidth, box.height / frameHeight);
  const left = box.left + (box.width - frameWidth * scale) / 2;
  const top = box.top + (box.height - frameHeight * scale) / 2;
  const x = (event.clientX - left) / scale;
  const y = (event.clientY - top) / scale;
  return {
    x: Math.min(Math.max(x, 0), frameWidth),
    y: Math.min(Math.max(y, 0), frameHeight),
  };
}

canvas.addEventListener("pointermove", (event) => {
  if (event.pointerType === "touch") {
    return;
  }
  const samples = event.getCoalescedEvents();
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
});

function press(kind, event) {
  const point = pagePoint(event);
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

canvas.addEventListener("mousedown", (event) => {
  keys.focus({ preventScroll: true });
  press("down", event);
});
window.addEventListener("mouseup", (event) => press("up", event));
canvas.addEventListener("contextmenu", (event) => event.preventDefault());
canvas.addEventListener(
  "wheel",
  (event) => {
    const point = pagePoint(event);
    if (point === null) {
      return;
    }
    event.preventDefault();
    const dx = event.deltaX;
    const dy = event.deltaY;
    const unit =
      event.deltaMode === 1
        ? wheelLinePixels
        : event.deltaMode === 2
          ? frameHeight
          : 1;
    send({ type: "wheel", ...point, dx: dx * unit, dy: dy * unit });
  },
  { passive: false },
);

function forwardable(key) {
  return namedKeys.has(key) || (key.length === 1 && key >= " " && key <= "~");
}

function typedText(text) {
  return text.replace(/[\u0000-\u001f\u007f]+/g, " ");
}

keys.addEventListener("keydown", (event) => {
  if (event.isComposing || event.key === "Process" || event.key === "Dead") {
    return;
  }
  if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "v") {
    return;
  }
  event.preventDefault();
  if (forwardable(event.key)) {
    heldKeys.add(event.key);
    send({ type: "keydown", key: event.key });
  } else if (event.key.length === 1 && !event.metaKey && !event.ctrlKey) {
    send({ type: "text", text: event.key });
  }
});

keys.addEventListener("keyup", (event) => {
  if (heldKeys.delete(event.key)) {
    event.preventDefault();
    send({ type: "keyup", key: event.key });
  }
});

keys.addEventListener("compositionend", (event) => {
  if (event.data) {
    send({ type: "text", text: typedText(event.data) });
  }
  keys.value = "";
});

keys.addEventListener("paste", (event) => {
  event.preventDefault();
  const text = typedText(event.clipboardData.getData("text/plain")).trim();
  if (text) {
    send({ type: "text", text });
  }
});

keys.addEventListener("input", (event) => {
  if (!event.isComposing) {
    keys.value = "";
  }
});

window.addEventListener("blur", () => {
  for (const key of heldKeys) {
    send({ type: "keyup", key });
  }
  heldKeys.clear();
});

doneButton.addEventListener("click", () => send({ type: "done" }));
cancelButton.addEventListener("click", () => send({ type: "cancel" }));
