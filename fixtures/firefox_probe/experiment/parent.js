"use strict";

/* global ExtensionAPI, Services, ChromeUtils, Cc, Ci */

const { setTimeout } = ChromeUtils.importESModule(
  "resource://gre/modules/Timer.sys.mjs"
);

const NATIVE_MESSAGES = { move: 3, down: 1, up: 2 };
const CONFIG_PREF = "betake.probe.config";
const MANIFEST_NAME = "betake-patches.json";
const CAPTURE_CONTRACT = "@mozilla.org/widget/headless-frame-capture;1";
const CAPTURE_WAIT_MS = 5000;
const CAPTURE_POINTS = { source: [100, 70], accept: [400, 100], page: [250, 300] };
const TAB_SWITCH_POLL_MS = 20;

const PREF_READERS = {
  [Ci.nsIPrefBranch.PREF_STRING]: name => Services.prefs.getStringPref(name),
  [Ci.nsIPrefBranch.PREF_INT]: name => Services.prefs.getIntPref(name),
  [Ci.nsIPrefBranch.PREF_BOOL]: name => Services.prefs.getBoolPref(name),
};
const REPORTED_PREF_BRANCHES = ["termsofuse.", "datareporting.policy."];

const delay = ms => new Promise(resolve => setTimeout(resolve, ms));

async function shown(win, browser) {
  while (win.gBrowser._switcher || win.gBrowser.selectedBrowser !== browser) {
    await delay(TAB_SWITCH_POLL_MS);
  }
}

const ENCODE_START_WAIT_MS = 5000;
const ENCODE_STILL_WAIT_MS = 4000;
const ENCODE_QUIET_MS = 400;
const ENCODE_POLL_MS = 10;
const DECODE_QUEUE = 8;
const FLAT_POINTS = {
  red: [[50, 50], [200, 40, 40]],
  green: [[150, 50], [40, 180, 60]],
  blue: [[250, 50], [50, 70, 200]],
  grey: [[350, 50], [128, 128, 128]],
};
const PATTERN_ORIGIN = [0, 120];
const PATTERN_SIZE = [256, 128];

function patternPixel(x, y) {
  return [(x * 7 + y * 13) & 255, ((x * 3) ^ (y * 5)) & 255, (x + y * 11) & 255];
}

function readBytes(stream) {
  const input = Cc["@mozilla.org/binaryinputstream;1"].createInstance(
    Ci.nsIBinaryInputStream
  );
  input.setInputStream(stream);
  const length = stream.available();
  const buffer = new ArrayBuffer(length);
  input.readArrayBuffer(length, buffer);
  return new Uint8Array(buffer);
}

function quantile(values, share) {
  if (!values.length) {
    return null;
  }
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.min(sorted.length - 1, Math.floor(share * sorted.length))];
}

async function untilTrue(test, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (!test()) {
    if (Date.now() > deadline) {
      return false;
    }
    await delay(ENCODE_POLL_MS);
  }
  return true;
}

function pixelsOf(win, source, width, height) {
  const canvas = new win.OffscreenCanvas(width, height);
  const drawing = canvas.getContext("2d", { willReadFrequently: true });
  drawing.imageSmoothingQuality = "high";
  drawing.drawImage(source, 0, 0, width, height);
  return drawing.getImageData(0, 0, width, height).data;
}

function compared(a, b) {
  let differing = 0;
  let largest = 0;
  let squared = 0;
  for (let i = 0; i < a.length; i += 4) {
    let pixel = 0;
    for (let c = 0; c < 3; c++) {
      const difference = Math.abs(a[i + c] - b[i + c]);
      pixel = Math.max(pixel, difference);
      squared += difference * difference;
    }
    if (pixel) {
      differing += 1;
    }
    largest = Math.max(largest, pixel);
  }
  const mse = squared / ((a.length / 4) * 3);
  return {
    differing,
    largest,
    psnr: mse ? 10 * Math.log10((255 * 255) / mse) : null,
  };
}

