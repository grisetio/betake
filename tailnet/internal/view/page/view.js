"use strict";

const surface = document.getElementById("surface");
const video = document.getElementById("video");
const stillCanvas = document.getElementById("still");
const stillDrawing = stillCanvas.getContext("2d");
const framesCanvas = document.getElementById("frames");
const framesDrawing = framesCanvas.getContext("2d");
const keys = document.getElementById("keys");
const statusLine = document.getElementById("status");
const doneButton = document.getElementById("done");
const cancelButton = document.getElementById("cancel");
const releaseButton = document.getElementById("release");
const buttonNames = ["left", "middle", "right"];
const wheelLinePixels = 16;
const placeholderAddresses = new Set(["0.0.0.0", "::", "[::]"]);
const heldKeys = new Set();
const heldButtons = new Set();
let namedKeys = new Set();
let pathPoints = 1;
let connectMs = 10000;
let restartMs = 2000;
let open = false;
let ended = false;
let mode = "webrtc";
let peer = null;
let inputChannel = null;
let controlChannel = null;
let connectTimer = 0;
let restartTimer = 0;
let gatheredUsable = false;
let geometries = [];
let current = null;
let shownRtp = null;
let pendingStill = null;
let drawnStillRtp = null;
let jpegWidth = 0;
let jpegHeight = 0;
let pendingJpeg = null;
let painting = false;
let pathText = "";

const address = new URL("ws", location.href);
address.protocol = "wss:";
const socket = new WebSocket(address);
socket.binaryType = "arraybuffer";

function signal(message) {
  if (socket.readyState === WebSocket.OPEN) {
    socket.send(JSON.stringify(message));
  }
}

function send(message) {
  if (!open) {
    return;
  }
  if (mode === "websocket") {
    signal({ type: "input", message });
  } else if (inputChannel !== null && inputChannel.readyState === "open") {
    inputChannel.send(JSON.stringify(message));
  }
}

function showStatus() {
  statusLine.textContent = pathText ? `Connected, ${pathText}` : "Connected";
}

function ready() {
  if (open || ended) {
    return;
  }
  open = true;
  doneButton.disabled = false;
  cancelButton.disabled = false;
  showStatus();
}

function finish(text) {
  open = false;
  ended = true;
  doneButton.disabled = true;
  cancelButton.disabled = true;
  releaseButton.disabled = true;
  statusLine.textContent = text;
  clearTimeout(connectTimer);
  clearTimeout(restartTimer);
  if (peer !== null) {
    peer.close();
  }
}

function placeholder(candidate) {
  const fields = candidate.replace(/^candidate:/, "").split(" ");
  return fields.length > 5 && placeholderAddresses.has(fields[4]) && fields[5] === "9";
}

function useFrames() {
  if (mode === "websocket" || ended) {
    return false;
  }
  mode = "websocket";
  clearTimeout(connectTimer);
  clearTimeout(restartTimer);
  if (peer !== null) {
    peer.close();
    peer = null;
  }
  inputChannel = null;
  controlChannel = null;
  video.hidden = true;
  stillCanvas.hidden = true;
  framesCanvas.hidden = false;
  ready();
  return true;
}

function fallBack(reason) {
  if (useFrames()) {
    signal({ type: "fallback", reason });
  }
}

async function offer(restart) {
  const description = await peer.createOffer(restart ? { iceRestart: true } : {});
  await peer.setLocalDescription(description);
  signal({ type: "offer", sdp: peer.localDescription.sdp });
}

function scheduleRestart() {
  clearTimeout(restartTimer);
  restartTimer = setTimeout(() => {
    if (peer !== null && peer.iceConnectionState === "disconnected") {
      peer.restartIce();
      offer(true).catch(() => fallBack("ice_timeout"));
    }
  }, restartMs);
}

