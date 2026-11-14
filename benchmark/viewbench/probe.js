(() => {
  if (window.__vb) {
    return;
  }
  const epoch = () => performance.timeOrigin + performance.now();
  const P = {
    sends: [],
    frames: [],
    stats: [],
    status: [],
    controls: [],
    stills: [],
    stillDraws: [],
    areas: [],
    events: [],
    sockets: [],
    pcs: [],
    geometry: null,
    geometries: [],
    errors: [],
    raf: [],
  };
  window.__vb = P;
  P.epoch = epoch;
  P.offset = () => {
    const samples = [];
    for (let i = 0; i < 21; i += 1) {
      samples.push(Date.now() - epoch());
    }
    samples.sort((a, b) => a - b);
    return samples[10];
  };
  P.drain = () => {
    const out = {};
    for (const key of ["sends", "frames", "stats", "status", "controls", "stills", "stillDraws", "areas", "events", "sockets", "errors", "raf"]) {
      out[key] = P[key];
      P[key] = [];
    }
    out.now = epoch();
    out.offset = P.offset();
    return out;
  };

  const keepGeometry = (message) => {
    P.geometry = message;
    P.geometries.push(message);
    if (P.geometries.length > 32) {
      P.geometries.shift();
    }
  };

  const NativePeer = window.RTCPeerConnection;
  function Peer(...args) {
    const peer = new NativePeer(...args);
    P.pcs.push(peer);
    for (const name of ["connectionstatechange", "iceconnectionstatechange"]) {
      peer.addEventListener(name, () => P.sockets.push({ t: epoch(), k: name, state: name === "connectionstatechange" ? peer.connectionState : peer.iceConnectionState }));
    }
    peer.addEventListener("icegatheringstatechange", () => P.sockets.push({ t: epoch(), k: "icegathering", state: peer.iceGatheringState }));
    peer.addEventListener("track", () => P.sockets.push({ t: epoch(), k: "track" }));
    return peer;
  }
  const watchTransports = (peer) => {
    const sctp = peer.sctp;
    if (!sctp || sctp.__vbWatched) {
      return;
    }
    sctp.__vbWatched = true;
    sctp.addEventListener("statechange", () => P.sockets.push({ t: epoch(), k: "sctp", state: sctp.state }));
    const dtls = sctp.transport;
    dtls.addEventListener("statechange", () => P.sockets.push({ t: epoch(), k: "dtls", state: dtls.state }));
    P.sockets.push({ t: epoch(), k: "dtls", state: dtls.state });
  };
  const setRemoteDescription = NativePeer.prototype.setRemoteDescription;
  NativePeer.prototype.setRemoteDescription = function (...args) {
    const peer = this;
    P.sockets.push({ t: epoch(), k: "set_remote" });
    return setRemoteDescription.apply(peer, args).then((value) => {
      P.sockets.push({ t: epoch(), k: "remote_set" });
      watchTransports(peer);
      return value;
    });
  };
  Peer.prototype = NativePeer.prototype;
  Object.setPrototypeOf(Peer, NativePeer);
  window.RTCPeerConnection = Peer;

  const createDataChannel = NativePeer.prototype.createDataChannel;
  NativePeer.prototype.createDataChannel = function (label, options) {
    const channel = createDataChannel.call(this, label, options);
    channel.addEventListener("open", () => P.sockets.push({ t: epoch(), k: "channel_open", label }));
    channel.addEventListener("close", () => P.sockets.push({ t: epoch(), k: "channel_close", label }));
    if (label === "control") {
      channel.addEventListener("message", (event) => {
        try {
          const message = JSON.parse(event.data);
          if (message.type === "geometry") {
            keepGeometry(message);
            P.controls.push({ t: epoch(), type: "geometry", geometry: message });
          } else {
            P.controls.push({ t: epoch(), type: message.type, kind: message.kind });
          }
        } catch (error) {
          P.errors.push(String(error));
        }
      });
    } else if (label === "still") {
      channel.addEventListener("message", (event) => {
        if (typeof event.data === "string") {
          try {
            const message = JSON.parse(event.data);
            P.stills.push({ t: epoch(), k: "header", bytes: message.bytes, rtp: message.rtp });
          } catch (error) {
            P.errors.push(String(error));
          }
        } else {
          P.stills.push({ t: epoch(), k: "chunk", n: event.data.byteLength });
        }
      });
    }
    return channel;
  };

  const areaReport = (message, via) => {
    if (!message || message.type !== "area") {
      return false;
    }
    const dropped = window.__vbNoFit === true;
    P.areas.push({ t: epoch(), width: message.width, height: message.height, via, dropped });
    return dropped;
  };

  const send = RTCDataChannel.prototype.send;
  RTCDataChannel.prototype.send = function (data) {
    if (this.label === "input") {
      P.sends.push({ t: epoch(), m: String(data), buffered: this.bufferedAmount, via: "rtc" });
    } else if (this.label === "control" && typeof data === "string") {
      let message = null;
      try {
        message = JSON.parse(data);
      } catch (error) {
        P.errors.push(String(error));
      }
      if (areaReport(message, "rtc")) {
        return undefined;
      }
    }
    return send.call(this, data);
  };

  const NativeSocket = window.WebSocket;
  function Socket(...args) {
    const socket = new NativeSocket(...args);
    P.sockets.push({ t: epoch(), k: "ws_new" });
    socket.addEventListener("open", () => P.sockets.push({ t: epoch(), k: "ws_open" }));
    socket.addEventListener("close", (event) => P.sockets.push({ t: epoch(), k: "ws_close", code: event.code }));
    socket.addEventListener("message", (event) => {
      if (typeof event.data === "string") {
        try {
          const message = JSON.parse(event.data);
          if (message.type === "geometry") {
            keepGeometry(message);
            P.controls.push({ t: epoch(), type: "geometry", via: "ws", geometry: message });
          } else if (message.type === "answer" || message.type === "handoff") {
            P.sockets.push({ t: epoch(), k: `ws_${message.type}` });
          } else {
            P.controls.push({ t: epoch(), type: message.type, via: "ws", outcome: message.outcome });
          }
        } catch (error) {
          P.errors.push(String(error));
        }
      } else {
        P.controls.push({ t: epoch(), type: "jpeg", via: "ws", bytes: event.data.byteLength });
      }
    });
    const wsSend = socket.send.bind(socket);
    socket.send = (data) => {
      try {
        const message = JSON.parse(data);
        if (message.type === "offer") {
          P.sockets.push({ t: epoch(), k: "ws_offer" });
        } else if (message.type === "input") {
          P.sends.push({ t: epoch(), m: JSON.stringify(message.message), buffered: socket.bufferedAmount, via: "ws" });
        } else if (message.type === "report" && areaReport(message.message, "ws")) {
          return undefined;
        }
      } catch (error) {
        P.errors.push(String(error));
      }
      return wsSend(data);
    };
    return socket;
  }
  Socket.prototype = NativeSocket.prototype;
  Object.assign(Socket, { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 });
  window.WebSocket = Socket;

  const drawImage = CanvasRenderingContext2D.prototype.drawImage;
  CanvasRenderingContext2D.prototype.drawImage = function (...args) {
    if (this.canvas && this.canvas.id === "still") {
      P.stillDraws.push({ t: epoch(), w: this.canvas.width, h: this.canvas.height });
    }
    return drawImage.apply(this, args);
  };

  for (const kind of ["pointerdown", "pointermove", "pointerup", "pointercancel", "mousedown", "mouseup", "wheel", "keydown", "keyup", "beforeinput"]) {
    addEventListener(kind, (event) => {
      if (kind === "pointermove" && event.pointerType !== "touch" && event.buttons === 0 && P.events.length && P.events[P.events.length - 1].k === "pointermove" && epoch() - P.events[P.events.length - 1].t < 2) {
        return;
      }
      P.events.push({
        k: kind,
        t: epoch(),
        ts: performance.timeOrigin + event.timeStamp,
        x: event.clientX,
        y: event.clientY,
        type: event.pointerType,
        key: event.key,
        input: event.inputType,
      });
    }, { capture: true, passive: true });
  }

  const canvas = document.createElement("canvas");
  const sampling = canvas.getContext("2d", { willReadFrequently: true });

  const rtpAfter = (a, b) => ((a - b) | 0) > 0;

  function geometryFor(rtp, width, height) {
    let byRtp = null;
    let bySize = null;
    for (const candidate of P.geometries) {
      if (rtp === undefined || !rtpAfter(candidate.rtp, rtp)) {
        byRtp = candidate;
      }
      if (candidate.frame.width === width && candidate.frame.height === height) {
        bySize = candidate;
      }
    }
    if (byRtp && byRtp.frame.width === width && byRtp.frame.height === height) {
      return byRtp;
    }
    return bySize || byRtp || P.geometry;
  }

  function stripLayout(geometry) {
    const base = window.__vbLayout;
    if (!base) {
      return null;
    }
    const width = Math.round(geometry.source.width / geometry.device_pixel_ratio);
    const cell = Math.max(base.min_cell, Math.floor(width / base.cells));
    const height = Math.max(base.min_height, Math.min(base.max_height, cell));
    return { cells: base.cells, count: base.count, cell, height, width };
  }

  function stageSize() {
    const stage = document.getElementById("stage");
    if (!stage) {
      return [null, null];
    }
    return [parseFloat(stage.style.width) || 0, parseFloat(stage.style.height) || 0];
  }

  function sample(video, width, height, geometry) {
    const layout = geometry ? stripLayout(geometry) : null;
    if (!layout || !width || !height) {
      return null;
    }
    const { source, frame, device_pixel_ratio: ratio } = geometry;
    const sx = width / frame.width;
    const sy = height / frame.height;
    const toX = (x) => ((x * ratio - source.x) * frame.width / source.width) * sx;
    const toY = (y) => ((y * ratio - source.y) * frame.height / source.height) * sy;
    const stripsHeight = layout.height * layout.count;
    const top = Math.max(0, Math.floor(toY(0)));
    const bottom = Math.min(height, Math.ceil(toY(stripsHeight)));
    const left = Math.max(0, Math.floor(toX(0)));
    const right = Math.min(width, Math.ceil(toX(layout.cell * layout.cells)));
    const scale = 4;
    const cw = Math.max(1, Math.ceil((right - left) / scale));
    const ch = Math.max(1, Math.ceil((bottom - top) / scale));
    if (canvas.width !== cw || canvas.height !== ch) {
      canvas.width = cw;
      canvas.height = ch;
    }
    sampling.drawImage(video, left, top, right - left, bottom - top, 0, 0, cw, ch);
    const pixels = sampling.getImageData(0, 0, cw, ch).data;
    const levels = new Uint8Array(layout.count * layout.cells);
    for (let row = 0; row < layout.count; row += 1) {
      const cy = Math.floor((toY((row + 0.5) * layout.height) - top) / scale);
      for (let cell = 0; cell < layout.cells; cell += 1) {
        const cx = Math.floor((toX((cell + 0.5) * layout.cell) - left) / scale);
        let sum = 0;
        let n = 0;
        for (let dy = -1; dy <= 1; dy += 1) {
          for (let dx = -1; dx <= 1; dx += 1) {
            const x = Math.min(cw - 1, Math.max(0, cx + dx));
            const y = Math.min(ch - 1, Math.max(0, cy + dy));
            const i = (y * cw + x) * 4;
            sum += (pixels[i] + pixels[i + 1] + pixels[i + 2]) / 3;
            n += 1;
          }
        }
        levels[row * layout.cells + cell] = Math.round(sum / n);
      }
    }
    return btoa(String.fromCharCode(...levels));
  }

  function watchVideo(video) {
    const onFrame = (now, metadata) => {
      const record = {
        t: epoch(),
        now: performance.timeOrigin + now,
        shown: performance.timeOrigin + metadata.expectedDisplayTime,
        presented: performance.timeOrigin + metadata.presentationTime,
        received: metadata.receiveTime === undefined ? null : performance.timeOrigin + metadata.receiveTime,
        rtp: metadata.rtpTimestamp,
        count: metadata.presentedFrames,
        processing: metadata.processingDuration,
        w: metadata.width,
        h: metadata.height,
      };
      const [stageWidth, stageHeight] = stageSize();
      record.sw = stageWidth;
      record.sh = stageHeight;
      try {
        const geometry = geometryFor(metadata.rtpTimestamp, metadata.width, metadata.height);
        if (geometry) {
          record.gw = geometry.frame.width;
          record.gh = geometry.frame.height;
          record.lw = Math.round(geometry.source.width / geometry.device_pixel_ratio);
        }
        record.lv = sample(video, metadata.width, metadata.height, geometry);
      } catch (error) {
        P.errors.push(String(error));
      }
      P.frames.push(record);
      video.requestVideoFrameCallback(onFrame);
    };
    video.requestVideoFrameCallback(onFrame);
  }

  async function sampleStats() {
    const peer = P.pcs[P.pcs.length - 1];
    if (!peer || peer.connectionState === "closed") {
      return;
    }
    const report = await peer.getStats();
    const entry = { t: epoch() };
    let pairId = null;
    report.forEach((stat) => {
      if (stat.type === "transport" && stat.selectedCandidatePairId) {
        pairId = stat.selectedCandidatePairId;
      }
    });
    report.forEach((stat) => {
      if (stat.type === "inbound-rtp" && stat.kind === "video") {
        entry.video = {
          fps: stat.framesPerSecond, decoded: stat.framesDecoded, dropped: stat.framesDropped, received: stat.framesReceived,
          jitter_buffer_delay: stat.jitterBufferDelay, jitter_buffer_emitted: stat.jitterBufferEmittedCount,
          decode_time: stat.totalDecodeTime, width: stat.frameWidth, height: stat.frameHeight,
          nack: stat.nackCount, pli: stat.pliCount, fir: stat.firCount, lost: stat.packetsLost, packets: stat.packetsReceived,
          bytes: stat.bytesReceived, freezes: stat.freezeCount, freeze_duration: stat.totalFreezesDuration,
          pauses: stat.pauseCount, processing_delay: stat.totalProcessingDelay, decoder: stat.decoderImplementation,
          keyframes: stat.keyFramesDecoded,
        };
      } else if (stat.type === "candidate-pair" && stat.id === pairId) {
        entry.pair = { rtt: stat.currentRoundTripTime, sent: stat.bytesSent, received: stat.bytesReceived, state: stat.state, total_rtt: stat.totalRoundTripTime, responses: stat.responsesReceived };
      } else if (stat.type === "data-channel") {
        entry.channels = entry.channels || {};
        entry.channels[stat.label] = { sent: stat.bytesSent, received: stat.bytesReceived, messages_sent: stat.messagesSent };
      }
    });
    P.stats.push(entry);
  }

  setInterval(() => {
    sampleStats().catch((error) => P.errors.push(String(error)));
  }, 500);

  addEventListener("DOMContentLoaded", () => {
    const status = document.getElementById("status");
    if (status) {
      P.status.push({ t: epoch(), text: status.textContent });
      new MutationObserver(() => P.status.push({ t: epoch(), text: status.textContent })).observe(status, { childList: true, characterData: true, subtree: true });
    }
    const video = document.getElementById("video");
    if (video && typeof video.requestVideoFrameCallback === "function") {
      watchVideo(video);
    }
    P.sockets.push({ t: epoch(), k: "dom_ready", visibility: document.visibilityState });
  });
  addEventListener("load", () => {
    const origin = performance.timeOrigin;
    const [navigation] = performance.getEntriesByType("navigation");
    if (navigation) {
      P.sockets.push({ t: origin + navigation.requestStart, k: "page_request" });
      P.sockets.push({ t: origin + navigation.responseEnd, k: "page_loaded", protocol: navigation.nextHopProtocol });
    }
    for (const entry of performance.getEntriesByType("resource")) {
      const name = entry.name.split("?")[0].split("/").pop();
      if (["view.js", "input.js", "view.css"].includes(name)) {
        P.sockets.push({ t: origin + entry.responseEnd, k: "asset_loaded", label: name, protocol: entry.nextHopProtocol });
      }
    }
  });
  let rafCount = 0;
  let rafSince = epoch();
  const countFrames = () => {
    rafCount += 1;
    requestAnimationFrame(countFrames);
  };
  requestAnimationFrame(countFrames);
  setInterval(() => {
    const now = epoch();
    P.raf.push({ t: now, n: rafCount, ms: now - rafSince, visibility: document.visibilityState });
    rafCount = 0;
    rafSince = now;
  }, 500);
  document.addEventListener("visibilitychange", () => P.sockets.push({ t: epoch(), k: "visibility", state: document.visibilityState }));
  document.addEventListener("freeze", () => P.sockets.push({ t: epoch(), k: "freeze" }));
  document.addEventListener("resume", () => P.sockets.push({ t: epoch(), k: "resume" }));
})();
