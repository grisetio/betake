"use strict";

const livewebStreamModule = (() => {
  const FRAME_TYPE = "image/jpeg";
  const BACKGROUND = "white";
  const PAINT_EVENT = "MozAfterPaint";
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
    const image = await global.drawSnapshot(null, scale, BACKGROUND);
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
      this.painted = true;
      this.listening = null;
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

    awaitPaint() {
      if (this.painted || this.stopped) {
        return Promise.resolve();
      }
      return new Promise(resolve => {
        this.wake = () => {
          this.wake = null;
          resolve();
        };
      });
    }

    listen(win) {
      if (!this.options.paint || this.listening === win) {
        return;
      }
      this.unlisten();
      this.onPaint = () => {
        this.painted = true;
        if (this.wake && this.waitingForPaint) {
          this.wake();
        }
      };
      win.addEventListener(PAINT_EVENT, this.onPaint, { mozSystemGroup: true });
      this.listening = win;
    }

    unlisten() {
      if (this.listening) {
        this.listening.removeEventListener(PAINT_EVENT, this.onPaint, {
          mozSystemGroup: true,
        });
        this.listening = null;
      }
    }

    async run() {
      try {
        while (!this.stopped) {
          const started = ChromeUtils.now();
          let entry;
          try {
            entry = this.tabs.get(this.tab);
          } catch (error) {
            return;
          }
          this.listen(entry.win);
          if (this.options.paint) {
            this.waitingForPaint = true;
            await this.awaitPaint();
            this.waitingForPaint = false;
            this.painted = false;
          }
          if (this.stopped) {
            return;
          }
          if (this.channel.queue.length < QUEUED_FRAMES) {
            let frame = null;
            try {
              frame = await snapshot(entry, this.options);
            } catch (error) {}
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
          await this.sleep(started + this.options.intervalMs - ChromeUtils.now());
        }
      } finally {
        this.unlisten();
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
    async stream_start({ stream, tab, width, height, quality, intervalMs, paint }) {
      if (!Number.isInteger(stream) || streams.has(stream)) {
        throw new DriverError("invalid_stream");
      }
      tabs.get(tab);
      const options = {
        width: requirePositive(DriverError, width),
        height: requirePositive(DriverError, height),
        quality: requirePositive(DriverError, quality),
        intervalMs: requirePositive(DriverError, intervalMs),
        paint: Boolean(paint),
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
