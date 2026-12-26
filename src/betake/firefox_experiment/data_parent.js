"use strict";

const betakeDataModule = (() => {
  const OPENING_TOPICS = ["http-on-opening-request", "http-on-modify-request"];
  const MERGED_TOPIC = "http-on-examine-merged-response";
  const SYNTHESIZED_TOPIC = "service-worker-synthesized-response";
  const RESPONSE_TOPICS = [
    "http-on-examine-response",
    "http-on-examine-cached-response",
    MERGED_TOPIC,
    SYNTHESIZED_TOPIC,
  ];
  const STOP_TOPIC = "http-on-stop-request";
  const ENDING_TOPICS = [STOP_TOPIC, "http-on-failed-opening-request"];
  const COMMITTED_TOPIC = "window-global-created";
  const DISCARDED_TOPIC = "window-global-destroyed";
  const ENCODINGS = ["gzip", "deflate", "br", "x-gzip", "x-deflate", "zstd"];
  const PLAIN_ENCODING = "identity";
  const NOT_MODIFIED = 304;
  const NO_DOCUMENT_STATUSES = [204, 205];
  const UNKNOWN_TYPE = "application/x-unknown-content-type";
  const ANY_TYPE = "*/*";
  const SEGMENT_BYTES = 0x8000;
  const UNBOUNDED = 0xffffffff;
  const DOCUMENT = "document";
  const FRAME = "frame";
  const SCRIPT = "script";
  const STYLESHEET = "stylesheet";
  const IMAGE = "image";
  const SOCKET = "socket";
  const SOCKET_OPENED_STATUSES = [101, 200];
  const RENDERING = [DOCUMENT, FRAME, SCRIPT, STYLESHEET];
  const KINDS = new Map([
    [Ci.nsIContentPolicy.TYPE_DOCUMENT, DOCUMENT],
    [Ci.nsIContentPolicy.TYPE_SUBDOCUMENT, FRAME],
    [Ci.nsIContentPolicy.TYPE_SCRIPT, SCRIPT],
    [Ci.nsIContentPolicy.TYPE_STYLESHEET, STYLESHEET],
    [Ci.nsIContentPolicy.TYPE_FETCH, "fetch"],
    [Ci.nsIContentPolicy.TYPE_XMLHTTPREQUEST, "xhr"],
    [Ci.nsIContentPolicy.TYPE_IMAGE, IMAGE],
    [Ci.nsIContentPolicy.TYPE_IMAGESET, IMAGE],
    [Ci.nsIContentPolicy.TYPE_WEBSOCKET, SOCKET],
  ]);

  const { clearTimeout, setTimeout } = ChromeUtils.importESModule(
    "resource://gre/modules/Timer.sys.mjs"
  );

  const state = {
    tabs: null,
    emit: null,
    limits: null,
    watching: false,
    requests: new Map(),
    rendering: new Map(),
    reading: new Map(),
    media: new Map(),
    documents: new Map(),
    sockets: new Map(),
    socketUses: 0,
  };

  const keyOf = url => {
    try {
      return Services.io.newURI(url).specIgnoringRef;
    } catch (error) {
      return url.split("#", 1)[0];
    }
  };

  const header = (channel, name) => {
    try {
      return channel.getResponseHeader(name);
    } catch (error) {
      return null;
    }
  };

  const within = (promise, ms) =>
    new Promise(resolve => {
      const timer = setTimeout(() => resolve(undefined), Math.max(0, ms));
      promise.then(
        value => {
          clearTimeout(timer);
          resolve(value);
        },
        () => {
          clearTimeout(timer);
          resolve(undefined);
        }
      );
    });

  const encoded = bytes => ChromeUtils.base64URLEncode(bytes, { pad: true });

  const joined = chunks => {
    const bytes = new Uint8Array(chunks.reduce((total, chunk) => total + chunk.byteLength, 0));
    let offset = 0;
    for (const chunk of chunks) {
      bytes.set(chunk, offset);
      offset += chunk.byteLength;
    }
    return bytes;
  };

  const describe = channel => {
    if (!(channel instanceof Ci.nsIHttpChannel)) {
      return null;
    }
    const loadInfo = channel.loadInfo;
    const kind = KINDS.get(loadInfo?.externalContentPolicyType);
    if (
      kind === undefined ||
      loadInfo.internalContentPolicyType === Ci.nsIContentPolicy.TYPE_INTERNAL_EVENTSOURCE
    ) {
      return null;
    }
    const context = loadInfo.targetBrowsingContext || loadInfo.browsingContext;
    const browser = context?.top?.embedderElement;
    if (!browser) {
      return null;
    }
    const tab = tabOf(browser);
    return tab === null
      ? null
      : { tab, kind, request: String(channel.channelId), url: channel.URI.specIgnoringRef };
  };

  const tabOf = browser => {
    for (const [tab, entry] of state.tabs.entries) {
      if (entry.tab.linkedBrowser === browser) {
        return tab;
      }
    }
    return null;
  };

  const prune = () => {
    for (const held of [state.media, state.reading, state.documents]) {
      for (const tab of held.keys()) {
        if (!state.tabs.entries.has(tab)) {
          held.delete(tab);
        }
      }
    }
    for (const started of [state.requests, state.rendering]) {
      for (const [request, tab] of started) {
        if (!state.tabs.entries.has(tab)) {
          started.delete(request);
        }
      }
    }
  };

  const mediaOf = tab => {
    let media = state.media.get(tab);
    if (!media) {
      prune();
      media = {
        held: new Map(),
        heldBytes: 0,
        revalidated: new Map(),
        loading: new Map(),
        settling: new Map(),
        capturing: new Map(),
        waiters: new Map(),
      };
      state.media.set(tab, media);
    }
    return media;
  };

  const release = (media, url) => {
    const held = media.held.get(url);
    if (held) {
      media.held.delete(url);
      media.heldBytes -= held.bytes.byteLength;
    }
  };

  const hold = (media, url, body) => {
    const { maxEntries, maxBytes } = state.limits.media;
    release(media, url);
    if (body.bytes.byteLength > maxBytes) {
      return;
    }
    media.held.set(url, body);
    media.heldBytes += body.bytes.byteLength;
    while (media.held.size > maxEntries || media.heldBytes > maxBytes) {
      release(media, media.held.keys().next().value);
    }
  };

  const isLoading = (media, url) => [...media.loading.values()].includes(url);

  const settleIfIdle = (media, url) => {
    if (isLoading(media, url)) {
      return;
    }
    const waiting = media.settling.get(url);
    media.settling.delete(url);
    for (const resolve of waiting ?? []) {
      resolve();
    }
  };

  const loadingStarted = (media, request, url) => {
    const previous = media.loading.get(request);
    media.loading.set(request, url);
    if (previous !== undefined && previous !== url) {
      settleIfIdle(media, previous);
    }
  };

  const loadingEnded = (media, request) => {
    const url = media.loading.get(request);
    if (url !== undefined) {
      media.loading.delete(request);
      settleIfIdle(media, url);
    }
  };

  const settled = (media, url, ms) => {
    if (ms <= 0 || !isLoading(media, url)) {
      return Promise.resolve();
    }
    let waiting = media.settling.get(url);
    if (!waiting) {
      waiting = new Set();
      media.settling.set(url, waiting);
    }
    return within(new Promise(resolve => waiting.add(resolve)), ms);
  };

  const contentCodings = value =>
    (value ?? "")
      .split(",")
      .map(encoding => encoding.trim().toLowerCase())
      .filter(encoding => encoding && encoding !== PLAIN_ENCODING);

  const compressed = channel =>
    contentCodings(header(channel, "Content-Encoding")).length > 0;

  const encodingsOf = channel =>
    !(channel instanceof Ci.nsIEncodedChannel) ||
    channel.applyConversion ||
    channel.hasContentDecompressed
      ? []
      : contentCodings(header(channel, "Content-Encoding"));

  const collector = (limit, chunks, overflowed = () => {}) => {
    let size = 0;
    return {
      QueryInterface: ChromeUtils.generateQI(["nsIStreamListener", "nsIRequestObserver"]),
      onStartRequest() {},
      onDataAvailable(request, stream, offset, count) {
        size += count;
        if (size > limit) {
          overflowed();
          throw Components.Exception("", Cr.NS_ERROR_FILE_TOO_BIG);
        }
        const reader = Cc["@mozilla.org/binaryinputstream;1"].createInstance(
          Ci.nsIBinaryInputStream
        );
        reader.setInputStream(stream);
        const buffer = new ArrayBuffer(count);
        chunks.push(new Uint8Array(buffer, 0, reader.readArrayBuffer(count, buffer)));
      },
      onStopRequest() {},
    };
  };

  const decoder = (encodings, sink) => {
    if (encodings.some(encoding => !ENCODINGS.includes(encoding))) {
      return null;
    }
    try {
      const converters = Cc["@mozilla.org/streamConverters;1"].getService(
        Ci.nsIStreamConverterService
      );
      return encodings.reduce(
        (decoded, encoding) => converters.asyncConvertData(encoding, "uncompressed", decoded, null),
        sink
      );
    } catch (error) {
      return null;
    }
  };

  const capture = (channel, limit, decode, overflowed) => {
    const chunks = [];
    const type = header(channel, "Content-Type");
    const pipe = Cc["@mozilla.org/pipe;1"].createInstance(Ci.nsIPipe);
    pipe.init(false, false, SEGMENT_BYTES, UNBOUNDED, null);
    const input = pipe.inputStream;
    const tee = Cc["@mozilla.org/network/stream-listener-tee;1"].createInstance(
      Ci.nsIStreamListenerTee
    );
    return new Promise(resolve => {
      let offset = 0;
      let finished = false;
      let sink = null;
      const started = () => {
        if (sink === null) {
          const encodings = decode ? encodingsOf(channel) : [];
          const opened = decoder(encodings, collector(limit, chunks, overflowed));
          if (opened === null) {
            throw Components.Exception("", Cr.NS_ERROR_INVALID_CONTENT_ENCODING);
          }
          opened.onStartRequest(channel);
          sink = opened;
        }
        return sink;
      };
      const finish = complete => {
        if (finished) {
          return;
        }
        finished = true;
        let kept = complete;
        if (kept) {
          try {
            sink?.onStopRequest(channel, Cr.NS_OK);
          } catch (error) {
            kept = false;
          }
        }
        try {
          input.close();
        } catch (error) {}
        resolve(kept ? { bytes: joined(chunks), type } : null);
      };
      const pump = () => {
        if (finished) {
          return;
        }
        let available;
        try {
          available = input.available();
        } catch (error) {
          finish(error.result === Cr.NS_BASE_STREAM_CLOSED);
          return;
        }
        if (available > 0) {
          try {
            started().onDataAvailable(channel, input, offset, available);
            offset += available;
          } catch (error) {
            finish(false);
            return;
          }
        }
        input.asyncWait({ onInputStreamReady: pump }, 0, 0, Services.tm.mainThread);
      };
      const observer = {
        QueryInterface: ChromeUtils.generateQI(["nsIRequestObserver"]),
        onStartRequest() {},
        onStopRequest(request, status) {
          if (!Components.isSuccessCode(status)) {
            finish(false);
          }
          try {
            pipe.outputStream.close();
          } catch (error) {}
        },
      };
      try {
        const original = channel.QueryInterface(Ci.nsITraceableChannel).setNewListener(tee);
        tee.init(original, pipe.outputStream, observer);
      } catch (error) {
        resolve(null);
        return;
      }
      pump();
    });
  };

  const responseHead = entry => {
    let head;
    try {
      head = entry.getMetaDataElement("response-head");
    } catch (error) {
      return null;
    }
    const [statusLine, ...lines] = head.split(/\r?\n/);
    const headers = new Map();
    for (const line of lines) {
      const at = line.indexOf(":");
      if (at > 0) {
        headers.set(line.slice(0, at).trim().toLowerCase(), line.slice(at + 1).trim());
      }
    }
    return { status: Number(statusLine.split(" ")[1]), headers };
  };

  const cacheEntry = (attributes, anonymous, uri) =>
    new Promise(resolve => {
      try {
        Services.cache2
          .diskCacheStorage(Services.loadContextInfo.custom(anonymous, attributes))
          .asyncOpenURI(
            uri,
            "",
            Ci.nsICacheStorage.OPEN_READONLY | Ci.nsICacheStorage.OPEN_SECRETLY,
            {
              QueryInterface: ChromeUtils.generateQI(["nsICacheEntryOpenCallback"]),
              onCacheEntryCheck() {
                return Ci.nsICacheEntryOpenCallback.ENTRY_WANTED;
              },
              onCacheEntryAvailable(entry, isNew, status) {
                resolve(entry && !isNew && Components.isSuccessCode(status) ? entry : null);
              },
            }
          );
      } catch (error) {
        resolve(null);
      }
    });

  const cachedBody = (entry, limit) => {
    const head = responseHead(entry);
    let stored;
    try {
      stored = entry.dataSize;
    } catch (error) {
      return null;
    }
    if (!head || head.status < 200 || head.status >= 300 || stored > limit) {
      return null;
    }
    const chunks = [];
    const sink = decoder(
      contentCodings(head.headers.get("content-encoding")),
      collector(limit, chunks)
    );
    if (sink === null) {
      return null;
    }
    const type = head.headers.get("content-type") ?? null;
    return new Promise(resolve => {
      try {
        const pump = Cc["@mozilla.org/network/input-stream-pump;1"].createInstance(
          Ci.nsIInputStreamPump
        );
        pump.init(entry.openInputStream(0), 0, 0, true, Services.tm.mainThread);
        pump.asyncRead({
          QueryInterface: ChromeUtils.generateQI(["nsIStreamListener", "nsIRequestObserver"]),
          onStartRequest(request) {
            sink.onStartRequest(request);
          },
          onDataAvailable(request, stream, offset, count) {
            sink.onDataAvailable(request, stream, offset, count);
          },
          onStopRequest(request, status) {
            let complete = Components.isSuccessCode(status);
            try {
              sink.onStopRequest(request, status);
            } catch (error) {
              complete = false;
            }
            resolve(complete ? { bytes: joined(chunks), type } : null);
          },
        });
      } catch (error) {
        resolve(null);
      }
    });
  };

  const cached = async (browser, url) => {
    const attributes =
      browser.browsingContext?.currentWindowGlobal?.documentPartitionedPrincipal
        ?.originAttributes;
    if (!attributes) {
      return null;
    }
    const uri = Services.io.newURI(url);
    for (const anonymous of [false, true]) {
      const entry = await cacheEntry(attributes, anonymous, uri);
      if (entry) {
        return cachedBody(entry, state.limits.media.maxBodyBytes);
      }
    }
    return null;
  };

  const attachment = channel => {
    try {
      return channel.contentDisposition === Ci.nsIChannel.DISPOSITION_ATTACHMENT;
    } catch (error) {
      return false;
    }
  };

  const undisplayable = type => {
    if (!type || type === UNKNOWN_TYPE) {
      return false;
    }
    try {
      const navigation = Cc["@mozilla.org/webnavigation-info;1"].getService(
        Ci.nsIWebNavigationInfo
      );
      const converters = Cc["@mozilla.org/streamConverters;1"].getService(
        Ci.nsIStreamConverterService
      );
      return (
        navigation.isTypeSupported(type) === Ci.nsIWebNavigationInfo.UNSUPPORTED &&
        !converters.canConvert(type, ANY_TYPE)
      );
    } catch (error) {
      return false;
    }
  };

  const handedOff = (channel, status) =>
    NO_DOCUMENT_STATUSES.includes(status) ||
    attachment(channel) ||
    undisplayable(channel.contentType);

  const isData = kind => state.limits.json.kinds.includes(kind);

  const isJson = type => {
    const { types, family } = state.limits.json;
    return types.includes(type) || (type.startsWith(family[0]) && type.endsWith(family[1]));
  };

  const redirected = status => status >= 300 && status < 400 && status !== NOT_MODIFIED;

  const fits = (channel, limit) => channel.contentLength < 0 || channel.contentLength <= limit;

  const examineData = (channel, topic, found, status) => {
    if ((status === NOT_MODIFIED && topic !== MERGED_TOPIC) || redirected(status)) {
      return;
    }
    const { maxBodyBytes, maxReading } = state.limits.json;
    const { tab, request } = found;
    const reading = state.reading.get(tab) ?? 0;
    let skipped = null;
    let captured = null;
    let tooLarge = false;
    if (isJson(channel.contentType)) {
      if (!fits(channel, maxBodyBytes)) {
        skipped = "too_large";
      } else if (reading >= maxReading) {
        skipped = "busy";
      } else {
        captured = capture(channel, maxBodyBytes, topic !== SYNTHESIZED_TOPIC, () => {
          tooLarge = true;
        });
      }
    }
    const length = channel.contentLength;
    state.emit({
      name: "data_response",
      tab,
      request,
      url: channel.URI.spec,
      declared: header(channel, "Content-Type"),
      length: length < 0 || compressed(channel) ? null : length,
      body: captured !== null,
      skipped,
    });
    if (captured === null) {
      return;
    }
    state.reading.set(tab, reading + 1);
    captured.then(body => {
      state.reading.set(tab, Math.max(0, (state.reading.get(tab) ?? 1) - 1));
      state.emit({
        name: "data_body",
        tab,
        request,
        body: body ? encoded(body.bytes) : null,
        tooLarge,
      });
    });
  };

  const dispositionName = channel => {
    try {
      return channel.contentDispositionFilename;
    } catch (error) {
      return "";
    }
  };

  const examineDocument = (channel, topic, found, status) => {
    if (redirected(status) || (status === NOT_MODIFIED && topic !== MERGED_TOPIC)) {
      return;
    }
    const { pageTypes, maxBodyBytes } = state.limits.document;
    const page = pageTypes.includes(channel.contentType);
    const tooLarge = !fits(channel, maxBodyBytes);
    const length = channel.contentLength;
    const shown = {
      url: found.url,
      window: null,
      page,
      tooLarge,
      name: dispositionName(channel),
      size: length >= 0 && !compressed(channel) ? length : null,
      captured:
        page || tooLarge ? null : capture(channel, maxBodyBytes, topic !== SYNTHESIZED_TOPIC),
    };
    shown.captured?.then(body => {
      if (body) {
        shown.size = body.bytes.byteLength;
      }
    });
    prune();
    state.documents.set(found.tab, shown);
  };

  const socketEvents = () =>
    Cc["@mozilla.org/websocketevent/service;1"].getService(Ci.nsIWebSocketEventService);

  const socketListener = held => ({
    QueryInterface: ChromeUtils.generateQI(["nsIWebSocketEventListener"]),
    webSocketCreated() {},
    webSocketOpened() {},
    webSocketMessageAvailable() {},
    webSocketClosed() {},
    frameSent() {},
    frameReceived(serial, channel, frame) {
      const socket = held.sockets.get(String(channel));
      if (!socket || !frame.finBit || frame.opCode > Ci.nsIWebSocketFrame.OPCODE_BINARY) {
        return;
      }
      if (socket.messages === 0) {
        held.delivered += 1;
      }
      state.socketUses += 1;
      socket.used = state.socketUses;
      socket.messages += 1;
      socket.size += frame.payload.length;
    },
  });

  const socketsIn = window => {
    let held = state.sockets.get(window);
    if (!held) {
      held = { delivered: 0, sockets: new Map() };
      held.listener = socketListener(held);
      socketEvents().addListener(window, held.listener);
      state.sockets.set(window, held);
    }
    return held;
  };

  const examineSocket = (channel, found, status) => {
    if (!SOCKET_OPENED_STATUSES.includes(status)) {
      return;
    }
    const { sockets } = socketsIn(channel.loadInfo.innerWindowID);
    state.socketUses += 1;
    sockets.set(found.request, {
      url: channel.URI.spec.replace(/^http/, "ws"),
      messages: 0,
      size: 0,
      used: state.socketUses,
    });
    if (sockets.size > state.limits.sockets.maxEntries) {
      const [[stalest]] = [...sockets].sort(([, one], [, other]) => one.used - other.used);
      sockets.delete(stalest);
    }
  };

  const forgetSockets = window => {
    const held = state.sockets.get(window);
    if (held) {
      state.sockets.delete(window);
      socketEvents().removeListener(window, held.listener);
    }
  };

  const socketsShownIn = browser =>
    browser.browsingContext
      .getAllBrowsingContextsInSubtree()
      .map(context => state.sockets.get(context.currentWindowGlobal?.innerWindowId))
      .filter(held => held !== undefined);

  const committed = global => {
    const context = global.browsingContext;
    if (!context || context.top !== context) {
      return;
    }
    const shown = state.documents.get(tabOf(context.embedderElement));
    if (shown && shown.window === null && shown.url === keyOf(global.documentURI.spec)) {
      shown.window = global.innerWindowId;
    }
  };

  const discarded = global => {
    prune();
    for (const [tab, shown] of state.documents) {
      if (shown.window === global.innerWindowId) {
        state.documents.delete(tab);
      }
    }
    forgetSockets(global.innerWindowId);
  };

  const examineMedia = (channel, topic, found, status) => {
    const media = mediaOf(found.tab);
    const waiter = media.waiters.get(found.url)?.arrive;
    const image = found.kind === IMAGE || channel.contentType.startsWith("image/");
    if ((!image && !waiter) || topic === MERGED_TOPIC) {
      return;
    }
    const { maxBodyBytes, maxEntries } = state.limits.media;
    const received = status >= 200 && status < 300;
    const captured =
      received && fits(channel, maxBodyBytes)
        ? capture(channel, maxBodyBytes, topic !== SYNTHESIZED_TOPIC)
        : null;
    if (waiter) {
      delete media.waiters.get(found.url).arrive;
      waiter({ status, captured });
    }
    if (!image) {
      return;
    }
    media.revalidated.delete(found.url);
    if (status === NOT_MODIFIED) {
      media.revalidated.set(found.url, true);
      while (media.revalidated.size > maxEntries) {
        media.revalidated.delete(media.revalidated.keys().next().value);
      }
    }
    if (!received) {
      return;
    }
    release(media, found.url);
    if (captured === null) {
      return;
    }
    media.capturing.set(found.url, captured);
    captured.then(body => {
      if (media.capturing.get(found.url) === captured) {
        media.capturing.delete(found.url);
      }
      if (body) {
        hold(media, found.url, body);
      }
    });
  };

  const opened = channel => {
    const found = describe(channel);
    if (!found) {
      return;
    }
    if (isData(found.kind) && !state.requests.has(found.request)) {
      state.requests.set(found.request, found.tab);
      state.emit({ name: "data_request", tab: found.tab, request: found.request });
    }
    if (RENDERING.includes(found.kind) && !state.rendering.has(found.request)) {
      state.rendering.set(found.request, found.tab);
      state.emit({ name: "page_request", tab: found.tab, request: found.request });
    }
    if (found.kind === IMAGE) {
      loadingStarted(mediaOf(found.tab), found.request, found.url);
    }
  };

  const renderingEnded = request => {
    const tab = state.rendering.get(request);
    if (tab !== undefined) {
      state.rendering.delete(request);
      state.emit({ name: "page_request_ended", tab, request });
    }
  };

  const examined = (channel, topic) => {
    const found = describe(channel);
    if (!found) {
      return;
    }
    let status;
    try {
      status = channel.responseStatus;
    } catch (error) {
      return;
    }
    if (found.kind === DOCUMENT) {
      const handed = handedOff(channel, status);
      if (handed) {
        renderingEnded(found.request);
      } else {
        examineDocument(channel, topic, found, status);
      }
      if (topic !== MERGED_TOPIC && !handed) {
        state.emit({
          name: "data_response",
          tab: found.tab,
          request: found.request,
          url: channel.URI.spec,
          declared: header(channel, "Content-Type"),
          length: null,
          body: false,
          navigation: true,
        });
      }
      return;
    }
    if (found.kind === SOCKET) {
      examineSocket(channel, found, status);
      return;
    }
    if (RENDERING.includes(found.kind)) {
      return;
    }
    if (isData(found.kind)) {
      examineData(channel, topic, found, status);
    }
    examineMedia(channel, topic, found, status);
  };

  const ended = (channel, topic) => {
    if (!(channel instanceof Ci.nsIHttpChannel)) {
      return;
    }
    if (topic === STOP_TOPIC && channel.status === Cr.NS_BINDING_REDIRECTED) {
      return;
    }
    const request = String(channel.channelId);
    const tab = state.requests.get(request);
    if (tab !== undefined) {
      state.requests.delete(request);
      state.emit({ name: "data_request_ended", tab, request });
    }
    renderingEnded(request);
    for (const media of state.media.values()) {
      loadingEnded(media, request);
    }
  };

  const observer = {
    observe(subject, topic) {
      try {
        if (OPENING_TOPICS.includes(topic)) {
          opened(subject);
        } else if (RESPONSE_TOPICS.includes(topic)) {
          examined(subject, topic);
        } else if (topic === COMMITTED_TOPIC) {
          committed(subject);
        } else if (topic === DISCARDED_TOPIC) {
          discarded(subject);
        } else {
          ended(subject, topic);
        }
      } catch (error) {}
    },
  };

  const topics = () => [
    ...OPENING_TOPICS,
    ...RESPONSE_TOPICS,
    ...ENDING_TOPICS,
    COMMITTED_TOPIC,
    DISCARDED_TOPIC,
  ];

  const watch = () => {
    if (state.watching) {
      return;
    }
    state.watching = true;
    for (const topic of topics()) {
      Services.obs.addObserver(observer, topic);
    }
  };

  const unwatch = () => {
    if (!state.watching) {
      return;
    }
    state.watching = false;
    for (const topic of topics()) {
      Services.obs.removeObserver(observer, topic);
    }
    for (const window of [...state.sockets.keys()]) {
      forgetSockets(window);
    }
  };

  const showingIn = (browser, shown) =>
    shown.window === browser.browsingContext?.currentWindowGlobal?.innerWindowId;

  const bodyReply = body => (body ? { body: encoded(body.bytes), type: body.type } : {});

  const commandsFor = (tabs, DriverError, emit) => {
    state.tabs = tabs;
    state.emit = emit;
    return {
      async data_watch({ json, media, document, sockets }) {
        state.limits = { json, media, document, sockets };
        watch();
        return {};
      },
      async media_received({ tab, url, waitMs }) {
        tabs.get(tab);
        const media = mediaOf(tab);
        const key = keyOf(url);
        const started = ChromeUtils.now();
        await settled(media, key, waitMs);
        const capturing = media.capturing.get(key);
        if (capturing) {
          await within(capturing, waitMs - (ChromeUtils.now() - started));
        }
        return bodyReply(media.held.get(key));
      },
      async media_expect({ tab, url }) {
        tabs.get(tab);
        let arrive;
        const arrived = new Promise(resolve => {
          arrive = resolve;
        });
        mediaOf(tab).waiters.set(keyOf(url), { arrive, arrived });
        return {};
      },
      async media_arrived({ tab, url, waitMs, timeoutMs }) {
        tabs.get(tab);
        const media = mediaOf(tab);
        const key = keyOf(url);
        const waiter = media.waiters.get(key);
        media.waiters.delete(key);
        const started = ChromeUtils.now();
        const response = waiter ? await within(waiter.arrived, waitMs) : undefined;
        const revalidated = media.revalidated.has(key);
        if (!response) {
          return { status: null, revalidated };
        }
        const body = response.captured
          ? await within(response.captured, timeoutMs - (ChromeUtils.now() - started))
          : null;
        return { status: response.status, revalidated, ...bodyReply(body) };
      },
      async media_cached({ tab, url, timeoutMs }) {
        const { tab: opened } = tabs.get(tab);
        return bodyReply(await within(cached(opened.linkedBrowser, keyOf(url)), timeoutMs));
      },
      async data_sockets({ tab }) {
        const browser = tabs.get(tab).tab.linkedBrowser;
        const shown = socketsShownIn(browser);
        return {
          count: shown.reduce((count, held) => count + held.delivered, 0),
          sockets: shown
            .flatMap(held => [...held.sockets.values()])
            .filter(({ messages }) => messages > 0)
            .sort((one, other) => one.used - other.used)
            .map(({ url, messages, size }) => ({ url, messages, size })),
        };
      },
      async document_described({ tab }) {
        const browser = tabs.get(tab).tab.linkedBrowser;
        const reply = {
          url: browser.currentURI?.spec ?? "",
          type: browser.documentContentType ?? null,
        };
        const shown = state.documents.get(tab);
        if (!shown || !showingIn(browser, shown)) {
          return reply;
        }
        return { ...reply, name: shown.name, size: shown.size };
      },
      async document_shown({ tab, waitMs }) {
        const { tab: opened } = tabs.get(tab);
        const browser = opened.linkedBrowser;
        const url = browser.currentURI?.spec ?? "";
        const reply = { url, type: browser.documentContentType ?? null };
        const shown = state.documents.get(tab);
        const showing = () => state.documents.get(tab) === shown && showingIn(browser, shown);
        if (!shown || !showing()) {
          return reply;
        }
        const { page, tooLarge, name, captured } = shown;
        const body = captured ? await within(captured, waitMs) : null;
        if (!showing()) {
          return reply;
        }
        return {
          ...reply,
          held: { page, tooLarge, name, loading: body === undefined, ...bodyReply(body) },
        };
      },
      async media_unexpect({ tab, url }) {
        state.media.get(tab)?.waiters.delete(keyOf(url));
        return {};
      },
    };
  };

  return {
    commandsFor,
    api: class extends ExtensionAPI {
      onStartup() {}

      onShutdown() {
        unwatch();
      }

      getAPI() {
        return { betakeData: {} };
      }
    },
  };
})();

function betakeDataCommands(tabs, DriverError, emit) {
  return betakeDataModule.commandsFor(tabs, DriverError, emit);
}

this.betakeData = betakeDataModule.api;
