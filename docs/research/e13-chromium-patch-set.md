# E13: Chromium patch set, the twin of E6

Date: 2026-10-31 (runs 2026-10-30 18:12Z to 2026-10-31 00:50Z). Evidence, not requirements.

E13 builds Chromium Stable from source on this Mac, applies the smallest patch set live-web would own at E11's seams, and measures it the way E6 measures Firefox 159, so the two engines compare like for like.

Labels:
- **Measured**: run on this Mac in this experiment.
- **Source**: read in Chromium at tag `156.0.8078.80` (`fb096c0011f9`), cited as `path:line`.
- **Inference**: reasoning not measured.

| Component | Identifier |
| --- | --- |
| live-web | branch `e13-chromium-patch-set` (PR #264) |
| Source | Chromium `156.0.8078.80`, commit `fb096c0011f9d50f0a264a9376420cdea9c421e3`, the Mac Stable of 2026-10-30 |
| Local builds | official-like and not branded (`engine/chromium/args.gn`): ThinLTO and PGO phase 2 with Google's published profiles; built once unpatched ("local stock", kept as a copy) and then patched |
| Reference build | E11's Chrome for Testing 156.0.8078.80 mac-arm64 (CfT), same commit |
| Toolchain | Xcode 26.6 (17F113), macOS 26.5 SDK, selected only through `DEVELOPER_DIR`. `xcode-select -p` stayed `/Library/Developer/CommandLineTools` throughout. Chromium's own clang, rust, gn and siso from the checkout. |
| Host | macOS 26.5, Apple M4 Pro, 12 cores, 24 GiB. Other agents ran alongside, among them E6's shippable Firefox build. |
| Display | **The host display was asleep for every measurement** (`pmset -g log`: off at 20:59:52Z, not on again before 00:50Z). E6 found that headless frames follow the display's power state, so the Firefox columns quoted beside these are E6's asleep columns where E6 has them. |
| Pages | loopback only |

## Results in brief

- **Toolchain.** Xcode is enough to configure, but Xcode 26 no longer bundles the Metal compiler, and ANGLE needs it to precompile its shaders. Installing it is a system change, so a one-line build-only patch makes ANGLE compile the same shaders at runtime instead.
- **Cost.** Fetch: about 11 min active (17.5 min wall). Clean build: 4 h 47 min wall at 8 jobs. Each patch's incremental rebuild: 2.0–4.3 min, thanks to the ThinLTO cache. Disk: about 45 GB.
- **Patches.** Four, one per seam, each behind a disabled-by-default feature: 133 added and 11 removed lines in 5 files. Every one of the 15 combinations applies with `--fuzz=0` to Stable 156, Beta 158.0.8127.2 and Dev 159.0.8130.0, with line offsets only.
- **Fidelity.** The local build shows pages the same identity as CfT. The patches add HDR and the Chrome brand, give drag events real screen coordinates, and keep a cross-origin iframe's mouse capture during a press.
- **Efficiency.** The local stock and patched builds match CfT on memory and tab density: about 10 tabs per GiB. That is below honest Firefox (13.1).
- **Handoff stream.** On Chromium it is `Page.startScreencast`, a compositor capture of the tab. Measured: 17–19 fps unpatched and 65–68 fps patched; 18–22 ms median from input to the first changed frame; 15–62% of a core while streaming. Page-visible effects: none found, apart from a frame-rate change while the display sleeps.

## Toolchain

### What was needed (Measured)

| Step | Result |
| --- | --- |
| Toolchain probes (`engine/chromium/check-toolchain.sh`) | pass with `DEVELOPER_DIR=/Applications/Xcode-26.6.0.app/Contents/Developer` |
| `gn gen` | 36,329 targets from 5,019 files in 11.4 s (25.5 s wall) on first run; 5.6 s later |
| First build attempt | failed after 57 s and 1,073 steps: `cannot execute tool 'metal' due to missing Metal Toolchain; use: xcodebuild -downloadComponent MetalToolchain`. `xcodebuild -showComponent MetalToolchain` reports build 17F109, `Status: uninstalled`. |
| Fix used | `engine/chromium/build-patches/angle-runtime-metal-shaders.patch`: 1 line added and 2 removed in `third_party/angle/src/libANGLE/renderer/metal/metal_backend.gni`. `build.sh configure` applies it idempotently. |

**Flagged choice: the ANGLE build patch.**

ANGLE precompiles its internal Metal shaders only when it has a Metal toolchain (`metal_backend.gni:104–106`). Without one, it embeds the shader source and compiles it at runtime through the system Metal framework (`DisplayMtl.mm:1336–1346`), the path iOS and cross builds use. Chromium's comment at `metal/BUILD.gn:44–55` says to run `xcodebuild -downloadComponent MetalToolchain`. That installs a system component, which this task excludes.

The patch keeps `angle_metal_toolchain_dir` working. If the user installs the component, pointing that arg at it restores precompiled shaders and the patch can be dropped.

Effects:
- **Measured:** WebGL reports the same renderer as CfT: `ANGLE (Apple, ANGLE Metal Renderer: Apple M4 Pro, Unspecified Version)`. Fresh-profile cold start is no slower than CfT's (table below).
- **Inference:** the GPU process does one extra shader compile per launch, or none if Metal's shader cache hits.

### Build configuration (Measured, from `gn args --list`)

- `is_official_build`, `use_thin_lto=true`, `chrome_pgo_phase=2`, `use_siso=true`.
- `is_chrome_branded=false`, `proprietary_codecs=true`, `ffmpeg_branding="Chrome"`, `symbol_level=0`, `enable_dsyms=false`, `use_remoteexec=false`.
- No Google API keys and no internal CIPD toolchain. The PGO profiles are the public `checkout_pgo_profiles` download.

Gaps that come with this configuration:
- **Widevine:** `enable_widevine=false` for a non-branded build. Inference: `requestMediaKeySystemAccess('com.widevine.alpha')` fails, where branded Chrome succeeds. That is a page-visible difference that no patch at these seams can close, and it was not measured.
- **ThinLTO link threads:** the official config links with `-Wl,--thinlto-jobs=all` (`build/config/compiler/BUILD.gn:838`), and no gn arg caps it. The 18-minute framework link therefore used every core whatever the job cap.

## Ownership cost (Measured)

| Step | E13 Chromium 156, official-like | E6 Firefox 159, shippable | E6 Firefox 159, add-on-devel |
| --- | --- | --- | --- |
| Jobs | 8 at `nice 15`; E6 ran `-j4` alongside for part of it, 12 in total | `-j4`, beside E13's 8 | `-j10` |
| Machine 1-minute load during the build | mean 34.5, max 81 (both builds plus other agents) | 21–72, median 36 | 20–28 |
| Swap | 3.7 GB at start, 12.2 GB peak, 10.0 GB at end; 2.1 GiB paged out | not reported | not reported |
| Fetch | depot_tools shallow clone, then `gclient sync --no-history` at the commit hash: 17.5 min wall from the first start to the end, about 11 min of it running. A session end cut the first run at 7.5 min; the final pass, hooks included, took 69 s. | 1 min 42 s, plus a 1 min 38 s checkout | shared |
| Fetch gotcha | syncing by tag made gclient run a full-history `git fetch` of `src`; syncing by hash avoids it | — | — |
| Configure (`gn gen`) | 11–25 s | 40 s | 20–70 s |
| Clean build | **4 h 47 min wall** (17,229 s, `gn gen` included). 57,661 steps; 101,603 s user and 10,680 s system CPU, an average of 6.5 cores busy. The final ThinLTO link of `Chromium Framework` alone took 18.0 min. | 111.7 min | about 47 min |
| Incremental, per patch in series order | 0001: 257 s (15 steps; the header change also relinked `v8_context_snapshot_generator`, 80 s). 0002: 157 s. 0003: 160 s. 0004: 121 s. Each is dominated by relinking `Chromium Framework` (105–157 s), which the 1.3 GB ThinLTO cache keeps short. Load: mean 8.2, max 11.6. | not measured | 40–60 s |

Public anchor (E11, Source): ungoogled-chromium-macos built M156 arm64 official as one 4 h 47 min job on an 8-CPU, 24 GB M4 runner. The local wall time is the same, under heavy shared load.

| Disk | E13 Chromium | E6 shippable | E6 add-on-devel |
| --- | --- | --- | --- |
| Checkout | 32 GB, of which `.git` 1.5 GB | 5.8 GB | shared |
| Build output | 12 GB `out/Release`, including the 1.3 GB ThinLTO cache; `Chromium.app` 344 MB | 32 GB | 17 GB |
| Tools | depot_tools 0.75 GB, vpython 0.68 GB | 3.0 GB bootstrap plus 1.5 GB Rust | 3.0 + 0.95 GB |
| Total | **about 45 GB** | about 42 GB | about 27 GB |
| Free-disk floor | lowest free disk during the build: 336 GB, against the 50 GB floor | | |

## Patch set

`engine/chromium/patches/` holds one patch per seam, applied in `series` order. Each patch is gated by a feature that is disabled by default, or by new `--screen-info` keys that default to the old behaviour, so the patched binary behaves as stock until it is switched on.

| Goal | Means | Seam (E11) | Gate | Size |
| --- | --- | --- | --- | --- |
| a. press `buttons` and pressure | **no patch** (flagged): CDP already carries `buttons` and `force`; the driver sends `force: 0.5` while a button is down | E11 driver rule 3 | — | none |
| b. screen, available screen, DPR | stock `--screen-info` and `--window-size` | E11 | — | none |
| b. refresh rate and HDR | **0001** adds `refreshRate=` and `hdrMaxLuminanceRelative=` to `--screen-info`. `CreateDisplayList` sets the display frequency and HDR colour spaces (scRGB, `RGBA_F16`, as `screen_mac.mm:162–172` does). | `components/headless/screen_info/`, `ui/display/mac/screen_mac_headless.mm` (E11 P6/P8) | new keys, default off | +46 in 3 files |
| c. frame clock | **no viz patch** (flagged): 0001's refresh rate plus `--enable-features=UseDisplayRefreshRateForTimer` (`components/viz/common/features.cc:218`), as E11 recommends | E11 | stock feature | none |
| d. drag and drop under synthesized input | **0002** gives drag events screen coordinates through `ConvertWidgetPointToScreenPoint`, where stock passes the widget point as the screen point | `content/browser/devtools/protocol/input_handler.cc` `DragController` (E11 Q2 patch 4) | `DevToolsDragScreenPoints` | +24 −10 |
| driver seam | **0003** routes CDP mouse events (not wheel) through `RenderWidgetHostInputEventRouter::RouteMouseEvent`, as real Mac events go. That adds out-of-process-iframe mouse capture and cross-process enter/leave. | `input_handler.cc` `HandleMouseEvent` (E11 P2, "the one input patch worth carrying") | `DevToolsMouseThroughInputRouter` | +43 |
| identity: UA and brands | **0004** (flagged) drops `Headless` from the UA and puts `Google Chrome` in the brand list | `components/embedder_support/user_agent_utils.cc` (E11 P4) | `UserAgentAsChrome` | +6 −1 |
| identity: `navigator.webdriver` | **no patch** (flagged): `--disable-blink-features=AutomationControlled` | E11 P5 location, left unpatched | — | none |

The seams I chose rather than took from E11:
1. **Buttons and pressure.** No patch, because Chromium needs none. Measured: `pointerdown` buttons 1 and pressure 0.5 on all 60 presses with `force: 0.5`; pressure 0 without it.
2. **Frame clock.** A feature flag instead of a viz patch, as E11 proposed. The awake-display effect is unmeasured.
3. **HDR key.** The key name and the scRGB/F16 colour space are my choice. E11 suggested `hdr=` or `colorProfile=`.
4. **Focus in 0003.** 0003 focuses the widget on `mousedown` only. Stock CDP focuses it on every injected event, moves included (`input_handler.cc:711, 751`), which E11 flagged as silently refocusing a blurred page.
5. **0004.** E11 handled the UA with a `--user-agent` switch. That cannot change the brand list that Client Hints report, so the brand needs the patch. With the patch, the brand list holds both `Chromium` and `Google Chrome`, as branded Chrome's does, because `GenerateBrandVersionList` adds `Chromium` itself.
6. **Webdriver.** A switch, not a patch.

### Behaviour tests (Measured)

`engine/chromium/check-patches.py` launches the patched binary twice per patch, gate off then on, and reads the result from the page. Each patch has its own test.

| Patch | Gate off | Gate on |
| --- | --- | --- |
| 0001 | `colorDepth` 30, `(dynamic-range: high)` false, P3 false, DPR 2; rAF median 83.4 ms | `colorDepth` 30, HDR **true**, P3 true, DPR 2; rAF median 45.9 ms (display asleep) |
| 0002 | screen − client: `mousemove` and `dragstart` (120, 177); `dragenter`, `dragover`, `drop` **(0, 0)** | (120, 177) on every event |
| 0003 | 11 events in the cross-origin iframe, 0 of them moves outside it, no `mouseup`; the parent gets 21 moves during the press | 32 events in the iframe, **20 moves outside it, 1 `mouseup`**; the parent gets 1 move |
| 0004 | UA `HeadlessChrome/156.0.0.0`; brands `Not:A-Brand`, `Chromium` | UA `Chrome/156.0.0.0`; brands `Not:A-Brand`, `Chromium`, `Google Chrome` |

### Beta and Dev (Measured)

`engine/chromium/check-branches.sh` fetches the patched files at each tag and applies every non-empty subset of the series in order with GNU patch 2.8 `--fuzz=0`.

| Tag | Subsets that apply | Offsets |
| --- | --- | --- |
| 156.0.8078.80 (Stable) | 15 / 15 | only 0003 after 0002: +15 |
| 158.0.8127.2 (Beta) | 15 / 15 | 0002 +10; 0003 +10, or +25 after 0002; 0004 −4 and +231 |
| 159.0.8130.0 (Dev) | 15 / 15 | the same as Beta. The patched files are identical in 158 and 159. |

The E10 rules hold:
- each patch is independent;
- each subset applies to the pristine tag with no fuzz;
- each patch has its own gate and its own behaviour test.

E11's churn count (M145–M156) predicts about one textual conflict every four to six milestones across these files. None appeared in the two milestones to 159.

## Fidelity

E11's fidelity harness (`benchmark/chromium/fidelity.py` at E11's `3232eca`, run from a scratch copy) used 60 targets, `force: 0.5`, and the identity switches:
- `--screen-info={0,0 3024x1964 devicePixelRatio=2 colorDepth=30 isInternal=1 workAreaTop=64}`;
- `--force-color-profile=display-p3-d65`;
- `--disable-blink-features=AutomationControlled`;
- a Chrome `--user-agent` (not passed to the patched build, where 0004 does the job).

