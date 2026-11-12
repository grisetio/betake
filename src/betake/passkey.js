"use strict";

const pollMs = 1000;
const svgNamespace = "http://www.w3.org/2000/svg";

const statusLine = document.getElementById("status");
const goButton = document.getElementById("go");

function say(text) {
  statusLine.textContent = text;
}

function fromBase64url(text) {
  const padded = text.replace(/-/g, "+").replace(/_/g, "/").padEnd(Math.ceil(text.length / 4) * 4, "=");
  return Uint8Array.from(atob(padded), (character) => character.charCodeAt(0)).buffer;
}

function toBase64url(buffer) {
  let binary = "";
  for (const byte of new Uint8Array(buffer)) {
    binary += String.fromCharCode(byte);
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

async function post(url, body) {
  const response = await fetch(url, {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body ?? {}),
  });
  const answer = await response.json().catch(() => ({}));
  return { ok: response.ok, status: response.status, answer };
}

async function get(url) {
  const response = await fetch(url, { credentials: "same-origin" });
  const answer = await response.json().catch(() => ({}));
  return { ok: response.ok, status: response.status, answer };
}

function requestOptions(options) {
  const publicKey = { ...options.publicKey, challenge: fromBase64url(options.publicKey.challenge) };
  if (publicKey.allowCredentials) {
    publicKey.allowCredentials = publicKey.allowCredentials.map((item) => ({ ...item, id: fromBase64url(item.id) }));
  }
  return { publicKey };
}

function creationOptions(options) {
  const publicKey = {
    ...options.publicKey,
    challenge: fromBase64url(options.publicKey.challenge),
    user: { ...options.publicKey.user, id: fromBase64url(options.publicKey.user.id) },
  };
  if (publicKey.excludeCredentials) {
    publicKey.excludeCredentials = publicKey.excludeCredentials.map((item) => ({ ...item, id: fromBase64url(item.id) }));
  }
  return { publicKey };
}

function extensionResults(credential) {
  try {
    return credential.getClientExtensionResults();
  } catch {
    return {};
  }
}

function assertionJSON(credential) {
  const response = credential.response;
  return {
    id: credential.id,
    rawId: toBase64url(credential.rawId),
    type: credential.type,
    authenticatorAttachment: credential.authenticatorAttachment ?? undefined,
    clientExtensionResults: extensionResults(credential),
    response: {
      clientDataJSON: toBase64url(response.clientDataJSON),
      authenticatorData: toBase64url(response.authenticatorData),
      signature: toBase64url(response.signature),
      userHandle: response.userHandle ? toBase64url(response.userHandle) : undefined,
    },
  };
}

function attestationJSON(credential) {
  const response = credential.response;
  let transports = [];
  try {
    transports = response.getTransports?.() ?? [];
  } catch {
    transports = [];
  }
  return {
    id: credential.id,
    rawId: toBase64url(credential.rawId),
    type: credential.type,
    authenticatorAttachment: credential.authenticatorAttachment ?? undefined,
    clientExtensionResults: extensionResults(credential),
    response: {
      clientDataJSON: toBase64url(response.clientDataJSON),
      attestationObject: toBase64url(response.attestationObject),
      transports,
    },
  };
}

function handoffBase() {
  return location.pathname.replace(/devices$/, "");
}

async function assertFor(purpose) {
  const base = handoffBase();
  const options = await post(base + "options", { purpose });
  if (!options.ok) {
    throw new Error(options.answer.error ?? "the passkey request could not start");
  }
  const credential = await navigator.credentials.get(requestOptions(options.answer));
  return assertionJSON(credential);
}

async function runAssert() {
  goButton.disabled = true;
  say("Waiting for your passkey…");
  try {
    const assertion = await assertFor("view");
    const result = await post(handoffBase() + "assert", assertion);
    if (result.ok) {
      location.reload();
      return;
    }
    say(result.status === 409 ? "This view is open on another device. Release it there first." : "The passkey was not accepted.");
  } catch (error) {
    say(error.name === "NotAllowedError" ? "The passkey request was cancelled." : String(error.message ?? error));
  }
  goButton.disabled = false;
}

async function waitForState(base) {
  for (;;) {
    await new Promise((resolve) => setTimeout(resolve, pollMs));
    const result = await get(base + "state");
    if (!result.ok) {
      say("This link expired.");
      return;
    }
    if (result.answer.state === "stored") {
      say("Stored. This browser can now open the view.");
      return;
    }
    if (result.answer.state === "refused") {
      say("The code was not confirmed, so nothing was stored.");
      return;
    }
  }
}

async function runRegister() {
  goButton.disabled = true;
  const base = location.pathname.replace(/\/?$/, "/");
  try {
    const options = await post(base + "options");
    if (!options.ok) {
      say(options.answer.error ?? "This link has expired or was already used.");
      return;
    }
    say("Waiting for your passkey provider…");
    const credential = await navigator.credentials.create(creationOptions(options.answer));
    const result = await post(base + "credential", attestationJSON(credential));
    if (!result.ok) {
      say(result.answer.error ?? "The passkey was not accepted.");
      return;
    }
    const code = document.getElementById("code");
    code.textContent = result.answer.code;
    code.hidden = false;
    say("Confirm that this code matches the one shown where you started.");
    await waitForState(base);
  } catch (error) {
    say(error.name === "NotAllowedError" ? "The passkey request was cancelled. Run setup again for a new link." : String(error.message ?? error));
  }
}

async function runAdd() {
  goButton.disabled = true;
  const entered = document.getElementById("entered").value;
  const result = await post("/add", { code: entered });
  if (result.ok) {
    location.assign(result.answer.link);
    return;
  }
  say(result.answer.error ?? "This code is wrong, expired or already used.");
  goButton.disabled = false;
}

function drawQR(rows) {
  const svg = document.getElementById("qr");
  const quiet = 4;
  const size = rows.length + quiet * 2;
  svg.setAttribute("viewBox", `0 0 ${size} ${size}`);
  svg.replaceChildren();
  rows.forEach((row, y) => {
    [...row].forEach((cell, x) => {
      if (cell === "1") {
        const square = document.createElementNS(svgNamespace, "rect");
        square.setAttribute("x", String(x + quiet));
        square.setAttribute("y", String(y + quiet));
        square.setAttribute("width", "1");
        square.setAttribute("height", "1");
        svg.append(square);
      }
    });
  });
}

async function listDevices() {
  const list = document.getElementById("devices");
  const result = await get(handoffBase() + "devices/list");
  if (!result.ok) {
    say("This device does not hold the view.");
    return;
  }
  list.replaceChildren();
  for (const device of result.answer.devices) {
    const item = document.createElement("li");
    item.textContent = `${device.label} (${device.provider}, added ${device.added.slice(0, 10)})`;
    if (device.current) {
      item.textContent += " — this passkey";
    } else {
      const remove = document.createElement("button");
      remove.type = "button";
      remove.textContent = "Remove";
      remove.addEventListener("click", () => removeDevice(device.id));
      item.append(" ", remove);
    }
    list.append(item);
  }
}

async function removeDevice(id) {
  try {
    say("Verify your passkey to remove that device.");
    const credential = await assertFor("remove");
    const result = await post(handoffBase() + "devices/remove", { id, credential });
    say(result.ok ? "Removed." : result.answer.error ?? "The device was not removed.");
  } catch (error) {
    say(String(error.message ?? error));
  }
  await listDevices();
}

async function confirmPending() {
  const base = handoffBase();
  const confirm = document.getElementById("confirm");
  for (;;) {
    await new Promise((resolve) => setTimeout(resolve, pollMs));
    const pending = await get(base + "devices/pending");
    if (!pending.ok) {
      document.getElementById("offer").hidden = true;
      confirm.hidden = true;
      say("The link expired.");
      return;
    }
    if (pending.answer.state === "submitted") {
      document.getElementById("code").textContent = pending.answer.code;
      confirm.hidden = false;
      const choice = await new Promise((resolve) => {
        document.getElementById("accept").onclick = () => resolve(true);
        document.getElementById("reject").onclick = () => resolve(false);
      });
      confirm.hidden = true;
      const result = await post(base + "devices/confirm", { accept: choice });
      say(result.ok && choice ? "The new device is stored." : "Nothing was stored.");
      document.getElementById("offer").hidden = true;
      await listDevices();
      return;
    }
    if (pending.answer.state === "refused") {
      say("The new device's passkey was not accepted.");
      document.getElementById("offer").hidden = true;
      return;
    }
  }
}

async function runDevices() {
  goButton.disabled = true;
  try {
    say("Verify your passkey to add a device.");
    const credential = await assertFor("add");
    const result = await post(handoffBase() + "devices/add", credential);
    if (!result.ok) {
      say(result.answer.error ?? "No link was made.");
      goButton.disabled = false;
      return;
    }
    const link = document.getElementById("link");
    link.href = result.answer.link;
    link.textContent = result.answer.link;
    document.getElementById("entry").textContent = result.answer.entry;
    document.getElementById("addcode").textContent = result.answer.code;
    drawQR(result.answer.qr);
    document.getElementById("offer").hidden = false;
    say("Waiting for the new device…");
    await confirmPending();
  } catch (error) {
    say(String(error.message ?? error));
  }
  goButton.disabled = false;
}

const pages = { assert: runAssert, register: runRegister, add: runAdd, devices: runDevices };

if (!window.PublicKeyCredential && document.body.dataset.page !== "add") {
  say("This browser offers no passkeys here.");
  goButton.disabled = true;
} else {
  goButton.addEventListener("click", pages[document.body.dataset.page]);
  if (document.body.dataset.page === "devices") {
    listDevices();
  }
}
