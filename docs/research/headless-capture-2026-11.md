# Capturing headless Firefox frames off the page's main thread

Date: 2026-11-02. Evidence and a recommendation, not requirements.

Issue: [#354](https://github.com/grisetio/live-web/issues/354). Builds on #298 and PR #353, the stream metrics on #305, E6 [#267](https://github.com/grisetio/live-web/issues/267) and the patch rules of #293.

## Question

The handoff stream takes each frame with `WindowGlobalParent.drawSnapshot`, which records a paint on the page's main thread. On #298's dense fixture, each frame stalls the page for 65–110 ms (#305). Where does headless Firefox 159 composite on macOS? Where can a patch read those composited frames without any work in the page's process? What does each option cost to carry, and what could a page notice?

This is a source reading only. No Firefox was built or run for it.

## Conditions

| Item | Value |
| --- | --- |
| Firefox source | `FIREFOX_159_0_RELEASE`, `9a2dc53c369c7ae5172018b35988e1d2ffeff402` (the pin in `engine/firefox/REVISION`). Line numbers below are at this commit, before live-web's patches |
| Build | `engine/firefox/mozconfig`: `aarch64-apple-darwin`, release, no GPU-process or WebRender overrides |
| Juggler reference | Playwright `v1.62.0` (the version `uv.lock` pins), `browser_patches/firefox`, base revision `f1b6c0f86b96`. Camoufox 0.5.8 carries Juggler from Playwright. Its copy was not compared line by line |
| Measurements | Only those already on #305 and E6. The per-frame costs below that are not from #305 are estimates, marked as such |

## Findings

### 1. Headless macOS composites with software WebRender in the parent process

- `MOZ_HEADLESS` makes `gfxPlatform::IsHeadless()` true (`gfx/thebes/gfxPlatform.cpp:1229-1236`).
- Headless force-disables hardware compositing (`gfxPlatform.cpp:2388-2392`). WebRender therefore runs in software (SWGL).
- Headless also force-disables the GPU process unless `layers.gpu-process.allow-headless` is set (`gfxPlatform.cpp:2345-2350`). That pref defaults to false (`modules/libpref/init/StaticPrefList.yaml:10521-10524`). The compositor and render threads run in the parent process. A comment refers to bug 1999136 as the work that would make the GPU process usable headless (`gfxPlatform.cpp:3103-3105`).
- For software WebRender, `wr_window_new` wraps the `RenderCompositor` in `SwCompositor` (`gfx/webrender_bindings/src/bindings.rs:2211-2218`). Without a native compositor, `SwCompositor` composites picture-cache tiles into SWGL's default framebuffer on its own composite thread (`gfx/wr/webrender/src/compositor/sw_compositor.rs:1198-1211`, `1913-1980`). It waits for that thread in `end_frame` (`1982-2009`), which WebRender calls inside `render()` (`gfx/wr/webrender/src/renderer/mod.rs:2028`).

### 2. On macOS the compositor widget is `InProcessCompositorWidget`, not `HeadlessCompositorWidget`

The issue and E6 name `HeadlessCompositorWidget` as the widget without a draw target. On macOS it is not used at all in this configuration:

- The in-process compositor session creates its widget with `CompositorWidget::CreateLocal` (`gfx/ipc/InProcessCompositorSession.cpp:39-46`).
- On macOS, `CreateLocal` always returns an `InProcessCompositorWidget` and ignores the `HeadlessCompositorWidgetInitData` that `HeadlessWidget` supplies (`widget/InProcessCompositorWidget.cpp:19-31`; `widget/headless/HeadlessWidget.cpp:131-135`).
- `InProcessCompositorWidget` forwards `StartRemoteDrawingInRegion` and `EndRemoteDrawingInRegion` to the `nsIWidget`, which is the `HeadlessWidget` (`InProcessCompositorWidget.cpp:71-86`).
- `HeadlessWidget` overrides neither, so it inherits `nsIWidget`'s default: no draw target (`widget/nsIWidget.h:1310-1319`, `widget/nsIWidget.cpp:1697-1699`).
- `HeadlessCompositorWidget` is reached only through `HeadlessCompositorWidgetParent`, i.e. with a GPU process. Playwright patches `CreateLocal` to return it on macOS for this reason (`bootstrap.diff`, the `widget/InProcessCompositorWidget.cpp` hunk).

`RenderCompositor::Create` then picks the compositor:
- The `AsHeadlessCompositorWidget()` branch does not apply, because `InProcessCompositorWidget` has no delegate (`gfx/webrender_bindings/RenderCompositor.cpp:202-206`; `widget/CompositorWidget.h:272`).
- Software WebRender on macOS skips the native compositor when headless (`RenderCompositor.cpp:208-213`).
- `RenderCompositorLayersSWGL::Create` returns `RenderCompositorOGLSWGL::Create` (`RenderCompositorLayersSWGL.cpp:29-36`), which has no compositor on macOS and returns null (`RenderCompositorOGLSWGL.cpp:47-101`).
- The result is `RenderCompositorSWGL` (`RenderCompositor.cpp:234`), as the issue says, but behind `InProcessCompositorWidget` → `HeadlessWidget`.

**The hook for macOS belongs in `HeadlessWidget`.** A patch to `HeadlessCompositorWidget` alone would never run on this host.

### 3. What `StartRemoteDrawingInRegion` and `EndRemoteDrawingInRegion` do headless today

Each composite on the render thread runs this sequence:
1. `RenderCompositorSWGL::BeginFrame` sets the dirty region to the whole buffer (`gfx/webrender_bindings/RenderCompositorSWGL.cpp:57-71`).
2. `StartCompositing` narrows it to WebRender's dirty rects. It allows a single update rect (`GetCompositorCapabilities`, `296-309`). It then calls `AllocateMappedBuffer` (`163-199`).
3. `AllocateMappedBuffer` asks the widget for a draw target with `StartRemoteDrawingInRegion`. Headless returns null, and the compositor logs `RenderCompositorSWGL failed mapping default framebuffer, no dt` once (`73-82`).
4. On failure, it installs a temporary SWGL framebuffer the size of the dirty bounds, and compositing proceeds into it (`188-198`). The composite work is therefore already done every frame. Only its result is discarded.
5. `CommitMappedBuffer` returns without calling `EndRemoteDrawingInRegion` when there is no draw target (`201-205`). With one, it releases the bits, flushes, and calls `EndRemoteDrawingInRegion(dt, dirtyRegion)` on the render thread (`236-245`).

A draw target from the widget therefore receives every composited frame. Only the dirty rect is written each frame, so the target must persist between frames. It must also be filled by one full composite when it is first created.

`ScheduleComposite` can force that full composite from the parent's main thread:
- `WebRenderLayerManager::ScheduleComposite` (`gfx/layers/wr/WebRenderLayerManager.h:121`) sends `ScheduleComposite` (`gfx/layers/ipc/PWebRenderBridge.ipdl:72`).
- `WebRenderBridgeParent::RecvScheduleComposite` calls `ScheduleForcedGenerateFrame` (`gfx/layers/wr/WebRenderBridgeParent.cpp:2359-2371`, `2387-2395`).
- That invalidates the rendered frame. Because `RenderCompositorSWGL` reports `redraw_on_invalidation`, the render backend sends `ForceRedraw` (`gfx/wr/webrender/src/render_backend.rs:2161-2166`), and the renderer redraws the whole framebuffer (`renderer/mod.rs:1182-1183`).
- It re-composites existing tiles. It sends nothing to the content process.

### 4. Where the page's frames come from

The page's process builds its display list and sends it to its `WebRenderBridgeParent`. The parent window's display list embeds that pipeline, and the render thread composites both in one frame. Juggler's screencast reads the page's pixels from the widget's draw target under Camoufox headless. That is evidence that the page's tiles reach this composite once a draw target exists.

**E6's blank page area is unexplained.** E6 called `drawWindow` with `DRAWWINDOW_USE_WIDGET_LAYERS | DRAWWINDOW_DRAW_VIEW | DRAWWINDOW_DO_NOT_FLUSH`. It got browser chrome, but a blank page area (`prototypes/honest-firefox/extension/experiment/parent.js`, PR #267).
- With `DRAW_VIEW`, `PresShell::RenderDocument` keeps the widget-layers path (`layout/base/PresShell.cpp:5049-5089`).
- `WebRenderBridgeParent::RecvGetSnapshot` forces a full render and reads back SWGL's framebuffer before `EndFrame` (`WebRenderBridgeParent.cpp:2110-2114`; `gfx/webrender_bindings/RendererOGL.cpp:205-215`, `263-284`).
- By this reading, the temporary framebuffer from step 4 should hold the page too.

Code reading does not settle why it did not. The first step of any prototype below is to check that a captured frame shows the page.

## Candidates

All compositor-side candidates need the same base: a persistent draw target behind `HeadlessWidget` while capture runs. They differ in how a frame is read out and how it reaches the Experiment.

| | A. Capture at the end of each composite, in-tree service | B. Draw target only, read with `drawWindow` widget layers | C. Playwright's screencast | D. Existing WebRender readbacks | E. New `CompositorBridgeParent` / `WebRenderBridgeParent` frame API |
| --- | --- | --- | --- | --- | --- |
| Where the frame is read | Render thread, after `EndRemoteDrawingInRegion`. The region is cropped on a background task queue | Render thread, in a forced full render with readback (`RecvGetSnapshot`) | Compositor thread polls `DrawTarget::Snapshot()` every 40 ms (`HeadlessCompositorWidget::PeriodicSnapshot`) | `CompositionRecorder` (`windowUtils.startCompositionRecording`), profiler screenshots, WebRender capture | Render thread, on request over a new IPDL message |
| How it reaches JS | XPCOM listener on the parent's main thread, JPEG already encoded | Canvas in the parent; encoded by the Experiment as today | `nsIScreencastService` → base64 JPEG on the main thread | Batch of data URIs at stop, the profiler buffer, or files on disk | New chrome API plus the same delivery as A |
| Patch size (estimate) | About 300 added lines in 7 files under `widget/headless`, 4 of them new | About 40 lines in `HeadlessWidget.{h,cpp}` | About 150 lines in `widget/` and about 690 lines of `juggler/screencast`. It depends on libwebrtc capture modules, which `bootstrap.diff` also patches | Same draw target as B | A's widget work plus `PWebRenderBridge.ipdl`, `WebRenderBridgeParent`, `RendererOGL` and a binding |
| Upkeep across releases | Low to medium. One stable seam: the `nsIWidget` remote-drawing virtuals and `RenderCompositorSWGL`'s use of them. The new files never conflict. Playwright has carried the same seam since 2020-07 with 9 commits to its capturer | Low for the patch. The path also relies on `drawWindow`, which already warns as deprecated for add-on principals (`dom/canvas/CanvasRenderingContext2D.cpp:6565-6568`) | High: libwebrtc patches and a 20 KB service | n/a | High: IPDL and hot `gfx/layers` code |
| Work in the page's process per frame | None | None | None | None | None |
| Other per-frame work | Crop copy under a mutex (estimate ≤ 0.5 ms at 2880×1600), scale and JPEG on a background thread (estimate 3–7 ms; #305 measured 6.7–7.1 ms for the parent's `OffscreenCanvas` JPEG), one array to JS | Chrome repaint and synchronous IPC on the parent's main thread. Then a forced frame, a full composite and a whole-window readback on the render thread. Then a canvas draw and the encode as today | Full-window copy-on-write snapshot every 40 ms whether or not anything changed. The render thread then copies on its next write. I420 conversion, JPEG, base64 | n/a | Forced frame per request |
| What a page could notice | Nothing directly. Indirectly: CPU contention, and render-thread time that delays the acknowledgement of the page's transactions | More than A: 30 forced frames a second interleave with the page's own frames | Juggler's stream added gaps on #298's animating fixture: 3–10 against 0–5 idle (#354). The source was not isolated | n/a | Like B |
| Fit | **Recommended** | Fallback if A's service proves costly to carry. First explain E6's blank result | Too costly to carry, and not measured as free | Ruled out: batch-only, profiler-only, or writes to disk | Ruled out: more churn than A for no gain |

Paint-driven `drawSnapshot` (a JSWindowActor on `MozAfterPaint`) was also considered. It only paints less often on the page's main thread, so it does not answer #354.

**Page-observable details common to A–E.**
- `MozAfterPaint` does not reach content: `dom.send_after_paint_to_content` is false (`StaticPrefList.yaml:5290-5293`).
- A forced composite carries no content transaction. It neither ticks the page's refresh driver nor changes its paint count.
- rAF timing follows vsync, which 0004 drives from a dispatch timer, not the compositor.
- WebGL runs in the parent when headless (`gfxPlatform.cpp:3103-3105`), and nothing here reads back GPU memory.
- The remaining channel is indirect. The page's refresh driver waits for acknowledgements of its pending transactions, so render-thread time per frame could in principle slow the page's frame rate. The same holds for CPU contention on a loaded host.

## Recommendation: candidate A

A removes the page-side stall by construction: no frame causes any work in the page's process. The patch adds no render-thread work beyond bookkeeping and a short mutex hold. A 50 ms gap needs the page's loop held for 40 ms or more (#305's reasoning), and nothing in A runs on that loop. Zero added long gaps on the dense fixture is therefore the expected result. It still has to be measured, because Juggler's compositor-side stream was not free for the page, and the cause of that was never isolated. If A leaves gaps, the isolation steps under Tests separate the capture, the encode and the delivery.

A also stops sending frames when nothing changes. #305 found the `drawSnapshot` stream cost about 30% of a core on a static page; A's cost on a static sign-in page should fall to near zero after the first frame.

### Patch plan

One patch, `0005-Capture-composited-headless-frames-for-a-chrome-listener.patch`, with the trailer `Live-Web-Gate: MOZ_HEADLESS_FRAME_CAPTURE`.

**`widget/headless/HeadlessFrameCapture.{h,cpp}` (new, about 220 lines).** A thread-safe refcounted object, one per top-level `HeadlessWidget`, created only when `MOZ_HEADLESS_FRAME_CAPTURE` is `1` in headless mode.
- **Idle state.** No buffer. `StartDrawing` returns null, which reproduces stock behaviour.
- **`Start(listener, intervalMs, quality)`** runs on the main thread.
  - It allocates a B8G8R8A8 buffer at the widget's client size and wraps it with `Factory::CreateDrawTargetForData(BackendType::SKIA, …)`, so `RenderCompositorSWGL`'s `LockBits` maps it directly.
  - It calls `GetWindowRenderer()->AsWebRender()->ScheduleComposite(wr::RenderReasons::WIDGET)` once, so the first composite fills the whole buffer.
- **`SetRegion(x, y, w, h, outWidth, outHeight)`.** The browser element's rect in device pixels, and the frame size.
- **`StartDrawing(region)`** runs on the render thread. It takes the mutex and returns the draw target. If the client size has changed, it reallocates the buffer and schedules one more forced composite.
- **`EndDrawing(region)`** runs on the render thread. It ORs the dirty region intersected with the capture region into a pending-dirty region and releases the mutex. If a frame is wanted, the region is dirty and the interval has passed, it dispatches a capture task. Otherwise it arms a delayed one.
- **The capture task** runs on a queue from `NS_CreateBackgroundTaskQueue` (`xpcom/threads/nsThreadUtils.h:1665`).
  - Under the mutex it copies the crop and clears the pending-dirty region.
  - Outside the mutex it scales with Skia, then encodes with `gfxUtils::EncodeSourceSurfaceAsBytes(…, ImageType::JPEG, u"quality=N")`. That function instantiates `nsJPEGEncoder` directly, without an XPCOM lookup (`gfx/thebes/gfxUtils.h:370-372`, `gfxUtils.cpp:1006-1050`).
  - It dispatches the bytes to the main thread.
- **Flow control.** One frame in flight. After a delivery, nothing is captured until the Experiment calls `RequestFrame()`. `RequestFrame()` with a pending-dirty region schedules a capture at once, which covers a change that composited while no frame was wanted.
- **`Stop()`** drops the buffer and the listener. `HeadlessWidget::Destroy` calls it too.

**`widget/headless/nsIHeadlessFrameCapture.idl` (new, about 30 lines).**
- `nsIHeadlessFrameListener.onFrame(in Array<octet> jpeg, in unsigned long width, in unsigned long height)`.
- `nsIHeadlessFrameCaptureSession`, with `setRegion(…)`, `requestFrame()` and `stop()`.
- `nsIHeadlessFrameCapture.start(in mozIDOMWindowProxy window, in nsIHeadlessFrameListener listener, in double intervalMs, in unsigned long quality)`.
- `start` finds the widget with `WidgetUtils::DOMWindowToWidget` (`widget/WidgetUtils.h:52`). It throws `NS_ERROR_NOT_AVAILABLE` when the gate is unset or the window is not headless.

**`widget/headless/components.conf` (new).** Registers the service for the parent process only.

**`widget/headless/moz.build`.** Adds `XPIDL_SOURCES`, `XPIDL_MODULE`, `XPCOM_MANIFESTS` and `HeadlessFrameCapture.cpp`.

**`widget/headless/HeadlessWidget.{h,cpp}`** (about 30 lines).
- Overrides `StartRemoteDrawingInRegion` and `EndRemoteDrawingInRegion`, forwarding to `mFrameCapture` when it exists and to `nsIWidget` otherwise.
- Creates `mFrameCapture` in `Create` (`HeadlessWidget.cpp:121-129`). It never changes afterwards, so the render thread reads it without a lock.
- Stops it in `Destroy` (`94-119`).
- 0001 and 0003 already patch these files: 0001 at `.cpp` lines 394 and 417, 0003 at `.cpp` 17 and 423 and `.h` 10 and 142. The new hunks go near `HeadlessWidget.cpp:8`, `94-129` and `236-238`, and near `HeadlessWidget.h:86-88` and `136`. `check-patches` refuses shared context, so it confirms the placement.

**Out of the patch.**
- Linux. GTK's `CreateLocal` does return `HeadlessCompositorWidget`, which would need the same forwarding.
- The GPU-process case.

### How the Experiment and driver use it

- **`src/live_web/firefox_driver.py`.** `PATCH_GATES` gains `MOZ_HEADLESS_FRAME_CAPTURE: "1"`. The driver strips inherited `MOZ_*` variables and sets `PATCH_GATES` at launch. With the gate set and no stream running, the patch allocates nothing.
- **`src/live_web/firefox_handoff.py`.** `stream_start` passes `source: "compositor"` when the build's manifest lists the gate, and `"snapshot"` otherwise. It keeps `STREAM_SNAPSHOT_SPACING` for the fallback.
- **`stream_parent.js`.** A second stream class:
  - It starts the session for `entry.win`. It sets the region from `browser.getBoundingClientRect()` × `win.devicePixelRatio`, and the frame size from today's `scale`. It updates the region when the browser element resizes.
  - On `onFrame` it sends the same binary frame as today, with the browser box's CSS size as `width` and `height`, so `forward_input`'s mapping is unchanged. It calls `requestFrame()` once the channel queue is under `QUEUED_FRAMES`.
  - It falls back to the `drawSnapshot` stream if the service is missing, `start` throws, or no first frame arrives within a short deadline.
  - `stream_start` reports which source runs.
- **Runtime data.** Frames stay in memory, and capture runs only between `stream_start` and `stream_stop`, as `docs/decisions.md` requires.

### Tests

**Browser-free.**
- `engine/firefox/check-patches FIREFOX_159_0_RELEASE` exits 0 with 0005 alone, in every pair, and in both full orders at `--fuzz=0`. `test_the_series_keeps_the_rules` covers the gate trailer, the `MOZ_HEADLESS_` prefix and the gate being read.
- The canary applies 0005 to beta and the next ESR.
- `tests/test_firefox_handoff.py`: the driver asks for the compositor source only when the manifest lists `MOZ_HEADLESS_FRAME_CAPTURE`, and the snapshot source with its spacing otherwise.

**Live, on the pinned patched build (opt-in, as today).**
1. **Behaviour (`tests/firefox_build_support.py`, `BEHAVIOURS`).** With the gate set, a stream of a loopback page with a known colour block delivers frames whose centre pixel matches it. This is also the check for E6's blank-page question.
   - Without the gate, `start` refuses.
   - On Mozilla's build the contract is absent, so `test_each_behaviour_fails_on_mozillas_build` holds.
2. **Dense fixture (#354's acceptance).**
   - `DENSE` at 30 fps, display awake, with `stream_start` reporting the compositor source.
   - Long gaps per minute while streaming equal idle (0 on this host).
   - rAF and 10 ms timer lateness p95 within the idle range, with #298's display-awake check.
   - This replaces `ADDED_LONG_GAPS_PER_MINUTE` for the compositor source. The bound stays for the snapshot fallback.
3. **Animating fixture.** At least 29.5 fps, and a `pointerdown`-to-frame median of 24 ms or less. Stream CPU is recorded on #305.
4. **No viewer.** `cpu_idle_1` and `cpu_idle_20` with the gate set match the gate unset.
5. **Detection.** The detection page with the gate set and no stream matches Mozilla's build.
6. **Isolation, only if 2 fails.** Rerun the dense fixture with:
   - capture but no encode;
   - encode but no delivery;
   - the full path.

   This separates render-thread hold, background CPU and parent main-thread work.

### Risks

- **The page's tiles might be missing from the buffer**, as in E6's widget-layers readback. Juggler's screencast argues against it. Behaviour test 1 settles it before anything else.
- **Indirect page effects.** The mutex hold and CPU contention could delay the page's transaction acknowledgements. Expected well under a frame, but Juggler's 3–10 gaps show this kind of stream is not free by default. Tests 2 and 6 cover it.
- **Headless GPU process (bug 1999136).** If Mozilla enables it, compositing moves to the GPU process through `HeadlessCompositorWidget`, and `HeadlessWidget`'s hook stops running.
  - The behaviour test fails at that release, and the stream falls back to `drawSnapshot`.
  - The fix would need the hook in `HeadlessCompositorWidget`, and frames would have to cross from the GPU process to the parent.
- **Memory while streaming.** One buffer for the streamed window: about 3.7 MB at 1366×683 and DPR 1, or about 21 MB at the identity's 1440×900 and DPR 2. It is freed at stop.
- **What the stream shows.** It shows the composited page, so it includes compositor-driven animations and scroll that `drawSnapshot` repainted itself. Popups in their own widgets stay out, as they do today (#213).
- **Upkeep.** About 300 lines, most of them in new files. Each release needs `check-patches`, the canary and behaviour test 1.

## Sources

- Firefox `9a2dc53c369c7ae5172018b35988e1d2ffeff402`: every file and line cited above.
- Playwright `v1.62.0`:
  - `browser_patches/firefox/patches/bootstrap.diff`: the `widget/InProcessCompositorWidget.cpp`, `widget/headless/HeadlessCompositorWidget.{h,cpp}` and `widget/headless/HeadlessWidget.{h,cpp}` hunks;
  - `browser_patches/firefox/juggler/screencast/` (685 lines);
  - the history of `HeadlessWindowCapturer.cpp`: first added 2020-07-14, 9 commits since.
- #305: [`drawSnapshot` stream measurements](https://github.com/grisetio/live-web/issues/305#issuecomment-6574391939) and [cost-spaced snapshots](https://github.com/grisetio/live-web/issues/305#issuecomment-6574915728).
- E6 report and prototype on PR #267.