The patched build also gets `refreshRate=120 hdrMaxLuminanceRelative=16` and all four features. Load 1.7–2.7 except where noted.

| Signal | E11, CfT + identity (display awake, load 4–7) | CfT + identity | Local stock + identity | Local patched + identity | E6 Firefox patched + identity (awake) | Capture |
| --- | --- | --- | --- | --- | --- | --- |
| UA / brands | `Chrome/156` (switch) / Chromium | same | same | `Chrome/156` / Chromium, **Google Chrome** | — | — |
| `navigator.webdriver` | false | false | false | false | — | — |
| Screen / available height / colour depth | 1512×982 / 950 / 30 | same | same | same | — | — |
| DPR / P3 / HDR | 2 / true / false | 2 / true / false | 2 / true / false | 2 / true / **true** | — | — |
| WebGL renderer | ANGLE Metal, Apple M4 Pro | same | same | same | — | — |
| screen − client, moves | (44, 219) | (44, 219) | **(44, 163)** | (44, 163) | — | — |
| screen − client, drag events | (0, 0) on 137 of 138 | (0, 0) on 155 of 156 | (0, 0) on 143 of 144 | **(44, 163) on all 144** | — | — |
| Idle rAF p25 / p50 / p75 (ms) | 16.7 / 33.3 / 50.0 | 16.7 / 33.3 / 75.0 | 16.7 / 58.3 / 112.5 | **8.4 / 16.7 / 50.0** | 8.20 / 8.32 / 8.38 | 8.18 / 8.32 / 8.44 |
| Moves per frame | 1: 27%, 2: 33%, ≥3: 40% | 1: 16%, 2: 33%, ≥3: 52% | 1: 6%, 2: 11%, ≥3: 83% | 1: **82%**, 2: 18% | 1: 98.1%, 2: 1.9% | 1: 95.6%, 2: 4.4% |
| Moves with > 1 coalesced event | 57.8% | 28.8% | 28.2% | **77.1%** | 5.8% | 3.6% |
| `pointerrawupdate` per move | 1.341 | 1.257 | 1.255 | **4.389** | 1.084 | 1.036 |
| Move delay after frame p25 / p50 / p75 (ms) | 7.7 / 16.1 / 31.9 | 10.2 / 26.4 / 56.8 | 17.9 / 41.6 / 70.6 | 2.6 / 7.3 / 39.4 | 2.2 / 4.2 / 6.2 | 2.1 / 4.3 / 6.4 |
| `pointerdown` buttons / pressure | 1 / 0.5 | 1 / 0.5 | 1 / 0.5 | 1 / 0.5 | 1 / 0.5 | 1 / 0.5 |
| Trusted events | all | all | all | all | all | all |
| Timestamps with fractional ms | 91% | 84% | 99% | 98% | 98% (frames) | 98.5% (frames) |
| Drag and drop | dropped | dropped | dropped | dropped | dropped (patch 0003) | — |

