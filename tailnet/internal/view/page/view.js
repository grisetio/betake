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
const closeReplaced = 4002;
const reconnectStepMs = 500;
const reconnectCapMs = 4000;
const handshakeMs = 6000;
const probeMs = 5000;
const pingEveryMs = 5000;
const pongWithinMs = 4000;
const resumePongWithinMs = 1500;
const lateMs = 3000;
const replacedText = "Opened in another tab or device. Reload to take it back here.";
const viewerId = Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) =>
  byte.toString(16).padStart(2, "0"),
).join("");
let connectMs = 10000;
let restartMs = 2000;
let open = false;
let ended = false;
let mode = "webrtc";
let shown = "video";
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
let socket = null;
let attempt = 0;
let probing = false;
let reconnectTimer = 0;
let handshakeTimer = 0;
let pongTimer = 0;
let pongDue = 0;
let lastBeat = Date.now();

function signal(message) {
  if (socket !== null && socket.readyState === WebSocket.OPEN) {
    socket.send(JSON.stringify(message));
    return true;
  }
  return false;
}

function send(message) {
  if (!open) {
    return false;
  }
  if (mode === "websocket") {
    return signal({ type: "input", message });
  }
  if (inputChannel !== null && inputChannel.readyState === "open") {
    inputChannel.send(JSON.stringify(message));
    return true;
  }
  return false;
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
  if (open || ended || socket === null || socket.readyState !== WebSocket.OPEN) {
    return;
  }
  open = true;
  document.body.classList.remove("reconnecting");
  if (mode === "webrtc" && shown === "frames") {
    shown = "video";
    framesCanvas.hidden = true;
    video.hidden = false;
    stillCanvas.hidden = false;
    input.refit();
  }
  doneButton.disabled = false;
  cancelButton.disabled = false;
  showStatus();
}

function recovering() {
  open = false;
  doneButton.disabled = true;
  cancelButton.disabled = true;
  statusLine.textContent = "Reconnecting…";
  document.body.classList.add("reconnecting");
}