async function decodeUnits(win, units, keptTimestamp) {
  const first = units.findIndex(unit => unit.key);
  if (first < 0) {
    return { error: "no key unit" };
  }
  let output = 0;
  let kept = null;
  let failure = null;
  const decoder = new win.VideoDecoder({
    output: frame => {
      output += 1;
      if (frame.timestamp === keptTimestamp) {
        if (kept) {
          kept.close();
        }
        kept = frame;
      } else {
        frame.close();
      }
    },
    error: error => {
      failure = String(error && error.message || error);
    },
  });
  const configuration = {
    codec: `avc1.${units[first].profile}`,
    optimizeForLatency: true,
  };
  const support = await win.VideoDecoder.isConfigSupported(configuration);
  if (!support.supported) {
    return { error: `decoder unsupported for ${configuration.codec}` };
  }
  decoder.configure(configuration);
  const decoded = units.slice(first);
  for (const unit of decoded) {
    decoder.decode(
      new win.EncodedVideoChunk({
        type: unit.key ? "key" : "delta",
        timestamp: unit.timestampUs,
        data: unit.bytes,
      })
    );
    while (decoder.decodeQueueSize > DECODE_QUEUE) {
      await delay(1);
    }
  }
  try {
    await decoder.flush();
  } catch (error) {
    failure = failure || String(error && error.message || error);
  }
  decoder.close();
  return { kept, output, failure, skipped: first, fed: decoded.length };
}

async function awaitReport(win, server, name) {
  const deadline = Date.now() + ENCODE_START_WAIT_MS;
  while (Date.now() < deadline) {
    const response = await win.fetch(`${server}/await/${name}`, { cache: "no-store" });
    if (response.status === 200) {
      return response.json();
    }
    await delay(ENCODE_POLL_MS);
  }
  return null;
}

async function settleAndStill(win, plan, units, stills) {
  const settledAt = win.performance.now();
  await win.fetch(`${plan.server}/report/settle`, { method: "POST", body: "{}" });
  await untilTrue(() => {
    const last = units.length ? units[units.length - 1] : null;
    const still = stills.length ? stills[stills.length - 1] : null;
    return (
      still &&
      still.at > settledAt &&
      (!plan.video || (last && still.composite >= last.composite))
    );
  }, ENCODE_STILL_WAIT_MS);
  const counted = units.length + stills.length;
  await delay(ENCODE_QUIET_MS);
  return { settledAt, late: units.length + stills.length - counted };
}

async function reencodeStill(session, plan, units, stills) {
  const still = stills[stills.length - 1];
  const requested = units.length;
  session.configure(plan.bitrate || 0, plan.maxFps || 0);
  session.requestKeyFrame();
  await untilTrue(
    () => units.slice(requested).some(unit => unit.key && unit.composite === still.composite),
    ENCODE_START_WAIT_MS
  );
  return units.slice(requested).map(unitSummary);
}

async function stillChecks(win, browser, ratio, still) {
  const [x, y, width, height] = still.rect;
  const bitmap = await win.createImageBitmap(new win.Blob([still.bytes], { type: "image/png" }));
  const pixels = pixelsOf(win, bitmap, width, height);
  const snapshot = await browser.browsingContext.currentWindowGlobal.drawSnapshot(
    new win.DOMRect(x / ratio, y / ratio, width / ratio, height / ratio),
    ratio,
    "rgb(255,255,255)"
  );
  const reference = compared(pixels, pixelsOf(win, snapshot, width, height));
  let patternChecked = 0;
  let patternDiffering = 0;
  const [px, py] = [PATTERN_ORIGIN[0] * ratio - x, PATTERN_ORIGIN[1] * ratio - y];
  for (let row = 0; row < PATTERN_SIZE[1]; row++) {
    for (let column = 0; column < PATTERN_SIZE[0]; column++) {
      const sx = px + column;
      const sy = py + row;
      if (sx < 0 || sy < 0 || sx >= width || sy >= height) {
        continue;
      }
      const at = (sy * width + sx) * 4;
      const expected = patternPixel(column, row);
      patternChecked += 1;
      if (expected.some((value, c) => pixels[at + c] !== value)) {
        patternDiffering += 1;
      }
    }
  }
  return {
    bitmap: [bitmap.width, bitmap.height],
    reference,
    pattern: { checked: patternChecked, differing: patternDiffering },
    pixels,
  };
}

function flatColours(pixels, width, scale, origin) {
  const found = {};
  for (const [name, [[cx, cy], expected]] of Object.entries(FLAT_POINTS)) {
    const x = Math.round(cx * scale - origin[0]);
    const y = Math.round(cy * scale - origin[1]);
    const at = (y * width + x) * 4;
    found[name] = { pixel: Array.from(pixels.slice(at, at + 3)), expected };
  }
  return found;
}