Reading:
- **Measured:** the local stock build shows pages the same identity as CfT in every device field the harness reads. One thing differs: the content area starts 56 px higher (screen − client 163 against 219, `innerHeight` 813 against 757). **Inference:** CfT's "for testing" infobar takes those 56 px, so CfT carries a geometry tell that a source build does not.
- **Measured:** 0002 removes the only coordinate inconsistency E11 found. Drag events now share the moves' screen offset.
- **Measured:** with 0003 on, moves are coalesced to frames. That gives 1–2 moves per frame, but 4.4 raw updates per `pointermove`, against 1.0–1.1 for the capture and Firefox. The harness sends a move every 8 ms. **Inference:** a sleeping display slows frames to 17–50 ms, and the router path then coalesces the surplus, as it would for hardware input arriving faster than frames. The stock CDP path delivers most moves uncoalesced even then, so stock shows many moves per frame instead. Neither matches the capture while the display sleeps. With an awake 120 Hz display, both paths would be closer to one move per frame. This needs an awake-display run before 0003's input shape can be judged against the capture.
- Frame-dependent rows describe a sleeping host, as E6's first batch did. The patched build's frame timer still runs faster while asleep (idle rAF median 16.7 against 58.3 ms).

## Handoff stream

The handoff decision requires five things of the stream:
- it is the engine's own screencast of the tab;
- it runs only while a viewer is connected;
- it is scaled to the viewer;
- it never resizes the tab and is never recorded;
- forwarded input takes the agent's trusted input path.

