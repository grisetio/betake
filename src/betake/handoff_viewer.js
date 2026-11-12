"use strict";

const surface = document.getElementById("surface");
const canvas = document.getElementById("view");
const drawing = canvas.getContext("2d");
const keys = document.getElementById("keys");
const statusLine = document.getElementById("status");
const doneButton = document.getElementById("done");
const cancelButton = document.getElementById("cancel");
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
  send,
  area: send,
  shown: () => ({ width: frameWidth, height: frameHeight }),
  toPage: (x, y) => ({ x, y }),
  toFrame: (x, y) => ({ x, y }),
});

function finish(text) {
  open = false;
  doneButton.disabled = true;
  cancelButton.disabled = true;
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
    input.refit();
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
  input.announceArea();
});

socket.addEventListener("message", (event) => {
  if (typeof event.data === "string") {
    const message = JSON.parse(event.data);
    if (message.type === "handoff") {
      document.getElementById("site").textContent = message.site;
      document.getElementById("reason").textContent = message.reason;
      document.title = `betake: ${message.site}`;
      input.configure(message);
    } else if (message.type === "field") {
      input.report(message);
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
});

socket.addEventListener("close", () => {
  if (open) {
    finish("Disconnected. Reload to reconnect.");
  }
});

doneButton.addEventListener("click", () => send({ type: "done" }));
cancelButton.addEventListener("click", () => send({ type: "cancel" }));
