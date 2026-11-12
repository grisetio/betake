"use strict";

const betakeStreamModule = (() => {
  const FRAME_TYPE = "image/jpeg";
  const BACKGROUND = "white";
  const QUEUED_FRAMES = 1;
  const COMPOSITOR = "compositor";
  const SNAPSHOT = "snapshot";
  const SOURCES = [COMPOSITOR, SNAPSHOT];
  const CAPTURE_CONTRACT = "@mozilla.org/widget/headless-frame-capture;1";
  const FIRST_FRAME_MS = 1000;
  const DRAIN_POLL_MS = 4;
  const JPEG = "jpeg";
  const H264 = "h264";
  const PNG = "png";
  const ENCODED_CODECS = [H264, PNG];
  const PROFILES = ["constrained-baseline", "constrained-high"];
  const UNIT_TYPE = "frame";
  const STILL_TYPE = "still";
  const QUEUED_UNITS = 8;
  const MIN_BITRATE = 100_000;
  const MAX_BITRATE = 80_000_000;
  const MIN_VIDEO_SIDE = 16;
  const MAX_SIDE = 8192;
  const KEPT_LATENCIES = 4096;
  const UNSUPPORTED_RESULTS = [
    Cr.NS_ERROR_DOM_NOT_SUPPORTED_ERR,
    Cr.NS_ERROR_NOT_AVAILABLE,
  ];

  const lazy = {};
  ChromeUtils.defineESModuleGetters(lazy, {
    clearTimeout: "resource://gre/modules/Timer.sys.mjs",
    setTimeout: "resource://gre/modules/Timer.sys.mjs",
  });

  const streams = new Map();
  const WINDOW_SETTLE_MS = 2000;
  const fittedWindows = new WeakMap();

  const requirePositive = (DriverError, value) => {
    if (!Number.isFinite(value) || value <= 0) {
      throw new DriverError("invalid_stream");
    }
    return value;
  };

  const frameScale = (box, limits) =>
    Math.min(1, limits.width / box.width, limits.height / box.height);

  async function snapshot(entry, limits) {
    const browser = entry.tab.linkedBrowser;
    const global = browser.browsingContext?.currentWindowGlobal;
    const box = browser.getBoundingClientRect();
    if (!global || box.width < 1 || box.height < 1) {
      return null;
    }
    const scale = frameScale(box, limits);
    const drawing = ChromeUtils.now();
    const image = await global.drawSnapshot(null, scale, BACKGROUND);
    const drawnMs = ChromeUtils.now() - drawing;
    const { width, height } = image;
    const canvas = new entry.win.OffscreenCanvas(width, height);
    canvas
      .getContext("bitmaprenderer", { alpha: false })
      .transferFromImageBitmap(image);
    const blob = await canvas.convertToBlob({
      type: FRAME_TYPE,
      quality: limits.quality,
    });
    return {
      drawnMs,
      width: Math.round(width / scale),
      height: Math.round(height / scale),
      jpeg: new Uint8Array(await blob.arrayBuffer()),
    };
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

  function frameCapture() {
    const factory = Cc[CAPTURE_CONTRACT];
    if (!factory || !Ci.nsIHeadlessFrameCapture) {
      return null;
    }
    return factory.getService(Ci.nsIHeadlessFrameCapture);
  }

  class SnapshotStream {
    source = SNAPSHOT;

    constructor(id, tabs, tab, channel, options) {
      this.id = id;
      this.tabs = tabs;
      this.tab = tab;
      this.channel = channel;
      this.options = options;
      this.frames = 0;
      this.stopped = false;
      this.wake = null;
      this.done = this.run();
    }

    sleep(ms) {
      return new Promise(resolve => {
        const timer = lazy.setTimeout(() => {
          this.wake = null;
          resolve();
        }, Math.max(0, ms));
        this.wake = () => {
          lazy.clearTimeout(timer);
          this.wake = null;
          resolve();
        };
      });
    }

    async run() {
      while (!this.stopped) {
        const started = ChromeUtils.now();
        let drawnMs = 0;
        let entry;
        try {
          entry = this.tabs.get(this.tab);
        } catch (error) {
          return;
        }
        if (this.channel.queue.length < QUEUED_FRAMES) {
          let frame = null;
          try {
            frame = await snapshot(entry, this.options);
          } catch (error) {}
          drawnMs = frame?.drawnMs ?? 0;
          if (frame && !this.stopped) {
            this.channel.sendBinary(
              {
                type: "frame",
                stream: this.id,
                codec: JPEG,
                width: frame.width,
                height: frame.height,
              },
              frame.jpeg
            );
            this.frames += 1;
          }
        }
        const spacingMs = Math.max(
          this.options.intervalMs,
          this.options.snapshotSpacing * drawnMs
        );
        await this.sleep(started + spacingMs - ChromeUtils.now());
      }
    }

    async stop() {
      this.stopped = true;
      if (this.wake) {
        this.wake();
      }
      await this.done;
      return { frames: this.frames };
    }
  }

  class CompositorStream {
    source = COMPOSITOR;

    constructor(id, tabs, tab, channel, options, capture) {
      const entry = tabs.get(tab);
      this.id = id;
      this.tabs = tabs;
      this.tab = tab;
      this.channel = channel;
      this.options = options;
      this.win = entry.win;
      this.browser = entry.tab.linkedBrowser;
      this.frames = 0;
      this.stopped = false;
      this.box = null;
      this.timer = null;
      this.requestedAt = null;
      this.firstFrame = new Promise(resolve => {
        this.settleFirstFrame = resolve;
      });
      this.session = capture.start(
        this.win,
        jpeg => this.receive(jpeg),
        Math.round(options.quality * 100)
      );
      try {
        this.updateRegion();
        this.observer = new this.win.ResizeObserver(() => this.updateRegion());
        this.observer.observe(this.browser);
      } catch (error) {
        this.session.stop();
        throw error;
      }
    }

    updateRegion() {
      const box = this.browser.getBoundingClientRect();
      if (box.width < 1 || box.height < 1) {
        return;
      }
      const ratio = this.win.devicePixelRatio;
      const scale = frameScale(box, this.options);
      this.box = { width: Math.round(box.width), height: Math.round(box.height) };
      this.session.setRegion(
        Math.round(box.left * ratio),
        Math.round(box.top * ratio),
        Math.round(box.width * ratio),
        Math.round(box.height * ratio),
        Math.max(1, Math.round(box.width * scale)),
        Math.max(1, Math.round(box.height * scale))
      );
    }

    async started() {
      let timer;
      const late = new Promise(resolve => {
        timer = lazy.setTimeout(() => resolve(false), FIRST_FRAME_MS);
      });
      const arrived = await Promise.race([this.firstFrame, late]);
      lazy.clearTimeout(timer);
      return arrived;
    }

    receive(jpeg) {
      if (this.stopped || !this.box) {
        return;
      }
      try {
        this.tabs.get(this.tab);
      } catch (error) {
        this.stop();
        return;
      }
      this.channel.sendBinary(
        {
          type: "frame",
          stream: this.id,
          codec: JPEG,
          width: this.box.width,
          height: this.box.height,
        },
        readBytes(jpeg)
      );
      this.frames += 1;
      this.settleFirstFrame(true);
      this.requestAt(
        (this.requestedAt ?? ChromeUtils.now()) + this.options.intervalMs
      );
    }

    requestAt(due) {
      this.timer = lazy.setTimeout(() => {
        this.timer = null;
        if (this.stopped) {
          return;
        }
        if (this.channel.queue.length >= QUEUED_FRAMES) {
          this.requestAt(ChromeUtils.now() + DRAIN_POLL_MS);
          return;
        }
        this.requestedAt = ChromeUtils.now();
        try {
          this.session.requestFrame();
        } catch (error) {}
      }, Math.max(0, due - ChromeUtils.now()));
    }

    async stop() {
      if (!this.stopped) {
        this.stopped = true;
        lazy.clearTimeout(this.timer);
        this.observer?.disconnect();
        try {
          this.session.stop();
        } catch (error) {}
        this.settleFirstFrame(false);
      }
      return { frames: this.frames };
    }
  }

  const isCount = value => Number.isInteger(value) && value > 0;

  const optionalCount = (DriverError, value, limit = Infinity) => {
    if (value === undefined || value === null) {
      return null;
    }
    if (!isCount(value)) {
      throw new DriverError("invalid_stream");
    }
    return Math.min(value, limit);
  };

  const evenSide = (wanted, limit) =>
    Math.max(Math.min(wanted ?? limit, limit) & ~1, MIN_VIDEO_SIDE);

  function cropOf(DriverError, crop) {
    if (crop === null) {
      return null;
    }
    const { x, y, width, height } = crop ?? {};
    if (
      ![x, y].every(v => Number.isInteger(v) && v >= 0) ||
      ![width, height].every(isCount)
    ) {
      throw new DriverError("invalid_stream");
    }
    return { x, y, width, height };
  }

  function encodedOptions(DriverError, encoded) {
    const { codec, stills, profile } = encoded ?? {};
    if (
      !ENCODED_CODECS.includes(codec) ||
      (stills !== undefined && typeof stills !== "boolean") ||
      (profile !== undefined && !PROFILES.includes(profile))
    ) {
      throw new DriverError("invalid_stream");
    }
    return {
      codec,
      stills: codec === PNG || stills !== false,
      profile: profile ?? PROFILES[0],
      bitrate: optionalCount(DriverError, encoded.bitrate),
      maxFps: optionalCount(DriverError, encoded.max_fps),
      width: optionalCount(DriverError, encoded.width, MAX_SIDE),
      height: optionalCount(DriverError, encoded.height, MAX_SIDE),
    };
  }

  class EncodedStream {
    source = COMPOSITOR;

    constructor(id, tabs, tab, channel, options, capture) {
      const entry = tabs.get(tab);
      this.id = id;
      this.tabs = tabs;
      this.tab = tab;
      this.channel = channel;
      this.options = options;
      this.codec = options.codec;
      this.win = entry.win;
      this.browser = entry.tab.linkedBrowser;
      this.units = 0;
      this.stills = 0;
      this.dropped = 0;
      this.unitMs = [];
      this.stillMs = [];
      this.awaitingKey = false;
      this.stopped = false;
      this.region = null;
      this.crop = null;
      const listener = {
        QueryInterface: ChromeUtils.generateQI([
          "nsIHeadlessEncodedFrameListener",
        ]),
        onUnit: (...unit) => this.unit(...unit),
        onStill: (...still) => this.still(...still),
      };
      this.session = capture.startEncoded(
        this.win,
        listener,
        options.codec,
        options.stills,
        options.profile,
        options.bitrate ?? 0,
        options.maxFps ?? 0
      );
      try {
        this.updateRegion();
        this.observer = new this.win.ResizeObserver(() => this.updateRegion());
        this.observer.observe(this.browser);
      } catch (error) {
        this.session.stop();
        throw error;
      }
    }

    sourceSize() {
      const crop = this.appliedCrop();
      return crop ?? { width: this.region.width, height: this.region.height };
    }

    appliedCrop() {
      if (!this.crop || !this.region) {
        return null;
      }
      const x = Math.min(this.crop.x, this.region.width - 1);
      const y = Math.min(this.crop.y, this.region.height - 1);
      return {
        x,
        y,
        width: Math.min(this.crop.width, this.region.width - x),
        height: Math.min(this.crop.height, this.region.height - y),
      };
    }

    frameSize() {
      const source = this.sourceSize();
      return {
        width: evenSide(this.options.width, source.width),
        height: evenSide(this.options.height, source.height),
      };
    }

    updateRegion() {
      const box = this.browser.getBoundingClientRect();
      if (box.width < 1 || box.height < 1) {
        return;
      }
      const ratio = this.win.devicePixelRatio;
      this.region = {
        x: Math.round(box.left * ratio),
        y: Math.round(box.top * ratio),
        width: Math.round(box.width * ratio),
        height: Math.round(box.height * ratio),
      };
      const frame = this.frameSize();
      this.session.setRegion(
        this.region.x,
        this.region.y,
        this.region.width,
        this.region.height,
        frame.width,
        frame.height
      );
    }

    alive() {
      if (this.stopped) {
        return false;
      }
      try {
        this.tabs.get(this.tab);
        return true;
      } catch (error) {
        this.stop();
        return false;
      }
    }

    keep(latencies, ms) {
      if (latencies.length < KEPT_LATENCIES) {
        latencies.push(ms);
      }
    }

    unit(
      data,
      composite,
      timestampUs,
      key,
      width,
      height,
      profile,
      x,
      y,
      sourceWidth,
      sourceHeight,
      encodedMs
    ) {
      if (!this.alive()) {
        return;
      }
      if (!key && (this.awaitingKey || this.channel.queue.length >= QUEUED_UNITS)) {
        this.dropped += 1;
        if (!this.awaitingKey) {
          this.awaitingKey = true;
          this.session.requestKeyFrame();
        }
        return;
      }
      this.awaitingKey = false;
      this.channel.sendBinary(
        {
          type: UNIT_TYPE,
          stream: this.id,
          codec: H264,
          composite,
          timestamp_us: timestampUs,
          key,
          width,
          height,
          profile,
          source: { x, y, width: sourceWidth, height: sourceHeight },
          device_pixel_ratio: this.win.devicePixelRatio,
        },
        readBytes(data)
      );
      this.units += 1;
      this.keep(this.unitMs, encodedMs);
    }

    still(data, composite, x, y, width, height, encodedMs) {
      if (!this.alive()) {
        return;
      }
      this.channel.sendBinary(
        {
          type: STILL_TYPE,
          stream: this.id,
          codec: PNG,
          composite,
          x,
          y,
          width,
          height,
          device_pixel_ratio: this.win.devicePixelRatio,
        },
        readBytes(data)
      );
      this.stills += 1;
      this.keep(this.stillMs, encodedMs);
    }

    applied() {
      const frame = this.region ? this.frameSize() : null;
      return {
        bitrate: this.options.bitrate,
        max_fps: this.options.maxFps,
        width: frame?.width ?? null,
        height: frame?.height ?? null,
        crop: this.appliedCrop(),
      };
    }

    control(DriverError, request) {
      if (this.stopped) {
        throw new DriverError("invalid_stream");
      }
      const bitrate = optionalCount(DriverError, request.bitrate);
      const maxFps = optionalCount(DriverError, request.max_fps);
      const width = optionalCount(DriverError, request.width, MAX_SIDE);
      const height = optionalCount(DriverError, request.height, MAX_SIDE);
      const crop =
        "crop" in request ? cropOf(DriverError, request.crop) : undefined;
      if (request.keyframe !== undefined && typeof request.keyframe !== "boolean") {
        throw new DriverError("invalid_stream");
      }
      if (bitrate !== null || maxFps !== null) {
        this.options.bitrate =
          bitrate === null
            ? this.options.bitrate
            : Math.min(Math.max(bitrate, MIN_BITRATE), MAX_BITRATE);
        this.options.maxFps = maxFps ?? this.options.maxFps;
        this.session.configure(this.options.bitrate ?? 0, this.options.maxFps ?? 0);
      }
      if (width !== null || height !== null || crop !== undefined) {
        this.options.width = width ?? this.options.width;
        this.options.height = height ?? this.options.height;
        if (crop !== undefined) {
          this.crop = crop;
          if (crop) {
            this.session.setCrop(crop.x, crop.y, crop.width, crop.height);
          } else {
            this.session.setCrop(0, 0, 0, 0);
          }
        }
        this.updateRegion();
      }
      if (request.keyframe && this.codec === H264) {
        this.session.requestKeyFrame();
      }
      return this.applied();
    }

    async stop() {
      if (!this.stopped) {
        this.stopped = true;
        this.observer?.disconnect();
        try {
          this.session.stop();
        } catch (error) {}
      }
      return {
        frames: this.units,
        stills: this.stills,
        dropped: this.dropped,
        unitMs: this.unitMs,
        stillMs: this.stillMs,
      };
    }
  }

  function encodedStream(DriverError, id, tabs, tab, channel, options) {
    const capture = frameCapture();
    const entry = tabs.get(tab);
    if (!capture || !capture.startEncoded) {
      throw new DriverError("unsupported_codec");
    }
    if (entry.win.gBrowser.selectedTab !== entry.tab) {
      throw new DriverError("invalid_stream");
    }
    try {
      return new EncodedStream(id, tabs, tab, channel, options, capture);
    } catch (error) {
      if (UNSUPPORTED_RESULTS.includes(error?.result)) {
        throw new DriverError("unsupported_codec");
      }
      if (error?.result === Cr.NS_ERROR_ALREADY_INITIALIZED) {
        throw new DriverError("invalid_stream");
      }
      throw error;
    }
  }

  async function compositorStream(id, tabs, tab, channel, options) {
    const capture = frameCapture();
    const entry = tabs.get(tab);
    if (!capture || entry.win.gBrowser.selectedTab !== entry.tab) {
      return null;
    }
    let running;
    try {
      running = new CompositorStream(id, tabs, tab, channel, options, capture);
    } catch (error) {
      return null;
    }
    if (await running.started()) {
      return running;
    }
    await running.stop();
    return null;
  }

  const boxOf = browser => {
    const box = browser.getBoundingClientRect();
    return { width: Math.round(box.width), height: Math.round(box.height) };
  };

  const placementOf = win => ({
    x: win.screenX,
    y: win.screenY,
    width: win.outerWidth,
    height: win.outerHeight,
  });

  const availableBottom = (tabs, win) => {
    if (tabs.placement) {
      const [, top, , height] = tabs.placement;
      return Math.floor((top + height) / win.devicePixelRatio);
    }
    return win.screen.availTop + win.screen.availHeight;
  };

  const sizedAs = (win, width, height) =>
    win.outerWidth === width && win.outerHeight === height;

  async function resizeWindow(win, width, height) {
    if (sizedAs(win, width, height)) {
      return;
    }
    let check;
    let timer;
    const settled = new Promise(resolve => {
      check = () => {
        if (sizedAs(win, width, height)) {
          resolve();
        }
      };
      timer = lazy.setTimeout(resolve, WINDOW_SETTLE_MS);
      win.addEventListener("resize", check);
    });
    win.resizeTo(width, height);
    check();
    await settled;
    lazy.clearTimeout(timer);
    win.removeEventListener("resize", check);
  }

  async function restoreWindow(win) {
    const fitted = fittedWindows.get(win);
    if (!fitted) {
      return;
    }
    fittedWindows.delete(win);
    fitted.tab.removeEventListener("TabClose", fitted.closed);
    if (win.closed) {
      return;
    }
    const { x, y, width, height } = fitted.normal;
    await resizeWindow(win, width, height);
    if (win.screenX !== x || win.screenY !== y) {
      win.moveTo(x, y);
    }
  }

  function fitWindow(win, tab) {
    if (fittedWindows.has(win)) {
      return;
    }
    const closed = () => restoreWindow(win).catch(() => {});
    fittedWindows.set(win, { normal: placementOf(win), tab, closed });
    tab.addEventListener("TabClose", closed, { once: true });
  }

  const windowSide = (DriverError, value) => {
    if (!Number.isInteger(value) || value < 1 || value > MAX_SIDE) {
      throw new DriverError("invalid_window");
    }
    return value;
  };

  const commandsFor = (tabs, DriverError, channel) => ({
    async window_room({ tab }) {
      const { win, tab: nativeTab } = tabs.get(tab);
      const normal = fittedWindows.get(win)?.normal ?? placementOf(win);
      const box = boxOf(nativeTab.linkedBrowser);
      return {
        normal: { width: normal.width, height: normal.height },
        chrome: {
          width: win.outerWidth - box.width,
          height: win.outerHeight - box.height,
        },
        available_height: Math.max(0, availableBottom(tabs, win) - normal.y),
      };
    },
    async window_size({ tab, width = null, height = null }) {
      const { win, tab: nativeTab } = tabs.get(tab);
      if (width === null && height === null) {
        await restoreWindow(win);
      } else {
        const wanted = [windowSide(DriverError, width), windowSide(DriverError, height)];
        fitWindow(win, nativeTab);
        await resizeWindow(win, ...wanted);
      }
      return boxOf(nativeTab.linkedBrowser);
    },
    async stream_start({
      stream,
      tab,
      width,
      height,
      quality,
      intervalMs,
      snapshotSpacing,
      source,
      encoded,
    }) {
      if (
        !Number.isInteger(stream) ||
        streams.has(stream) ||
        !SOURCES.includes(source)
      ) {
        throw new DriverError("invalid_stream");
      }
      tabs.get(tab);
      if (encoded !== undefined) {
        if (
          [...streams.values()].some(running => running.tab === tab)
        ) {
          throw new DriverError("invalid_stream");
        }
        const running = encodedStream(
          DriverError,
          stream,
          tabs,
          tab,
          channel,
          encodedOptions(DriverError, encoded)
        );
        streams.set(stream, running);
        return { source: running.source, codec: running.codec };
      }
      const options = {
        width: requirePositive(DriverError, width),
        height: requirePositive(DriverError, height),
        quality: requirePositive(DriverError, quality),
        intervalMs: requirePositive(DriverError, intervalMs),
        snapshotSpacing: requirePositive(DriverError, snapshotSpacing),
      };
      let running =
        source === COMPOSITOR
          ? await compositorStream(stream, tabs, tab, channel, options)
          : null;
      if (streams.has(stream)) {
        await running?.stop();
        throw new DriverError("invalid_stream");
      }
      running ??= new SnapshotStream(stream, tabs, tab, channel, options);
      streams.set(stream, running);
      return { source: running.source, codec: JPEG };
    },
    async stream_control({ stream, ...request }) {
      const running = streams.get(stream);
      if (!(running instanceof EncodedStream)) {
        throw new DriverError("invalid_stream");
      }
      return running.control(DriverError, request);
    },
    async stream_stop({ stream }) {
      const running = streams.get(stream);
      if (!running) {
        return { frames: 0 };
      }
      streams.delete(stream);
      return running.stop();
    },
  });

  return {
    commandsFor,
    api: class extends ExtensionAPI {
      onStartup() {}

      onShutdown() {
        for (const running of streams.values()) {
          running.stop();
        }
        streams.clear();
      }

      getAPI() {
        return { betakeStream: {} };
      }
    },
  };
})();

function betakeStreamCommands(tabs, DriverError, channel) {
  return betakeStreamModule.commandsFor(tabs, DriverError, channel);
}

this.betakeStream = betakeStreamModule.api;