Today `src/live_web/camoufox_driver.py` `stream_tab` uses Playwright's `page.screencast` on Juggler: JPEG at quality 70, sized 1920×1080.

### What carries it on Chromium (Source)

CDP `Page.startScreencast` (`content/browser/devtools/protocol/page_handler.cc:1636`):
- **Capture.** It creates a `DevToolsVideoConsumer` (`:535`) that runs a viz `FrameSinkVideoCapturer` on the tab's frame sink. That is a compositor-level copy of frames the tab produces anyway, the same mechanism as tab capture.
- **Flow control.** Frames are damage-driven, at most one per 10 ms (`devtools_video_consumer.cc`, `kDefaultMinCapturePeriod`). They are scaled down to `maxWidth`/`maxHeight` without touching the view (`DetermineSnapshotSize`, `:195`), JPEG-encoded off the UI thread, and held to 3 unacknowledged frames (`:1679`).
- **No `Page.enable`.** Not needed. The measurement never sent it, and frames arrived.
- **No capturer count.** Unlike `Page.captureScreenshot` (`:1474–1477`), screencast does not raise the tab's capturer count, so it does not force a hidden tab visible. Inference: a background tab streams nothing until it is shown. A one-window-per-tab driver never has background tabs.
- **Not recorded.** `Page.startScreenRecording` is a separate method. Screencast frames exist only as CDP events in memory.

