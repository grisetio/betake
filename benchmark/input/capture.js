"use strict";
(() => {
  const SCHEMA = 1;
  const HUMAN_PHRASES = [
    "the quick brown fox jumps over the lazy dog",
    "Pack my box with five dozen liquor jugs.",
  ];
  const AGENT_PHRASES = [
    "the quick brown fox jumps over the lazy dog",
    "Pack my box with five dozen liquor jugs.",
    "a small river runs past the old mill",
    "We met at the station just after noon.",
    "please send the report before friday",
    "Every window on the north side was open.",
    "she kept the receipt in her blue folder",
    "The train to Lyon leaves at platform four.",
    "my sister bought fresh bread and cheese",
    "Nobody answered the phone that evening.",
    "turn left at the second traffic light",
    "His notes were short, clear and useful.",
    "the garden needs water after a dry week",
    "Our meeting moved to the larger room.",
    "check the address twice before you print",
    "They walked along the beach until dusk.",
  ];
  const query = new URLSearchParams(location.search);
  const agent = query.get("mode") === "agent";
  const config = {
    mode: agent ? "agent" : "human",
    label: query.get("label") || "",
    seed: Number(query.get("seed") || 1),
    targets: Number(query.get("targets") || 24),
    phrases: Number(query.get("phrases") || HUMAN_PHRASES.length),
    scroll: query.get("scroll") !== "0",
    distanceMedian: Number(query.get("dmedian") || 330),
    distanceSigma: Number(query.get("dsigma") || 0.6),
    sizeMin: Number(query.get("wmin") || 16),
    sizeMax: Number(query.get("wmax") || 96),
    doubleAgent: query.get("da") === "1",
  };

  let state = 1 + (config.seed >>> 0) % 2147483646;
  const random = () => {
    state = (state * 48271) % 2147483647;
    return (state - 1) / 2147483646;
  };
  const gauss = () => Math.sqrt(-2 * Math.log(1 - random())) * Math.cos(2 * Math.PI * random());

  const $ = (id) => document.getElementById(id);
  const record = {
    schema: SCHEMA,
    config,
    startedAt: new Date().toISOString(),
    timeOrigin: performance.timeOrigin,
    device: null,
    sections: [],
    rounds: [],
    targets: [],
    pointer: [],
    coalesced: [],
    wheel: [],
    scroll: [],
    keys: [],
    inputs: [],
    frames: [],
    doubleAgent: null,
  };
  let section = "loading";
  let round = -1;

  const enter = (name, extra) => {
    section = name;
    document.body.dataset.section = name;
    record.sections.push(Object.assign({ name, at: performance.now() }, extra || {}));
  };
  const say = (step, hint) => {
    $("step").textContent = step;
    $("hint").textContent = hint || "";
  };
  const round2 = (value) => (typeof value === "number" ? Math.round(value * 100) / 100 : null);

  const frameLoop = (at) => {
    if (section !== "done") {
      record.frames.push(round2(at));
      requestAnimationFrame(frameLoop);
    }
  };

  const pointerRow = (kind, event) => {
    const list = typeof event.getCoalescedEvents === "function" ? event.getCoalescedEvents() : [];
    const predicted = typeof event.getPredictedEvents === "function" ? event.getPredictedEvents().length : -1;
    const index = record.pointer.length;
    record.pointer.push([
      kind,
      round2(event.timeStamp),
      round2(event.clientX),
      round2(event.clientY),
      event.buttons,
      list.length,
      round2(event.pressure),
      round2(event.width),
      round2(event.height),
      event.pointerType || "",
      event.mozInputSource === undefined ? -1 : event.mozInputSource,
      event.isTrusted ? 1 : 0,
      round2(event.screenX - event.clientX),
      round2(event.screenY - event.clientY),
      round2(performance.now() - event.timeStamp),
      section,
      round,
      predicted,
    ]);
    if (list.length > 1) {
      record.coalesced.push([index, list.map((item) => [round2(item.timeStamp), round2(item.clientX), round2(item.clientY)])]);
    }
  };
  const watchPointer = () => {
    for (const kind of ["pointermove", "pointerdown", "pointerup", "pointerrawupdate", "click"]) {
      window.addEventListener(kind, (event) => pointerRow(kind, event), { capture: true, passive: true });
    }
    window.addEventListener("wheel", (event) => {
      record.wheel.push([
        round2(event.timeStamp), round2(event.deltaX), round2(event.deltaY), round2(event.deltaZ), event.deltaMode,
        round2(event.clientX), round2(event.clientY), event.isTrusted ? 1 : 0, section,
        event.wheelDeltaY === undefined ? null : event.wheelDeltaY,
      ]);
    }, { capture: true, passive: true });
  };

  const typed = { phrase: "", index: -1, down: new Map() };
  const keyKind = (event, position) => {
    if (event.key === "Shift") return "shift";
    if (event.key === "Backspace") return "backspace";
    if (event.key.length === 1) return event.key === typed.phrase[position] ? "char" : "miss";
    return "other";
  };
  const watchKeys = () => {
    const field = $("field");
    window.addEventListener("keydown", (event) => {
      if (section !== "typing") return;
      const position = field.selectionStart === null ? -1 : field.selectionStart;
      typed.down.set(event.code, position);
      record.keys.push(["down", round2(event.timeStamp), typed.index, position, keyKind(event, position), event.repeat ? 1 : 0, event.isTrusted ? 1 : 0]);
    }, { capture: true });
    window.addEventListener("keyup", (event) => {
      if (section !== "typing") return;
      const position = typed.down.has(event.code) ? typed.down.get(event.code) : -1;
      typed.down.delete(event.code);
      const kind = event.key === "Shift" ? "shift" : event.key === "Backspace" ? "backspace" : event.key.length === 1 ? "key" : "other";
      record.keys.push(["up", round2(event.timeStamp), typed.index, position, kind, 0, event.isTrusted ? 1 : 0]);
    }, { capture: true });
    field.addEventListener("beforeinput", (event) => {
      record.inputs.push(["before", round2(event.timeStamp), typed.index, event.inputType, (event.data || "").length, event.isTrusted ? 1 : 0]);
    });
    field.addEventListener("input", (event) => {
      record.inputs.push(["input", round2(event.timeStamp), typed.index, event.inputType, field.value.length, event.isTrusted ? 1 : 0]);
      if (field.value === typed.phrase) nextPhrase();
    });
    field.addEventListener("paste", (event) => event.preventDefault());
    field.addEventListener("drop", (event) => event.preventDefault());
  };

  const fonts = [
    "American Typewriter", "Andale Mono", "Arial", "Arial Black", "Arial Narrow", "Arial Rounded MT Bold", "Avenir", "Avenir Next",
    "Baskerville", "Big Caslon", "Bodoni 72", "Bradley Hand", "Brush Script MT", "Chalkboard", "Chalkboard SE", "Chalkduster",
    "Charter", "Cochin", "Comic Sans MS", "Copperplate", "Courier", "Courier New", "Didot", "DIN Alternate", "DIN Condensed",
    "Futura", "Geneva", "Georgia", "Gill Sans", "Helvetica", "Helvetica Neue", "Herculanum", "Hoefler Text", "Impact",
    "Lucida Grande", "Luminari", "Marker Felt", "Menlo", "Monaco", "Noteworthy", "Optima", "Palatino", "Papyrus", "Phosphate",
    "Rockwell", "Savoye LET", "SignPainter", "Skia", "Snell Roundhand", "SF Pro", "SF Mono", "New York", "Tahoma", "Times",
    "Times New Roman", "Trattatello", "Trebuchet MS", "Verdana", "Zapfino", "PingFang SC", "Hiragino Sans", "Apple SD Gothic Neo",
    "Segoe UI", "Calibri", "Cambria", "Consolas", "Roboto", "Ubuntu", "DejaVu Sans", "Liberation Sans", "Noto Sans", "Inter",
    "JetBrains Mono", "Fira Code", "Source Code Pro", "Open Sans",
  ];
  const mediaQueries = [
    "(prefers-color-scheme: dark)", "(prefers-reduced-motion: reduce)", "(prefers-contrast: more)", "(prefers-contrast: less)",
    "(prefers-reduced-transparency: reduce)", "(forced-colors: active)", "(inverted-colors: inverted)", "(color-gamut: srgb)",
    "(color-gamut: p3)", "(color-gamut: rec2020)", "(dynamic-range: high)", "(video-dynamic-range: high)", "(hover: hover)",
    "(any-hover: hover)", "(pointer: fine)", "(pointer: coarse)", "(any-pointer: fine)", "(any-pointer: coarse)",
    "(monochrome)", "(orientation: landscape)", "(display-mode: browser)", "(scripting: enabled)", "(update: fast)",
    "(min-resolution: 2dppx)", "(-moz-platform: macos)",
  ];
  const measureFrames = () => new Promise((resolve) => {
    const times = [];
    const tick = (at) => {
      times.push(at);
      if (times.length < (agent ? 31 : 121)) requestAnimationFrame(tick);
      else {
        const gaps = times.slice(1).map((value, index) => value - times[index]).sort((a, b) => a - b);
        resolve({ medianMs: round2(gaps[gaps.length >> 1]), p10Ms: round2(gaps[Math.floor(gaps.length * 0.1)]), p90Ms: round2(gaps[Math.floor(gaps.length * 0.9)]), frames: gaps.length });
      }
    };
    requestAnimationFrame(tick);
  });
  const webgl = () => {
    try {
      const gl = document.createElement("canvas").getContext("webgl2") || document.createElement("canvas").getContext("webgl");
      if (!gl) return null;
      const info = gl.getExtension("WEBGL_debug_renderer_info");
      return {
        version: gl.getParameter(gl.VERSION),
        vendor: gl.getParameter(gl.VENDOR),
        renderer: gl.getParameter(gl.RENDERER),
        unmaskedVendor: info ? gl.getParameter(info.UNMASKED_VENDOR_WEBGL) : null,
        unmaskedRenderer: info ? gl.getParameter(info.UNMASKED_RENDERER_WEBGL) : null,
        maxTextureSize: gl.getParameter(gl.MAX_TEXTURE_SIZE),
      };
    } catch (error) {
      return { error: String(error) };
    }
  };
  const webgpu = async () => {
    if (!("gpu" in navigator)) return { available: false };
    try {
      const adapter = await navigator.gpu.requestAdapter();
      if (!adapter) return { available: true, adapter: null };
      const info = adapter.info || {};
      return { available: true, adapter: { vendor: info.vendor, architecture: info.architecture, device: info.device, description: info.description } };
    } catch (error) {
      return { available: true, error: String(error) };
    }
  };
  const audio = async () => {
    try {
      const context = new (window.AudioContext || window.webkitAudioContext)();
      const values = { sampleRate: context.sampleRate, baseLatency: context.baseLatency, outputLatency: context.outputLatency, maxChannelCount: context.destination.maxChannelCount, state: context.state };
      await context.close();
      return values;
    } catch (error) {
      return { error: String(error) };
    }
  };
  const browserIdentity = () => {
    const agentString = navigator.userAgent;
    const token = (pattern) => {
      const match = agentString.match(pattern);
      return match ? match[1] : null;
    };
    return {
      userAgent: agentString,
      geckoVersion: token(/rv:([\d.]+)/),
      geckoTrail: token(/Gecko\/(\d+)/),
      firefoxToken: token(/Firefox\/([\d.]+[a-z\d]*)/),
      zenToken: token(/Zen\/([\w.]+)/),
      appVersion: navigator.appVersion,
      buildID: navigator.buildID === undefined ? null : navigator.buildID,
      product: navigator.product,
      productSub: navigator.productSub,
      vendor: navigator.vendor,
      cssMozAppearance: typeof CSS !== "undefined" && CSS.supports("-moz-appearance", "none"),
    };
  };
  const collectDevice = async () => {
    const frames = await measureFrames();
    return {
      browser: browserIdentity(),
      screen: { width: screen.width, height: screen.height, availWidth: screen.availWidth, availHeight: screen.availHeight, availLeft: screen.availLeft, availTop: screen.availTop, colorDepth: screen.colorDepth, pixelDepth: screen.pixelDepth, orientation: screen.orientation ? screen.orientation.type : null },
      window: { screenX: window.screenX, screenY: window.screenY, outerWidth: window.outerWidth, outerHeight: window.outerHeight, innerWidth: window.innerWidth, innerHeight: window.innerHeight, devicePixelRatio: window.devicePixelRatio, visualViewport: window.visualViewport ? { width: visualViewport.width, height: visualViewport.height, scale: visualViewport.scale } : null },
      frames,
      webgl: webgl(),
      webgpu: await webgpu(),
      audio: await audio(),
      intl: { timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone, locale: Intl.DateTimeFormat().resolvedOptions().locale, offsetMinutes: new Date().getTimezoneOffset() },
      navigator: { languages: navigator.languages, language: navigator.language, platform: navigator.platform, userAgent: navigator.userAgent, hardwareConcurrency: navigator.hardwareConcurrency, maxTouchPoints: navigator.maxTouchPoints, pdfViewerEnabled: navigator.pdfViewerEnabled, webdriver: navigator.webdriver, oscpu: navigator.oscpu, deviceMemory: navigator.deviceMemory === undefined ? null : navigator.deviceMemory },
      fonts: fonts.filter((name) => { try { return document.fonts.check(`12px "${name}"`); } catch (error) { return false; } }),
      media: Object.fromEntries(mediaQueries.map((text) => [text, matchMedia(text).matches])),
      events: { pointerRawUpdate: "onpointerrawupdate" in window, coalesced: typeof PointerEvent !== "undefined" && "getCoalescedEvents" in PointerEvent.prototype, predicted: typeof PointerEvent !== "undefined" && "getPredictedEvents" in PointerEvent.prototype },
    };
  };

  const show = (id, visible) => { $(id).hidden = !visible; };
  const ask = (text, choices) => new Promise((resolve) => {
    $("panel-text").textContent = text;
    const buttons = $("panel-buttons");
    buttons.replaceChildren();
    for (const [label, value] of choices) {
      const button = document.createElement("button");
      button.type = "button";
      button.textContent = label;
      button.dataset.value = value;
      button.addEventListener("click", () => { show("panel", false); resolve(value); }, { once: true });
      buttons.append(button);
    }
    show("panel", true);
  });

  const placeTarget = (previous) => {
    const stage = $("stage").getBoundingClientRect();
    const logMin = Math.log(config.sizeMin);
    const logMax = Math.log(config.sizeMax);
    const width = Math.round(Math.exp(logMin + (logMax - logMin) * random()));
    const height = Math.round(width * (0.7 + 0.6 * random()));
    const margin = 8;
    for (let attempt = 0; attempt < 60; attempt += 1) {
      const distance = config.distanceMedian * Math.exp(config.distanceSigma * gauss());
      const angle = 2 * Math.PI * random();
      const cx = previous.x + distance * Math.cos(angle);
      const cy = previous.y + distance * Math.sin(angle);
      const x = cx - width / 2;
      const y = cy - height / 2;
      if (x >= margin && y >= margin && x + width <= stage.width - margin && y + height <= stage.height - margin) {
        return { x: Math.round(x), y: Math.round(y), width, height };
      }
    }
    return { x: Math.round(margin + random() * (stage.width - width - 2 * margin)), y: Math.round(margin + random() * (stage.height - height - 2 * margin)), width, height };
  };
  const targetRound = (count, device) => new Promise((resolve) => {
    round += 1;
    record.rounds.push({ index: round, device, at: performance.now() });
    enter("targets", { round, device });
    const target = $("target");
    const stage = $("stage").getBoundingClientRect();
    let centre = { x: stage.width / 2, y: stage.height / 2 };
    let shown = 0;
    let current = null;
    const next = () => {
      if (shown === count) {
        show("target", false);
        target.onclick = null;
        resolve();
        return;
      }
      const box = placeTarget(centre);
      Object.assign(target.style, { left: `${box.x}px`, top: `${box.y}px`, width: `${box.width}px`, height: `${box.height}px` });
      show("target", true);
      current = { round, index: shown, x: box.x, y: box.y + stage.top, width: box.width, height: box.height, shownAt: round2(performance.now()), hitAt: null };
      record.targets.push(current);
      target.dataset.index = String(shown);
      centre = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
      shown += 1;
      say(`Click the blue box (${shown} of ${count})`, agent ? "" : device ? `using your ${device}` : "");
    };
    target.onclick = (event) => {
      current.hitAt = round2(event.timeStamp);
      next();
    };
    next();
  });

  const scrollSection = () => new Promise((resolve) => {
    enter("scroll");
    const scroller = $("scroller");
    scroller.replaceChildren();
    for (let index = 0; index < 60; index += 1) {
      const line = document.createElement("div");
      line.className = index === 59 ? "line end" : "line";
      line.textContent = index === 59 ? "the end: now scroll back to the top" : `line ${index + 1}`;
      scroller.append(line);
    }
    scroller.scrollTop = 0;
    show("scroller", true);
    say("Scroll down to the green line, then back to the top", agent ? "" : "use the wheel or two fingers, as you normally would");
    let reachedEnd = false;
    scroller.onscroll = () => {
      record.scroll.push([round2(performance.now()), Math.round(scroller.scrollTop)]);
      if (scroller.scrollTop + scroller.clientHeight >= scroller.scrollHeight - 2) reachedEnd = true;
      if (reachedEnd && scroller.scrollTop <= 1) {
        scroller.onscroll = null;
        show("scroller", false);
        resolve();
      }
    };
  });

  let phraseDone = null;
  const phrases = () => {
    const pool = agent ? AGENT_PHRASES : HUMAN_PHRASES;
    const start = agent ? Math.floor(random() * pool.length) : 0;
    return Array.from({ length: config.phrases }, (_, index) => pool[(start + index) % pool.length]);
  };
  const nextPhrase = () => {
    if (phraseDone) phraseDone();
  };
  const typePhrase = (phrase, index, total) => new Promise((resolve) => {
    typed.phrase = phrase;
    typed.index = index;
    typed.down.clear();
    const field = $("field");
    field.value = "";
    $("phrase").textContent = phrase;
    say(`Type the line exactly (${index + 1} of ${total})`, agent ? "" : "click the field first; mistakes are fine, fix them as usual");
    phraseDone = () => { phraseDone = null; setTimeout(resolve, 0); };
  });
  const typingSection = async () => {
    const list = phrases();
    record.phrases = list;
    enter("typing");
    show("typing", true);
    for (let index = 0; index < list.length; index += 1) {
      await typePhrase(list[index], index, list.length);
    }
    show("typing", false);
    $("field").blur();
  };

  const finish = async () => {
    enter("done");
    say("Saving…");
    if (window.__doubleAgent) {
      try {
        record.doubleAgent = { verdict: window.__doubleAgent.score(), payload: window.__doubleAgent.payload() };
      } catch (error) {
        record.doubleAgent = { error: String(error) };
      }
    }
    record.finishedAt = new Date().toISOString();
    const response = await fetch("/result", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(record) });
    const saved = response.ok ? await response.json() : null;
    document.body.dataset.saved = response.ok ? "yes" : "no";
    say(response.ok ? "Saved on this computer. You can close this tab and stop the command." : `Saving failed (${response.status}). Keep this tab open and tell the agent.`, saved && saved.path ? saved.path : "");
  };

  const loadDoubleAgent = () => new Promise((resolve) => {
    if (!config.doubleAgent) return resolve();
    const script = document.createElement("script");
    script.src = "/double-agent.js";
    script.onload = () => resolve();
    script.onerror = () => resolve();
    document.head.append(script);
  });

  const humanFlow = async () => {
    say("live-web input reference", "nothing leaves this computer");
    await ask("This page records about a minute of your normal mouse, trackpad, scrolling and typing, plus your browser's display and device values. It stores timings and pointer positions on this page only, never the characters you type. Move at your normal pace.", [["Start", "start"]]);
    const first = await ask("Which pointing device are you using right now?", [["Mouse", "mouse"], ["Trackpad", "trackpad"]]);
    await targetRound(config.targets, first);
    const other = first === "mouse" ? "trackpad" : "mouse";
    const again = await ask(`Do you also have a ${other} here? A second short round with it helps.`, [[`Yes, switch to the ${other}`, "yes"], ["No, skip", "no"]]);
    if (again === "yes") await targetRound(Math.max(8, Math.round(config.targets / 2)), other);
    if (config.scroll) await scrollSection();
    await typingSection();
    await finish();
  };
  const agentFlow = async () => {
    await targetRound(config.targets, "agent");
    if (config.scroll) await scrollSection();
    await typingSection();
    await finish();
  };

  const start = async () => {
    watchPointer();
    watchKeys();
    await loadDoubleAgent();
    enter("device");
    say("Reading display values…");
    record.device = await collectDevice();
    requestAnimationFrame(frameLoop);
    await (agent ? agentFlow() : humanFlow());
  };
  start().catch((error) => {
    document.body.dataset.section = "error";
    say("Something went wrong", String(error));
  });
})();
