from __future__ import annotations

import json

CANDIDATE_FONTS = (
    "Arial",
    "Arial Black",
    "Arial Narrow",
    "Arial Rounded MT Bold",
    "Avenir",
    "Avenir Next",
    "Baskerville",
    "Big Caslon",
    "Bodoni 72",
    "Bradley Hand",
    "Brush Script MT",
    "Chalkboard",
    "Chalkduster",
    "Charter",
    "Cochin",
    "Comic Sans MS",
    "Copperplate",
    "Courier",
    "Courier New",
    "Didot",
    "Futura",
    "Geneva",
    "Georgia",
    "Gill Sans",
    "Helvetica",
    "Helvetica Neue",
    "Herculanum",
    "Hoefler Text",
    "Impact",
    "Lucida Grande",
    "Luminari",
    "Marker Felt",
    "Menlo",
    "Monaco",
    "Noteworthy",
    "Optima",
    "Palatino",
    "Papyrus",
    "Phosphate",
    "Rockwell",
    "SF Mono",
    "SF Pro",
    "Savoye LET",
    "Skia",
    "Snell Roundhand",
    "Tahoma",
    "Times",
    "Times New Roman",
    "Trebuchet MS",
    "Verdana",
    "Zapfino",
    "Calibri",
    "Cambria",
    "Candara",
    "Consolas",
    "Constantia",
    "Corbel",
    "Segoe UI",
    "DejaVu Sans",
    "DejaVu Serif",
    "Liberation Sans",
    "Liberation Serif",
    "Noto Sans",
    "Noto Serif",
    "Roboto",
    "Ubuntu",
    "Cantarell",
    "Fira Sans",
    "Open Sans",
    "Lato",
    "Montserrat",
    "Source Sans Pro",
    "PT Sans",
    "Garamond",
    "Book Antiqua",
    "Century Gothic",
    "Franklin Gothic Medium",
    "Lucida Console",
    "MS Gothic",
    "Microsoft Sans Serif",
    "Palatino Linotype",
    "Symbol",
    "Wingdings",
    "Apple Chancery",
    "Apple Color Emoji",
    "Apple SD Gothic Neo",
    "Hiragino Sans",
    "PingFang SC",
    "Kohinoor Devanagari Sans",
    "Damascus",
    "Arial Hebrew",
    "Thonburi",
    "Mishafi",
    "Silom",
    "Sathu",
    "Shree Devanagari 714",
    "STIXGeneral",
    "Tw Cen MT",
    "Gotham",
    "Proxima Nova",
    "Myriad Pro",
)