With 0003, forwarded mouse input on Chromium takes the router path the agent uses. The live code forwards text with `keyboard.insert_text`, which on Chromium would be `Input.insertText`. That fires `input` without key events (E11 driver rule 1), so a Chromium driver should type pasted text as keys, as the decision says.

### Measured on loopback

`engine/chromium/measure-handoff.py`, with the display asleep. Ack each frame on receipt, JPEG at quality 70, window 1440×900 at DPR 2 (tab viewport 1440×813 CSS px).
- **Frame rate:** a full-viewport canvas animated every rAF, streamed for 10 s per viewer size.
- **Latency:** time from sending `Input.dispatchMouseEvent` (press and release) or `Input.dispatchKeyEvent` to receiving the first frame whose `metadata.scrollOffsetY` shows the page's reaction. The page scrolls 200 px on each `mousedown` or `keydown`. The latency excludes the WebSocket hop to the viewer and the viewer's decode.
- **CPU:** browser process tree, `proc_pid_rusage`, over the same 10 s.

| | Local stock + identity | Local patched + identity (120 Hz timer, 0003 on) |
| --- | --- | --- |
| Load (1 min) | 9.5 → 4.2 | 4.2 → 5.4 |
| Frame rate, viewer 1920×1080 | 19.1 fps; gap median 15.0 ms, p95 146 ms | 65.1 fps; gap median 16.2 ms, p95 17.6 ms |
| Frame rate, viewer 1280×800 | 17.2 fps | 67.6 fps |
| Frame size | 1913×1080, median 18.1 KiB; 1280×723, 9.9 KiB | 1913×1080, 19.1 KiB; 1280×723, 11.0 KiB |
| Frames from a static page in 5 s | 0 | 0 |
| Input → first changed frame, mouse (20 trials) | median 22.3 ms, p90 37.9, max 65.7 | median 18.3 ms, p90 50.6, max 92.4 |
| Input → first changed frame, key (20 trials) | median 22.5 ms, p90 80.1, max 108.3 | median 19.3 ms, p90 36.3, max 96.5 |
| CPU, % of one core: no stream / 1920 viewer / 1280 viewer | 4.7 / 23.7 / 15.2 | 5.0 / 62.2 / 44.8 |
| Page state while streaming: `visibilityState`, `hasFocus`, inner and outer size, `screenX/Y`, DPR | unchanged (visible, focused, 1440×813, 1440×900, 120/90, 2) | unchanged |
| Page events while streaming | no `resize`, `visibilitychange`, `focus`, `blur`, `freeze`, `resume` or long tasks | none |
| All 40 presses delivered to the page | yes | yes |

