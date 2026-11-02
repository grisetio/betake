"use strict";

const livewebStreamModule = (() => {
  const FRAME_TYPE = "image/jpeg";
  const BACKGROUND = "white";
  const QUEUED_FRAMES = 1;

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

  async function snapshot(entry, limits) {
    const browser = entry.tab.linkedBrowser;
    const global = browser.browsingContext?.currentWindowGlobal;
    const box = browser.getBoundingClientRect();
    if (!global || box.width < 1 || box.height < 1) {
      return null;
    }
    const scale = Math.min(1, limits.width / box.width, limits.height / box.height);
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

  class Stream {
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

  const commandsFor = (tabs, DriverError, channel) => ({
    async stream_start({
      stream,
      tab,
      width,
      height,
      quality,
      intervalMs,
      snapshotSpacing,
    }) {
      if (!Number.isInteger(stream) || streams.has(stream)) {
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
      streams.set(stream, new Stream(stream, tabs, tab, channel, options));
      return {};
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