PROBE_SCRIPT = """
async () => {
  const fonts = %(fonts)s;
  const fnv = (text) => {
    let hash = 0x811c9dc5;
    for (let index = 0; index < text.length; index += 1) {
      hash ^= text.charCodeAt(index);
      hash = Math.imul(hash, 0x01000193) >>> 0;
    }
    return hash.toString(16);
  };
  const bytesHash = (bytes) => {
    let hash = 0x811c9dc5;
    for (let index = 0; index < bytes.length; index += 1) {
      hash ^= bytes[index];
      hash = Math.imul(hash, 0x01000193) >>> 0;
    }
    return hash.toString(16);
  };
  const measure = (family, base) => {
    const span = document.createElement("span");
    span.style.cssText = "position:absolute;left:-9999px;font-size:72px;font-family:" + family + "," + base;
    span.textContent = "mmmmmmmmmmlliWQ@#0123";
    document.body.appendChild(span);
    const width = span.getBoundingClientRect().width;
    span.remove();
    return width;
  };
  const baselines = ["monospace", "serif", "sans-serif"];
  const baseWidths = baselines.map((base) => measure("nonexistent-family-xyz", base));
  const presentFonts = fonts.filter((font) =>
    baselines.some((base, index) => measure('"' + font + '"', base) !== baseWidths[index]));
  const fontWidths = fnv(fonts.map((font) => measure('"' + font + '"', "sans-serif")).join(","));

  const loadVoices = async () => {
    const synthesis = window.speechSynthesis;
    if (!synthesis) return [];
    let voices = synthesis.getVoices();
    if (voices.length === 0) {
      await new Promise((resolve) => {
        synthesis.addEventListener("voiceschanged", resolve, { once: true });
        setTimeout(resolve, 2000);
      });
      voices = synthesis.getVoices();
    }
    return voices.map((voice) => voice.name + "|" + voice.lang + "|" + voice.voiceURI);
  };
  const voices = await loadVoices();

  const canvas = document.createElement("canvas");
  canvas.width = 280;
  canvas.height = 80;
  const context = canvas.getContext("2d");
  context.fillStyle = "#f60";
  context.fillRect(10, 10, 100, 40);
  context.textBaseline = "alphabetic";
  context.font = "18px Arial";
  context.fillStyle = "#069";
  context.fillText("live-web device probe \\u00e9\\u00e8 \\u2603", 4, 30);
  context.font = "16px serif";
  context.fillStyle = "rgba(102, 204, 0, 0.7)";
  context.fillText("live-web device probe \\u00e9\\u00e8 \\u2603", 6, 60);
  context.beginPath();
  context.arc(220, 40, 30, 0, Math.PI * 2);
  context.stroke();
  const canvasHash = fnv(Array.from(context.getImageData(0, 0, canvas.width, canvas.height).data).join(","));

  const audioContext = new OfflineAudioContext(1, 44100, 44100);
  const oscillator = audioContext.createOscillator();
  oscillator.type = "triangle";
  oscillator.frequency.value = 10000;
  const compressor = audioContext.createDynamicsCompressor();
  oscillator.connect(compressor);
  compressor.connect(audioContext.destination);
  oscillator.start(0);
  const rendered = await audioContext.startRendering();
  const samples = rendered.getChannelData(0);
  const audioHash = fnv(Array.from(samples.slice(4500, 5000)).join(","));

  const webglProbe = (kind) => {
    const surface = document.createElement("canvas");
    surface.width = 64;
    surface.height = 64;
    const gl = surface.getContext(kind);
    if (!gl) return null;
    const debug = gl.getExtension("WEBGL_debug_renderer_info");
    const program = gl.createProgram();
    const compile = (type, source) => {
      const shader = gl.createShader(type);
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      gl.attachShader(program, shader);
    };
    compile(gl.VERTEX_SHADER, "attribute vec2 p; void main(){gl_Position=vec4(p,0.0,1.0);}");
    compile(gl.FRAGMENT_SHADER, "precision mediump float; void main(){gl_FragColor=vec4(0.2,0.6,0.9,1.0);}");
    gl.linkProgram(program);
    gl.useProgram(program);
    const buffer = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, 0, 1]), gl.STATIC_DRAW);
    const location = gl.getAttribLocation(program, "p");
    gl.enableVertexAttribArray(location);
    gl.vertexAttribPointer(location, 2, gl.FLOAT, false, 0, 0);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    const pixels = new Uint8Array(64 * 64 * 4);
    gl.readPixels(0, 0, 64, 64, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
    const parameters = [
      gl.MAX_TEXTURE_SIZE, gl.MAX_VIEWPORT_DIMS, gl.MAX_VERTEX_ATTRIBS,
      gl.ALIASED_LINE_WIDTH_RANGE, gl.ALIASED_POINT_SIZE_RANGE, gl.VERSION,
      gl.SHADING_LANGUAGE_VERSION, gl.MAX_RENDERBUFFER_SIZE,
    ].map((name) => String(gl.getParameter(name)));
    return {
      vendor: debug ? gl.getParameter(debug.UNMASKED_VENDOR_WEBGL) : null,
      renderer: debug ? gl.getParameter(debug.UNMASKED_RENDERER_WEBGL) : null,
      extensions: fnv((gl.getSupportedExtensions() || []).join(",")),
      parameters: fnv(parameters.join("|")),
      pixels: bytesHash(pixels),
    };
  };

  const mediaQueries = {};
  for (const query of [
    "(resolution: 1dppx)", "(resolution: 2dppx)", "(min-resolution: 1dppx)",
    "(max-resolution: 1dppx)", "(resolution: 96dpi)",
    "(-webkit-device-pixel-ratio: 1)", "(dynamic-range: standard)",
    "(dynamic-range: high)", "(video-dynamic-range: standard)",
    "(video-dynamic-range: high)", "(color: 8)", "(min-color: 8)",
    "(color-gamut: srgb)", "(color-gamut: p3)",
  ]) mediaQueries[query] = matchMedia(query).matches;

  let devices = null;
  const started = performance.now();
  try {
    const list = await Promise.race([
      navigator.mediaDevices.enumerateDevices(),
      new Promise((resolve) => setTimeout(() => resolve(null), 5000)),
    ]);
    devices = list === null
      ? { timedOut: true }
      : { elapsed: performance.now() - started, kinds: list.map((device) => device.kind) };
  } catch (error) {
    devices = { error: String(error) };
  }

  return {
    fonts: presentFonts,
    fontWidths,
    voices,
    canvas: canvasHash,
    audio: audioHash,
    webgl: webglProbe("webgl"),
    webgl2: webglProbe("webgl2"),
    screen: {
      width: screen.width, height: screen.height,
      availWidth: screen.availWidth, availHeight: screen.availHeight,
      availLeft: screen.availLeft, availTop: screen.availTop,
      colorDepth: screen.colorDepth, pixelDepth: screen.pixelDepth,
    },
    window: {
      innerWidth: innerWidth, innerHeight: innerHeight,
      outerWidth: outerWidth, outerHeight: outerHeight,
      devicePixelRatio: devicePixelRatio,
    },
    mediaQueries,
    viewport: {
      clientWidth: document.documentElement.clientWidth,
      clientHeight: document.documentElement.clientHeight,
      widthQuery: matchMedia("(width: " + innerWidth + "px)").matches,
      heightQuery: matchMedia("(height: " + innerHeight + "px)").matches,
      deviceWidthQuery: matchMedia("(device-width: " + screen.width + "px)").matches,
      screenX: screenX,
      screenY: screenY,
    },
    languages: Array.from(navigator.languages),
    language: navigator.language,
    timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
    hasGpu: "gpu" in navigator,
    devices,
  };
}
""" % {"fonts": json.dumps(CANDIDATE_FONTS)}  # noqa: UP031

RUN_PROBE_IN_PAGE = """
(source) => new Promise((resolve, reject) => {
  const key = "liveWebProbe";
  const script = document.createElement("script");
  script.textContent =
    "Promise.resolve((" + source + ")()).then(" +
    "(value) => { document.documentElement.dataset." + key + " = JSON.stringify(value); }," +
    "(error) => { document.documentElement.dataset." + key + " = JSON.stringify({ error: String(error) }); });";
  document.head.appendChild(script);
  const deadline = Date.now() + 30000;
  const poll = () => {
    const value = document.documentElement.dataset[key];
    if (value !== undefined) resolve(JSON.parse(value));
    else if (Date.now() > deadline) reject(new Error("probe timed out"));
    else setTimeout(poll, 50);
  };
  poll();
})
"""