Can the page observe the stream?
- **Measured:** no visibility, focus, geometry or event change, and no frames from a static page.
- **Measured, A/B with the display asleep:** four cycles of 120-frame rAF samples with the stream off and on.
  - Static page: rAF unchanged (83–100 ms either way).
  - Page that animates every frame: rAF went from 83–100 ms to 16.7 ms in 3 of 4 cycles.

  So while the host display sleeps, the capture drives frames for a page that keeps asking for them, and a page timing its frames could notice. On the patched build, whose frame timer runs at 120 Hz, the animating page stayed at 16.6–16.7 ms with the stream on in 3 of 4 cycles; the fourth ran at 8.4 ms. The static page varied from 17 to 67 ms in both states, with no consistent direction.
- **Inference:** a handoff viewer is on this Mac's own display, since the page is loopback-only, so the display is awake while anyone watches. With an awake display, rAF already runs at the display rate and this difference should disappear. That was not measured.
- **CPU:** cost scales with frames: about 1.0–1.2% of a core per streamed fps at 1913×1080 and 0.7–0.9% at 1280×723. The patched build streams at about 3.4 times the stock build's frame rate because its frame timer runs at 120 Hz while asleep.

| Handoff row | Firefox (E6) | Chromium (E13) |
| --- | --- | --- |
| What carries the stream | E6's report has no handoff row yet. Live-web's current path is Juggler's screencast through Playwright (`CamoufoxScreencast`), not measured here. | `Page.startScreencast`: a viz `FrameSinkVideoCapturer` on the tab's frame sink, scaled to `maxWidth`/`maxHeight`, ack flow control, no `Page.enable` |
| Frame rate, display asleep, 1920 viewer | — | 19 fps stock, 65 fps patched |
| Input → first frame (median) | — | 18–22 ms |
| CPU while streaming | — | 15–24% stock, 45–62% patched, of one core |
| Page-observable | — | no state or event change; rAF faster on animating pages while the display sleeps |

