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
const placeholderAddresses = new Set(["0.0.0.0", "::", "[::]"]);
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

function sendArea(message) {
  if (mode === "websocket") {
    signal({ type: "report", message });
  } else if (controlChannel !== null && controlChannel.readyState === "open") {
    controlChannel.send(JSON.stringify(message));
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
  input.refit();
  ready();
  return true;
}

function fallBack(reason) {
  if (useFrames()) {
    signal({ type: "fallback", reason });
    input.announceArea();
  }
}

function framesFromServer() {
  if (useFrames()) {
    input.announceArea();
  }
}

async function offer(restart) {
  const description = await peer.createOffer(restart ? { iceRestart: true } : {});
  await peer.setLocalDescription(description);
  signal({ type: "offer", sdp: peer.localDescription.sdp });
}

function fingerprintOf(description) {
  const match = /^a=fingerprint:(.*)$/m.exec(description ? description.sdp : "");
  return match ? match[1].trim().toLowerCase() : "";
}

function ours(message) {
  return peer !== null && message.fingerprint === fingerprintOf(peer.localDescription);
}

function renewPeer() {
  clearTimeout(connectTimer);
  clearTimeout(restartTimer);
  peer.close();
  peer = null;
  inputChannel = null;
  controlChannel = null;
  geometries = [];
  startWebRTC();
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
  controlChannel.addEventListener("open", () => input.announceArea());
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
    if (current === null || typeof video.requestVideoFrameCallback !== "function") {
      current = message;
      input.refit();
    }
  } else if (message.type === "control" && message.message && message.message.type === "field") {
    input.report(message.message);
  } else if (message.type === "ended") {
    end(message.outcome);
  } else if (message.type === "replaced") {
    finish("Opened in another tab or device. Reload to take it back here.");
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
    input.refit();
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
    input.refit();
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
    document.title = `betake: ${message.site}`;
    input.configure(message);
    connectMs = message.connect_ms;
    restartMs = message.restart_ms;
    if (message.frames) {
      framesFromServer();
    } else {
      startWebRTC();
    }
  } else if (message.type === "frames") {
    framesFromServer();
  } else if (message.type === "answer") {
    if (ours(message)) {
      peer.setRemoteDescription({ type: "answer", sdp: message.sdp }).catch(() => fallBack("ice_timeout"));
    }
  } else if (message.type === "peer_gone") {
    if (ours(message) && mode !== "websocket") {
      renewPeer();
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

function toPage(x, y) {
  if (mode === "websocket" || current === null) {
    return { x, y };
  }
  const { source, frame, device_pixel_ratio: ratio } = current;
  return {
    x: (source.x + (x * source.width) / frame.width) / ratio,
    y: (source.y + (y * source.height) / frame.height) / ratio,
  };
}

function toFrame(x, y) {
  if (mode === "websocket" || current === null) {
    return { x, y };
  }
  const { source, frame, device_pixel_ratio: ratio } = current;
  return {
    x: ((x * ratio - source.x) * frame.width) / source.width,
    y: ((y * ratio - source.y) * frame.height) / source.height,
  };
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
  area: sendArea,
  shown: shownSize,
  toPage,
  toFrame,
});

doneButton.addEventListener("click", () => send({ type: "done" }));
cancelButton.addEventListener("click", () => send({ type: "cancel" }));