function finish(text) {
  open = false;
  ended = true;
  doneButton.disabled = true;
  cancelButton.disabled = true;
  statusLine.textContent = text;
  document.body.classList.remove("reconnecting");
  clearTimeout(connectTimer);
  clearTimeout(restartTimer);
  clearTimeout(reconnectTimer);
  clearTimeout(handshakeTimer);
  clearTimeout(pongTimer);
  input.releaseHistory();
  if (peer !== null) {
    peer.close();
  }
  const last = socket;
  socket = null;
  if (last !== null) {
    last.close();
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
  shown = "frames";
  dropPeer();
  video.hidden = true;
  stillCanvas.hidden = true;
  framesCanvas.hidden = false;
  input.refit();
  ready();
  return true;
}

function dropPeer() {
  clearTimeout(connectTimer);
  clearTimeout(restartTimer);
  if (peer !== null) {
    peer.close();
    peer = null;
  }
  inputChannel = null;
  controlChannel = null;
  geometries = [];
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

function offer(restart, reason) {
  const pc = peer;
  pc.createOffer(restart ? { iceRestart: true } : {})
    .then((description) => pc.setLocalDescription(description))
    .then(() => {
      if (peer === pc) {
        signal({ type: "offer", sdp: pc.localDescription.sdp });
      }
    })
    .catch(() => {
      if (peer === pc) {
        fallBack(reason);
      }
    });
}

function fingerprintOf(description) {
  const match = /^a=fingerprint:(.*)$/m.exec(description ? description.sdp : "");
  return match ? match[1].trim().toLowerCase() : "";
}

function ours(message) {
  return peer !== null && message.fingerprint === fingerprintOf(peer.localDescription);
}

function renewPeer() {
  recovering();
  dropPeer();
  startWebRTC();
}

function restart() {
  if (peer === null || ended) {
    return;
  }
  if (!iceUp(peer)) {
    recovering();
  }
  clearTimeout(restartTimer);
  clearTimeout(connectTimer);
  peer.restartIce();
  offer(true, "ice_timeout");
  const pc = peer;
  connectTimer = after(connectMs, () => {
    if (peer === pc && !iceUp(pc)) {
      renewPeer();
    }
  });
}

function scheduleRestart() {
  clearTimeout(restartTimer);
  restartTimer = after(restartMs, () => {
    if (peer !== null && peer.iceConnectionState === "disconnected") {
      restart();
    }
  });
}

function startWebRTC() {
  if (typeof RTCPeerConnection !== "function") {
    fallBack("no_candidates");
    return;
  }
  const pc = new RTCPeerConnection({ iceServers: [] });
  peer = pc;
  gatheredUsable = false;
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
    if (peer !== pc) {
      return;
    }
    if (event.candidate === null) {
      if (!gatheredUsable) {
        fallBack("no_candidates");
      }
    } else if (event.candidate.candidate && !placeholder(event.candidate.candidate)) {
      gatheredUsable = true;
    }
  });
  peer.addEventListener("iceconnectionstatechange", () => {
    if (peer !== pc) {
      return;
    }
    const state = peer.iceConnectionState;
    if (state === "connected" || state === "completed") {
      clearTimeout(connectTimer);
      clearTimeout(restartTimer);
      if (inputChannel !== null && inputChannel.readyState === "open") {
        ready();
      }
    } else if (state === "disconnected") {
      recovering();
      checkLiveness(pongWithinMs);
      scheduleRestart();
    } else if (state === "failed") {
      restart();
    }
  });
  connectTimer = after(connectMs, () => {
    if (peer === pc && peer.connectionState !== "connected") {
      fallBack("ice_timeout");
    }
  });
  offer(false, "no_candidates");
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
  } else if (message.type === "control" && message.message && message.message.type === "paste_missed") {
    input.pasteMissed(message.message);
  } else if (message.type === "ended") {
    end(message.outcome);
  } else if (message.type === "replaced") {
    finish(replacedText);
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

function receive(event) {
  clearTimeout(pongTimer);
  pongTimer = 0;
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
    attempt = 0;
    clearTimeout(handshakeTimer);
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
  address.protocol = "wss:";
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
      finish(replacedText);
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
  recovering();
  dropPeer();
  mode = "webrtc";
  clearTimeout(reconnectTimer);
  const wait = immediately || attempt === 0 ? 0 : Math.min(reconnectStepMs * 2 ** (attempt - 1), reconnectCapMs);
  reconnectTimer = setTimeout(reconnect, wait);
}

async function handoffGone() {
  try {
    const response = await fetch(location.href, { cache: "no-store", signal: AbortSignal.timeout(probeMs) });
    return response.status === 404;
  } catch {
    return false;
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
  signal({ type: "ping" });
  pongTimer = setTimeout(() => {
    pongTimer = 0;
    if (Date.now() - pongDue > lateMs) {
      checkLiveness(resumePongWithinMs);
    } else {
      abandon();
    }
  }, within);
}

function iceUp(pc) {
  return pc.iceConnectionState === "connected" || pc.iceConnectionState === "completed";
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
  if (mode !== "webrtc" || peer === null || iceUp(peer)) {
    return;
  }
  if (peer.remoteDescription !== null && peer.iceConnectionState !== "checking" && peer.iceConnectionState !== "new") {
    restart();
  } else {
    renewPeer();
  }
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

function shownSize() {
  if (shown === "frames") {
    return { width: jpegWidth, height: jpegHeight };
  }
  if (current === null) {
    return { width: 0, height: 0 };
  }
  return current.frame;
}

function toPage(x, y) {
  if (shown === "frames" || current === null) {
    return { x, y };
  }
  const { source, frame, device_pixel_ratio: ratio } = current;
  return {
    x: (source.x + (x * source.width) / frame.width) / ratio,
    y: (source.y + (y * source.height) / frame.height) / ratio,
  };
}

function toFrame(x, y) {
  if (shown === "frames" || current === null) {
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
  notice: document.getElementById("notice"),
  send,
  area: sendArea,
  shown: shownSize,
  toPage,
  toFrame,
});

doneButton.addEventListener("click", () => send({ type: "done" }));
cancelButton.addEventListener("click", () => send({ type: "cancel" }));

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
  if (mode === "webrtc" && peer !== null && peer.remoteDescription !== null && iceUp(peer)) {
    restart();
  }
});
setInterval(beat, pingEveryMs);
connect();