## Efficiency

E11's Chromium efficiency harness (`benchmark/chromium/efficiency.py`, E4's loopback page set and metric definitions) ran 3 rounds per column, one after another, at load 1.5–5.4 with the display asleep. Values are median (min–max) across rounds.

| Metric | CfT + identity | Local stock + identity | Local patched + identity | E11, CfT + identity (awake, load 4–7) | E6 Firefox shippable, patched (asleep) | E9 honest Firefox, ML off (display state not recorded) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Cold start, fresh profile (ms) | 779.7 (529.2–987.0) | 672.9 (619.2–1205.1) | 712.9 (527.2–2506.3) | 1566.7 | 2852.8 | 1266.0 |
| Cold start, reused profile, median (ms) | 391.0 (389.2–393.6) | 414.3 (363.6–481.1) | 381.1 (362.7–405.6) | 437.9 | 3062.9 | 1456.4 |
| 1 tab: footprint / summed RSS (MiB) | 364.6 / 761.4 | 380.0 / 878.6 | 371.1 / 942.2 | 378.0 / 947.8 | 685.7 / 1280.5 | 544.4 / 1692.8 |
| 1 tab: idle CPU (% of a core) | 0.2 (0.1–0.2) | 0.4 (0.2–0.5) | 0.2 (0.2–0.3) | 0.23 | 0.5 | 2.5 |
| 5 tabs: footprint (MiB) | 826.5 (805.4–885.8) | 835.6 (832.9–891.3) | 827.9 (818.5–903.5) | 839.4 | 1055.9 | 853.0 |
| 10 tabs: footprint (MiB) | 1191.9 (1187.0–1284.2) | 1258.7 (1195.9–1265.9) | 1249.4 (1192.5–1269.5) | 1229.8 | 1420.6 | 1093.3 |
| 20 tabs: footprint (MiB) | 2047.7 (2035.7–2074.0) | 2058.7 (2023.9–2059.7) | 2053.6 (2026.0–2082.7) | 2299.0 | 2288.6 | 1562.1 |
| 20 tabs: idle CPU (% of a core) | 2.6 (2.1–5.3) | 5.2 (2.7–6.2) | 6.0 (4.8–6.4) | 4.14 | 2.4 | 5.8 |
| Tabs per GiB, marginal | 11.9 (11.6–12.0) | 12.0 (11.8–12.0) | 12.0 (11.6–12.0) | 10.3 | 12.2 | 19.8 |
| Tabs per GiB, total | 10.0 (9.9–10.1) | 9.9 (9.9–10.1) | 10.0 (9.8–10.1) | 8.9 | 8.9 | 13.1 |
| `open` median / p95 (ms) | 8.8 / 58.6 | 11.7 / 14.1 | 10.4 / 13.1 | 7.1 / 11.1 | 16.5 / 25.1 | 24.0 / 29.0 |
| `open_input_ready` median / p95 (ms) | 273.2 / 432.7 | 381.1 / 449.0 | **166.2 / 212.8** | 177.3 / 225.0 | 452.1 / 578.9 | 160.7 / 164.8 |
| `get_attribute` median / p95 (ms) | 0.4 / 1.1 | 0.6 / 0.9 | 0.6 / 0.8 | 0.3 / 0.4 | 1.4 / 5.4 | 2.8 / 3.7 |
| `click` median / p95 (ms) | 1158.6 / 1390.6 | 1367.6 / 1681.0 | **999.2 / 1082.8** | 660.3 / 831.0 | 586.5 / 673.1 | 171.1 / 174.1 |
| `type` median / p95 (ms) | 1259.5 / 1525.4 | 1478.7 / 1742.1 | **1029.3 / 1128.9** | 679.0 / 842.6 | 275.2 / 328.6 | 179.1 / 183.7 |

