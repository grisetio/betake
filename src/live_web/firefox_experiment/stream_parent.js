"use strict";

const livewebStreamModule = (() => {
  const FRAME_TYPE = "image/jpeg";
  const BACKGROUND = "white";
  const QUEUED_FRAMES = 1;
  const COMPOSITOR = "compositor";
  const SNAPSHOT = "snapshot";
  const SOURCES = [COMPOSITOR, SNAPSHOT];
  const CAPTURE_CONTRACT = "@mozilla.org/widget/headless-frame-capture;1";
  const FIRST_FRAME_MS = 1000;
  const DRAIN_POLL_MS = 4;

  const lazy = {};
  ChromeUtils.defineESModuleGetters(lazy, {
    clearTimeout: "resource://gre/modules/Timer.sys.mjs",
    setTimeout: "resource://gre/modules/Timer.sys.mjs",
  });

  const streams = new Map();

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

  const commandsFor = (tabs, DriverError, channel) => ({
    async stream_start({
      stream,
      tab,
      width,
      height,
      quality,
      intervalMs,
      snapshotSpacing,
      source,
    }) {
      if (
        !Number.isInteger(stream) ||
        streams.has(stream) ||
        !SOURCES.includes(source)
      ) {
        throw new DriverError("invalid_stream");
      }
      tabs.get(tab);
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
      return { source: running.source };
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
        return { livewebStream: {} };
      }
    },
  };
})();

function livewebStreamCommands(tabs, DriverError, channel) {
  return livewebStreamModule.commandsFor(tabs, DriverError, channel);
}

this.livewebStream = livewebStreamModule.api;
