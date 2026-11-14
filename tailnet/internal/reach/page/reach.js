"use strict";

const connectLimitMs = 15000;
const pingCount = 20;
const pingIntervalMs = 200;
const pingWaitMs = 2000;

const networkField = document.getElementById("network");
const microphoneField = document.getElementById("microphone");
const startButton = document.getElementById("start");
const copyButton = document.getElementById("copy");
const verdict = document.getElementById("verdict");
const log = document.getElementById("log");
const resultView = document.getElementById("result");

networkField.addEventListener("change", () => {
  startButton.disabled = networkField.value === "";
});

function note(text) {
  const item = document.createElement("li");
  item.textContent = text;
  log.append(item);
}

function isTailnetIPv4(address) {
  const parts = address.split(".").map(Number);
  return parts.length === 4 && parts[0] === 100 && parts[1] >= 64 && parts[1] <= 127;
}

function isPrivateIPv4(address) {
  const parts = address.split(".").map(Number);
  return (
    parts.length === 4 &&
    (parts[0] === 10 ||
      (parts[0] === 172 && parts[1] >= 16 && parts[1] <= 31) ||
      (parts[0] === 192 && parts[1] === 168))
  );
}

function classify(address, nodeAddress) {
  if (!address) {
    return "hidden";
  }
  if (address === nodeAddress) {
    return "node";
  }
  if (address.endsWith(".local")) {
    return "mdns";
  }
  if (isTailnetIPv4(address)) {
    return "tailnet-ipv4";
  }
  if (address.toLowerCase().startsWith("fd7a:115c:a1e0:")) {
    return "tailnet-ipv6";
  }
  if (isPrivateIPv4(address) || address.toLowerCase().startsWith("fe80:")) {
    return "lan";
  }
  return "other";
}

function answerCandidates(sdp) {
  return sdp
    .split(/\r?\n/)
    .filter((line) => line.startsWith("a=candidate:"))
    .map((line) => {
      const fields = line.slice("a=candidate:".length).split(" ");
      return { component: fields[1], protocol: fields[2], address: fields[4], type: fields[7] };
    })
    .filter((candidate) => candidate.component === "1");
}

function describeCandidate(candidate, nodeAddress) {
  if (!candidate) {
    return null;
  }
  return {
    type: candidate.candidateType,
    protocol: candidate.protocol,
    address: classify(candidate.address ?? candidate.ip, nodeAddress),
    networkType: candidate.networkType,
  };
}

async function selectedPair(peer, nodeAddress) {
  const report = await peer.getStats();
  const entries = [...report.values()];
  const transport = entries.find((entry) => entry.type === "transport" && entry.selectedCandidatePairId);
  const pair =
    (transport && report.get(transport.selectedCandidatePairId)) ||
    entries.find((entry) => entry.type === "candidate-pair" && entry.selected) ||
    entries.find((entry) => entry.type === "candidate-pair" && entry.nominated && entry.state === "succeeded");
  const pairStates = entries
    .filter((entry) => entry.type === "candidate-pair")
    .map((entry) => entry.state);
  const statsLocalCandidates = entries
    .filter((entry) => entry.type === "local-candidate")
    .map((entry) => describeCandidate(entry, nodeAddress));
  const statsRemoteCandidates = entries.filter((entry) => entry.type === "remote-candidate").length;
  if (!pair) {
    return { selected: null, pairStates, statsLocalCandidates, statsRemoteCandidates };
  }
  return {
    statsLocalCandidates,
    statsRemoteCandidates,
    selected: {
      local: describeCandidate(report.get(pair.localCandidateId), nodeAddress),
      remote: describeCandidate(report.get(pair.remoteCandidateId), nodeAddress),
      currentRoundTripTimeMs:
        pair.currentRoundTripTime === undefined ? null : Math.round(pair.currentRoundTripTime * 1000),
    },
    pairStates,
  };
}

function waitForOpen(channel, limitMs) {
  return new Promise((resolve) => {
    const timer = setTimeout(() => resolve(false), limitMs);
    channel.addEventListener("open", () => {
      clearTimeout(timer);
      resolve(true);
    });
  });
}

function percentile(sorted, fraction) {
  return sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * fraction))];
}