function startWebRTC() {
  if (typeof RTCPeerConnection !== "function") {
    fallBack("no_candidates");
    return;
  }
  peer = new RTCPeerConnection({ iceServers: [] });
  peer.addTransceiver("video", { direction: "recvonly" });
  inputChannel = peer.createDataChannel("input", { ordered: true });
  controlChannel = peer.createDataChannel("control", { ordered: true });
  const stills = peer.createDataChannel("still", { ordered: true });
  stills.binaryType = "arraybuffer";
  controlChannel.addEventListener("message", (event) => control(JSON.parse(event.data)));
  receiveStills(stills);
  inputChannel.addEventListener("open", ready);
  peer.addEventListener("track", (event) => {
    video.srcObject = event.streams[0] || new MediaStream([event.track]);
  });
  peer.addEventListener("icecandidate", (event) => {
    if (event.candidate === null) {
      if (!gatheredUsable) {
        fallBack("no_candidates");
      }
    } else if (event.candidate.candidate && !placeholder(event.candidate.candidate)) {
      gatheredUsable = true;
    }
  });
  peer.addEventListener("iceconnectionstatechange", () => {
    const state = peer.iceConnectionState;
    if (state === "connected" || state === "completed") {
      clearTimeout(connectTimer);
      clearTimeout(restartTimer);
    } else if (state === "disconnected") {
      scheduleRestart();
    } else if (state === "failed") {
      peer.restartIce();
      offer(true).catch(() => fallBack("ice_timeout"));
    }
  });
  connectTimer = setTimeout(() => {
    if (peer === null || peer.connectionState !== "connected") {
      fallBack("ice_timeout");
    }
  }, connectMs);
  offer(false).catch(() => fallBack("no_candidates"));
}

function control(message) {
  if (message.type === "path") {
    pathText = message.kind === "derp" ? `relayed through ${message.region}` : message.kind;
    if (open) {
      showStatus();
    }
  } else if (message.type === "geometry") {
    geometries.push(message);
    if (geometries.length > 16) {
      geometries.shift();
    }
    if (current === null) {
      current = message;
    }
  } else if (message.type === "ended") {
    end(message.outcome);
  } else if (message.type === "released") {
    finish("Released. Reload to open the view on this device again.");
  }
}

function end(outcome) {
  const endings = {
    done: "Handed back. You can close this tab.",
    cancelled: "Cancelled. You can close this tab.",
    timed_out: "The handoff timed out. You can close this tab.",
    closed: "The tab closed. You can close this tab.",
  };
  finish(endings[outcome] || "Ended. You can close this tab.");
}

function rtpAfter(a, b) {
  return ((a - b) | 0) > 0;
}

function geometryFor(rtp) {
  let chosen = current;
  for (const candidate of geometries) {
    if (!rtpAfter(candidate.rtp, rtp)) {
      chosen = candidate;
    }
  }
  return chosen;
}

function drawStill() {
  if (pendingStill === null || shownRtp === null) {
    return;
  }
  if (rtpAfter(shownRtp, pendingStill.header.rtp)) {
    pendingStill.bitmap.close();
    pendingStill = null;
    return;
  }
  if (pendingStill.header.rtp !== shownRtp) {
    return;
  }
  const { header, bitmap } = pendingStill;
  pendingStill = null;
  const source = header.source;
  if (stillCanvas.width !== source.width || stillCanvas.height !== source.height) {
    stillCanvas.width = source.width;
    stillCanvas.height = source.height;
  }
  stillDrawing.clearRect(0, 0, source.width, source.height);
  stillDrawing.drawImage(bitmap, header.x - source.x, header.y - source.y);
  bitmap.close();
  drawnStillRtp = header.rtp;
}

function onVideoFrame(now, metadata) {
  shownRtp = metadata.rtpTimestamp;
  if (shownRtp !== undefined) {
    current = geometryFor(shownRtp);
    if (drawnStillRtp !== null && drawnStillRtp !== shownRtp) {
      stillDrawing.clearRect(0, 0, stillCanvas.width, stillCanvas.height);
      drawnStillRtp = null;
    }
    drawStill();
  }
  video.requestVideoFrameCallback(onVideoFrame);
}

if (typeof video.requestVideoFrameCallback === "function") {
  video.requestVideoFrameCallback(onVideoFrame);
}

function receiveStills(channel) {
  let header = null;
  let chunks = [];
  let received = 0;
  channel.addEventListener("message", async (event) => {
    if (typeof event.data === "string") {
      const message = JSON.parse(event.data);
      if (message.type === "still") {
        header = message;
        chunks = [];
        received = 0;
      }
      return;
    }
    if (header === null) {
      return;
    }
    chunks.push(event.data);
    received += event.data.byteLength;
    if (received < header.bytes) {
      return;
    }
    const complete = header;
    header = null;
    const bitmap = await createImageBitmap(new Blob(chunks, { type: "image/png" }), {
      premultiplyAlpha: "none",
      colorSpaceConversion: "none",
    });
    if (pendingStill !== null) {
      pendingStill.bitmap.close();
    }
    pendingStill = { header: complete, bitmap };
    drawStill();
  });
}