function encodedListener(units, stills, clock) {
  return {
    QueryInterface: ChromeUtils.generateQI(["nsIHeadlessEncodedFrameListener"]),
    onUnit(stream, composite, timestampUs, key, width, height, profile, sx, sy, sw, sh, encodedMs) {
      units.push({
        at: clock(),
        bytes: readBytes(stream),
        composite,
        timestampUs,
        key,
        width,
        height,
        profile,
        source: [sx, sy, sw, sh],
        encodedMs,
      });
    },
    onStill(stream, composite, x, y, width, height, encodedMs) {
      stills.push({
        at: clock(),
        bytes: readBytes(stream),
        composite,
        rect: [x, y, width, height],
        encodedMs,
      });
    },
  };
}

function unitSummary(unit) {
  return {
    at: unit.at,
    size: unit.bytes.length,
    composite: unit.composite,
    timestampUs: unit.timestampUs,
    key: unit.key,
    encodedMs: unit.encodedMs,
  };
}

function firstCapturedAfter(units, at) {
  return units.find(unit => unit.at - unit.encodedMs > at) || null;
}

this.probe = class extends ExtensionAPI {
  getAPI(context) {
    return {
      probe: {
        async config() {
          return Services.prefs.getStringPref(CONFIG_PREF, "{}");
        },
        async manifest() {
          const file = Services.dirsvc.get("GreD", Ci.nsIFile);
          file.append(MANIFEST_NAME);
          if (!file.exists()) {
            return null;
          }
          return IOUtils.readUTF8(file.path);
        },
        async dialogs() {
          const windows = [];
          for (const win of Services.wm.getEnumerator(null)) {
            const doc = win.document;
            const modal = doc.getElementById("window-modal-dialog");
            windows.push({
              href: doc.location.href,
              modalOpen: Boolean(modal && modal.open),
              frames: Array.from(
                doc.querySelectorAll("#window-modal-dialog browser, browser.dialogFrame"),
                frame => (frame.currentURI && frame.currentURI.spec) || frame.getAttribute("src")
              ),
            });
          }
          const prefs = {};
          for (const branch of REPORTED_PREF_BRANCHES) {
            for (const name of Services.prefs.getChildList(branch)) {
              const read = PREF_READERS[Services.prefs.getPrefType(name)];
              if (read) {
                prefs[name] = read(name);
              }
            }
          }
          return { version: Services.appinfo.version, windows, prefs };
        },
        async mouse(tabId, steps) {
          const headless = Cc["@mozilla.org/gfx/info;1"].getService(Ci.nsIGfxInfo).isHeadless;
          if (!headless) {
            throw new Error("native mouse synthesis needs headless mode");
          }
          const tab = context.extension.tabManager.get(tabId).nativeTab;
          const browser = tab.linkedBrowser;
          const win = tab.ownerDocument.defaultView;
          await shown(win, browser);
          let sent = 0;
          for (const step of steps) {
            if (step.delayMs) {
              await delay(step.delayMs);
            }
            const rect = browser.getBoundingClientRect();
            const scale = win.devicePixelRatio;
            const x = Math.round((win.mozInnerScreenX + rect.left + step.x) * scale);
            const y = Math.round((win.mozInnerScreenY + rect.top + step.y) * scale);
            win.windowUtils.sendNativeMouseEvent(
              x, y, NATIVE_MESSAGES[step.type], step.button || 0, 0, null, null
            );
            sent += 1;
          }
          return sent;
        },
        async encode(tabId, plan) {
          try {
            const tab = context.extension.tabManager.get(tabId).nativeTab;
            const browser = tab.linkedBrowser;
            const win = tab.ownerDocument.defaultView;
            const factory = Cc[CAPTURE_CONTRACT];
            if (!factory || !Ci.nsIHeadlessFrameCapture || !Ci.nsIHeadlessEncodedFrameListener) {
              return { error: "absent" };
            }
            await shown(win, browser);
            const clock = () => win.performance.now();
            const mark = name =>
              win.fetch(`${plan.server}/report/${name}`, {
                method: "POST",
                body: JSON.stringify(clock()),
              });
            const box = browser.getBoundingClientRect();
            const ratio = win.devicePixelRatio;
            const region = [
              Math.round(box.left * ratio),
              Math.round(box.top * ratio),
              Math.round(box.width * ratio),
              Math.round(box.height * ratio),
            ];
            const frame = plan.viewerSize
              ? [Math.round(box.width), Math.round(box.height)]
              : [region[2], region[3]];
            if (plan.baseline) {
              await delay(plan.warmupMs || 0);
              await mark("window-start");
              await delay(plan.durationMs);
              await mark("window-end");
              await win.fetch(`${plan.server}/report/settle`, { method: "POST", body: "{}" });
              const drawn = await awaitReport(win, plan.server, "settled");
              return { baseline: true, region, frame, ratio, drawn };
            }
            const units = [];
            const stills = [];
            let session;
            try {
              session = factory
                .getService(Ci.nsIHeadlessFrameCapture)
                .startEncoded(
                  win,
                  encodedListener(units, stills, clock),
                  plan.codec,
                  plan.stills,
                  plan.profile || "",
                  plan.bitrate || 0,
                  plan.maxFps || 0
                );
            } catch (error) {
              return { error: error.name || String(error) };
            }
            const video = plan.codec === "h264";
            try {
              session.setRegion(...region, ...frame);
              if (
                !(await untilTrue(
                  () => (video ? units.length : stills.length),
                  ENCODE_START_WAIT_MS
                ))
              ) {
                return { error: "nothing encoded" };
              }
              const started = clock();
              const until = at => delay(Math.max(0, started + at - clock()));
              let windowStart = null;
              let windowEnd = null;
              let keyRequest = null;
              let rateChange = null;
              const events = [
                [plan.warmupMs || 0, async () => {
                  windowStart = { at: clock(), units: units.length };
                  await mark("window-start");
                }],
                [plan.keyAtMs, () => {
                  keyRequest = { at: clock(), units: units.length };
                  session.requestKeyFrame();
                }],
                [plan.rateAtMs, () => {
                  rateChange = { at: clock(), units: units.length };
                  session.configure(plan.lowBitrate, plan.maxFps || 0);
                }],
                [(plan.warmupMs || 0) + plan.durationMs, async () => {
                  windowEnd = { at: clock(), units: units.length };
                  await mark("window-end");
                }],
              ]
                .filter(([at]) => typeof at === "number")
                .sort(([a], [b]) => a - b);
              for (const [at, run] of events) {
                await until(at);
                await run();
              }
              const { settledAt, late } = await settleAndStill(
                win,
                { ...plan, video },
                units,
                stills
              );
              const still = stills.length ? stills[stills.length - 1] : null;
              const reencoded = video && still ? await reencodeStill(session, plan, units, stills) : null;
              const result = {
                region,
                frame,
                ratio,
                late,
                settledAt,
                reencoded,
                gpuProcess: (await ChromeUtils.requestProcInfo()).children.some(
                  child => child.type === "gpu"
                ),
                stills: stills.map(entry => ({
                  at: entry.at,
                  size: entry.bytes.length,
                  composite: entry.composite,
                  rect: entry.rect,
                  encodedMs: entry.encodedMs,
                })),
              };
              if (still) {
                const checked = await stillChecks(win, browser, ratio, still);
                result.still = {
                  composite: still.composite,
                  rect: still.rect,
                  bitmap: checked.bitmap,
                  reference: checked.reference,
                  pattern: checked.pattern,
                  flat: flatColours(checked.pixels, still.rect[2], ratio, still.rect),
                };
              }
              if (!video) {
                return result;
              }
              const windowed =
                windowStart && windowEnd ? units.slice(windowStart.units, windowEnd.units) : units;
              const latencies = windowed.map(unit => unit.encodedMs);
              const seconds = windowStart && windowEnd ? (windowEnd.at - windowStart.at) / 1000 : 0;
              const composites = windowed.length
                ? windowed[windowed.length - 1].composite - windowed[0].composite + 1
                : 0;
              result.units = units.map(unitSummary);
              result.window = {
                seconds,
                units: windowed.length,
                distinct: new Set(windowed.map(unit => unit.composite)).size,
                composites,
                bytes: windowed.reduce((sum, unit) => sum + unit.bytes.length, 0),
                p50: quantile(latencies, 0.5),
                p95: quantile(latencies, 0.95),
              };
              result.profiles = [...new Set(units.map(unit => unit.profile))];
              result.sizes = [...new Set(units.map(unit => `${unit.width}x${unit.height}`))];
              result.firstKey = units.length ? units[0].key : null;
              result.parameterSets = units
                .filter(unit => unit.key)
                .every(unit => unit.bytes.length > 5 && (unit.bytes[4] & 0x1f) === 7);
              result.timestampsIncrease = units.every(
                (unit, i) => i === 0 || unit.timestampUs > units[i - 1].timestampUs
              );
              if (keyRequest) {
                const key = units.slice(keyRequest.units).find(unit => unit.key) || null;
                result.keyRequest = {
                  at: keyRequest.at,
                  key: key && unitSummary(key),
                  capturedAfterMs: key ? key.at - key.encodedMs - keyRequest.at : null,
                  between: key ? units.indexOf(key) - keyRequest.units : null,
                };
              }
              if (rateChange) {
                const before = units.slice(Math.max(0, rateChange.units - 10), rateChange.units);
                const after = firstCapturedAfter(units, rateChange.at);
                result.rateChange = {
                  at: rateChange.at,
                  before: before.map(unit => unit.bytes.length),
                  after: after && unitSummary(after),
                  capturedAfterMs: after ? after.at - after.encodedMs - rateChange.at : null,
                  following: units
                    .slice(rateChange.units, rateChange.units + 10)
                    .map(unit => unit.bytes.length),
                };
              }
              const last = units[units.length - 1];
              const decoded = await decodeUnits(win, units, last.timestampUs);
              if (decoded.error) {
                result.decode = { error: decoded.error };
                return result;
              }
              const lastFrame = decoded.kept;
              result.decode = {
                failure: decoded.failure,
                skipped: decoded.skipped,
                fed: decoded.fed,
                output: decoded.output,
              };
              if (lastFrame && still) {
                const [width, height] = [last.width, last.height];
                const decodedPixels = pixelsOf(win, lastFrame, width, height);
                const stillBitmap = await win.createImageBitmap(
                  new win.Blob([still.bytes], { type: "image/png" })
                );
                const stillPixels = pixelsOf(win, stillBitmap, width, height);
                const scale = width / last.source[2];
                result.decode.lastComposite = last.composite;
                result.decode.size = [lastFrame.displayWidth, lastFrame.displayHeight];
                result.decode.againstStill = compared(decodedPixels, stillPixels);
                result.decode.flat = flatColours(decodedPixels, width, ratio * scale, [0, 0]);
              }
              if (lastFrame) {
                lastFrame.close();
              }
              return result;
            } finally {
              session.stop();
            }
          } catch (error) {
            return { error: `${error}`, stack: String(error && error.stack) };
          }
        },
        async capture(tabId) {
          const tab = context.extension.tabManager.get(tabId).nativeTab;
          const browser = tab.linkedBrowser;
          const win = tab.ownerDocument.defaultView;
          const factory = Cc[CAPTURE_CONTRACT];
          if (!factory || !Ci.nsIHeadlessFrameCapture) {
            return { error: "absent" };
          }
          let deliver;
          const delivered = new Promise(resolve => {
            deliver = resolve;
          });
          let session;
          try {
            session = factory
              .getService(Ci.nsIHeadlessFrameCapture)
              .start(win, (jpeg, width, height) => deliver({ jpeg, width, height }), 90);
          } catch (error) {
            return { error: error.name || String(error) };
          }
          try {
            const box = browser.getBoundingClientRect();
            const ratio = win.devicePixelRatio;
            session.setRegion(
              Math.round(box.left * ratio),
              Math.round(box.top * ratio),
              Math.round(box.width * ratio),
              Math.round(box.height * ratio),
              Math.round(box.width),
              Math.round(box.height)
            );
            const frame = await Promise.race([
              delivered,
              delay(CAPTURE_WAIT_MS).then(() => null),
            ]);
            if (!frame) {
              return { error: "no frame" };
            }
            const bitmap = await win.createImageBitmap(
              new win.Blob([readBytes(frame.jpeg)], { type: "image/jpeg" })
            );
            const canvas = new win.OffscreenCanvas(bitmap.width, bitmap.height);
            const drawing = canvas.getContext("2d");
            drawing.drawImage(bitmap, 0, 0);
            const pixels = {};
            for (const [name, [x, y]] of Object.entries(CAPTURE_POINTS)) {
              pixels[name] = Array.from(drawing.getImageData(x, y, 1, 1).data.slice(0, 3));
            }
            const { children } = await ChromeUtils.requestProcInfo();
            return {
              frame: [frame.width, frame.height],
              box: [Math.round(box.width), Math.round(box.height)],
              pixels,
              gpuProcess: children.some(child => child.type === "gpu"),
            };
          } finally {
            session.stop();
          }
        },
      },
    };
  }
};