async function ping(channel, pending) {
  const rtts = [];
  for (let seq = 0; seq < pingCount; seq += 1) {
    const sent = performance.now();
    const answered = new Promise((resolve) => pending.set(seq, resolve));
    channel.send(JSON.stringify({ type: "ping", seq }));
    const arrived = await Promise.race([
      answered,
      new Promise((resolve) => setTimeout(() => resolve(null), pingWaitMs)),
    ]);
    pending.delete(seq);
    if (arrived !== null) {
      rtts.push(arrived - sent);
    }
    await new Promise((resolve) => setTimeout(resolve, pingIntervalMs));
  }
  const sorted = [...rtts].sort((a, b) => a - b);
  return {
    sent: pingCount,
    received: sorted.length,
    medianMs: sorted.length ? Math.round(percentile(sorted, 0.5) * 10) / 10 : null,
    p95Ms: sorted.length ? Math.round(percentile(sorted, 0.95) * 10) / 10 : null,
    maxMs: sorted.length ? Math.round(sorted[sorted.length - 1] * 10) / 10 : null,
  };
}

async function askForMicrophone() {
  try {
    const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
    for (const track of stream.getTracks()) {
      track.stop();
    }
    return "granted";
  } catch (error) {
    return `refused: ${error.name}`;
  }
}

async function run() {
  const started = performance.now();
  const since = () => Math.round(performance.now() - started);
  const result = {
    network: networkField.value,
    userAgent: navigator.userAgent,
    ok: false,
    states: [],
    localCandidates: [],
  };
  if (microphoneField.checked) {
    result.microphone = await askForMicrophone();
    note(`Microphone ${result.microphone}`);
  }
  const peer = new RTCPeerConnection({ iceServers: [] });
  peer.addEventListener("icegatheringstatechange", () => {
    result.states.push({ atMs: since(), gathering: peer.iceGatheringState });
  });
  peer.addEventListener("icecandidate", (event) => {
    if (event.candidate === null) {
      return;
    }
    const candidate = event.candidate;
    result.localCandidates.push({
      atMs: since(),
      component: candidate.component,
      type: candidate.type,
      protocol: candidate.protocol,
      address: classify(candidate.address, null),
    });
  });
  peer.addEventListener("iceconnectionstatechange", () => {
    result.states.push({ atMs: since(), ice: peer.iceConnectionState });
    note(`ICE ${peer.iceConnectionState} at ${since()} ms`);
  });
  peer.addEventListener("connectionstatechange", () => {
    result.states.push({ atMs: since(), connection: peer.connectionState });
  });
  const channel = peer.createDataChannel("probe", { ordered: true });
  const pending = new Map();
  channel.addEventListener("message", (event) => {
    const message = JSON.parse(event.data);
    if (message.type === "pong" && pending.has(message.seq)) {
      pending.get(message.seq)(performance.now());
    } else if (message.type === "path") {
      result.path = { kind: message.kind, region: message.region };
    }
  });
  let nodeAddress = null;
  try {
    const offer = await peer.createOffer();
    await peer.setLocalDescription(offer);
    note("Offer sent");
    const response = await fetch("/offer", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ type: offer.type, sdp: offer.sdp }),
    });
    if (!response.ok) {
      throw new Error(`offer refused: ${response.status} ${await response.text()}`);
    }
    const answer = await response.json();
    const candidates = answerCandidates(answer.sdp);
    nodeAddress = candidates.length ? candidates[0].address : null;
    result.answerCandidates = candidates.map((candidate) => ({
      type: candidate.type,
      protocol: candidate.protocol,
      address: classify(candidate.address, null),
    }));
    await peer.setRemoteDescription(answer);
    note("Answer applied");
    if (await waitForOpen(channel, connectLimitMs)) {
      result.connectMs = since();
      note(`Data channel open at ${result.connectMs} ms`);
      result.rtt = await ping(channel, pending);
      note(`Round trip median ${result.rtt.medianMs} ms over ${result.rtt.received}/${result.rtt.sent}`);
      result.ok = result.rtt.received > 0;
    } else {
      note(`No data channel after ${connectLimitMs} ms`);
    }
  } catch (error) {
    result.error = String(error);
    note(result.error);
  }
  Object.assign(result, await selectedPair(peer, nodeAddress).catch((error) => ({ statsError: String(error) })));
  peer.close();
  return result;
}

startButton.addEventListener("click", async () => {
  startButton.disabled = true;
  networkField.disabled = true;
  microphoneField.disabled = true;
  log.replaceChildren();
  resultView.textContent = "";
  copyButton.hidden = true;
  verdict.textContent = "Running…";
  const result = await run();
  verdict.textContent = result.ok ? "Connected" : "Did not connect";
  const text = JSON.stringify(result, null, 2);
  resultView.textContent = text;
  copyButton.hidden = false;
  copyButton.onclick = () => navigator.clipboard.writeText(text);
  const sent = await fetch("/result", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(result),
  }).catch(() => null);
  note(sent && sent.ok ? "Result sent to the terminal" : "Result not sent; copy it instead");
  startButton.disabled = false;
  networkField.disabled = false;
  microphoneField.disabled = false;
});
