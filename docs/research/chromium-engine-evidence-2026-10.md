# E11: Chromium engine evidence, measured like the Firefox side

Date: 2026-10-30 to 2026-10-31. Evidence, not requirements.

The engine decision is "a real browser release plus the smallest patch set we own". Until now only Firefox had been measured. This report gives the Chromium side of the same evidence:
- how to drive it so input is trusted and goes through the real pipeline, and what a page can observe;
- where each Firefox gap lives in Chromium, and at which layer;
- how often those seams changed over the last 12 milestones;
- the same loopback measurements, side by side with the Firefox numbers.

Fork upkeep (ungoogled-chromium, Brave, Helium, Thorium, fingerprint-chromium) is E10's subject and is not repeated here.

Labels used throughout:
- **Measured**: run on this Mac in this experiment.
- **Source**: read in Chromium at tag `156.0.8078.80` (`fb096c0011f9`) or `main` at `f3d500c03316`, cited as `path:line` under `https://chromium.googlesource.com/chromium/src/+/refs/tags/156.0.8078.80/`.
- **Claimed**: a third party's statement, with its date.
- **Inference**: reasoning not yet measured.

| Component | Identifier |
| --- | --- |
| Chromium | Chrome for Testing 156.0.8078.80 mac-arm64 (`SCMRevision` `fb096c0011f9…-refs/branch-heads/8078@{#1705}`), the current CfT Stable. `chrome-headless-shell` of the same version for contrast. |
| Verification | The two zips' MD5 and CRC32C matched the `x-goog-hash` headers that `storage.googleapis.com` served over HTTPS (`chrome-mac-arm64.zip` md5 `O4kTNDLhGGYKefWdMUHMCQ==`, `chrome-headless-shell-mac-arm64.zip` md5 `CoXYkEUVQe/FQAUIeHtb8Q==`). CfT publishes no separate checksum file, and the app is **ad-hoc signed** (`codesign`: `Signature=adhoc`, no Team ID). Transport integrity was therefore verified, but publisher authenticity was not. Branded Chrome is Developer ID signed and would verify. |
| Driver | `benchmark/chromium/` (this PR): a stdlib CDP client over `--remote-debugging-pipe`. It never sends `Runtime.enable` or `Console.enable`. |
| Host | macOS 26.5, Apple M4 Pro, 12 cores, 24 GiB. The main display is the built-in panel: 1512×982 points, 1512×950 visible, scale 2, `maximumFramesPerSecond` 120. These were read from `NSScreen`, not from the user's capture. |
| Pages | Loopback only: E4's page set (`benchmark/efficiency/pages.py`) and a probe page (`benchmark/chromium/probe.html`). |

## Measured on this Mac, side by side with Firefox