async function paintJpeg() {
  painting = true;
  while (pendingJpeg !== null) {
    const frame = pendingJpeg;
    pendingJpeg = null;
    const bitmap = await createImageBitmap(frame.image);
    if (framesCanvas.width !== frame.width || framesCanvas.height !== frame.height) {
      framesCanvas.width = frame.width;
      framesCanvas.height = frame.height;
    }
    jpegWidth = frame.width;
    jpegHeight = frame.height;
    framesDrawing.drawImage(bitmap, 0, 0, frame.width, frame.height);
    bitmap.close();
  }
  painting = false;
}

socket.addEventListener("message", (event) => {
  if (typeof event.data !== "string") {
    if (mode !== "websocket") {
      return;
    }
    const header = new DataView(event.data, 0, 8);
    pendingJpeg = {
      width: header.getUint32(0),
      height: header.getUint32(4),
      image: new Blob([event.data.slice(8)], { type: "image/jpeg" }),
    };
    if (!painting) {
      paintJpeg();
    }
    return;
  }
  const message = JSON.parse(event.data);
  if (message.type === "handoff") {
    document.getElementById("site").textContent = message.site;
    document.getElementById("reason").textContent = message.reason;
    document.title = `live-web: ${message.site}`;
    namedKeys = new Set(message.named_keys);
    pathPoints = message.path_points;
    connectMs = message.connect_ms;
    restartMs = message.restart_ms;
    if (message.frames) {
      useFrames();
    } else {
      startWebRTC();
    }
  } else if (message.type === "frames") {
    useFrames();
  } else if (message.type === "answer") {
    if (peer !== null) {
      peer.setRemoteDescription({ type: "answer", sdp: message.sdp }).catch(() => fallBack("ice_timeout"));
    }
  } else {
    control(message);
  }
});

socket.addEventListener("close", () => {
  if (!ended) {
    finish("Disconnected. Reload to reconnect.");
  }
});

function shownSize() {
  if (mode === "websocket") {
    return { width: jpegWidth, height: jpegHeight };
  }
  if (current === null) {
    return { width: 0, height: 0 };
  }
  return current.frame;
}

function pagePoint(event) {
  const size = shownSize();
  if (size.width === 0 || size.height === 0) {
    return null;
  }
  const box = surface.getBoundingClientRect();
  const scale = Math.min(box.width / size.width, box.height / size.height);
  const left = box.left + (box.width - size.width * scale) / 2;
  const top = box.top + (box.height - size.height * scale) / 2;
  const x = Math.min(Math.max((event.clientX - left) / scale, 0), size.width);
  const y = Math.min(Math.max((event.clientY - top) / scale, 0), size.height);
  if (mode === "websocket") {
    return { x, y };
  }
  const { source, frame, device_pixel_ratio: ratio } = current;
  return {
    x: (source.x + (x * source.width) / frame.width) / ratio,
    y: (source.y + (y * source.height) / frame.height) / ratio,
  };
}

function pageHeight() {
  if (mode === "websocket" || current === null) {
    return jpegHeight;
  }
  return current.source.height / current.device_pixel_ratio;
}

surface.addEventListener("pointermove", (event) => {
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

surface.addEventListener("mousedown", (event) => {
  keys.focus({ preventScroll: true });
  press("down", event);
});
window.addEventListener("mouseup", (event) => press("up", event));
surface.addEventListener("contextmenu", (event) => event.preventDefault());
surface.addEventListener(
  "wheel",
  (event) => {
    const point = pagePoint(event);
    if (point === null) {
      return;
    }
    event.preventDefault();
    const unit =
      event.deltaMode === 1
        ? wheelLinePixels
        : event.deltaMode === 2
          ? pageHeight()
          : 1;
    send({ type: "wheel", ...point, dx: event.deltaX * unit, dy: event.deltaY * unit });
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
releaseButton.addEventListener("click", async () => {
  releaseButton.disabled = true;
  try {
    await fetch("release", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: "{}",
    });
  } finally {
    location.reload();
  }
});
