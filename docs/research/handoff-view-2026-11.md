# Handoff view: quality and rate, scrolling, tailnet access and mobile

Date: 2026-11-09. Evidence and recommendations, not requirements. The user decides the open choices in [Decisions for the user](#decisions-for-the-user).

Issue: [#390](https://github.com/grisetio/live-web/issues/390). Builds on #298, #354 (patch 0006, `docs/research/headless-capture-2026-11.md`), #372 and #388. Capture across the GPU process belongs to #388; what this design needs from it is in [#388's coordination comment](https://github.com/grisetio/live-web/issues/388#issuecomment-6728677302).

Figures are marked **[M]** when measured here, **[S]** when read from source, and **[I]** when inferred.

## Conditions

| Item | Value |
| --- | --- |
| Host | The shared Mac. Every browser ran headless on loopback, through `.work/live-locked`, with no inherited `LIVE_WEB_*` variable |
| Patched build | Frozen 159.0 add-on-devel build with 0001–0006, BuildID 20261102114232, read-only |
| Mozilla build | Signed 159.0, read-only. Used for the encoder runs, because the patches don't touch media |
| Camoufox | 158.0.1-beta.41 from the Nix store, read-only |
| Firefox source | The shared 159.0 tree with patches 0001–0006 (0006 is `46db4b54d6`), plus one later Web Serial commit that touches none of the files cited here |
| The installed broker | Read only from its Nix store path. It runs Camoufox, the default engine, because no `LIVE_WEB_BROKER_ENGINE` is set, from a tree older than #374 |
| Not measured | Any phone, any tailnet path, and any viewer other than a headless Firefox on loopback |

## Summary

1. **Quality.** The stream loses quality in three places:
   - the frame limit is Camoufox's 1920×1080 in CSS pixels, so at DPR 2 frames are half the composited resolution;
   - frames are JPEG at q70;
   - the rate is fixed at 30 fps.

   Full resolution at full rate as JPEG needs about 0.5–1 Gbit/s and a CPU core or two. That is possible on loopback and not on a phone. The recommendation is H.264, encoded by VideoToolbox where the frame is captured and decoded with WebCodecs in the viewer. When the page settles, a lossless still of the changed region follows. Frames are sized to what the viewer shows. Quality and rate are presets in the viewer.
2. **Scrolling.** Scrolling works but lags on Camoufox, the engine the installed broker runs:
   - each forwarded wheel event costs about 60 ms there;
   - the broker forwards wheel events one at a time;
   - a 120 Hz trackpad flick of 0.75 s finished scrolling 4.4 s after the fingers stopped.

   On the Firefox engine each event costs 1–2 ms and the page follows within a frame. The viewer forwards no touch input at all, so touch scrolling does nothing. The fix is to merge queued wheel events in the broker. Optionally, Firefox can also receive trackpad and touch scrolling as a native trackpad pan.
3. **Tailnet.**
   - **Exposure.** Tailscale Serve on HTTPS, in front of a Unix socket that the broker accepts only from tailscaled (uid 0).
   - **Access.** The identity Serve passes in, owner-only. The broker refuses the server node and tagged nodes.
   - **The link.** The chat link names the handoff but grants nothing. The first allowed device that claims it with a button press holds it.
   - **Passkey (open choice).** A per-device passkey with user verification would also close the remaining case: an agent on another of the user's own devices.
4. **Mobile.** Keep the desktop viewport. The phone pans and zooms the picture, and a site sees nothing new. The two resize options are page-visible. A phone-sized window is narrower than any macOS Firefox window can be. Touch maps to mouse and trackpad input. Text entry handles `beforeinput`, which Android keyboards depend on.
5. **Decisions.** Four sentences in the handoff section change. The proposed wording is in [section 5](#5-decisions-to-change).

## 1. Quality and rate

### 1.1 Where quality goes today

- **Resolution.** `stream_start` passes `device_identity.SCREEN_WIDTH × SCREEN_HEIGHT`, Camoufox's 1920×1080, as the frame limit in CSS pixels (`firefox_handoff.py:156-157`). `frameScale` caps the scale at 1 against the box's CSS size (`stream_parent.js:29-30`, `196`). Patch 0006 then scales the device-pixel region down to that size. At DPR 2 a 1512×982 window therefore streams at about 1512 wide, half its composited 3024 **[S]**. Camoufox's screencast has the same limit (`camoufox_driver.py:4429-4432`).
- **Codec.** JPEG at `STREAM_FRAME_QUALITY` 70 (`camoufox_driver.py:204`), on both engines.
- **Rate.** `STREAM_FRAMES_PER_SECOND` is 30 (`firefox_handoff.py:42`), whatever the page and the viewer can do.
- **Viewer.** `handoff_viewer.js` decodes every frame with `createImageBitmap` and draws it on a canvas whose backing size is the frame size, which the browser then scales with CSS (`handoff_viewer.js:39-55`, `handoff_viewer.css`). Text on a Retina viewer is therefore upscaled from half resolution.

### 1.2 What capture can deliver

Patch 0006 already has what the design needs:
- one frame per composite while frames are wanted;
- a dirty region;
- a requested output size;
- encoding on a background task queue.

#388 is moving the compositor into the GPU process, and with it the capture. Its delegate is measuring capture at 120 Hz and DPR 2 with JPEG at q70, q90 and q100 and scale 0.5 and 1.0 (`.work/388/rate.py`). Those figures are not repeated here. The coordination comment asks #388 for six things:
- the output size as a per-session parameter up to the composited size;
- one frame per composite up to the identity's refresh rate;
- a crop rectangle;
- encoded bytes across the process boundary;
- an encoder seam;
- a composite timestamp on each frame.

A raw 3024×1964 BGRA frame is 23.7 MB, so 120 Hz would be 2.8 GB/s of IPC **[I]**.

### 1.3 Encoders measured

Mozilla's signed 159.0 ran headless on loopback, one run under the lock (`.work/390/fixtures/codec.html`). The page drew a synthetic sign-in-like page into an `OffscreenCanvas`: text at 13 and 22 px times the scale, gradients, noise blocks and a moving block. Each still is the median of 6. Each video case ran 3 s with frames paced at the target rate. A frame was dropped when the encoder queue held more than 2. CPU is the browser's process tree minus a draw-only baseline at the same size and rate, from `benchmark.efficiency.usage.MacUsageReader`. It is noisy, and it counts only the frames that were actually encoded.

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
- **H.264 is VideoToolbox in hardware.** Both hardware hints gave the same figures. With realtime latency, `AppleVTEncoder` requires the hardware encoder with low-latency rate control (`dom/media/platforms/apple/AppleVTEncoder.cpp:35-50`) **[S]**. The 52 ms at 3024×1964 then comes mostly from what happens before VideoToolbox, not from the encoder itself **[I]**: the canvas readback into a `VideoFrame`, the copy into a `CVPixelBuffer` (`AppleVTEncoder.cpp:1255-1294`), and the hop to the encoder process. An encoder inside the capture patch can hand VideoToolbox the captured surface and skip those copies. That has to be measured before it is relied on.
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

Bandwidth and CPU per option:
- **JPEG frames.** Fine on loopback, apart from CPU. JPEG at full size and 120 Hz would take about 16 ms × 120, nearly two cores, before capture **[I]**.
- **Over the tailnet.** Traffic is TCP inside WireGuard: direct on a LAN, or through a DERP relay when no direct path exists. No tailnet path was measured. Only the video rows are plausible on a phone on Wi-Fi or cellular **[I]**.

### 1.5 Transport

| Option | Latency added | Quality under loss | Cost to build | Notes |
| --- | --- | --- | --- | --- |
| **Binary frames on the existing WebSocket** (today) | None beyond TCP | TCP stalls on loss. Frames queue unless the sender drops them, which it does today with one frame in flight (`stream_parent.js:6`) | Smallest. Same channel, Origin check and lifetime | JPEG frames decode with `createImageBitmap`. Video chunks need `VideoDecoder` in the viewer, which needs a secure context: loopback qualifies, a tailnet IP over HTTP doesn't, a MagicDNS HTTPS name does |
| **WebRTC** | A jitter buffer of tens of ms **[I]** | Best: congestion control and loss recovery are built in | Largest: signalling over the WebSocket, ICE on the tailnet interface, and a peer connection in the headless browser's chrome | A page cannot see a chrome-side peer connection **[I]**, but ICE gathering touches the network. Use it only if a measured tailnet path needs it |
| **MSE / fragmented MP4** | Hundreds of ms of buffering **[I]** | As TCP | Medium | Ruled out for interaction |

### 1.6 Lossless and near-lossless

Remote-desktop systems send video while the picture moves, then a sharp still once it settles. Text then ends crisp without paying for a lossless stream. For the handoff:
- **While moving:** H.264 at the viewer's size.
- **Once still:** about 200 ms after the last composite, send a PNG of the dirty region that patch 0006 tracks, at full resolution. The viewer draws it over the video.

PNG at 3024×1964 costs 40 ms and 1.6 MB, once per settle **[M]**. That is cheap at the rate a person reads a code or a puzzle.

A "lossless" preset sends only PNG stills, for the person who wants exact pixels and accepts a lower rate.

### 1.7 Setting quality and rate

**Viewer presets** in a small menu, remembered on the viewer device:
- *Auto:* the viewer's size and refresh rate, video plus a sharp still.
- *Sharp:* full resolution, video plus a sharp still.
- *Smooth:* the viewer's size, up to 120 Hz.
- *Lossless:* PNG stills only.
- *Low data:* half size, 30 fps.

**What the viewer reports.** It reports its device-pixel size, zoom crop and display rate. It measures its display rate from `requestAnimationFrame`. A desktop viewer cannot read it otherwise.

**What the broker does with them:**
- It clamps the rate to the page's own composite rate, which is the identity's refresh rate (`MOZ_HEADLESS_REFRESH_RATE`), and the size to the composited size.
- It lowers the bitrate when the socket's send queue grows, and asks for a key frame after a drop.

### Recommendation for section 1

The work splits by engine:
- **Firefox, interim (driver only).**
  - Take the size limit from the machine identity's device screen, not Camoufox's constants.
  - Size frames to the viewer.
  - Make quality and rate settings, with rates up to 120.
  - Draw frames on a canvas sized in device pixels.
- **Firefox, target (with #388).**
  - Patch 0006, or its GPU-process successor, encodes H.264 with VideoToolbox, plus a lossless still of the dirty region once the page settles.
  - The bytes travel on the existing WebSocket.
  - The viewer decodes them with WebCodecs `VideoDecoder`.
- **Camoufox.** It keeps JPEG from Juggler's screencast. It is not patched (`docs/decisions.md`, choosing the means).

## 2. Scrolling from the view

### 2.1 Root cause

**On Camoufox, the engine the installed broker runs, each forwarded wheel event costs about 60 ms, and the events are forwarded one at a time.** A trackpad or Magic Mouse sends 60–120 wheel events a second. The broker clears about 16 a second, so the scroll lags the fingers by roughly seven times the gesture's length. Every click and key behind it waits too. On loopback, a 0.75 s flick finished scrolling 4.4 s after the fingers stopped. Each step is right; the lag is what makes it feel broken. A mouse wheel turned a few notches at a time keeps up, which matches the report covering trackpad scrolling in particular.

**On the Firefox engine, scrolling from the view works.** Each event is forwarded in 1–2 ms, and the page follows the input within a frame.

Measured with the probe in [Reproduction](#reproduction) **[M]**:
- a scripted viewer on the handoff WebSocket, at the pace shown;
- then a headless Firefox viewer page sending five 40 px wheel ticks;
- loopback, no global input.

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
- **Focus.** Wheel events need no focus. The viewer focuses its key field only on a mouse press.
- **The engine's wheel path.** It scrolled the document, as #336 and #359 left it.

Where Camoufox's 60 ms goes **[S]**:
- **Move and wheel.** Each `WheelTurn` becomes `page.mouse.move` followed by `page.mouse.wheel` (`camoufox_driver.py:4452-4453`, the same in the installed build).
- **Playwright.** Its Firefox `wheel` first waits for an animation frame in the page's utility world, then sends `Page.dispatchWheelEvent`.
- **Juggler.** Juggler handles that command (`juggler/protocol/PageHandler.js:702-763` in the Camoufox omni.ja):
  - it runs it inside `activateAndRun`, which focuses the window and selects the tab;
  - it calls `scrollRectIntoViewIfNeeded`;
  - it asks APZ to flush repaints, and waits up to 5 s for `apz-repaints-flushed`;
  - only then does it call `windowUtils.sendWheelEvent`.
- **Under the stream.** With a screencast running, those waits add up to three or four frames per event.

The broker serializes those calls:
- **The installed broker.** It awaits each forward before it reads the next message, so wheel events pile up in the socket (installed `handoff.py`, `_view.forward_input`).
- **This tree.** It queues up to 256 messages and merges only pointer moves (`handoff.py:569-590`). A wheel event is never merged, and it stops the merging of moves around it.

Two smaller defects in the viewer:
- **Line-mode deltas.** It reads `deltaMode` before the deltas (`handoff_viewer.js:167-175`). In a Firefox viewer, that turns off Firefox's conversion of mouse-wheel lines to pixels (`dom.event.wheel-deltaMode-lines.disabled`, `dom/events/WheelEvent.cpp:97-110`) **[S]**. A notch then arrives as 3 lines, which the viewer turns into 48 px rather than Firefox's own line height. The fix is to read the deltas first.
- **Touch.** The viewer forwards no touch input at all. `pointermove` ignores touch (`handoff_viewer.js:117-120`), and a phone sends no `wheel` for a swipe. Touch scrolling therefore does nothing.

### 2.2 Design

1. **Merge wheel events in the broker,** for both engines. While a forward is in flight, consecutive queued `wheel` messages for the same point become one `WheelTurn` with their deltas summed. A press, key or text message keeps its order, so merging never moves a scroll past a click. Each forward then carries everything that arrived during the last one:
   - On Camoufox the backlog disappears. Scrolling advances in steps of about 60 ms, and the total stays exact.
   - On Firefox, where forwards take 1–2 ms, nothing changes.
   - This is the fix to make first.
2. **Trackpad and touch as a trackpad pan,** on Firefox.
   - **What a pan is.** HeadlessWidget implements `SynthesizeNativeTouchpadPan` (`widget/headless/HeadlessWidget.cpp:730-763`), reachable as `nsIDOMWindowUtils.sendNativeTouchpadPan`. It sends begin, update and end phases into APZ as a `PanGestureInput`: the input a Mac trackpad gives Firefox.
   - **Touch.** The viewer knows a touch swipe is a pan. It sends begin, the moves, then momentum it computes itself, then end. HeadlessWidget's own momentum exists only behind the test pref `apz.test.headless.simulate_momentum` (`HeadlessWidget.cpp:763`), so live-web should not use it.
   - **Desktop trackpads.** A DOM `wheel` event carries no phase. The viewer can only guess that a run of small fractional pixel deltas with no gap over about 100 ms is one gesture. The broker would then wrap it in begin and end.
   - **Horizontal pans.** Firefox on macOS may turn them into back and forward swipes. A pan must not navigate the tab, so this needs a test before shipping.
   - **Camoufox** keeps wheel ticks.
3. **A mouse wheel stays a wheel,** at the pixel delta the viewer's own browser computed (the line-mode fix above).

The pan path is worth its cost only if the user wants trackpad gestures to arrive as gestures. Merged wheel ticks already scroll correctly on both engines. Decision D8.

## 3. Tailnet access from a link in chat

### 3.1 Exposure options

| | **Tailscale Serve → Unix socket** (recommended) | Broker binds the tailnet address | tsnet node |
| --- | --- | --- | --- |
| TLS | tailscaled terminates it with the MagicDNS certificate and renews it. The broker never holds a key | The broker needs the certificate and key (`tailscale cert`, operator or root), in memory or on disk | Its own certificate, inside the sidecar |
| Who can connect to the broker | Only a process that can open the socket. The broker accepts a connection only when `LOCAL_PEERCRED` says uid 0, tailscaled (root on this Mac: `/var/run/tailscaled.socket` is `root:daemon`) **[M]**. A same-user agent cannot pass this | Anything that can route to the tailnet address. A connection from this Mac arrives from its own tailnet address, which whois identifies as the server node | Only tailnet peers. There is no local listener at all |
| Identity | Serve sends `Tailscale-User-Login` and `Tailscale-User-Name` and strips those headers from clients. It sends no user for tagged nodes. The source address arrives in `X-Forwarded-For`, trustworthy here because only tailscaled can connect | `tailscale whois --json <ip:port>` on the peer address | tsnet's own whois, in process |
| Server-node check | Last `X-Forwarded-For` entry against this node's addresses | Peer address against this node's addresses | Peer is the Mac's node |
| New parts | A Serve entry, which is persistent tailscaled config. Serve supports `unix:` targets on macOS (`tailscale serve --help`, 1.104.2) **[M]** | An extra listener on a non-loopback interface, tracking address changes, TLS in the broker | A Go sidecar, an auth key (a secret), a new tailnet device, its own name |
| Fit with `docs/decisions.md` | "No browser driver listens on a loopback port" still holds; the Unix socket is owner-only | Adds a network listener | Adds a secret |

App capabilities are an optional extra with Serve. `--accept-app-caps` makes Serve forward a capability that the tailnet policy grants, such as `grisetio.github.io/live-web/handoff`. The user can then allow-list viewer devices in the tailnet policy, where the agent has no access by its normal tools.

### 3.2 HTTPS, Host and Origin

The view needs HTTPS:
- WebCodecs and other secure-context features need a secure context. A tailnet IP over plain HTTP is not one.
- The MagicDNS name only works with Tailscale's certificate.

Turning on HTTPS certificates is a tailnet-wide setting. Its certificates are public, so the machine name and tailnet name appear in Certificate Transparency logs **[S: Tailscale's HTTPS documentation]**. That is a privacy choice for the user (decision D6).

The broker's checks on the tailnet path:
- **Host.** It must equal the configured `<machine>.<tailnet>.ts.net[:port]`, otherwise 421. This keeps the loopback rule against rebound names.
- **Origin on the WebSocket.** It must equal `https://<that name>[:port]`, otherwise 403.
- **Headers.** Content-Security-Policy `connect-src` names `wss://` for that host. The other headers stay as they are (`handoff.py:629-646`).
- **Cookies.** The claim cookie is `Secure`, `HttpOnly` and `SameSite=Strict`, and its path is the handoff's path.

### 3.3 Identity

The rules are owner-only:
- The installation is configured with the owner's Tailscale login. That is nix-hosts work.
- A request passes only when all of these hold:
  - Serve sent a user;
  - the user matches the owner;
  - the source node is not this Mac;
  - the source node is not tagged, which Serve signals by sending no user.

These checks refuse four groups:
- other users of a shared tailnet;
- users of other tailnets who reach a node shared in to them, because their login differs;
- servers and other tagged devices;
- every process on this Mac.

### 3.4 The link in chat

The agent's result gains a link of the form `https://<machine>.<tailnet>.ts.net:<port>/live-web/h/<id>/`. The `<id>` is a fresh random name for the handoff, separate from the loopback token. It grants nothing by itself. The credential is the viewer device's tailnet identity, which tailscaled holds on that device, with WireGuard keys. Neither the model nor this Mac has it.

**Tier A, recommended:**
1. **Opening the link.** The device shows the site, the reason and an *Open the tab* button. Nothing streams yet.
2. **Claiming.** Pressing the button claims the handoff for that node:
   - the broker sets a random claim cookie;
   - it binds the handoff to the node and the cookie;
   - it starts the stream.
3. **Reconnects.** They need the same node and cookie.
4. **Other devices.** Another device gets "open on another device". It can take the handoff over only when the bound device presses *Release* or the session ends.
5. **Lifetime.** The link dies with the handoff (Done, Cancel, timeout or the tab closing). An unclaimed link also expires at the handoff's timeout.
6. **One viewer.** At most one viewer is connected, loopback and tailnet together.
7. **The alert.** The macOS alert on the Mac says the view was opened on another device and names it. The agent's result says only that the person opened it.
8. **The browser.** live-web's own browser refuses to navigate to the installation's tailnet name. Serve would refuse it anyway, because that browser runs on the server node.

**Tier B, an extra choice:** a passkey per viewer device.
- **When.** After the claim, the viewer asks for a WebAuthn assertion with `userVerification: "required"`, such as Face ID, Touch ID or the device PIN. The relying party ID is the MagicDNS name.
- **Enrolment.** A device enrols once, from the loopback handoff page on this Mac. It shows a one-time QR code that the phone scans. The QR code passes through neither the agent nor the chat.
- **What it closes.** An agent can run on another of the user's own untagged devices, for example a T3 Code server on a laptop. Such an agent passes every Tier A check, and it could claim the link with a WebSocket client of its own. Tier B stops it, because it cannot produce a verified passkey assertion without the person.
- **Synced passkeys.** A passkey that syncs to this Mac still needs the person's verification there.

| Ask from #390 | Tier A | Tier B |
| --- | --- | --- |
| The model never holds a usable credential | Yes: the link names, the identity grants | Yes |
| The agent's own machine cannot open the view | Yes: the server node is refused at Serve's identity | Yes |
| One-time redemption by a different device | Yes: claim binds node and cookie | Yes |
| A confirmation from the user's device | A deliberate button press | Biometric or PIN |
| Expiry | With the handoff | With the handoff |
| One viewer at a time | Yes | Yes |
| An agent on another of the user's devices | Not stopped | Stopped |

### 3.5 Threat model

| Threat | What it can do | What stops it |
| --- | --- | --- |
| Other users on the tailnet, shared nodes, tagged devices | Reach the port if the tailnet policy allows | Owner check, tagged refusal, and optionally an app-capability allow-list |
| A manipulated agent that follows its own link with curl, `live-web open` or a subagent here | Fetch the URL from the server node | Server-node refusal; the browser refuses the name; no credential in the link |
| An agent on another of the user's own devices | Pass Tier A and claim first | Tier B. Under Tier A, the alert names the claiming device and the person can cancel |
| A leaked link (chat transcripts kept by providers, screenshots, clipboard) | Nothing outside the tailnet, nothing for other identities, nothing after the handoff | The identity checks and the lifetime |
| A website the person visits on the phone | Cross-site WebSocket or CSRF attempts | Origin and Host checks, `SameSite=Strict`, no CORS |
| DNS rebinding | Point a name at the tailnet address | Host check and the certificate |
| The network | — | WireGuard, then TLS. Funnel must stay off for this port |
| A fully compromised agent with a shell as the user on this Mac | Read the profile, cookies and tailscaled's operator rights directly | Out of scope, as for sessions (`docs/decisions.md`, Sessions). The design adds nothing it lacks, and the server stores no secret it could replay from elsewhere. Tier B stores only public keys |

The live-web browser itself may hold the user's Tailscale admin session, as it holds other accounts. An agent could then change the tailnet policy through the admin console. This is not specific to the handoff. The app-capability allow-list is only as strong as that console.

### 3.6 Packaging, for nix-hosts

This is a specification only. Nothing was configured.
- **Socket.** The broker gets the path of an owner-only Unix socket in its runtime directory, for example `$LIVE_WEB_RUNTIME_DIR/handoff.sock`, plus three settings:
  - the public base URL, `https://<machine>.<tailnet>.ts.net:<port>/live-web/`;
  - the owner's Tailscale login;
  - an optional app-capability name.
- **Serve.** Run as root at activation: `tailscale serve --bg --https=<port> --set-path=/live-web unix:<socket>`. Add `--accept-app-caps=<cap>` if the allow-list is chosen. It is never `funnel`.
- **Tailnet admin.** HTTPS certificates on. Optionally a policy grant of the capability to the viewer devices.
- **Broker behaviour.** The broker keeps the socket open, and answers 404 when no handoff is open. Serve returns 502 while the broker is down.

## 4. Mobile

### 4.1 Touch to native input

Phone touch maps to mouse and trackpad input, which is what a Mac with a trackpad produces:
- **Tap: a left click.** The broker glides the pointer from where it last was to the tap point with the agent's own path (`Plan.glide`), then presses and releases. A raw jump to each tap would be a cursor that teleports, which a person's mouse never does. The glide adds about 100–300 ms per tap **[I]**.
- **One-finger drag: a scroll,** as a trackpad pan ([section 2](#2-scrolling-from-the-view)). When the finger lifts, the viewer continues with iOS-like momentum and forwards that as further pan updates.
- **Long press, then drag: a mouse drag**, for sliders and the puzzles handed to the user. It sends down, every coalesced point (#372), then up.
- **Double tap: a double click.** Viewer zoom therefore uses pinch only, plus a *Fit* button.
- **Two-finger pinch or pan: viewer zoom and pan only.** The page sees nothing.
- **A right click:** a toolbar toggle that makes the next tap a right click.

Two implementation points:
- The canvas needs `touch-action: none`, so the phone's browser doesn't scroll or zoom the viewer page itself.
- Coordinates go through the zoom transform.

### 4.2 On-screen keyboard and text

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
- After a tap, the broker can also say whether the tab's focused element takes text. It reads that from the content process through the Experiment's actor, which is invisible to the page. The viewer then focuses the field at once.

**The hidden field.**
- It uses `autocorrect="off"` and `autocapitalize="off"`.
- Its font is at least 16 px, so iOS doesn't zoom the viewer.
- When the tab's focused field is a password, the hidden field becomes `type="password"`, so the phone's keyboard does not learn the typed secret.

### 4.3 Zoom and pan of the picture

The viewer keeps a transform (scale and offset) on the canvas:
- Pinch changes it; two fingers pan it.
- It reports the visible crop and its device-pixel size, so the broker can send only that region (section 1.7).

At the full DPR 2 resolution, a 390-pt-wide phone at DPR 3 shows the page crisply up to about 2.6× zoom **[I]**:
- The whole page is 1512 CSS px wide.
- At 2× zoom, 756 CSS px fill 1170 device px, which is 1.55 device px per CSS px against the frame's 2.

### 4.4 What a site can observe for each viewport option

| What the page can read | (a) Desktop viewport, the phone zooms the picture | (b) A narrower desktop window | (c) Phone dimensions, e.g. 390×844 |
| --- | --- | --- | --- |
| `resize`, `visualViewport` resize, `ResizeObserver` on the root, `matchMedia` change | None | At the start and at the end of every handoff | At the start and at the end of every handoff |
| `innerWidth`, `outerWidth` | Unchanged | Smaller. A left or right tile of the 1512-pt screen is 756 wide | 390 |
| `screenX`, `screenY` | Unchanged | Change for a tile | Change |
| `screen.*`, `devicePixelRatio` | Unchanged | Unchanged | Unchanged |
| Possible for a real macOS Firefox window | Yes | Yes. The main window's minimum is 500 CSS px wide and 120 high (`browser/themes/shared/browser-shared.css:46`, `78-82`) **[S]** | No. 390 is below that minimum. Only a popup window, or Responsive Design Mode with `outerWidth` still the window's, gets there |
| Media queries and responsive layouts | Unchanged | Width breakpoints such as 768 can cross, so the layout can change mid-step | Mobile layouts, while `pointer: fine`, `hover: hover`, `maxTouchPoints` 0 and a macOS user agent still say desktop |
| Consistency with the identity (#260) | Consistent | The same device. The window state changes as when a person tiles a window | Inconsistent: a desktop that is narrower than its browser allows |
| A resize in the middle of a sign-in | None | One at the human step and one back at its end. It repeats on every handoff, so it is a pattern tied to handoffs that a site's scripts can learn | The same, and stronger |
| Readability on the phone | Needs zoom. Crisp with full-resolution frames | Better | Best |

None of this was measured against a live site. The rows give what Firefox exposes and what the identity fixes. Whether a given site scores a resize is unknown, and `docs/decisions.md` says such risks are measured per site rather than assumed.

Browser zoom (Cmd+) is a variant of (b). It also changes `devicePixelRatio`, which the identity fixes. It is also stored per site in the profile.

**Recommendation:** (a), only. The decision that the stream "never resizes the tab" stays.

## 5. Decisions to change

The proposed wording below is for the user to approve. Unchanged sentences are not repeated.

1. **"The handoff page is served by the broker on the loopback address only, while a handoff is open."**

   > The handoff page is served by the broker while a handoff is open: on the loopback address, and, where the installation enables it, on the user's tailnet through Tailscale Serve. Serve reaches the broker only through an owner-only Unix socket, and the broker accepts that socket only from tailscaled.

2. **"The token reaches only the alert and the user; it never appears in the agent's output, the journal, logs, or process arguments."** Keep it, and add:

   > The agent's result may carry a tailnet link that names the handoff but grants nothing. The broker opens the view only to the owner's tailnet identity, from a device that is neither this computer nor a tagged node. The first such device that claims it with a deliberate press holds it until the handoff ends. [Tier B: …and only after the person verifies a passkey enrolled on that device.] The link dies with the handoff.

3. **"The server refuses any Host other than its own loopback address and port, so a rebound DNS name cannot reach it, and refuses a stream connection from any other Origin, so another site the user visits cannot hijack it."**

   > The server refuses any Host other than its own loopback address and port, or the installation's tailnet name, so a rebound DNS name cannot reach it. It refuses a stream connection from any other Origin, so another site the user visits cannot hijack it.

   "One viewer is connected at a time" then covers both paths.

4. **"The stream is the engine's own screencast of that tab, runs only while a viewer is connected, is scaled to the viewer and never resizes the tab, and is never recorded or written to disk."**

   > The stream is encoded from the engine's own composited frames of that tab, at the resolution the viewer shows and the rate the person chooses, up to the page's own refresh rate. It runs only while a viewer is connected, never resizes the tab, and is never recorded or written to disk. A phone pans and zooms the picture instead.

5. **"Forwarded input takes the same trusted mouse and keyboard path the agent's actions use, and pasting types the text, so the page sees nothing a person at the keyboard would not produce."** Keep it, and add:

   > Touch becomes the input of a Mac with a trackpad. A tap is a click after the pointer glides there, a swipe scrolls as a trackpad does, a long press drags, and pinching zooms only the picture. Text from an on-screen keyboard is typed as keys.

6. **"…the token-gated handoff page is the only loopback listener."** Keep it. It still holds, because the tailnet path is a Unix socket.

## Decisions for the user

| | Choice | Recommendation |
| --- | --- | --- |
| D1 | Codec and transport | H.264 by VideoToolbox in the capture patch, with a lossless still on settle, on the existing WebSocket. Interim: JPEG at the viewer's size with quality and rate settings. WebRTC only if a measured tailnet path needs it |
| D2 | Presets and default | Auto by default. Presets Sharp, Smooth, Lossless and Low data, remembered per viewer device |
| D3 | Tailnet exposure | Serve to a Unix socket accepted only from uid 0 |
| D4 | Access factor | Tier A, or Tier A plus a passkey (Tier B). Tier B if agents run on other devices of the user's |
| D5 | Viewport on a phone | (a): keep the desktop viewport |
| D6 | HTTPS certificates | Accept that the machine and tailnet names appear in Certificate Transparency logs, or keep the view loopback-only |
| D7 | Touch gestures | As in 4.1: drag scrolls, long press drags, pinch zooms the picture |
| D8 | Scrolling | Merge queued wheel events now, on both engines. Add the trackpad pan for touch on Firefox. For desktop trackpads, add it only if the user wants gestures to arrive as gestures |

## Reproduction

The scratch scripts are under `.work/390/`, which is not tracked.
- `codec.py` with `fixtures/codec.html` runs the encoder measurements through `tests.firefox_build_support.run_browser`.
- `scroll_probe.py` runs the live scroll probe. It is a `HandoffLiveHarness` case, run with `LIVE_WEB_ENGINE` set to `firefox-patched` or `camoufox`. It records the wheel messages received, the time each `forward_input` takes, and the page's trusted wheel events and scroll position every 20 ms.