Each run's load and display state are recorded below. The display state matters: both engines slow their frames and acknowledgements while the Mac's display sleeps. The Firefox numbers are not re-measured here. They come from E6 (PR #267: official Firefox 159 and the patched build with identity, 2026-10-30) and from E9 (the ML-off build: 1562 MiB, 13.1 tabs/GiB, 1266 ms fresh cold start).

| Series | When (UTC) | Display | Load average (1 min) |
| --- | --- | --- | --- |
| Fidelity, first pass | 2026-10-30 14:20–14:22 | on | 3.8–7.3 (other agents running) |
| Fidelity, second pass | 2026-10-31 00:45–00:49 | asleep | 1.4–10.6 |
| Fidelity, third pass (quiet gate passed) | 2026-10-31 01:28–01:32 | asleep (HID idle 12–15 min) | 1.3–1.9 |
| Efficiency, stock, 3 rounds | 2026-10-31 00:49–01:00 | asleep for round 1, on from 00:54:11 | 2.0–7.2 |
| Efficiency, identity, 3 rounds | 2026-10-31 01:00–01:10 | on | 2.3–3.2 |

"Quiet" means that E13's measurement had finished, that no E13 or compiler process was running, and that the 1-minute load average was at or below 3 at three checks a minute apart. A display-on pass under that gate was attempted, but the display went to sleep before the gate opened. The agent did not wake the display.

"Identity" for Chromium means `--screen-info={0,0 3024x1964 devicePixelRatio=2 colorDepth=30 isInternal=1 workAreaTop=64}`, `--window-size=1440,900`, `--force-color-profile=display-p3-d65`, `--disable-blink-features=AutomationControlled`, a non-headless `--user-agent`, and `force: 0.5` on presses. For Firefox it means E6's patched build presenting the Mac at DPR 2.

### Efficiency (E4's page set and definitions)

Values are medians of 3 rounds, with the range in brackets.

| Metric | Chromium 156, stock new headless (DPR 1) | Firefox 159 official (E6, DPR 1) | Chromium 156 with identity (DPR 2) | Firefox 159 patched with identity (E6, DPR 2) |
| --- | ---: | ---: | ---: | ---: |
| Cold start, fresh profile (ms) | **442** (438–560) | 1312 (E9's build: 1266) | **477** (474–523) | 2147 |
| Cold start, reused profile (ms) | **345** (342–417) | 1057 | **381** (365–420) | 1431 |
| Footprint, 1 / 5 / 10 tabs (MiB) | 291 / 525 / 775 | — | 370 / 814 / 1271 | — |
| Footprint at 20 tabs (MiB) | **1439** (1390–1442) | 1535 (E9's build: 1562) | **2072** (2043–2083) | 2365 |
| Tabs/GiB, marginal | 17.0 (17.0–17.8) | 20.7 | 11.6 (11.5–11.8) | 11.3 |
| Tabs/GiB, total | **14.2** (14.2–14.7) | 13.3 (E9's build: 13.1) | **9.9** (9.8–10.0) | 8.7 |
| Processes at 1 / 5 / 10 / 20 tabs | 8 / 12 / 17 / 27 | 12 at 20 | 8 / 12 / 17 / 27 | — |
| Idle CPU at 20 tabs (% of one core) | 3.8 | — | 6.2 | — |

Command medians (ms) are in the next table. Each command was measured with the display on (stock round 3 and all identity rounds) and with the display asleep or waking (stock rounds 1–2).

| Command | Chromium stock, display on / asleep | Chromium identity, display on | Firefox official (E6) |
| --- | ---: | ---: | ---: |
| `open` (navigate to load) | 7 / 12 | 12 | 24 |
| `open_input_ready` | 186 / 230–233 | 191 | 157 |
| `get_attribute` (isolated world) | 0.3 / 0.6 | 0.5 | 2.2 |
| `click` (12 awaited 8 ms moves, a 60 ms hold) | 702 / 1068–1138 | 706 | 189 |
| `type` (a click, then 5 keys) | 723 / 1146–1217 | 743 | 177 |

Reading the efficiency tables:
- **Memory.** Measured: Chromium is 6% smaller than official Firefox at 20 tabs at DPR 1 (1439 vs 1535 MiB) and 12% smaller at DPR 2 (2072 vs 2365 MiB). DPR 2 costs Chromium 633 MiB at 20 tabs, against 830 MiB for Firefox.
- **Cold start.** Measured: Chromium starts about 3 times faster (442 vs 1312 ms fresh).
- **Processes.** Chromium runs one renderer per window (27 processes at 20 tabs, against Firefox's 12). The total footprint already includes that cost.
- **Commands.** Firefox's numbers come from the live-web broker; Chromium's come from this benchmark's CDP client. The command shapes follow E4, but the drivers differ, so these rows compare a driver as well as an engine. The Chromium `click` waits for every move's acknowledgement. Measured: each awaited `Input.dispatchMouseEvent` took about 39 ms with the display on (700 ms less the 156 ms of sleeps, over 14 calls), against 0.3–4 ms when calls are pipelined. Inference: the acknowledgement waits for the renderer's rAF-aligned dispatch. A driver should pipeline moves (driver rule 4).

### Input fidelity (E2's capture columns and E9's separators)

The probe page logged every pointer, mouse, drag and key event, plus rAF times, during 60 Fitts targets: minimum-jerk moves on an 8 ms grid (125 Hz), sent pipelined. It then did a plain drag-and-drop, an intercepted drag-and-drop, and typed into a field.

| Signal | Firefox (E6 and the brief) | Chromium stock, display on | Chromium identity, display on | Chromium, display asleep, quiet (stock / identity) |
| --- | --- | --- | --- | --- |
| rAF interval quartiles at idle (ms) | stock 159: 8.3; follows the host display (8.34 awake, 128–132 asleep) | 16.7 / 16.75 / 50.0 | 16.7 / 33.3 / 50.0 | 16.7 / 50.0 / 66.6 and 16.7 / 49.9 / 66.7 |
| rAF interval quartiles during input (ms) | patched with identity: 8.20 / 8.32 / 8.38 (the capture: 8.18 / 8.32 / 8.44) | 16.7 / 16.8 / 49.9 | 16.7 / 33.3 / 50.0 | 16.7 / 50.0 / 66.7 and 16.7 / 33.4 / 50.0 |
| Moves with more than 1 coalesced sample | 5.8% (patched) | 53% | 58% | 41% / 42% |
| Moves per frame | 98% single | spread over 1–5; 29% of frames hold one | spread over 1–5; 27% of frames hold one | spread over 1–9 |
| `pointerrawupdate` per `pointermove` | — | 1.34 | 1.34 | 1.37 |
| `buttons` / `pressure` on press | 0 / 0 (stock headless) | 1 / 0 on 60 of 60 | 1 / 0.5 on 60 of 60 | the same as display on |
| `isTrusted` | true | true on all 7273 events | true on all 7083 | true on all |
| Fractional coordinates / timestamps | whole pixels (stock) | 99.99% / 85% | 99.99% / 91% | 99.99% / 73–99% |
| DPR | 1 (stock) | 1 | 2 | 1 / 2 |
| Screen vs window | the screen is smaller than the window | an 800×600 screen under a 1440×900 window | a 1512×982 screen (1512×950 available at top 32), the window at (44, 76) | as display on |
| `screenX − clientX`, `screenY − clientY` on pointer events | — | (0, 143) on all | (44, 219) on all | as display on |
| Drag-and-drop | failed; APZ had to be off | dropped, both plain and intercepted | dropped, both plain and intercepted | dropped, both |
| `screen − client` on drag events | — | (0, 0) on 137 of 138 | (0, 0) on 137 of 138 | (0, 0) on all but `dragstart` |
| Acknowledgement quartiles, pipelined (ms) | "input latency OK" | 0.5 / 1.0 / 2.7 | 0.3 / 1.7 / 4.1 | 36 / 66 / 135 and 37 / 71 / 144 |
| Sender lateness p95 (ms) | — | 35 | 31 | 97 |

The display-asleep passes cover the timer and frame-rate variants too:
- Measured: `--enable-features=UseDisplayRefreshRateForTimer` did not give 120 Hz. During input rAF was 16.7 / 33.3 / 50.0, and at idle 16.7 / 16.7 / 50.0.
- Source: the feature reads the display frequency, and the headless display has none, so it stays at 60 Hz. P6 is still needed, display on or not.
- Measured: `--disable-frame-rate-limit` produced a flat 24.0 ms rAF during input, and 121–144 ms at idle. That is neither 120 Hz nor a fixed rate a real display shows.
- Measured: `chrome-headless-shell` shows a 1440×900 screen, `screen − client` of (0, 0), SwiftShader WebGL and its full version in the UA. It is a worse match than new headless on every identity signal.

Reading the fidelity table:
- **Matches without a patch** (Measured): trusted input, `buttons` 1 on press, pressure 0.5 when the driver sends `force`, fractional coordinates, working HTML5 drag-and-drop, and the Mac's screen geometry and DPR 2 through `--screen-info`. Firefox needed patches or APZ changes for each of these.
- **The frame clock is Chromium's main fidelity gap** (Measured). The best quartiles are 16.7 / 16.8 / 49.9 ms: a 60 Hz clock that also skips frames, on a 120 Hz panel. Firefox runs at 8.3 ms. The cause of the 50 ms upper quartile was not traced. Any frame-timing check sees 60 Hz with stalls. P6 is the fix, and its effect is not measured here because it needs a build (E13).
- **Coalescing differs** (Measured). With 125 Hz input into 60 Hz frames, more than half of Chromium's moves carry 2 or more coalesced samples, against 5.8% for Firefox at 120 Hz. Inference: at 120 Hz with P6, Chromium's share would fall towards Firefox's, because `MainThreadEventQueue` coalesces per frame.
- **Drag coordinates are wrong** (Measured). Drag events report `screen − client` of (0, 0) while pointer events report the window offset. P3 fixes this.
- **The display sleeping slows Chromium too** (Measured). The rAF upper quartiles rose from 50 to 67 ms, and acknowledgements from milliseconds to 36–144 ms. The sender's p95 lateness of 97 ms is consistent with Chromium reading the pipe slowly (Inference: the pipe filled and writes blocked; the sender alone, with no browser, had a p95 of 0). Firefox's headless frames also fall to 128–132 ms with the display asleep. Inference: macOS throttles both engines' timers while the display sleeps. An agent working on an idle Mac would present throttled frames on either engine, unless it holds a display-sleep assertion (not tested).

## Driving without a tell

### How CDP input travels (Source)

`Input.dispatchMouseEvent` takes this path:
- `InputHandler::DispatchMouseEvent` (`content/browser/devtools/protocol/input_handler.cc:1361`)
- → `CreateWebMouseEvent` (:426)
- → a viz hit test (:1418)
- → `InputInjector::InjectMouseEvent` (:739), which calls `Focus()` and then `RenderWidgetHostImpl::ForwardMouseEvent` on the hit widget (:751, :757)
- → `InputRouterImpl` → the renderer compositor thread
- → `MainThreadEventQueue`, where moves are rAF-aligned (`IsRafAlignedEvent`, `third_party/blink/renderer/platform/widget/input/main_thread_event_queue.cc:891`) and coalesced whatever their source (:161–193).

The events are real `WebInputEvent`s, so they are trusted and pass through the same queue as hardware input. The path skips `RenderWidgetHostInputEventRouter::RouteMouseEvent` (`components/input/render_widget_host_input_event_router.cc:665–770`), which real Mac events take.

Every CDP event carries `WebInputEvent::kFromDebugger` (`input_handler.cc:97`). No DOM exposure of that flag was found (Inference: the GitHub mirror's code search is incomplete).

### Options and what a page can observe

| Option | Input path | Tells a page can observe | Verdict |
| --- | --- | --- | --- |
| **CDP `Input.*` over `--remote-debugging-pipe`** | as above | **Launch-level:**<br>• `navigator.webdriver` is true under `--headless` and under `--remote-debugging-pipe` (`content/child/runtime_features.cc:341–343, 392–398`). Measured: true.<br>• `HeadlessChrome/156` in the UA (`components/embedder_support/user_agent_utils.cc:218`). Measured.<br>• The 800×600 DPR-1 screen. Measured.<br><br>**Protocol:**<br>• `Runtime.enable` and `Console.enable` are still detectable in 2026. V8 stopped calling own-property `stack` getters in May 2025 (Claimed: Castle, 2025-08-28), but the inspector still runs `Error.prepareStackTrace` and inherited `name` getters when it previews an error (Source: V8 `src/inspector/value-mirror.cc:262–363` at `c9b3cfca`). That matches rebrowser-bot-detector's update of 2026-10-17 (Claimed).<br>• Main-world evaluation, bindings and init scripts are visible (Claimed: rebrowser-bot-detector, 2026-10-19).<br><br>**Input:** see the measured table above and the residuals below. | **Recommended**, with the driver rules below |
| **`chrome.debugger` extension API** | the same `InputHandler`, through `ExtensionDevToolsClientHost` (`chrome/browser/extensions/api/debugger/debugger_api.cc:594–612`) | Every CDP tell, plus:<br>• the "started debugging this browser" infobar. **Measured:** in new headless, attaching shrinks `innerHeight` from 757 to 700 and fires a resize; `--silent-debugger-extension-api` removes it.<br>• an extension surface.<br>• branded Chrome ignores `--load-extension` (`chrome/browser/extensions/extension_service.cc:420–425`), so CDP is still needed to load it.<br><br>Measured input was the same as CDP's: trusted, pressure 0.5 with `force`. | Rejected: strictly more surface |
| **Native `NSEvent` synthesis into the headless window** | `RenderWidgetHostViewCocoa` → the router | `buttons` is read from `[NSEvent pressedMouseButtons]`, the global hardware state (`components/input/web_input_event_builders_mac.mm:85–120`). Agent presses would show `buttons` 0, and the user's real clicks would leak into the agent's events. The headless Mac process is a background application (`chrome/browser/headless/headless_mode_platform_mac.mm`). | Rejected: Firefox's `mButtons` defect in a worse form |
| **Router-level injection (small patch)** | Route CDP mouse events through `GetInputEventRouter()->RouteMouseEvent(root_view, …)` in `input_handler.cc` `HandleMouseEvent` | Adds what the router supplies: out-of-process iframe mouse capture and cross-process enter/leave events (`render_widget_host_input_event_router.cc:536–556, 752–760`) | The one input patch worth carrying (P2) |
| `Input.synthesizeScrollGesture` | `SyntheticGestureTargetMac` → `RouteOrProcessMouseEvent`, through the router (`content/browser/renderer_host/input/synthetic_gesture_target_mac.mm:170–174`) | gives a phased scroll stream, which plain wheel events lack | Use it for scrolling |
| WebDriver BiDi (chromium-bidi), ChromeDriver | the BiDi mapper dispatches `Input.dispatchMouseEvent` over CDP. ChromeDriver adds `--enable-automation`, `--remote-debugging-port=0` and `cdc_` globals. | a superset of the CDP tells | Rejected |
| Chrome's own agent (`chrome/renderer/actor/click_dispatcher.cc`, main) | renderer-side dispatch, `force` left NaN | not drivable by a third party | Evidence that Google ships agent input, not an option |

The state of public CDP-detection research as of October 2026 (all Claimed):
- The `screenX == clientX` CDP leak (crbug 40280325) was fixed by commit `4a0b96d3ea` on 2025-09-15. CDP-Patches archived itself on 2025-09-28 as obsolete except for `<select>` popups. Brotector archived on 2024-12-03.
- The current open checks in rebrowser-bot-detector (commits 2026-10-17 and 2026-10-19) are:
  - `prepareStackTrace` and `name` reads from `Runtime.enable`;
  - main-world execution;
  - `sourceURL` leaks;
  - binding globals;
  - popup-blocking and IPC-flood switches;
  - device-metrics emulation.
- Patchright, rebrowser-patches, nodriver, zendriver and pydoll converge on the same rules: no `Runtime.enable` or `Console.enable`, isolated worlds, no `--enable-automation`, and `--disable-blink-features=AutomationControlled`.
- DataDome, Kasada and fingerprint.com write-ups were not fetched in this pass.

**Driver rules that need no patch:**
1. Never send `Runtime.enable`, `Console.enable`, `Runtime.addBinding`, main-world `addScriptToEvaluateOnNewDocument` or `evaluate`, `Emulation.setDeviceMetricsOverride`, `Page.setBypassCSP` or `Input.insertText`. Read through isolated worlds.
2. Do not pass `--enable-automation`, `--disable-popup-blocking` or `--disable-ipc-flooding-protection`.
3. Send `buttons` on every event and `force: 0.5` while a button is down. Puppeteer sends no `force`; Playwright sends 0.5 (`crInput.ts:114, 137`, Source).
4. Pipeline moves at device rate rather than awaiting each acknowledgement. Measured: an awaited move takes a frame or more to acknowledge, so an awaited driver produces one move per frame and its pace is set by the frame clock.
5. Send full key tuples, and Mac `commands` for editing shortcuts. Without them, Cmd/Option+Arrow does nothing (`input_handler.cc:1271–1276`).
6. Track focus. Every injected event, even a move, calls `Focus()` (`input_handler.cc:711, 751, 776, 807`), so a hover over a blurred page silently refocuses it.

**Residual input tells, from Source:**
- **Out-of-process iframes** (patch P2). CDP skips the router, so a drag that leaves a cross-origin iframe loses capture, and the frame being left gets no `mouseleave`. Inference: challenge widgets such as Turnstile, reCAPTCHA and slider puzzles are where this would show.
- **Wheel.** One `phaseBegan` plus a synthetic `phaseEnded` per call, with no momentum stream (:466–486).
- **No periodic `dragover` while stationary** (Inference). The drag controller emits `dragover` only on CDP moves.

## Engine seams for the same gaps

New headless on macOS uses a real but never-shown `NSWindow` (`components/remote_cocoa/app_shim/native_widget_ns_window_bridge.mm:610`). Its screen is `display::ScreenMacHeadless` (`ui/display/mac/screen_mac_headless.mm`), whose displays come only from `--screen-info` (`CreateDisplayList`, :59–88). It never calls `ScreenMac::BuildDisplayForScreen` (`ui/display/mac/screen_mac.mm:84`), the function that reads the real panel's work area, HDR, ICC profile and refresh rate.

| Gap (Firefox finding) | Chromium 156 new headless by default | Lowest layer that fixes it | Exact seam | Side effects a page can see |
| --- | --- | --- | --- | --- |
| a. Press `buttons` / `pressure` 0 / 0 | **Measured:** `buttons` 1, `pressure` 0 on all 60 presses. `CreateWebMouseEvent` sets `force = force.value_or(0)` (`input_handler.cc:499`). Blink reports 0.5 only when `force` is NaN, as it is for real Mac mice (`pointer_event_factory.cc:65–73`, `web_input_event_builders_mac.mm:430–440`). | **CDP parameter:** send `force: 0.5` while a button is down. **Measured:** pressure 0.5 on all 60 presses. P1 (default NaN) makes it independent of the driver. | `content/browser/devtools/protocol/input_handler.cc` `CreateWebMouseEvent` | none |
| b. DPR 1, whole-pixel coordinates | **Measured:** DPR 1, from the headless default screen `{800x600, dpr 1}` (`components/headless/screen_info/headless_screen_info.h:18–25`). Pointer coordinates are already fractional: 99.99% of `pointermove` coordinates. CDP `x`/`y` are doubles (`input_handler.cc:505`), and `PointerEvent` keeps fractions (`pointer_event.h:62–80`). | **Switch:** `--screen-info={0,0 3024x1964 devicePixelRatio=2 …}`. Sizes are in device pixels and divided by the ratio (`ui/display/headless/headless_screen_util.cc:42–61`). **Measured:** DPR 2, `(min-resolution: 2dppx)` true. | `ui/display/mac/screen_mac_headless.mm` `CreateDisplayList` (:59–88) | none found. `Emulation.setDeviceMetricsOverride` is the worse route: it changes only the renderer, and detectors look for it. |
| c. Screen smaller than the window | **Measured:** an 800×600 screen with no work-area inset, under a 1440×900 window (the same impossibility as Firefox's 1366×768) | **Switch:** `--screen-info` with `workAreaTop` and `isInternal`, plus `--window-size`. **Measured:** screen 1512×982, available 1512×950 at top 32, the window placed at (44, 76), and `screenX − clientX`, `screenY − clientY` = (44, 219) on every pointer event. That is exactly this Mac's `NSScreen` geometry. | `components/headless/screen_info/headless_screen_info.cc` `ParseScreenInfoParameter` (:84–180) | Pass `isInternal` explicitly: the README says it defaults to true (`README.md:59`), but the struct defaults to false (`headless_screen_info.h:23`). |
| c′. Colour depth, gamut, HDR | **Measured:** depth 24, sRGB only, `dynamic-range: standard` | **Switches:** `colorDepth=30` in `--screen-info`, and `--force-color-profile=display-p3-d65` (**Measured:** `color-gamut: p3` true). `--force-color-profile=hdr10` also turned `dynamic-range: high` on (**Measured**), but it sets the raster colour space to PQ, which no Mac uses (Inference), so it is not the right fix. Without HDR, depth 30 with standard range is a combination `SetDisplayColorSpacesRef` never produces (`ui/display/display.cc:342–352`). | **P8:** an HDR parameter in `--screen-info` that calls `SetColorSpaces` with an extended-sRGB HDR space in `CreateDisplayList`, as `ScreenMac::BuildDisplayForScreen` does (`screen_mac.mm:112–182`) | `--force-color-profile` also changes raster colour management, so canvas readback may differ from a real P3 panel (Inference, not measured) |
| d. HTML5 drag-and-drop fails | **Measured, works:** a plain CDP mouse drag ran `dragstart`, 65 `drag`/`dragover`, `dragenter`/`dragleave`, then `drop` with the payload and `dragend`, all trusted. The DevTools drag controller intercepts `StartDragging` and drives `DragTargetDragEnter/Over/Drop` itself (`input_handler.cc:900–1135, 1576`), with no NSDraggingSession. `Input.setInterceptDrags` with `dispatchDragEvent` also dropped, but it fires only 2 `dragover`, which is unlike a person's drag. | nothing for the drop itself; **P3** for coordinates | `input_handler.cc` `DragController` (`UpdateDragging` :1044, `EndDraggingWithRenderWidgetHostAtPoint` :1129) | **Measured:** 137 of 138 drag events report `screenX − clientX` = (0, 0) while the window sits at (44, 76). `dragstart` alone has the true offset. A real drag cannot produce that. P3 passes `ConvertWidgetPointToScreenPoint` (:627), as mouse events already do. `dragover` also fires only on moves, never while the pointer rests (Inference). |
| e. Frame clock | Viz on Mac builds `ExternalBeginFrameSourceMac` for the display (`components/viz/service/frame_sinks/root_compositor_frame_sink_impl.cc:224`). Headless display IDs (from 2,300,000,000, `ui/display/headless/headless_screen_manager.cc:23`) are not `CGDirectDisplayID`s, so `DisplayLinkMac::GetForDisplay` fails and the source falls back to a `DelayBasedTimeSource` at the default 16.67 ms (`external_begin_frame_source_mac.cc:513–536`). **Measured:** see the frame rows above. | **No switch.** `--disable-frame-rate-limit` selects back-to-back frames (:202–206). **P6:** a `refreshRate` parameter that calls `display.set_display_frequency` in `CreateDisplayList`, plus `--enable-features=UseDisplayRefreshRateForTimer` (`components/viz/common/features.cc:218`, off by default) | `headless_screen_info.{h,cc}`, `screen_mac_headless.mm` `CreateDisplayList` | A 60 Hz frame clock on a 120 Hz Mac. Unlike Firefox, the 60 Hz rate comes from Chromium's timer, not from the host display (Source). The display sleeping still slows it further (Measured, above). |
| e′. Coalescing | **Measured:** coalesced and rAF-aligned. 53–58% of moves carry more than one coalesced sample, and `pointerrawupdate` fires 1.34 times per move. `MainThreadEventQueue` coalesces queued moves whatever their source (`main_thread_event_queue.cc:161–193, 794–880`). | nothing | — | Coalescing follows the driver's pacing. An awaited driver gets one move per frame. |
| f. GPU / WebGL | **Measured, right by default:** `ANGLE (Apple, ANGLE Metal Renderer: Apple M4 Pro, Unspecified Version)`, vendor `Google Inc. (Apple)`. Only Linux forces SwiftShader in headless (`chrome/browser/headless/headless_mode_init.cc:96–113`). | nothing | — | none |
| UA and `navigator.webdriver` (Chromium only) | **Measured:** UA `HeadlessChrome/156.0.0.0`; `webdriver` true; CfT's brands are `Chromium/156` and `Not:A-Brand/8` (branded Chrome adds `Google Chrome`) | **Switches:** `--user-agent`, `--disable-blink-features=AutomationControlled` (**Measured:** UA fixed, `webdriver` false). **P4/P5** remove the cause: the Headless prefix in `GetUserAgentInternal` (`components/embedder_support/user_agent_utils.cc:218`) and the mapping from `--headless` and `--remote-debugging-pipe` to `AutomationControlled` (`content/child/runtime_features.cc:341–343, 392–398`) | as cited | Inference: `--user-agent` must agree with the full version in `userAgentData`, and with workers. P4 avoids hand-written strings. |
| Fonts | Inference: no headless-specific font code on Mac, so CoreText serves the system fonts as headed Chrome does | nothing | — | not measured |

## Patch survival

Method: count commits on `main` touching each seam path between consecutive branch points, M144 → M156: 12 intervals, 2025-12-02 to 2026-09-29. Commits are bucketed by `Cr-Commit-Position`, and the `branch-heads/8078` tail to the 156.0.8078.80 tag is counted too (zero for every seam). The same count, commits touching the seam file per release interval, can be applied to mozilla-central between `FIREFOX_N_0_RELEASE` tags.

Two caveats:
- Anonymous gitiles `+log` now answers `401 Please sign in`, so the history came from the GitHub mirror `chromium/chromium` (commits API with a path filter; mirror head 2026-10-30, tag present).
- Chromium milestones shortened after about M152: `main` advanced about 14.5 k positions per milestone before that and 8–12 k after. Compare per month as well as per milestone. The 12 intervals cover about 10 months.

"Conflicts" is a judgement from hunk headers: whether a commit's hunks overlap the lines the patch changes.

| Seam | Patch | Lines | Commits | Milestones with ≥ 1 of 12 | Per interval, M145…M156 | Would have conflicted |
| --- | --- | ---: | ---: | ---: | --- | ---: |
| `components/headless/screen_info/` | P6, P8 | 292 | 1 | 1 | 0,0,1,0,0,0,0,0,0,0,0,0 | 0 |
| `ui/display/mac/screen_mac_headless.mm` | P6, P8 | 148 | 5 | 1 | 0,0,5,0,0,0,0,0,0,0,0,0 | 1 (`a699f03899bf`, M147, rewrote `CreateDisplayList`) |
| `content/browser/devtools/protocol/input_handler.cc` | P1–P3 | 2340 | 16 | 8 | 4,0,3,2,0,0,2,2,1,0,1,1 | 0–1: none hit `CreateWebMouseEvent`; P3 sits near the drag-data helpers |
| `components/embedder_support/user_agent_utils.cc` | P4 | 955 | 13 | 5 | 5,3,0,0,0,2,0,1,0,0,0,2 | 1 (`64f74a02261d` changed `GetUserAgentInternal`'s signature) |
| `content/child/runtime_features.cc` | P5 | 603 | 72 | 12 | 4,6,11,4,3,8,8,10,7,3,6,2 | 0: none touched the `AutomationControlled` mapping |
| `components/viz/service/frame_sinks/external_begin_frame_source_mac.cc` | avoided | 656 | 51 | 8 | 5,6,0,2,7,16,7,5,3,0,0,0 | about 19 had hunks where a refresh-rate patch would sit |
| Base rate: `ui/display/display.cc` | — | 374 | 3 | 3 | | |
| Base rate: `content/browser/devtools/protocol/emulation_handler.cc` | — | 1400 | 14 | 7 | | |
| Base rate: `ui/compositor/compositor.cc` | — | 1143 | 22 | 11 | | |

Reading:
- The patch set P1–P6 plus P8 touches 5 files. Over 12 milestones those files took 107 commits, but only about 2–3 of them overlapped the patched lines: about one textual conflict per four to six milestones. Each would be a few-line rebase.
- The high counts on `runtime_features.cc` are its feature table, not the automation mapping.
- The frame-clock risk is not textual. P6 relies on the `UseDisplayRefreshRateForTimer` feature (`components/viz/common/features.cc:218`, off by default) instead of patching the viz file, which churned through a CADisplayLink migration in M149–M153. If the feature is removed or renamed, the frame-clock patch has to move into viz.

## A local Chromium build on this Mac

| Need | Value | Status |
| --- | --- | --- |
| Toolchain | Full Xcode. This Mac has only the Command Line Tools (`xcode-select -p` = `/Library/Developer/CommandLineTools`), and `build/mac/find_sdk.py:74–91` stops with "Install Xcode". The minimum SDK is 15 (`build/config/mac/mac_sdk_overrides.gni:10`); bots use 26.5 (`mac_sdk.gni:51`) with Xcode 26.4 (`build/mac_toolchain.py:60–64`). | Source, plus a local check. Installing Xcode is a host change for `nix-hosts`, not for this repository. |
| Disk | About 60–70 GB: Xcode about 12, a `fetch --no-history` checkout about 30, and a non-component release `out/` about 20. | Inference from `docs/mac_build_instructions.md:92, 96` and the Linux build docs. It does not fit in the 50 GB budget this task assumed. `df` showed 173–368 GB free during this experiment, so it does fit. |
| Time | About 2.5–4 h cold on 12 cores and 24 GiB, then minutes for an incremental rebuild after touching only the patch files. Every stable bump rebuilds most of the tree. | Inference. The public anchor (Source, via `gh api`) is ungoogled-chromium-macos building M156 arm64 *official* (ThinLTO, PGO) as one 4 h 47 min job on an 8-CPU, 24 GB M4 runner (run 40563861370, 2026-10-27). |
| Can this Mac do it? | Yes, after Xcode is installed and with the disk freed by the Firefox build, but not alongside another engine build: both want all cores and most of the 24 GiB. A per-release rebuild of hours, or a CI runner, is the recurring cost. | Inference. E13 builds a patched Chromium on this Mac and replaces these estimates with measured values. |

## Limits

- **One host, one session.** All measurements come from one M4 Pro over two days, with other agents' work running at times; the load and display state are recorded per series above. The only display-on fidelity pass ran at load 3.8–7.3, with the sender's earlier 2 ms spin margin, so its sender lateness (p95 31–35 ms) is partly the driver's.
- **Display.** No display-on pass ran at low load. The agent did not wake the display or assert power state, so the quiet passes measured a sleeping display.
- **Chrome for Testing is not branded Chrome.** It is unbranded, ad-hoc signed and has no `Google Chrome` brand. Branded Chrome would differ in brands, in update and component services, and in how it treats `--load-extension`.
- **Side effect.** Running CfT updated a pre-existing `~/Library/Application Support/Google/Chrome for Testing/Crashpad/settings.dat`, which dates from before this experiment. The file was left in place.
- **Not covered.**
  - Out-of-process iframes, focus behaviour, wheel streams and fonts were read in the source but not measured.
  - Write-ups from DataDome, Kasada and fingerprint.com were not fetched.
  - No public target was loaded.
- **Firefox numbers.** These are taken from E6 and E9 as given, not re-measured beside Chromium.
- **Patch effects are inferred.** P1–P8 are located in the source and their churn is counted, but none was built here. E13 builds Chromium on this Mac and measures the build cost and the patched result. The build figures in the previous section are estimates.