Reading:
- **Measured:** an official-like local build costs the same memory as CfT: within 4% at every tab count, and about 10 tabs per GiB in total. Building from source changes no efficiency number.
- **Measured:** the patches cost nothing in memory. The 120 Hz frame timer makes frame-bound commands faster (`open_input_ready`, `click`, `type`) and raises idle CPU at 20 tabs slightly.
- **Measured against E9 and E6:** honest Firefox still fits more tabs per GiB (13.1 total, 19.8 marginal). Firefox shippable patched, asleep, fits 8.9.
- **Not comparable:** Chromium's `click` and `type` await an acknowledgement per step, and E11 measured that each takes a frame or more. With the display asleep they are frame-bound, so they are 3–6 times E9's Firefox numbers. They say more about the sleeping host than about the engine; E6's asleep column shows the same inflation for Firefox.

## Kept on disk

These are kept for the comparison, as the task asked:
- the checkout at `.work/e13/chromium/` (32 GB, patched);
- the build output in `.work/e13/chromium/src/out/Release/` (12 GB, now the patched build);
- the unpatched app copy at `.work/e13/stock/Chromium.app` (344 MB);
- depot_tools and vpython (1.4 GB);
- the build, sampler and measurement logs in `.work/e13/logs/` and `.work/e13/out/`, the raw data behind these tables (loopback pages only).

All of it is untracked runtime data. `engine/chromium/build.sh unpatch` returns the checkout to the pristine commit, and a following `build` rebuilds incrementally.

## Reproduce

`E13_WORK` is a directory outside the tracked tree. `DEVELOPER_DIR` points at an Xcode 26 developer directory.
- `engine/chromium/build.sh fetch configure build`: pristine official-like build. `patch` applies the series, `unpatch` restores the commit.
- `engine/chromium/check-patches.py --binary <Chromium> --work <dir>`: per-patch behaviour tests.
- `PATCH=<GNU patch> engine/chromium/check-branches.sh 156.0.8078.80 158.0.8127.2 159.0.8130.0`: application at `--fuzz=0`.
- `engine/chromium/measure-handoff.py --binary <Chromium> --work <dir> --switches '<identity switches>'`: handoff stream.
- `engine/chromium/sample.sh 30`: disk, load and swap samples during a build. It stops below 50 GB free.

## Limits

- **Display asleep.** Every fidelity, handoff and efficiency number was taken with the host display asleep. Frame-dependent values (rAF, moves per frame, coalescing, `click` and `type`, stream frame rate) describe a sleeping host. The awake rerun that E6 did is still to do. It was not attempted, because waking the display acts on the user's screen.
- **Shared machine.** The clean build shared the machine with E6's shippable build and other agents, at load 34.5 on average. Its wall time is an upper bound for this Mac.
- **Widevine.** Its absence and the Metal runtime-shader compile cost were not measured.
- **Not run here:** E9's input discriminator (AUCs). Its adapter drives Firefox; a Chromium adapter does not exist yet.
- **No Firefox handoff row.** E6's report has none to sit beside the Chromium row, and the Juggler screencast was not measured in this pass.
- **Not verified on Chromium:** the `Input.insertText` paste difference is from E11's driver rules.
