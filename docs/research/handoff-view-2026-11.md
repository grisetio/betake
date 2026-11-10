# Handoff view: quality and rate, scrolling, tailnet access and mobile

Date: 2026-11-09, revised the same day after the user's decisions. Evidence and design, not requirements: the decisions themselves live in `docs/decisions.md` and in the comments linked below.

Issue: [#390](https://github.com/grisetio/live-web/issues/390). Builds on #298, #354 (patch 0006, `docs/research/headless-capture-2026-11.md`), #372 and #388. Capture across the GPU process belongs to #388; what this design needs from it is in [#388's coordination comment](https://github.com/grisetio/live-web/issues/388#issuecomment-6728677302).

Figures are marked **[M]** when measured here, **[S]** when read from source, and **[I]** when inferred.

## Decided

The user made all eight choices on 2026-11-09. Several differ from this report's first recommendations; the sections below follow the decisions.

| | Decision | Comment | Where |
| --- | --- | --- | --- |
| D1 | WebRTC, carrying H.264 from the capture patch. Signaling over the identity-checked path; media over UDP on the tailnet address only, host candidates only, no public STUN or TURN; input and the lossless still on the data channel | [D1, D8](https://github.com/grisetio/live-web/issues/390#issuecomment-6729286570) | [5](#5-webrtc-over-the-live-web-node) |
| D2 | Auto by default, plus Sharp, Smooth, Lossless and Low data, remembered per viewer device, with an advanced field for an exact rate and bitrate | [D2–D4](https://github.com/grisetio/live-web/issues/390#issuecomment-6729901940) | [1.7](#17-setting-quality-and-rate) |
| D3 | live-web is its own tailnet node through an embedded tsnet helper, signed in interactively with no auth key. Nothing listens on the host's interfaces. The owner is the login that signed the node in. Refuse tagged nodes, warn before the node key expires, store the node state owner-only. The host's own node was first refused; the readings answer allows it with a passkey | [D2–D4](https://github.com/grisetio/live-web/issues/390#issuecomment-6729901940) | [3.1–3.3](#3-tailnet-node-access-and-passkeys) |
| D4 | The owner's tailnet identity plus a passkey per viewer device with `userVerification: required`. The link carries no credential. Registration through an interactive-only `live-web setup`, working with providers such as Bitwarden; more devices from a registered device's view; registration links never in chat or agent output, each used once | [D2–D4](https://github.com/grisetio/live-web/issues/390#issuecomment-6729901940) | [3.4–3.5](#34-the-link-in-chat) |
| D5 | Keep the desktop viewport; never resize the tab. The phone viewer opens fitted to the page width, zooms to a tapped text field when the keyboard opens and follows it while typing, and allows free pinch and pan | [D5](https://github.com/grisetio/live-web/issues/390#issuecomment-6729907694) | [4.3](#43-zoom-and-pan-of-the-picture) |
| D6 | Accept Tailscale's public certificate for the node; setup offers a neutral node name by default, which the user can change | [D6](https://github.com/grisetio/live-web/issues/390#issuecomment-6730426089) | [3.2](#32-the-node) |
| D7 | Touch as in 4.1 and keyboard as in 4.2 | [D7](https://github.com/grisetio/live-web/issues/390#issuecomment-6730446034) | [4](#4-mobile) |
| D8 | (a) merge queued wheel events, done in #397; (b) touch swipes as a native trackpad pan, in the mobile work; (c) the pan for desktop trackpads is decided by a side-by-side test | [D1, D8](https://github.com/grisetio/live-web/issues/390#issuecomment-6729286570), [#397 numbers](https://github.com/grisetio/live-web/issues/390#issuecomment-6729763588) | [2](#2-scrolling-from-the-view) |

**Readings, answered on #395 (2026-11-09).** The answer changed the first two readings:
1. **One path once the tailnet is set up.** Every viewer, the host Mac included, opens the same tailnet link, verifies a passkey and receives the same WebRTC stream.
2. **The host's own node is allowed, only with a passkey assertion with user verification.** That is the same rule as for every device, because the passkey is what stops agents. Other users, tagged nodes and the node itself stay refused.
3. **The loopback page as the fallback.** Superseded the same day by the entry decision below, which removes the token and the alert.
4. **Approved:** the helper is Go with pion ([5.8](#58-which-webrtc-stack)). No fallback transport is decided yet: if a platform cannot reach the node over UDP ([5.3](#53-ice-on-the-tailnet-address)), the fallback needs a new decision.

**Entry, decided 2026-11-09: only in chat.** The goal is to open handed-off tabs from any tailnet device through the link in chat. A same-day correction made the host alert optional. The user then decided that the chat link alone is enough ([3.4](#34-the-link-in-chat), #406):
1. **Chat only.** There is no host alert of any kind. The link the agent puts in chat is the only way into a handoff, on every device, the host included. The skill tells the agent to put it in chat.
2. **No token-only page.** Its only carrier was the alert. A token-only link in chat would let the agent drive the view itself. Every link in agent output names the handoff and grants nothing, and a passkey is always required.
3. **Two modes per installation:**
   - **Tailnet mode,** once tailnet setup is done. The node is the only server. If the node is unavailable, the start result says the view is unavailable and why. There is no loopback fallback.
   - **Local mode,** without tailnet setup. The broker serves the same view on the loopback address, behind a passkey registered for that origin through the same terminal setup. The chat link points there, so only the host can open it. Handoff keeps working without Tailscale.
4. **An unavailable view.** The result says plainly that the live view is unavailable and why. The handoff still waits for Done, Cancel or the timeout; 3.4 picks the timeout as the way it ends when no view opens.
5. **Interim.** Today's shipped loopback page and its alert stay until #402 and #406 ship the passkey-gated chat link. Then they are removed.

## Conditions

| Item | Value |
| --- | --- |
| Host | The shared Mac. Every browser ran headless on loopback, through `.work/live-locked`, with no inherited `LIVE_WEB_*` variable |
| Patched build | Frozen 159.0 add-on-devel build with 0001–0006, BuildID 20261102114232, read-only |
| Mozilla build | Signed 159.0, read-only. Used for the encoder runs, because the patches don't touch media |
| Camoufox | 158.0.1-beta.41 from the Nix store, read-only |
| Firefox source | The shared 159.0 tree with patches 0001–0006 (0006 is `46db4b54d6`), plus one later Web Serial commit that touches none of the files cited here |
| Tailscale and pion source | `tailscale/tailscale` at v1.104.2, the CLI version on this Mac; `pion/webrtc` v4 and `pion/ice` v4, read on GitHub |
| The installed broker | Read only from its Nix store path. It runs Camoufox, the default engine, from a tree older than #374 |
| Not measured | Any phone, any tailnet path, any viewer other than a headless Firefox on loopback. Nothing in sections 3 and 5 was prototyped; they rest on source **[S]** and inference **[I]** |

## Summary

1. **Quality.** The stream loses quality in three places:
   - the frame limit is Camoufox's 1920×1080 in CSS pixels, so at DPR 2 frames are half the composited resolution;
   - frames are JPEG at q70;
   - the rate is fixed at 30 fps.

   Full resolution at full rate as JPEG needs about 0.5–1 Gbit/s and a CPU core or two. That works on loopback, not on a phone. The capture patch will encode H.264 with VideoToolbox, then send a lossless still of the changed region once the page settles. Frames are sized to what the viewer shows, and quality and rate come from presets.
2. **Scrolling.** On Camoufox, the engine the installed broker runs, each forwarded wheel event cost about 60 ms, and wheel events were forwarded one at a time. A 0.75 s trackpad flick at 120 Hz finished scrolling 4.4 s late. #397 now merges queued wheel events, and the same flick finishes in 171–240 ms. The Firefox engine was never affected. Touch scrolling did nothing, because the viewer forwards no touch input; the mobile work adds it as a trackpad pan.
3. **Tailnet.**
   - **The node.** live-web is its own tailnet node, run by a Go helper with tsnet and pion that the broker drives over an inherited pipe.
   - **Access.** The node serves only the owner's untagged devices, the host Mac included. Each device, the host too, then needs a passkey with user verification.
   - **One path.** The link in the agent's result is the only way in. Every viewer, the host Mac included, opens it and gets WebRTC. There is no host alert and no loopback fallback.
   - **Unavailable.** The result says plainly that the view is unavailable and why, and the handoff ends at its timeout unless the person opens a view.
   - **Local mode.** Without tailnet setup, the broker serves the same passkey-gated view on `localhost`, over today's WebSocket and JPEG, so only the host can open the link.
   - **Registration.** Passkeys are registered through an interactive `live-web setup`, or from a device already registered.
   - **The link.** The chat link names the handoff and grants nothing.
4. **Transport.** WebRTC from the helper:
   - signaling on the node's HTTPS;
   - ICE-lite with one host candidate on the node's tailnet address;
   - DTLS-SRTP for the media;
   - the pre-encoded H.264 handed to pion's track without re-encoding;
   - input, control and stills on data channels.

   Whether phone browsers send UDP to a tailnet address is the main unknown, and the first thing to measure.
5. **Mobile.** Keep the desktop viewport. The phone pans and zooms the picture, and a site sees nothing new. Touch maps to mouse and trackpad input, and text entry handles `beforeinput`.
6. **Decisions.** Section 6 lists the edits to `docs/decisions.md`, before and after.

## 1. Quality and rate

### 1.1 Where quality goes today

- **Resolution.** `stream_start` passes `device_identity.SCREEN_WIDTH × SCREEN_HEIGHT`, Camoufox's 1920×1080, as the frame limit in CSS pixels (`firefox_handoff.py:156-157`). `frameScale` caps the scale at 1 against the box's CSS size (`stream_parent.js:29-30`, `196`). Patch 0006 then scales the device-pixel region down to that size. At DPR 2, a 1512×982 window therefore streams at about 1512 wide, half its composited 3024 **[S]**. Camoufox's screencast has the same limit (`camoufox_driver.py:4429-4432`).
- **Codec.** JPEG at `STREAM_FRAME_QUALITY` 70 (`camoufox_driver.py:204`), on both engines.
- **Rate.** `STREAM_FRAMES_PER_SECOND` is 30 (`firefox_handoff.py:42`), whatever the page and the viewer can do.
- **Viewer.** `handoff_viewer.js` decodes every frame with `createImageBitmap` and draws it on a canvas whose backing size is the frame size. The browser then scales it with CSS (`handoff_viewer.js:39-55`, `handoff_viewer.css`), so text on a Retina viewer is upscaled from half resolution.

### 1.2 What capture can deliver

Patch 0006 already has what the design needs:
- one frame per composite while frames are wanted;
- a dirty region;
- a requested output size;
- encoding on a background task queue.

#388 is moving the compositor into the GPU process, and with it the capture. The coordination comment asks #388 for six things:
- the output size as a per-session parameter, up to the composited size;
- one frame per composite, up to the identity's refresh rate;
- a crop rectangle;
- encoded bytes across the process boundary;
- an encoder seam;
- a composite timestamp on each frame.

A raw 3024×1964 BGRA frame is 23.7 MB, so 120 Hz would be 2.8 GB/s of IPC **[I]**.

### 1.3 Encoders measured

Mozilla's signed 159.0 ran headless on loopback, once, under the lock:
- **The page.** A synthetic sign-in-like page drawn into an `OffscreenCanvas`: text at 13 and 22 px times the scale, gradients, noise blocks and a moving block.
- **Stills.** Each figure is the median of 6.
- **Video.** Each case ran 3 s, with frames paced at the target rate. A frame was dropped when the encoder queue held more than 2.
- **CPU.** The browser's process tree minus a draw-only baseline at the same size and rate, read with `benchmark.efficiency.usage.MacUsageReader`. It is noisy, and it counts only the frames actually encoded.

**Stills** (`convertToBlob`) **[M]**:

| Format | 3024×1964 | 1512×982 |
| --- | --- | --- |
| JPEG q70 | 16 ms, 1096 kB | 4 ms, 321 kB |
| JPEG q85 | 16 ms, 1480 kB | 5 ms, 430 kB |
| JPEG q95 | 24 ms, 2963 kB | 6 ms, 873 kB |
| PNG (lossless) | 40 ms, 1663 kB | 11 ms, 597 kB |
| WebP q80 | 265 ms, 889 kB | 76 ms, 286 kB |
| WebP q100 | 205 ms, 786 kB | 66 ms, 293 kB |

**Video**, WebCodecs `VideoEncoder` with `latencyMode: "realtime"`, on a scrolling page. Latency runs from `encode()` to output **[M]**:

| Codec | Size, rate | Frames kept | Latency p50 / p95 | Bitrate | CPU over baseline |
| --- | --- | --- | --- | --- | --- |
| H.264 High | 1512×982, 60 | 180/180 | 9 / 14 ms | 4.1 Mbit/s | 28–33% |
| H.264 High | 1512×982, 120 | 307/360 | 34 / 42 ms | 8.1 Mbit/s | 37% |
| H.264 High | 3024×1964, 60 | 158/180 | 52 / 53 ms | 12.3 Mbit/s | 20–34% |
| H.264 High | 3024×1964, 120 | 192/360 | 55 / 60 ms | 18.2 Mbit/s | 19–25% |
| VP8 | 1512×982, 60 | 180/180 | 7 / 8 ms | 4.5 Mbit/s | 29% |
| VP8 | 1512×982, 120 | 359/360 | 6 / 7 ms | 8.0 Mbit/s | 41% |
| VP8 | 3024×1964, 60 | 86/180 | 132 / 151 ms | 72.7 Mbit/s | 73% |
| VP9 | 1512×982, 60 | 180/180 | 9 / 11 ms | 4.2 Mbit/s | 42% |
| VP9 | 3024×1964, 60 | 40/180 | 319 / 381 ms | — | 66% |
| AV1 | 1512×982, 60 | 28/180 | 526 / 569 ms | — | 84% |

Other observations:
- **Small motion.** With only a caret and a small moving block, H.264 needs 1.8 Mbit/s at 1512×982 and 5.3 Mbit/s at 3024×1964 **[M]**.
- **Unsupported encoders.** Hardware VP9, AV1 and HEVC report unsupported **[M]**.
- **H.264 is VideoToolbox in hardware.** Both hardware hints gave the same figures. With realtime latency, `AppleVTEncoder` requires the hardware encoder with low-latency rate control (`dom/media/platforms/apple/AppleVTEncoder.cpp:35-50`) **[S]**.
- **Where the 52 ms goes.** At 3024×1964 it comes mostly from the steps before VideoToolbox, not the encoder itself **[I]**: the canvas readback into a `VideoFrame`, the copy into a `CVPixelBuffer` (`AppleVTEncoder.cpp:1255-1294`), and the hop to the encoder process. An encoder inside the capture patch can hand VideoToolbox the captured surface and skip those copies. That has to be measured before it is relied on.
- **WebP is ruled out.** Firefox's WebP encoder is 15–50× slower than JPEG, and its output is not much smaller.

### 1.4 What each option costs on the wire

Per-frame sizes above, times the rate, on this synthetic page. Real pages with more whitespace compress better **[I]**.

| Option | 30 fps | 60 fps | 120 fps |
| --- | --- | --- | --- |
| JPEG q70, 1512×982 (today's size) | 77 Mbit/s | 154 Mbit/s | 308 Mbit/s |
| JPEG q70, 3024×1964 | 263 Mbit/s | 526 Mbit/s | 1.05 Gbit/s |
| JPEG q95, 3024×1964 | 711 Mbit/s | 1.4 Gbit/s | 2.8 Gbit/s |
| H.264, 1512×982 | — | 4.1 Mbit/s | 8.1 Mbit/s |
| H.264, 3024×1964 | — | 12–18 Mbit/s | not reached in WebCodecs |

JPEG at full size and 120 Hz would take about 16 ms × 120, nearly two cores, before capture **[I]**. Only the video rows are plausible on a phone on Wi-Fi or mobile data.

### 1.5 Transport

D1 chose WebRTC; [section 5](#5-webrtc-over-the-live-web-node) designs it. The options weighed before the decision:

| Option | Latency added | Quality under loss | Notes |
| --- | --- | --- | --- |
| Binary frames on the WebSocket (today; kept for local mode) | None beyond TCP | TCP stalls on loss | Video chunks need `VideoDecoder`, which needs a secure context. Loopback is one, and so is the node's HTTPS name |
| **WebRTC (decided for the tailnet)** | A jitter buffer of tens of ms **[I]** | Congestion control, NACK and key-frame recovery built in | Needs a WebRTC stack on the tailnet side ([5.8](#58-which-webrtc-stack)) |
| MSE / fragmented MP4 | Hundreds of ms of buffering **[I]** | As TCP | Ruled out for interaction |

### 1.6 Lossless and near-lossless

Remote-desktop systems send video while the picture moves, then a sharp still once it settles. Text then ends crisp without paying for a lossless stream. For the handoff:
- **While moving:** H.264 at the viewer's size.
- **Once still:** about 200 ms after the last composite, a PNG of the dirty region that patch 0006 tracks, at full resolution. The viewer draws it over the video.

PNG at 3024×1964 costs 40 ms and 1.6 MB, once per settle **[M]**. That is cheap at the rate a person reads a code or a puzzle. The Lossless preset sends only PNG stills, for the person who wants exact pixels and accepts a lower rate.

### 1.7 Setting quality and rate

**Viewer presets (D2).** A small menu, remembered per viewer device:
- *Auto:* the viewer's size and refresh rate, video plus a sharp still. This is the default.
- *Sharp:* full resolution, video plus a sharp still.
- *Smooth:* the viewer's size, up to 120 Hz.
- *Lossless:* PNG stills only.
- *Low data:* half size, 30 fps.
- *Advanced:* an exact frame rate and bitrate. They act as caps under congestion control, never above the broker's clamps.

**Where a device's choice is stored.** On the tailnet, the node's origin is stable, so the viewer keeps it in its own storage. In local mode the port changes with each broker, so the broker remembers the choice instead.

**What the viewer reports:** its device-pixel size, zoom crop and display rate. It measures the display rate from `requestAnimationFrame`.

**What the broker does with them:**
- It clamps the rate to the page's own composite rate, which is the identity's refresh rate (`MOZ_HEADLESS_REFRESH_RATE`), and the size to the composited size.
- On WebRTC, congestion control sets the bitrate ([5.5](#55-pre-encoded-h264-into-rtp)). On the WebSocket, the send queue does.

**H.264 levels.** At full resolution, 3024×1964 is 23,247 macroblocks. At 60 fps that is 1.39 M macroblocks a second, above level 5.1's 983,040 and within level 5.2's 2,073,600. At 120 fps it exceeds 5.2 **[I: H.264 Table A-1]**. Phone decoders may refuse level 5.2. Sharp is therefore full resolution up to 60 Hz on viewers that decode it. Everywhere else, full-resolution detail comes from the stills.

### Plan for section 1

- **Interim, on the current WebSocket** (#399). This stays as local mode's quality setting:
  - take the size limit from the machine identity's device screen, not Camoufox's constants;
  - size frames to the viewer;
  - add the presets, with rates up to the identity's refresh rate;
  - draw frames on a canvas sized in device pixels.
- **Target** (#400, on #388's capture): patch 0006, or its GPU-process successor, encodes H.264 with VideoToolbox and sends the lossless still on settle. WebRTC carries both to every viewer once the tailnet is set up, the host Mac included (#403).
- **Local mode.** It keeps JPEG over the WebSocket, with at most #399's presets.
- **Camoufox** keeps JPEG from Juggler's screencast. It is not patched (`docs/decisions.md`, choosing the means).

## 2. Scrolling from the view

### 2.1 Root cause

**On Camoufox, each forwarded wheel event cost about 60 ms, and the broker forwarded wheel events one at a time.** A trackpad or Magic Mouse sends 60–120 wheel events a second; the broker cleared about 16. The scroll therefore lagged the fingers by roughly seven times the gesture's length, and every click and key behind it waited too. On loopback, a 0.75 s flick finished scrolling 4.4 s after the fingers stopped. Each step was right; the lag is what made it feel broken. A mouse wheel turned a few notches at a time keeps up, which fits the report that trackpad scrolling in particular fails.

**On the Firefox engine, scrolling from the view works.** Each event is forwarded in 1–2 ms, and the page follows within a frame.

Measured before #397 with a scripted viewer on the handoff WebSocket, then a headless Firefox viewer page sending five 40 px wheel ticks, on loopback with no global input **[M]**:

| Case | Engine | Forward p50 / max | Last scroll after the last input | Page received |
| --- | --- | --- | --- | --- |
| One 100 px notch | Firefox | 14.5 ms | 16 ms after sending | 1 trusted wheel, pixel mode, 100 px; scrolled 100 |
| | Camoufox | 4.2 ms | 133 ms after sending | The same |
| Three 48 px notches at 20 Hz | Firefox | 2.3 / 8.4 ms | 7 ms | 3 wheels, 144 px; scrolled 144 |
| | Camoufox | 20.4 / 43.7 ms | 223 ms | The same |
| A 90-event trackpad flick at 120 Hz, 688 px over 0.75 s | Firefox | 1.2 / 2.7 ms | 20 ms | 90 wheels, 688 px; scrolled 688 |
| | Camoufox | 61.4 / 88.6 ms | **4.4 s** | The same, spread over 5 s |
| Forty 0.5 px steps at 60 Hz | Firefox | 1.7 / 10.0 ms | 10 ms | 40 wheels, 20 px; scrolled 20 |
| | Camoufox | 68.5 / 89.0 ms | **2.0 s** | The same |
| The flick again | Firefox | 1.3 / 6.7 ms | 10 ms | As before |
| | Camoufox | 56.0 / 105.6 ms | **4.2 s** | As before |
| Viewer page, five 40 px ticks | Both | — | — | The viewer sent `dy` 40 five times; scrolled 200 |

What the measurements rule out on both engines:
- **Delta units.** Every event reached the page trusted, in pixel mode, with the exact delta sent.
- **Focus.** Wheel events need no focus.
- **The engine's wheel path.** It scrolled the document, as #336 and #359 left it.

Where Camoufox's 60 ms goes **[S]**:
- **Move and wheel.** Each `WheelTurn` becomes `page.mouse.move` followed by `page.mouse.wheel` (`camoufox_driver.py:4452-4453`, the same in the installed build).
- **Playwright.** Its Firefox `wheel` first waits for an animation frame, then sends `Page.dispatchWheelEvent`.
- **Juggler** (`juggler/protocol/PageHandler.js:702-763` in the Camoufox omni.ja):
  - it runs the command inside `activateAndRun`, which focuses the window and selects the tab;
  - it calls `scrollRectIntoViewIfNeeded`;
  - it flushes APZ repaints and waits for `apz-repaints-flushed`;
  - only then does it call `windowUtils.sendWheelEvent`.

Two smaller defects in the viewer:
- **Line-mode deltas.** The viewer read `deltaMode` before the deltas. In a Firefox viewer, that turns off Firefox's conversion of line deltas to pixels (`dom.event.wheel-deltaMode-lines.disabled`, `dom/events/WheelEvent.cpp:97-110`) **[S]**. #397 fixed it.
- **Touch.** `pointermove` ignores touch (`handoff_viewer.js:117-120`), and a phone sends no `wheel` for a swipe, so touch scrolling does nothing.

### 2.2 Design and status

1. **Merge queued wheel events in the broker (D8 a), done in #397.** [Measured after the change](https://github.com/grisetio/live-web/issues/390#issuecomment-6729763588) with the same flick followed by a click:
   - on Camoufox, the scroll finished 171 and 240 ms after the last send, and the click 102 and 107 ms after it;
   - on Firefox, almost nothing merges, as expected;
   - in every run the page scrolled exactly 688 px, and every wheel event reached it before the click.
2. **Touch swipes as a native trackpad pan (D8 b), in the mobile work (#398).**
   - HeadlessWidget implements `SynthesizeNativeTouchpadPan` (`widget/headless/HeadlessWidget.cpp:730-763`), reachable as `nsIDOMWindowUtils.sendNativeTouchpadPan`. It sends begin, update and end phases into APZ as a `PanGestureInput`, the input a Mac trackpad gives Firefox.
   - The viewer sends begin, the moves, then momentum it computes itself, then end. HeadlessWidget's own momentum exists only behind the test pref `apz.test.headless.simulate_momentum` (`HeadlessWidget.cpp:763`), so it is not used.
   - Firefox on macOS may turn a horizontal pan into a back or forward swipe. A pan must never navigate the tab, and a test must show it doesn't.
   - Camoufox keeps wheel ticks.
3. **Desktop trackpads (D8 c), decided by a side-by-side test (#405).** A DOM `wheel` event carries no phase, so the viewer could only guess that a run of small fractional deltas with no gap over about 100 ms is one gesture. The test compares that guess wrapped as a pan against merged wheel ticks.

## 3. Tailnet node, access and passkeys

### 3.1 Exposure options

D3 chose a tsnet node. The options weighed:

| | Tailscale Serve → Unix socket | Broker binds the tailnet address | **tsnet node (decided)** |
| --- | --- | --- | --- |
| TLS | tailscaled terminates it | The broker holds the certificate and key | The helper gets the node's certificate through tsnet (`ListenTLS`) |
| Who can connect | Only tailscaled, checked with `LOCAL_PEERCRED` | Anything that can route to the host's tailnet address | Only tailnet peers of the node. Nothing listens on the host's interfaces |
| Identity | Serve's identity headers | `tailscale whois` | tsnet's WhoIs, in process |
| New parts | A Serve entry in tailscaled's config | A non-loopback listener | A Go helper, a new tailnet device with its own name and node state. No auth key: sign-in is interactive |
| UDP for WebRTC | No: Serve proxies TCP | The host's own interface | `ListenPacket` on the node's address **[S]** |

### 3.2 The node

**The helper.** A Go binary that the broker starts as a child and drives over an inherited pipe, the channel decisions already allow for the browser. It holds the tsnet node, the HTTPS listener, the identity checks, the passkey checks and the WebRTC stack ([5.8](#58-which-webrtc-stack)). It opens no socket on the host.

**State.**
- tsnet keeps the node and machine keys, the certificate and its own logs in `Server.Dir`, which it creates `0700` (`tsnet/tsnet.go:854`) **[S]**.
- The helper uses a directory in live-web's own state.
- The broker refuses to start the helper unless that directory and its parents are owned by the user and closed to others.
- Passkey records sit beside it, owner-only. They hold only public keys.

**Sign-in.**
- **Only through setup.** tsnet starts an interactive login whenever the node needs one, and prints the URL to `UserLogf` (`tsnet.go:72`, `1000-1003`) **[S]**. Whoever opens that URL can sign the node into their account.
- **Starting the node.** The helper starts the node only when its state shows it signed in. Otherwise the broker reports that the tailnet view needs `live-web setup`, and no URL reaches agent output.
- **No auth key, ever.** `TSNET_FORCE_LOGIN` is never set.

**Lifecycle.**
- **While the broker runs.** The node stays up, so its name, certificate and passkeys stay valid. `Ephemeral` is false.
- **Outside a handoff.** The listeners answer 404 to everything except registration links.
- **When the broker stops.** The helper stops and the node goes offline.

**Log upload.** By default tsnet uploads its logs to Tailscale's log service (`tsnet.go:1091-1127`) **[S]**. The helper turns that off with `TS_NO_LOGS_NO_SUPPORT` (`logpolicy/logpolicy.go:895`) and `logtail.Disable()` **[S]**. Its own log never records URLs, handoff IDs, page data or registration links.

**Key expiry.** The node's key expires on the tailnet's schedule. The helper reads `Self.KeyExpiry` from `Status()` (`ipn/ipnstate/ipnstate.go:341`) **[S]**:
- **Before expiry.** It warns 14 days ahead, in the broker's status and in a handoff's start result.
- **After expiry.** The start result says the view is unavailable because the node key expired, until the person runs `live-web setup` again.
- **Turning expiry off.** The person can turn key expiry off for this node in the admin console. The cost is that stolen node state then stays valid.

**Tags.** If the admin console tags the node, it is no longer owned by the user. The helper then stops serving and asks for setup.

**Name (D6).**
- Setup proposes a neutral name that doesn't reveal live-web, and the person can change it.
- The name appears in Certificate Transparency logs once a certificate is issued.
- Passkeys are bound to the node's full name ([3.5](#35-passkey-registration-and-live-web-setup)). A rename therefore invalidates them, and setup says so before renaming.
- tsnet's `ListenTLS` requires MagicDNS (`tsnet.go:1409-1420`) **[S]**, and certificates need HTTPS turned on for the tailnet.

### 3.3 Identity

The helper checks the peer before it reads a byte of HTTP. On each accepted TLS connection, it calls WhoIs on the remote address, which returns the peer's `Node` and `UserProfile` (`client/tailscale/apitype/apitype.go:35-42`) **[S]**. It serves the peer only when all of these hold:
- **Owner.** The peer's user ID equals the node's owner, the user that signed it in. The check uses the stable ID, never the login name.
- **Untagged.** `Node.IsTagged()` is false (`tailcfg/tailcfg.go:635`) **[S]**.
- **Not itself.** The peer is not the node itself.

The host's own system Tailscale node passes like any of the owner's devices. Like every device, it reaches the view only after a passkey assertion with user verification (3.4). The passkey, not the node, is what stops agents, and an agent on this Mac is no different from one on another of the user's devices.

The same checks gate the WebRTC UDP socket ([5.3](#53-ice-on-the-tailnet-address)).

These checks refuse:
- other users of a shared tailnet;
- users of other tailnets who reach a node shared with them;
- servers and other tagged devices.

### 3.4 The link in chat

**The entry point (#406).** The tailnet link is how the person opens a handoff, from any of their devices, the host Mac included. Today the handoff call returns only when the handoff ends (`broker.py:3355-3395`), so an agent could not show a link while it waits **[S]**. The skill also says to run handoff "unannounced" (`skill.py:36-40`). The command therefore splits in two:
1. **Start.** It starts the handoff and returns at once. The result carries the tab, the link or why the view is unavailable, and when the timeout will end the handoff.
2. **Chat.** The skill tells the agent to say what the person must do and to put the link in its reply before it waits.
3. **Wait.** A second command blocks until the outcome and returns today's fields: outcome, tab, URL and title.

**The link.** `https://<node>.<tailnet>.ts.net/h/<id>`. The `<id>` is a fresh random name for the handoff, and it grants nothing. Local mode uses the same path on `http://localhost:<port>` (see local mode below). Opening it:
1. **Identity.** The checks in 3.3. A refused device gets a page that says only that this device cannot open the view.
2. **Passkey (D4).** The page asks for a WebAuthn assertion with `userVerification: "required"` and a single-use challenge. It shows nothing about the handoff, neither the site nor the reason, until the assertion passes. The helper verifies, using go-webauthn **[I: library choice]**:
   - the RP ID hash, origin and type;
   - the user-presence and user-verification flags;
   - the signature against a registered credential;
   - the sign count, which is ignored when a provider keeps it at zero, as synced passkeys do.
3. **Claim.** The verified device claims the handoff. The helper binds the handoff to the node and a random `Secure`, `HttpOnly`, `SameSite=Strict` cookie, and only then accepts signaling.
4. **Reconnects.** A reconnect from the same node with the same cookie needs no new assertion. Any other device must pass its own assertion, and it can take over only after *Release* on the bound device.
5. **Lifetime.** The link dies with the handoff: Done, Cancel, timeout or the tab closing.
6. **One viewer.** At most one viewer is connected.
7. **The browser.** live-web's own browser refuses to navigate to the node's name. It has no authenticator either, so it could not pass step 2.

**When the view can't open.** The start result says plainly that the live view is unavailable and why. The reasons:
- no passkey is registered for this mode, so setup must run;
- in tailnet mode, the node is offline or still starting;
- in tailnet mode, the node key expired, or the node was tagged, so setup must run again.

Tailnet mode never falls back to loopback, so one path stays one path.

The handoff still starts and waits. Two ways it could end early were weighed:
- **The agent cancels when the person asks in chat.** The broker cannot tell the person's word from the agent's own choice, so "only the person ends a handoff" would rest on the agent's honesty. Rejected.
- **The timeout ends it (chosen).** It is the simplest option, and it keeps the rule honest: only the person, in a view, or time ends a handoff.
  - If the cause clears before the timeout, the same link opens the view, with Done and Cancel.
  - The agent can choose a shorter timeout when it starts a handoff, as today, but never ends one.
  - The cost: a remote person who can't open the view waits up to the timeout, 10 minutes by default (`registry.py:19`), for the tab to return to the agent. The session's other tabs keep working meanwhile.

**No host alert.** Nothing on the host announces a handoff; the chat link is the only way in. The token-only loopback page goes too, because the alert was its only carrier, and a token in chat would let the agent drive the view itself.

**Local mode.** Without tailnet setup, the broker serves the same view and the same passkey gate on loopback, so a person without Tailscale can still take a handoff on the host.
- **Origin.** WebAuthn refuses an IP address as an RP ID **[S: WebAuthn L3, the RP ID must be a valid domain]**, and today's page is on `http://127.0.0.1:<port>` (`handoff.py:36`, `handoff.py:444`). Local mode therefore names the page `http://localhost:<port>` while still binding only 127.0.0.1, and its RP ID is `localhost`. An RP ID ignores the port, so a passkey survives the broker's changing port; the origin check uses the current one.
- **Registration.** The same terminal-only `live-web setup` (3.5) prints a one-time registration link on that origin. Assertions follow steps 2–6 above, verified by the broker. With no tailnet node, the identity checks of step 1 do not apply. Loopback limits the view to the host.
- **Transport.** Today's WebSocket and JPEG, with at most #399's presets.
- **Checks for #402.** None of these was tested, so none is assumed either way:
  - whether Safari treats `http://localhost` as a secure context for WebAuthn and the claim cookie;
  - whether the Bitwarden extension and app answer WebAuthn on `http://localhost`, and whether iCloud Keychain, Google Password Manager and security keys do in each browser;
  - whether each browser resolves `localhost` to 127.0.0.1, or tries `::1` first;
  - cookies are not isolated by port, so any other server on `localhost` would receive the claim cookie. The claim may need to bind to the connection as well **[I]**.
- **Switching modes.** Once tailnet setup is done, the broker stops serving on loopback, and the passkeys registered for `localhost` no longer open anything.

**Interim.** Today's shipped loopback page with its token and alert stays until #402 and #406 ship the passkey-gated chat link. Then it is removed.

### 3.5 Passkey registration and `live-web setup`

**Interactive only.** Setup refuses to run unless stdin and stdout are terminals. It also refuses when the environment carries a harness session identity, the variable through which agents reach the broker. These checks stop a well-meaning or manipulated agent, not a hostile one, which could allocate a terminal. The steps a hostile agent cannot fake are the person's Tailscale sign-in, user verification on the person's device, and the code confirmation below.

**Steps.**
1. **Sign-in.** If the node isn't signed in, setup asks for a node name (3.2) and prints the Tailscale sign-in link. The person opens it on any device and signs in. The login that signs the node in becomes the owner.
2. **Readiness.** Setup checks that MagicDNS and HTTPS are on, obtains the certificate, and shows the key expiry.
3. **Registration link.** Setup prints a one-time *register this browser* link: `https://<node>.<tailnet>.ts.net/r/<random>`. It is valid for 10 minutes and works once. It exists only in the helper's memory and the terminal.
4. **Registering.** The person opens the link on a tailnet device, this Mac's own browser included. The identity checks apply. The page then calls `navigator.credentials.create` with:
   - the RP ID set to the node's full name;
   - a random user handle for this installation;
   - `residentKey: "required"`, so assertions need no username;
   - `userVerification: "required"`;
   - `attestation: "none"`;
   - the ES256 and RS256 algorithms;
   - no `authenticatorAttachment`.

   Any provider can then answer: the Bitwarden extension or app, iCloud Keychain, Google Password Manager, or a security key **[I: Bitwarden handles WebAuthn on HTTPS origins with publicly trusted certificates, which the node's certificate is]**.
5. **Code confirmation.** The page and the terminal both show a 6-character code. Setup stores the credential only after the person confirms in the terminal that the codes match.
6. **Labels.** Setup labels each credential with the provider's name and the registering device's name.

**Synced passkeys.** A passkey that the provider syncs covers its other devices. Each of those still has to pass the tailnet identity checks.

**More devices.**
- An already-registered device's view has *Add a device*. It needs a fresh assertion with user verification.
- It then shows a one-time link, an 8-character code to enter at `https://<node>/add`, or a QR code. Each is valid for 10 minutes and works once.
- The new device registers as in step 4, with the code confirmation on the registered device instead of the terminal.

**Local mode.** Setup prints the registration link on `http://localhost:<port>` instead, with the same code confirmation (3.4).

**Never in chat.** Registration links and codes never pass through the broker's protocol, its results or its journal.

**Removal.** Setup lists and removes credentials. A registered device's view can remove the others.

### 3.6 Threat model

| Threat | What it can do | What stops it |
| --- | --- | --- |
| Other users on the tailnet, shared nodes, tagged devices | Reach the node if the tailnet policy allows | Owner and tag checks before any HTTP; the UDP source filter |
| A manipulated agent on this Mac that follows its own link with curl, `live-web open` or a subagent | Reach the node through the host's system node, and fetch the page | The passkey: no assertion with user verification without the person. live-web's browser also refuses the name and has no authenticator. Opening the link in the person's own browser only shows the person the view |
| An agent on another of the user's own devices | Pass the tailnet checks | The passkey with user verification. The agent cannot produce it without the person |
| An agent that runs `live-web setup` | Start sign-in or registration | Setup refuses without terminals or with a harness session. Completing it needs the person's Tailscale login, a verifying authenticator and the terminal code. A hostile agent with a terminal is the row below |
| A leaked link (chat transcripts kept by providers, screenshots, clipboard) | Nothing outside the tailnet, nothing without a registered passkey, nothing after the handoff | Identity, passkey and lifetime |
| Local mode: an agent or another local process on this Mac | Reach `localhost:<port>` and fetch the page, as any loopback client can | The same passkey gate; nothing before the assertion reveals the site, the reason or a frame. Host and Origin checks name `localhost:<port>` |
| Local mode: another server on `localhost` | Receive the claim cookie, because cookies ignore the port | A check for #402 (3.4); the claim may need to bind to the connection too **[I]** |
| A leaked registration link or code | Register a passkey | One use, 10 minutes, identity checks, and the code confirmation |
| A website the person visits on the phone | Cross-site requests or WebSocket hijacking against signaling | Host and Origin checks, `SameSite=Strict`, no CORS. The SDP's DTLS fingerprint binds media to the signaled session |
| DNS rebinding | Point a name at the node | Host check and the certificate |
| Pre-authentication attack surface | Probe the helper's TLS, HTTP, STUN, DTLS and SCTP parsers | Identity checks at accept time. Processes on this Mac pass them through the host's node, so everything before the passkey must reveal nothing: no site, no reason, no frame. The UDP filter drops datagrams from anyone but the claimed viewer, and from everyone outside a handoff |
| Stolen node state | Impersonate the node, receive connections, request certificates | Owner-only state. Stealing it needs the user's account on this Mac, the out-of-scope row. The person can remove the node in the admin console |
| The node key expires | The view stops working | The warning 14 days ahead; setup re-authenticates |
| The network, DERP relays | See metadata: node keys, sizes, timing | WireGuard end to end, then TLS or DTLS-SRTP inside. Funnel is never used |
| Certificate Transparency | Publish the node and tailnet name | Accepted in D6; a neutral name by default |
| Tailscale's log service | Receive the node's logs | Uploads turned off (3.2) |
| A fully compromised agent with a shell as the user on this Mac | Read the profile, cookies and node state directly | Out of scope, as for sessions (`docs/decisions.md`, Sessions). The design stores no secret beyond the node state, and passkey records hold only public keys |

The live-web browser itself may hold the user's Tailscale admin session, as it holds other accounts. An agent could then change the tailnet policy or approve a node through the admin console. That risk is not specific to the handoff. The passkey still blocks viewing.

### 3.7 Packaging, for nix-hosts

This is a specification only. Nothing was configured, and no `tailscale serve` entry is involved.
- **In this repository:**
  - the helper's Go module, with its `go.sum`;
  - Go in the Devenv shell;
  - tests;
  - the broker setting that names the helper binary and its state directory.
- **In nix-hosts:**
  - build the helper with `buildGoModule` and give the broker its path;
  - an option that enables the tailnet view;
  - the state directory, owner-only;
  - no auth key and no secret of any kind;
  - nothing in the system Tailscale configuration.
- **In the tailnet admin console, by the person:**
  - MagicDNS and HTTPS certificates on;
  - optionally, key expiry off for the node;
  - optionally, a policy grant that lets only the owner's devices reach the node on TCP 443 and the helper's UDP port;
  - Funnel off.

## 4. Mobile

### 4.1 Touch to native input (D7)

Phone touch maps to mouse and trackpad input, which is what a Mac with a trackpad produces:
- **Tap: a left click.** The broker glides the pointer from where it last was to the tap point with the agent's own path (`Plan.glide`), then presses and releases. A raw jump to each tap would be a cursor that teleports, which a person's mouse never does. The glide adds about 100–300 ms per tap **[I]**.
- **One-finger drag: a scroll,** as a trackpad pan ([2.2](#22-design-and-status)). When the finger lifts, the viewer continues with momentum and forwards it as further pan updates.
- **Long press, then drag: a mouse drag**, for sliders and the puzzles handed to the user. It sends down, every coalesced point (#372), then up.
- **Double tap: a double click.** Viewer zoom therefore uses pinch only, plus a *Fit* button.
- **Two-finger pinch or pan:** viewer zoom and pan only. The page sees nothing.
- **A right click:** a toolbar toggle that makes the next tap a right click.

The canvas needs `touch-action: none`, so the phone's browser doesn't scroll or zoom the viewer page itself. Coordinates go through the zoom transform.

### 4.2 On-screen keyboard and text (D7)

What today's viewer loses on phones:
- **Android keyboards.** They report `keydown` with `key: "Unidentified"` (keyCode 229) for most characters, and deliver text through `beforeinput` and `input` **[I: platform behaviour, to verify on a device]**. `handoff_viewer.js:187-201` sends nothing for such a key, and `input` then clears the field (`225-229`). Typed text is lost, and so is Backspace.
- **iOS autocorrect.** It replaces words with `insertReplacementText`, which the viewer ignores **[I]**.

The fix: handle `beforeinput` by `inputType`.

| `inputType` | Forwarded as |
| --- | --- |
| `insertText` and `insertReplacementText` | Text, typed as keys as today |
| `deleteContentBackward` | Backspace |
| `insertLineBreak` | Enter |

The current `keydown` path stays for hardware keyboards.

**Raising the keyboard.**
- Phones raise the on-screen keyboard only when a field is focused inside a user gesture.
- A *Keyboard* button focuses the hidden field.
- After a tap, the broker says whether the tab's focused element takes text, and where it is. It reads both from the content process through the Experiment's actor, which is invisible to the page. The viewer then focuses its own field at once.

**The hidden field.**
- It uses `autocorrect="off"` and `autocapitalize="off"`.
- Its font is at least 16 px, so iOS doesn't zoom the viewer.
- When the tab's focused field is a password, the hidden field becomes `type="password"`, so the phone's keyboard does not learn the typed secret.

### 4.3 Zoom and pan of the picture

The viewer keeps a transform, a scale and an offset, on the picture. D5 sets how it behaves:
- **Opening.** The picture fits the page width.
- **Typing.** When a tap focuses a text field and the keyboard opens, the viewer zooms to the field's rectangle within the visible area above the keyboard. While the person types, it follows the caret rectangle the broker reports. The page sees none of this.
- **Free zoom.** Pinch and two-finger pan move the picture freely, and *Fit* returns to the page width.
- **Reporting.** The viewer reports the visible crop and its device-pixel size, so the broker can send only that region (1.7).

At the full DPR 2 resolution, a 390-pt-wide phone at DPR 3 shows the page crisply up to about 2.6× zoom **[I]**:
- The whole page is 1512 CSS px wide.
- At 2× zoom, 756 CSS px fill 1170 device px: 1.55 device px per CSS px, against the frame's 2.

### 4.4 What a site can observe for each viewport option

D5 kept the desktop viewport. The evidence for it:

| What the page can read | (a) Desktop viewport, the phone zooms the picture (decided) | (b) A narrower desktop window | (c) Phone dimensions, e.g. 390×844 |
| --- | --- | --- | --- |
| `resize`, `visualViewport` resize, `ResizeObserver` on the root, `matchMedia` change | None | At the start and at the end of every handoff | At the start and at the end of every handoff |
| `innerWidth`, `outerWidth` | Unchanged | Smaller. A left or right tile of the 1512-pt screen is 756 wide | 390 |
| `screenX`, `screenY` | Unchanged | Change for a tile | Change |
| `screen.*`, `devicePixelRatio` | Unchanged | Unchanged | Unchanged |
| Possible for a real macOS Firefox window | Yes | Yes. The main window's minimum is 500 CSS px wide and 120 high (`browser/themes/shared/browser-shared.css:46`, `78-82`) **[S]** | No. 390 is below that minimum. Only a popup window, or Responsive Design Mode with `outerWidth` still the window's, gets there |
| Media queries and responsive layouts | Unchanged | Width breakpoints such as 768 can cross, so the layout can change mid-step | Mobile layouts, while `pointer: fine`, `hover: hover`, `maxTouchPoints` 0 and a macOS user agent still say desktop |
| Consistency with the identity (#260) | Consistent | The same device. The window state changes as when a person tiles a window | Inconsistent: a desktop that is narrower than its browser allows |
| A resize in the middle of a sign-in | None | One at the human step and one back at its end. It repeats on every handoff, so it is a pattern a site's scripts can learn | The same, and stronger |
| Readability on the phone | Needs zoom. Crisp with full-resolution frames | Better | Best |

None of this was measured against a live site. The rows give what Firefox exposes and what the identity fixes.

## 5. WebRTC over the live-web node

### 5.1 Shape

```
Firefox capture patch: VideoToolbox H.264, plus a PNG still on settle
  → the Experiment → the driver channel, as binary messages as today
  → broker (Python): handoff state, input validation and forwarding
  → helper (Go) over an inherited pipe, with length-prefixed messages
  → pion: an H.264 track and data channels, over DTLS-SRTP and SCTP
  → tsnet UDP on the node's tailnet address
  → WireGuard, direct or through DERP
  → the viewer's RTCPeerConnection: a <video>, with stills drawn over it
```

Input runs the other way. The viewer's input data channel feeds the helper, which hands the message to the broker. The broker checks it with the same `parse_viewer_message` rules as today, then calls `forward_input`.

### 5.2 Signaling

- **Where.** Signaling runs on the node's HTTPS (`ListenTLS` on 443). It starts only after the identity checks, the passkey assertion and the claim (3.4).
- **Checks.** Host must be the node's name, and Origin must be `https://<that name>`. The claim cookie is required. CSP allows `connect-src 'self'` only.
- **Offer and answer.** The viewer offers: receive-only video and its data channels, with `iceServers: []`, so the browser contacts no STUN or TURN server either. The helper answers with the H.264 profile its encoder produces and its single candidate.
- **No trickle.** The helper's candidate is known in advance, and ICE-lite needs none of the browser's. The viewer can therefore send its offer without waiting for gathering, and one round trip sets up the session.
- **Control.** A WebSocket on the same path stays open for ICE restarts and for the end of the handoff.

### 5.3 ICE on the tailnet address

**Gathering on the helper:**
- ICE-lite (`SettingEngine.SetLite`, `settingengine.go:215`) **[S]**.
- One UDP socket from `tsnet.Server.ListenPacket("udp4", "<node IPv4>:<port>")`. tsnet requires an explicit IP there (`tsnet.go:1343-1357`) **[S]**.
- The socket is wrapped in `ice.NewUDPMuxDefault`, which takes any `net.PacketConn` (`pion/ice udp_mux.go:52-64`), and installed with `SetICEUDPMux` (`settingengine.go:377`) **[S]**.
- mDNS is off (`SetICEMulticastDNSMode`, `settingengine.go:307`), the network types are UDP4 only, and no ICE servers are configured.
- The only candidate the helper ever offers is therefore a host candidate on the node's tailnet address.

**The browser's candidates.** They are usually mDNS `.local` names, which mean nothing across the tailnet. ICE-lite doesn't need them: the browser sends connectivity checks to the helper's candidate, and the helper learns the browser's address as peer-reflexive.

**Source filter.** The helper wraps the socket and drops every datagram whose source is not the claimed viewer node's tailnet address. Outside a handoff, it drops all of them.

**The main unknown** **[I]**. Does a phone browser send UDP to a `100.x` address through the Tailscale VPN?
- libwebrtc gathers per network interface. It may skip VPN interfaces, or send from a socket bound to the Wi-Fi address, whose packets Tailscale would not carry.
- It must be measured on iOS Safari, Android Chrome and the desktop browsers before the transport is built out (#403, first step).
- If a platform fails, the options need a new decision:
  - ICE-TCP, as a passive candidate on the same tailnet address through `SetICETCPMux` (`settingengine.go:370`) and tsnet `Listen`, still with no public servers;
  - or frames over the signaling WebSocket.

### 5.4 DTLS-SRTP

WebRTC always encrypts media with DTLS-SRTP, and data channels with DTLS:
- **Certificates.** The helper makes a fresh ECDSA certificate for each session.
- **Binding.** Its fingerprint travels in the SDP over the identity-checked, passkey-gated HTTPS. Media and data are therefore bound to the session the person authorised.
- **Cipher.** AES-GCM SRTP profiles are preferred.

The result is layered: DTLS-SRTP inside WireGuard. Nothing is written to disk.

### 5.5 Pre-encoded H.264 into RTP

**What the capture patch emits** (#400):
- one access unit per composite, in Annex-B, with SPS and PPS before each IDR frame;
- no frame reordering, so no B-frames;
- the composite timestamp and a key flag with each unit.

It accepts these controls:
- target bitrate;
- maximum frame rate;
- output size and crop;
- a forced key frame.

**Into the broker.** Units take the path today's JPEG frames take: binary messages on the driver channel, with a header that names the codec. Up to about 20 Mbit/s fits **[I]**. The broker passes them to the helper unparsed.

**Into RTP.**
- The helper writes each unit to a `webrtc.TrackLocalStaticSample` with the H.264 MIME type: `WriteSample(media.Sample{Data, Duration})`. The duration comes from consecutive composite timestamps.
- pion's H.264 payloader splits Annex-B into NAL units and packs them as single NAL units or FU-A fragments, with no re-encoding **[I]**.
- Tailscale's MTU is 1280, and pion's RTP packets stay well under it **[I]**.

**Feedback.**
- **NACK.** pion's NACK responder retransmits from a short buffer.
- **Key frames.** A PLI or FIR from the viewer becomes a forced key frame in the capture patch.
- **Bitrate.** Transport-wide congestion control feedback drives pion's send-side estimator (`pion/interceptor`'s GCC). Its target bitrate goes to the capture encoder. Auto lowers size and rate before quality when the target is low.

**Profile.**
- Constrained Baseline decodes in every browser's WebRTC. Constrained High is widely supported but less certain in Firefox **[I]**.
- The helper answers with the best profile the browser offered that the encoder can produce.
- The level follows 1.7.

### 5.6 Data channels

| Channel | Mode | Carries |
| --- | --- | --- |
| `input` | Reliable, ordered | Today's viewer messages, unchanged. Order matters: #397 relies on a click never passing a scroll |
| `control` | Reliable, ordered | From the viewer: device-pixel size, crop, display rate, preset and advanced values. From the broker: the focused field's rectangle and whether it is a password (4.2, 4.3), the path kind (5.7), and the end of the handoff |
| `still` | Reliable, ordered, its own channel | The PNG still on settle, in chunks of 64 KiB **[I: under browsers' usual 256 KiB `max-message-size`]**. SCTP streams don't block each other, so a 1.6 MB still never delays input |

**Matching stills to video.** Each still names the composite it belongs to. The viewer draws it over the video once `requestVideoFrameCallback` shows that composite, and drops it at the next one.

**Backpressure.** A newer still replaces one that hasn't been sent yet. `bufferedAmount` provides the backpressure.

### 5.7 Direct and DERP paths

**Which path.** For the viewer's node, the helper reads `Status()` (`ipn/ipnstate/ipnstate.go:270-272`) **[S]**:
- `CurAddr` set means a direct path;
- `Relay` names the DERP region;
- `PeerRelay` means a peer relay.

The helper reports the path kind and the region, never addresses, on `control`. Measurements record it.

**Direct.** WireGuard over UDP between the devices. WebRTC behaves as on any UDP path: loss leads to NACK retransmission or a key frame, and congestion control adapts to loss and delay. The added latency is the network round trip plus WireGuard and the helper's userspace network stack **[I]**.

**DERP.** WireGuard packets ride TLS over TCP to a Tailscale relay and back out **[I]**:
- UDP loss becomes TCP retransmission, so loss shows up as delay spikes and head-of-line blocking rather than lost packets.
- The relay hop adds round-trip time.
- DERP is a shared fallback, so throughput can be far below a direct path.
- The delay-based part of congestion control sees the queueing and lowers the bitrate; Auto then trades size and rate.
- Peer relays carry UDP, and behave like a direct path with one more hop.

**Network changes.** The phone's tailnet address stays the same across Wi-Fi and mobile data, so the helper's candidate and the browser's view of it don't change **[I]**. If the connection stays `disconnected` for more than about 2 s, the viewer restarts ICE through the control WebSocket.

**Measurement** (#405). Per run: the path kind, the round-trip time, bitrate, frame rate, glass-to-glass latency and freezes.

### 5.8 Which WebRTC stack

| Option | UDP on the tsnet node | Pre-encoded H.264 | What runs on the host | Cost |
| --- | --- | --- | --- | --- |
| **Go helper: tsnet + pion (recommended)** | Direct: `ListenPacket` into pion's UDP mux **[S]** | `TrackLocalStaticSample` packetizes Annex-B **[I]** | One child process on an inherited pipe; nothing listens on the host | A Go toolchain in Devenv and `buildGoModule` in nix-hosts. Licences: Tailscale BSD-3-Clause, pion MIT, go-webauthn BSD-3-Clause |
| aiortc in the broker, with a tsnet sidecar | No: aioice opens OS sockets. libtailscale's C API offers only connection-style listen and dial (`tailscale.h`) **[S]**, so packets would be relayed through a host socket | Yes: `av.Packet`s skip the encoder (`rtcrtpsender.py:311-323`) **[S]** | A sidecar plus a new host socket for the relay | Two stacks; SRTP at 10–20 Mbit/s in Python **[I]** |
| libdatachannel or GStreamer `webrtcbin` | No: OS sockets; same relay | Yes | As aiortc | A C or C++ dependency, plus the relay |
| webrtc-rs | Its own UDP mux, but there is no tsnet in Rust | Yes | A Go library over FFI anyway | Two runtimes |
| Firefox's own RTCPeerConnection in the headless browser's chrome | No: the host's sockets, which D3 excludes | No: it re-encodes with its own encoder | A tailnet-facing stack inside the browser that holds the profile | Rejected |

**Recommendation:** the Go helper. One process holds the node, TLS, WhoIs, WebAuthn, signaling and media. It shares the tsnet userspace network with pion without any host socket, and it takes the capture patch's H.264 as is. The broker stays Python and keeps the handoff's state and input rules.

**The host Mac.** With the tailnet set up, a viewer on this Mac opens the same link and gets the same WebRTC stream. Its packets go from the Mac's system Tailscale to the helper's node on the same machine, which should find a direct path between them **[I]**. If the Mac's system Tailscale is off or on another tailnet, the node is unreachable from the Mac. The start result then says the view is unavailable there; there is no loopback fallback.

**Local mode.** Without tailnet setup, the broker's loopback view keeps the WebSocket and JPEG, behind a passkey (3.4). It gains no new transport, at most #399's presets.

## 6. Changes to `docs/decisions.md`

The same PR edits the handoff section; the PR description lists each sentence before and after. In short:
- **Entry.** The agent puts the handoff's link in chat, and the user opens it on any of their devices.
- **Ending.** When the view cannot open, the agent says so and why. The handoff waits for the person or its timeout, and the agent never ends it.
- **Serving.** With the tailnet set up, the node alone serves the page while a handoff is open; otherwise the broker serves it on the loopback address. Host checks name the loopback address and the node.
- **Access.** The token sentences go. Every link names the handoff and grants nothing, and the view opens only after a passkey assertion with user verification. Registration runs only through setup or a registered device.
- **A new paragraph for the tailnet:**
  - interactive sign-in with no auth key, and nothing listening on the host;
  - the owner, owner-only state, the tag refusal, the host included like any device, and the expiry warning;
  - the neutral name for Certificate Transparency.
- **The helper.** It runs over an inherited pipe and listens only on the node's address.
- **The stream.** It is encoded from the engine's frames at the person's chosen quality and rate, still scaled to the viewer and never resizing the tab. On the tailnet it travels over WebRTC with host candidates only and no public STUN or TURN. A phone zooms the picture, never the tab.
- **Input.** Touch becomes Mac trackpad and mouse input, and on-screen keyboard text is typed as keys.
- **The alert.** The alert sentence and its reason go.
- **A clarification.** The first-version exclusion of passkeys refers to a site's own passkeys in the handed tab, not the viewer's.

## Implementation issues

Opened from this report as sub-issues of #390.

| Issue | Scope | Depends on |
| --- | --- | --- |
| #398 | Mobile input in the viewer and broker: touch, keyboard, zoom and pan, Fit | — |
| #399 | Quality presets and stream sizing to the viewer, on the current transport | — |
| #400 | H.264 with VideoToolbox in the capture patch, and the lossless still | #388 |
| #401 | The tsnet helper: sign-in, node lifecycle, identity checks | — |
| #402 | Passkey registration and assertion, and `live-web setup`, in both modes | #401 for tailnet mode |
| #403 | WebRTC over the tsnet node | #400, #401, #402 |
| #404 | nix-hosts packaging, specified here | #401 |
| #406 | Handoff entry through the chat link: a start result with the link or the unavailable reason, a wait command, and removing the alert and the token-only page | #402 |
| #405 | Phone measurements over direct and DERP paths, and the desktop-trackpad pan test for D8 (c) | #398; #402 and #403 for the phone runs |

## Reproduction

The scratch scripts were under `.work/390/` and were not tracked.
- `codec.py` with `fixtures/codec.html` ran the encoder measurements through `tests.firefox_build_support.run_browser`.
- `scroll_probe.py` ran the live scroll probe. It was a `HandoffLiveHarness` case, run with `LIVE_WEB_ENGINE` set to `firefox-patched` or `camoufox`. It recorded:
  - the wheel messages received;
  - the time each `forward_input` took;
  - the page's trusted wheel events and its scroll position every 20 ms.
