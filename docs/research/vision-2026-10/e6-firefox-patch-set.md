# E6: a patched Firefox 159 that presents the user's machine

Date: 2026-10-30. Evidence, not requirements.

E5 ([#252](https://github.com/grisetio/live-web/pull/252)) drove Mozilla's unbranded Firefox 159 build headless and found impossible or inconsistent signals. E9 ([#256](https://github.com/grisetio/live-web/pull/256)) and E2b ([#261](https://github.com/grisetio/live-web/pull/261)) measured them against E4's, E2's and the user's own record. Under the identity decision (#259), the browser presents the user's machine and may be any real release of what it claims to be. E6 builds that release from source on this Mac, adds the smallest patch set that removes the remaining signals, and measures what owning the build costs. It also checks what can carry the handoff stream without Juggler.

| Component | Identifier |
| --- | --- |
| live-web | branch `research/e6-firefox-patch-set` from `research/e2b-user-reference` (`1307bb0`, which carries #252, #255, #256 and #261) |
| Source | `mozilla-firefox/firefox` `2ddd48ebdb95d109fdc666d23a0c5d2330225b39` on `release`, the git form of mozilla-release `1f8ec98e42ab90c799bf3f0135134f5783218b72` that E5's add-on-devel build used |
| Reference build | E5's Firefox 159.0 add-on-devel DMG, buildid 20261026204222, re-verified |
| Local builds | the same source in Mozilla's add-on-devel configuration, which Mozilla builds without PGO or LTO, without API keys: once unpatched ("local stock") and once with the patches ("patched"). Then once patched in Mozilla's shippable configuration, with cross-language ThinLTO and Mozilla's own PGO profile ("shippable") |
| Toolchain | Mozilla's bootstrapped clang 22.1.8, MacOSX26.5.sdk and node; Rust 1.91.0 from rustup for add-on-devel, and 1.95.0, Mozilla's version, for shippable |
| Host | macOS 26.5, Apple M4 Pro, 12 cores, 24 GiB; the user was using it; builds ran at `-j10` (add-on-devel) and `-j4` (shippable) alongside other agents' work |
| Capture | the user's reference record, read for machine values and aggregates only |

Everything ran headless on loopback fixtures with temporary profiles. Nothing posted global input, created displays or prompted for permissions.

## Patch set

Prefs and launch configuration were tried first. A patch was added only where they could not produce the value. The patches are `engine/firefox/patches/0001–0003`: 132 added lines and 3 removed, in five files.

| Goal | Means | Patch size |
| --- | --- | --- |
| a. press `buttons` and `pressure` | patch 0001 | 9 lines in `HeadlessWidget` |
| b. screen size, available screen, devicePixelRatio | stock: `MOZ_HEADLESS_WIDTH`/`HEIGHT` and `layout.css.devPixelsPerPx` | none |
| b. colour depth and HDR | patch 0002 | 18 lines in `HeadlessScreenHelper` |
| c. HTML5 drag and drop | patch 0003 | 105 lines in `HeadlessWidget` and `nsDragService.mm` |
| d. input with APZ on | driver: wait out Gecko's input guard | none in Firefox |

### a. Held buttons and pressure

**Cause.** The Cocoa widget fills `mButtons` from `[NSEvent pressedMouseButtons]` on every mouse event, so a press reports the button it holds. `HeadlessWidget::SynthesizeNativeMouseEvent` never set `mButtons`. Every `pointerdown` and every move while held therefore reported `buttons` 0, and `ComputeMouseButtonPressure` derived `pressure` 0 from that.

**Patch 0001.** The headless widget keeps the pressed-button state across synthesized events, sets the button's bit on down and clears it on up, then copies it into `mButtons`. The state is per process, like the system state Cocoa reads.

**Result** (patched build, the capture's identity, APZ on):

| Event | Official and local stock | Patched | Capture |
| --- | --- | --- | --- |
| `pointerdown` | buttons 0, pressure 0 | buttons 1, pressure 0.5 | 1 / 0.5 |
| moves while held (10) | 0 / 0 | 1 / 0.5 | n/a in capture; spec: 1 / 0.5 |
| `mousemove` while held | buttons 0 | buttons 1 | n/a |
| `pointerup`, `click` | 0 / 0 | 0 / 0 | 0 / 0 |

### b. Screen from the identity

**What stock already does.** Headless Firefox takes its screen size in device pixels from `MOZ_HEADLESS_WIDTH` and `MOZ_HEADLESS_HEIGHT`. Fingerprinting protection's baseline derives the available screen from it for macOS (`GetSpoofedScreenAvailSize`: `availTop` 25, `availHeight` = height − 76), so that part needed nothing. `layout.css.devPixelsPerPx` sets the CSS-to-device scale. With the screen given in device pixels at twice the CSS size, stock presents devicePixelRatio 2, the matching screen and available screen in CSS pixels, `resolution: 2dppx`, and window coordinates that agree with them.

**What needed a patch.** `HeadlessScreenHelper` hard-codes depth 24 and HDR off. On Cocoa, depth comes from the window depth, capped at 30, and HDR needs depth above 24 plus EDR headroom. Patch 0002 reads `MOZ_HEADLESS_COLOR_DEPTH` and `MOZ_HEADLESS_HDR` beside the existing size variables. Unset, they keep 24 and off.

A first version also took the scale from the environment and overrode `GetDefaultScaleInternal` and `GetDesktopToDeviceScale`, as Cocoa does. That exposed a latent headless defect: `HeadlessWidget::Resize` treats desktop pixels as device pixels, so every window came out at half size. The pref route avoids that path and needs no code, so the scale part was dropped.

**Result.** With the capture's identity, the probe compared screen, available screen, colour depth, pixel depth, devicePixelRatio, window size and position, and the `resolution`, `color` and `video-dynamic-range` queries to the identity. It found no mismatch. The window fits inside the screen.

**Half pixels.** At devicePixelRatio 2, driver moves at half-CSS-pixel steps arrive on half pixels. 50% of `pointermove` and coalesced coordinates were x.5 in the probe. In the E2b runs below, arms that move in sub-pixel steps land on half pixels as often as the capture does. `mousemove` and `click` stay integral, as Firefox reports them on real hardware. At devicePixelRatio 1 there were none (E2b: 0%).

An earlier probe reported no half pixels even with the pref. Its steps only produced fractions of 0 and 0.75, which round to even device pixels at scale 2. The fixed probe moves in 0.5 CSS steps.

### c. HTML5 drag and drop

**Cause.** On macOS, `nsDragSession::InvokeDragSessionImpl` starts an AppKit dragging session from `gLastDragView`, the `ChildView` that received the last mouse-down. A headless window has no `ChildView`, so the session failed at once. Content saw `dragstart`, `pointercancel` and `dragend` immediately, then the rest of the gesture as ordinary moves, `pointerup`, `mouseup` and `click`. No real Mac produces that. `MockDragService` is only built with tests and marks its events as synthesized for tests, so it is not an option.

**Patch 0003.** In headless mode the Cocoa drag service keeps the session's transferables instead of calling AppKit, and reads data from them, as it already does for drags inside Gecko. While a session is open, the headless widget turns synthesized moves and the release into what `ChildView` sends during an AppKit drag:
- The first move becomes `eDragEnter`. Later moves become `eDragOver`, after firing `drag` at the source and clearing `canDrop`, as `-doDragAction:` does.
- After each enter or over, it records the operation `-doDragAction:` would return to AppKit, including the drag action that the content process reports back.
- On release, if the last operation was none, it sends `eDragExit`, as AppKit's `draggingExited:` does. Otherwise it sends `eDrop`, which still turns into `eDragExit` when `canDrop` is false.
- It then sets the end point and drop effect and ends the session, as `-draggingSession:endedAtPoint:operation:` does.

The first version always sent `eDrop`. For a remote target the parent sets `canDrop` true, and the content process refused the drop silently, so the no-drop case ended without the final `dragleave`.

**Result:**

| Case | Official | Patched |
| --- | --- | --- |
| Drop target that accepts | `dragstart`, `pointercancel`, `dragend` at once; then moves, `pointerup`, `mouseup`, `click`; no drop | `dragstart`, `pointercancel`, `drag`/`dragenter`/`dragover`/`dragleave` while moving, `drop` with the payload and `text/plain`, `dragend` with `dropEffect` move |
| Target that refuses | same as above | the same stream, ending with `dragleave` on the target and `dragend` with `dropEffect` none |
| Mouse events after the drop | `pointerup`, `mouseup`, `click` | none; a later click on a fresh page is delivered |

All drag events were trusted. `buttons` is 0 on `drag` and `dragover`, as Cocoa leaves it. `dragover` followed the driver's 8 ms move cadence.

**Limits:**
- AppKit also repeats `draggingUpdated:` while the pointer rests. The patch fires `dragover` only on moves, and that cadence could not be measured without global input.
- Option and Command change the action on a Mac. The driver sends no modifiers during drags, so the action is always move.
- One or two moves can reach content between `dragstart` and the start of the parent session, because content starts the drag over IPC. Real e10s Firefox has the same window. How often a human's 120 Hz moves land in it was not measured.

### d. Input with APZ on

E5 turned APZ off because clicks after navigation were lost. The cause is not APZ. Gecko's input-event security guard (`nsPresContext::UserInputEventsAllowed`) ignores user-action events until the document has seen 3 refresh ticks and 100 ms since it started loading (`dom.input_events.security.*`). It is stock behaviour that a human never reaches.

| Stress case, APZ on, 20 trials | Official, E5 driver | Patched, E5 driver | Patched, guard prefs 0 | Patched, guard-aware driver | Official, guard-aware driver |
| --- | --- | --- | --- | --- | --- |
| Click right after an unsettled navigation | 9 | 0 | 20 | 20 | 20 |
| Click during a wheel scroll | 20 | 20 | 20 | 20 | 20 |
| 20 rapid clicks | 20 | 20 | 20 | 20 | 20 |
| First click in a new window (3) | 3 | 3 | 3 | 3 | 3 |

With APZ off, the official build delivered 3 of 20 unsettled clicks. Settled clicks were 20 of 20 after load and 20 of 20 after scrolling, with APZ on, on both builds.

The driver change is in the prototype extension, not in Firefox. Before the first press or key in a document, an isolated-world script waits for 3 animation frames and 120 ms after the navigation's `responseStart`. The background script then remembers that the tab is ready until its next top-level commit, so later input pays nothing. Nothing is visible to the page.

**Separate defect, not fixed.** E2's capture harness stalls on honest Firefox in some launches. In the scroll section, content receives every native wheel event over the scroller, trusted and not prevented, yet `scrollTop` never moves. Less often a target press does not advance. It happened with APZ on and off, with and without the identity, on the official build, and with the committed extension. The first launch in a Python process usually passed, and adding 500 ms probes made failing seeds pass. E2b replaced 7 honest launches for what is probably the same cause. Not root-caused. The E2b runs below ran each launch in its own process.

## Nothing else detectable

`experiments.py`'s detection page compares globals, navigator, permissions, media and EME, CSS, fonts, WebGL, Intl, extension probes and the screen across builds:

| Comparison | Differences |
| --- | --- |
| Official vs local stock vs patched, no identity | none apart from rAF median noise (8.32 vs 8.34 ms) |
| Same three with the capture's identity | official and local stock: none. Patched vs both: `screen.colorDepth` and `pixelDepth` 24 → 30, `(color: 8)` → `(color: 10)` |
| Driven vs undriven, patched | window geometry the driver chose and `hasFocus`, as in E5 |
| Shippable vs add-on-devel patched vs official, with and without the identity (display asleep) | shippable vs add-on-devel: none apart from rAF noise (135.7–139.2 ms on all three builds). Shippable vs official: the same colour-depth values as add-on-devel |

The E6 probe gave the shippable build the same results for a–d as the add-on-devel build: press and held buttons 1 / 0.5, half-pixel moves, the drop and no-drop streams, no identity mismatch and 20 of 20 settled clicks.

So with the identity, stock already presents devicePixelRatio 2, the screen and the available screen. The only page-visible changes from the patches are the colour depth and HDR values the identity sets, plus the input and drag behaviour described above. Without identity variables, the patched build presents exactly what the official build does.

### New finding: headless frames follow the host display's power state

E2b found that headless Firefox takes its frame rate from the host's display. E6 found the other side of that. When the Mac's display slept during the user's absence, headless frames slowed to about 130 ms on every build:

| Host display | Official | Patched |
| --- | --- | --- |
| Awake | rAF median 8.34 ms | 8.34 ms |
| Asleep | 128–132 ms | 128–132 ms |
| Asleep, `layout.frame_rate` 120 | not measured | 54–59 ms |

Firefox already disables App Nap for its parent process (`NSAppSleepDisabled`), so App Nap alone does not explain it. With the display asleep, `layout.frame_rate` swaps vsync for a software timer, but that timer still ran at under half the requested rate. This was not root-caused. No real display presents 8 Hz frames, so the identity is impossible while the host display sleeps. Any agent left running on an idle Mac would show it. The patch set does not address it. A fix needs to understand what throttles the timer, or to drive the refresh rate from the identity rather than from the host.

## E2b and E9 against the capture

E2's capture harness was driven through E9's adapter with E2b's arms: glide, hf-1.00 and today-click-type, 5 runs each. It used the patched add-on-devel build, the capture's identity and APZ on. Each launch ran in its own process (see d). One of 16 launches was replaced after a timeout, against 7 in E2b. E9's separator summary and E2b's `score-reference` read the records. Only aggregates are reported.

A first batch ran while the host display slept. Its frames ran at 98–139 ms, so its frame-dependent signals and AUCs describe the sleeping host, not the build (see the new finding above). The batch below was rerun with the display awake.

| Signal | Capture | E2b, official 159 | E6, patched + identity |
| --- | --- | --- | --- |
| rAF interval p25 / p50 / p75 (ms) | 8.18 / 8.32 / 8.44 | 8.24 / 8.34 / 8.36 | 8.20 / 8.32 / 8.38 |
| Moves per frame | 1: 95.6%, 2: 4.4% | 1: 97.7%, 2: 2.3% | 1: 98.1%, 2: 1.9% |
| Move delay after frame p25 / p50 / p75 (ms) | 2.1 / 4.3 / 6.4 | 2.3 / 4.2 / 6.2 | 2.2 / 4.2 / 6.2 |
| Moves with more than 1 coalesced event | 3.6% | 6.7% | 5.8% |
| `pointerrawupdate` per move | 1.036 | 1.071 | 1.084 |
| `pointerdown` buttons / pressure | 1 / 0.5 | 0 / 0 | 1 / 0.5 on all 600 |
| Move pressure, width, height | 0, 1, 1 | 0, 1, 1 | 0, 1, 1 |
| `pointerType` / `mozInputSource` | mouse / 1 | mouse / 1 | mouse / 1 |
| Timestamps with fractional ms | frames 98.5%; input 0% | 98%; 0% | 98%; 0% |
| devicePixelRatio / moves on half pixels | 2 / 73% | 1 / 0% | 2 / 30%: glide 76%, today-click-type 75%, hf-1.00 0% |
| Trusted events | all | all | all |

The press now matches the capture and the spec. The display identity, devicePixelRatio 2 with half-pixel moves, now matches too. The other engine signals stay where E2b had them.

hf-1.00 has no half-pixel moves because its generator emits whole CSS pixels. At devicePixelRatio 2, that leaves every odd device pixel unused, which the capture never shows. The driver, not Firefox, has to supply sub-pixel positions. The other arms already land on half pixels as often as the capture (73%).

Each cell gives the linear AUC with its 95% group-bootstrap CI and the permutation p-value. Key cells add `n detect`. E2b's official-build values are in brackets.

| Arm | Pointer motion | Pointer all | Keys motion | Keys all |
| --- | --- | --- | --- | --- |
| glide | 1.00 [1.00–1.00] p 0.005 (1.00) | 1.00 [1.00–1.00] p 0.005 (1.00) | 0.77 [0.60–0.93] p 0.050, 3 (0.75) | 0.85 [0.70–0.97] p 0.025, 2 (0.82) |
| hf-1.00 | 0.94 [0.85–0.98] p 0.010 (0.96) | 0.98 [0.95–1.00] p 0.010 (0.98) | 0.61 [0.37–0.89] p 0.308, 45 (0.63) | 0.57 [0.36–0.83] p 0.363, 93 (0.68) |
| today-click-type | 1.00 [1.00–1.00] p 0.005 (1.00) | 1.00 [1.00–1.00] p 0.005 (1.00) | 1.00 [1.00–1.00] p 0.005, 2 (1.00) | 1.00 [1.00–1.00] p 0.005, 2 (1.00) |

Every arm agrees with E2b's official build to within the CI. The patches and the identity neither add nor remove separation: the motor model still sets the motion AUC, and E2b's key verdicts hold. Among engine features, per-hop `frame_ms` still separates hf-1.00 at 0.92 alone (E2b: 0.95). In the sleeping-display batch, hf-1.00 pointer motion rose to 1.00, and `frame_ms` and `move_phase_ms` each separated it at 1.0 alone.

## Efficiency

E9's adapter ran E4's page set, definitions and default settings. It opens 1440×900 windows and turns ML form autofill off, as in E9's second series. Each value is the median of three rounds, with the range in brackets. There were two series:
- **Display awake.** Rounds alternated between the official build and the local add-on-devel build, then the official build with the identity ran. The 1-minute load average was 2–5, then 4–29.
- **Display asleep.** After the shippable build, the host display had slept, so its frames ran at the slow rate described above. Rounds alternated between the shippable build and the add-on-devel build under the same conditions, at a load of 10–20 while E13's Chromium build shared the Mac. Frame-bound timings (`open_input_ready`, `click`, `type` and cold start) in this series are not comparable with the awake series. Memory and the other command timings are.

Configurations:
- **Official**: Mozilla's add-on-devel 159.0 with E9's configuration (APZ off, no identity).
- **Official + identity**: the same build, the capture's identity, APZ on and the guard-aware driver.
- **Add-on-devel, patched**: the local add-on-devel build with the patches, configured the same way.
- **Shippable, patched**: the local shippable build with the patches, configured the same way (see Ownership cost).

| Metric | Official | Official + identity | Add-on-devel, patched | Add-on-devel, patched (asleep) | Shippable, patched (asleep) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cold start, fresh profile (ms) | 1312.1 (1303.0–4666.2) | 2146.6 (1341.7–2806.6) | 1938.0 (1654.3–2009.1) | 3320.8 (3214.1–3329.0) | 2852.8 (2814.9–2872.2) |
| Cold start, reused profile, median (ms) | 1057.2 (1053.7–4314.7) | 1431.3 (1279.8–1493.0) | 1386.8 (1109.6–1390.1) | 3432.1 (3017.8–3443.9) | 3062.9 (3033.5–3098.1) |
| 1 tab(s): footprint (MiB) | 549.9 (544.6–566.3) | 600.0 (598.1–642.6) | 597.2 (596.2–601.3) | 671.3 (653.4–677.1) | 685.7 (680.3–701.5) |
| 1 tab(s): summed RSS (MiB) | 1690.3 (1524.4–1695.8) | 1683.0 (1415.7–1747.5) | 1180.8 (1179.4–1182.8) | 1232.9 (1206.3–1250.7) | 1280.5 (1193.7–1301.9) |
| 1 tab(s): processes | 9 | 9 | 9 | 10 (9–10) | 10 (9–10) |
| 1 tab(s): idle CPU (% of a core) | 3.2 (2.6–7.1) | 3.4 (1.9–5.6) | 6.5 (4.0–8.4) | 0.5 (0.5–0.6) | 0.5 (0.4–0.6) |
| 5 tab(s): footprint (MiB) | 858.8 (855.5–876.4) | 992.2 (983.3–1083.4) | 1085.8 (1066.5–1090.9) | 1056.8 (1025.0–1067.1) | 1055.9 (1023.5–1088.1) |
| 5 tab(s): summed RSS (MiB) | 2508.6 (2168.0–2527.4) | 1981.8 (1885.6–2736.1) | 1880.2 (1763.8–1884.6) | 1849.0 (1696.1–1858.6) | 1871.2 (1684.8–1903.6) |
| 5 tab(s): processes | 12 | 12 | 12 | 12 | 12 |
| 5 tab(s): idle CPU (% of a core) | 1.6 (1.3–1.8) | 1.2 (0.9–1.3) | 1.5 (1.3–1.9) | 0.8 (0.7–1.1) | 0.7 (0.7–0.8) |
| 10 tab(s): footprint (MiB) | 1064.6 (1053.3–1081.1) | 1452.4 (1403.8–1503.0) | 1504.0 (1502.8–1507.5) | 1473.1 (1432.2–1505.9) | 1420.6 (1416.7–1512.4) |
| 10 tab(s): summed RSS (MiB) | 2498.1 (2389.1–2735.5) | 2590.6 (2289.9–3160.1) | 2244.8 (2190.3–2301.8) | 2000.4 (1886.9–2074.1) | 1981.3 (1904.3–2331.3) |
| 10 tab(s): processes | 12 | 12 | 12 | 12 | 12 |
| 10 tab(s): idle CPU (% of a core) | 3.4 (3.2–3.5) | 2.7 (2.6–3.3) | 3.2 (2.4–3.5) | 1.7 (1.7–1.7) | 1.8 (1.6–1.8) |
| 20 tab(s): footprint (MiB) | 1535.2 (1505.5–1535.4) | 2365.1 (2260.5–2370.2) | 2372.4 (2357.4–2401.1) | 2373.6 (2322.5–2378.9) | 2288.6 (2285.5–2339.5) |
| 20 tab(s): summed RSS (MiB) | 2971.5 (2875.6–3194.6) | 3181.3 (2608.2–3885.1) | 2879.9 (2676.7–3066.5) | 2777.9 (2416.2–2899.9) | 2664.5 (1851.5–2719.1) |
| 20 tab(s): processes | 12 | 12 | 12 | 12 | 12 |
| 20 tab(s): idle CPU (% of a core) | 5.4 (5.1–6.1) | 3.8 (3.7–4.2) | 4.5 (4.4–6.0) | 3.2 (2.7–3.5) | 2.4 (2.3–3.7) |
| Tabs per GiB, marginal | 20.7 (20.3–21.3) | 11.3 (11.0–12.1) | 11.2 (11.0–11.3) | 11.5 (11.4–11.8) | 12.2 (12.0–12.2) |
| Tabs per GiB, total | 13.3 (13.3–13.6) | 8.7 (8.6–9.1) | 8.6 (8.5–8.7) | 8.6 (8.6–8.8) | 8.9 (8.8–9.0) |
| `open` median (ms) | 23.9 (18.7–24.5) | 18.3 (16.0–26.1) | 18.4 (16.7–18.6) | 19.3 (18.1–19.5) | 16.5 (16.3–16.6) |
| `open` p95 (ms) | 28.2 (24.8–29.1) | 28.6 (20.8–160.3) | 23.8 (23.2–26.2) | 27.2 (25.9–34.7) | 25.1 (24.2–32.3) |
| `open_input_ready` median (ms) | 156.6 (156.5–158.2) | 156.3 (155.8–157.7) | 156.0 (155.4–156.3) | 445.1 (439.7–476.5) | 452.1 (387.0–456.5) |
| `open_input_ready` p95 (ms) | 161.4 (161.2–170.0) | 163.1 (159.8–214.2) | 160.1 (159.7–162.2) | 564.3 (521.4–584.9) | 578.9 (562.3–585.7) |
| `observe` median (ms) | 8.3 (5.0–9.9) | 5.7 (5.5–6.3) | 7.1 (6.1–7.2) | 6.1 (5.6–6.8) | 4.5 (4.3–4.6) |
| `observe` p95 (ms) | 13.8 (10.7–14.4) | 10.1 (9.0–26.3) | 9.0 (8.1–9.1) | 17.7 (14.7–22.1) | 10.9 (10.3–38.6) |
| `click` median (ms) | 189.0 (188.2–189.2) | 183.1 (182.6–203.7) | 182.7 (182.5–184.4) | 581.9 (581.4–596.3) | 586.5 (585.9–586.5) |
| `click` p95 (ms) | 194.1 (192.4–203.1) | 191.2 (190.1–273.9) | 189.6 (187.9–190.1) | 634.4 (610.0–673.3) | 673.1 (618.7–693.0) |
| `type` median (ms) | 176.8 (171.1–177.5) | 171.5 (169.2–185.8) | 172.7 (171.5–174.4) | 277.8 (276.2–279.4) | 275.2 (272.1–276.1) |
| `type` p95 (ms) | 195.3 (181.5–200.9) | 179.8 (177.2–354.7) | 178.7 (176.0–210.7) | 335.0 (333.7–339.7) | 328.6 (325.8–335.7) |
| `get_attribute` median (ms) | 2.2 (1.7–2.4) | 1.8 (1.5–2.0) | 2.0 (1.7–2.1) | 1.5 (1.4–1.8) | 1.4 (1.3–1.5) |
| `get_attribute` p95 (ms) | 3.7 (3.5–4.1) | 4.1 (3.2–13.2) | 3.3 (2.9–5.5) | 7.7 (2.9–16.0) | 5.4 (3.5–9.9) |

Reading:
- **The identity costs memory; the patches don't.** At 20 tabs, footprint rises from 1535 to 2365 MiB with the identity on the official build, and the patched build matches that at 2372 MiB. devicePixelRatio 2 quadruples the device pixels behind every 1440×900 window. Marginal tabs per GiB fall from 20.7 to 11.3. A smaller identity window or a lower devicePixelRatio would recover it, but the window and the ratio are what the identity presents.
- **Commands do not slow down.** `open`, `observe`, `click`, `type` and `get_attribute` are equal or faster with APZ on, identity and patches. The input-guard wait is paid once per document, and E4's command loop never sees it.
- **Cold start.** Cold start with the identity is 1.4–2.1 s against 1.06–1.31 s, on both the official and the patched build, so it comes from the identity configuration rather than the patches. The cause was not investigated.
- **The shippable build is faster and slightly smaller.** Against the add-on-devel build under the same conditions, cold start is 11–14% faster, `open` 15% and `observe` 26%. Footprint at 20 tabs is 4% smaller (2289 against 2374 MiB), and idle CPU at 20 tabs falls from 3.2% to 2.4% of a core. Frame-bound commands are equal, because the frame clock sets them.

## Handoff stream without Juggler

Today the handoff streams the tab through Camoufox's Juggler screencast. Stock Firefox offers three capture paths that the Experiment can reach without Juggler:

| Path | What it is | On the patched shippable build |
| --- | --- | --- |
| Experiment `drawSnapshot` | `WindowGlobalParent.drawSnapshot` at the viewer's scale, encoded to JPEG through an `OffscreenCanvas` | works |
| `tabs.captureTab` | the WebExtension API, which calls the same `drawSnapshot` and returns a base64 data URL | works, with the same frames |
| Widget readback | `drawWindow` with `DRAWWINDOW_USE_WIDGET_LAYERS` on the browser window, i.e. the compositor's output | unusable: it draws the browser chrome, but the page area stays blank. All 150 frames were byte-identical while the page took 5 clicks |

A compositor-level stream needs an engine patch. Juggler gets compositor frames from Playwright's patch, which gives the headless compositor widget a Skia draw target and snapshots it every 40 ms: about 150 lines in `widget/headless`, plus a 20 KB screencast service. Stock headless has no such target, and its log reports `RenderCompositorSWGL failed mapping default framebuffer`.

The probe, `e6_stream.py` with `fixtures/e6-stream.html`, sets up each run as follows:
- It launches with the identity and APZ on, and streams the tab at its CSS size (1497×864) at JPEG quality 70 to the driver over the loopback WebSocket.
- The receiver decodes every frame in memory.
- Each run has 6 s idle, then 10 s of streaming without input, then 20 clicks forwarded on the native input path.
- Each click toggles a square on the page. Latency runs from the page's `pointerdown` to the first received frame that shows the change.
- The fixture animates continuously.

The host display was asleep, so the page drew about 9 frames per second. Each column has three runs unless marked otherwise.

| Metric | `drawSnapshot`, 30 fps cap | `captureTab`, 30 fps cap | `drawSnapshot`, back to back (2 runs) | `captureTab`, back to back |
| --- | ---: | ---: | ---: | ---: |
| Frames per second | 30.2 (30.2–30.3) | 30.2 (30.1–30.3) | 272 (265–278) | 293 (268–298) |
| Capture + encode per frame, median (ms) | 1.6 + 4.8 | 6.0 together | 0.8 + 2.5 | 3.0 together |
| Frame size (KB) | 24.9 | 24.8 | 24.9 | 24.8 |
| `pointerdown` to frame at the receiver, median (ms) | 24.0 (21.7–31.5) | 19.8 (18.4–24.9) | 4.8 (4.8–4.8) | 6.1 (6.0–20.2) |
| `pointerdown` to frame, p95 (ms) | 38.1 (36.8–38.9) | 35.6 (34.9–37.0) | 6.0 (5.5–6.5) | 6.9 (6.7–66.4) |
| Clicks with no frame showing them | 0 of 60 | 0 of 60 | 0 of 40 | 0 of 60 |
| Firefox CPU, idle → streaming (% of a core) | 20.0 → 27.8 | 19.4 → 27.5 | 18.0 → 109.8 | 15.4 → 107.1 |
| Receiver CPU, decoding included (% of a core) | 2.0 | 1.9 | 9.8 | 8.9 |

The background page's clock has whole-millisecond resolution, so `captureTab`'s time covers the capture, the encoding and the data-URL round trip together.

What the page saw, idle against streaming, over all 11 runs:

| Signal | Idle | Streaming |
| --- | --- | --- |
| `visibilitychange`, `focus`, `blur`, `resize`, `scroll`, `pagehide`, `pageshow`, `freeze`, `resume` | none | none |
| IntersectionObserver and ResizeObserver callbacks | none | none |
| Window and screen size, devicePixelRatio, `visibilityState`, `hasFocus` | unchanged | unchanged |
| Long tasks | 0 | 0 |
| 10 ms timer lateness, p95 | 1 ms | 1 ms |
| rAF rate | 7.8–10.8 Hz | 8.5–12.5 Hz |

Reading:
- **The best option is the Experiment's `drawSnapshot`, capped at the viewer's rate.**
  - At 30 fps it costs about 8% of a core over an idle animating tab, and frames show a click within 24 ms median of the page's `pointerdown`.
  - It fits the handoff rules: it is the engine's own rendering of the tab, it runs only while the loop runs, it scales through the snapshot scale, it never resizes the tab, and frames stay in memory.
  - It needs no engine patch: about 30 lines in the Experiment and 50 in the background page.
  - `captureTab` performs about the same. It is a public API, but each frame takes a base64 round trip.
- **The page saw no event, observer callback, size change or long task.** `drawSnapshot` still runs in the page's process: every frame flushes layout and records a display-list paint on the page's main thread (`PaintFragment::Record`). On this fixture that took under 2 ms and left the timers unchanged. On a heavy page it grows with the page, and a page that measures its event-loop lag finely could in principle see 30 short pauses a second. Real sites were not measured.
- **rAF ran slightly faster while streaming in 10 of 11 runs**, by 0.1 to 2.7 Hz. With the display asleep the frame clock is throttled (see the finding above), and streaming activity appears to loosen that throttle. This is the only signal that moved. It was not measured with the display awake, when the clock runs at 120 Hz.
- **Frames do not follow the page's frame clock.** `drawSnapshot` paints the current DOM on demand, so the receiver can see a change before the page draws its own next frame. The page cannot observe this.
- **Back to back wastes a core** on about 280 near-identical frames a second. The loop needs a rate cap, as here. Capturing only after the page paints is the alternative; it was not tried.
- **Compositor-level stream: not done.** It needs a new engine patch like Playwright's, plus a chrome API to fetch frames. Against `drawSnapshot`, its only gain is moving the per-frame paint off the page's main thread. That is a release-tracked patch and a full ThinLTO relink, about 50 min at 4 threads here, for an effect this probe could not see.
- **Juggler was not measured beside these paths.**
- **Forwarded input failed in some launches.** In 6 of 17 measured launches, and in 3–5 of 10 in diagnostic batches, no native mouse event reached the window the driver had just opened, and the page never gained focus:
  - It happened on the official build and the patched one, with APZ on or off.
  - Firefox reported the window active, with focus on a chrome `<main>` element.
  - Re-activating the tab did not recover it; a relaunch did.
  - It was not root-caused, and it was not checked whether E6's earlier probes ran into it. Those probes click through the driver's hover check, which retries moves.
  - The handoff forwards input on this path, so the cause must be found before the handoff relies on it.

## Ownership cost

Two configurations were built from the same patched source:
- **Add-on-devel**: `engine/firefox/mozconfig`. It is Mozilla's add-on-devel configuration, which Mozilla itself builds without PGO or LTO, so it matches E5's reference build like for like.
- **Shippable**: `mozconfig.shippable`. It adds the optimization of Mozilla's 159.0 release build for macOS arm64 (`build-macosx64-aarch64-shippable/opt`): cross-language ThinLTO, Rust SIMD and profile use. The profile is the one Mozilla's release build used, fetched by task ID and checked by hash, so no profiling run happened on this Mac. Rust is 1.95.0, as in Mozilla's builds.

The shippable build differs from Mozilla's in three ways:
- It links with lld. Mozilla's release links with cctools-port ld64 on Linux, and configure rejects Apple's current linker (ld-1266) as ld64. Mozilla keeps ld64 for its optimized builds because of performance regressions with lld.
- It keeps the add-on-devel branding, update channel, unsigned extensions and `--enable-instruments`, and has no API keys.
- Compiling against the profile, clang discarded the counts for 2512 functions as mismatched. The differing configure options and the patches change those functions, and Mozilla's profile comes from its Linux-hosted instrumented build.

Measured on this Mac while it was in use:

| Step | Add-on-devel | Shippable |
| --- | --- | --- |
| Jobs | `-j10` | `-j4`, ThinLTO `--thinlto-jobs=4`, beside E13's 8 jobs |
| 1-minute load average during the build | 20–28 | 21–72, median 36 |
| Shallow fetch of one revision | 1 min 42 s, plus 1 min 38 s checkout | shared |
| Toolchain | rustup with Rust 1.91.0, then Mozilla's bootstrap of clang, SDK, node and others during the first configure: about 1 min each | Rust 1.95.0 about 1 min; PGO profile 16 MB, a few seconds |
| `mach configure` | about 70 s first, then 20–40 s | 40 s |
| Clean build, empty objdir | about 47 min wall, interrupted once by a server restart: 26.4 + 20.4 min (mach 1215 s, 62% CPU) | 111.7 min wall, uninterrupted (mach 6695 s; system-wide CPU 90%, mostly E13's) |
| Rebuild after a configure change (source-stamp variables) | 21.8 min (1306 s, 96% CPU) | not measured |
| Rebuild after the Nix profile moved `make` and configure re-ran | about 36 min, interrupted (27.3 + 8.4 min) | not measured |
| Incremental: touch `HeadlessWidget.cpp` | 60 s wall (mach 49 s) | not measured. Any change relinks libxul with ThinLTO, and that link alone ran from about minute 61 to minute 110 of the clean build at 4 threads |
| Incremental: edit the drag patch in `HeadlessWidget.{h,cpp}` | 40 s | not measured |
| `mach package` | 20 s, 111 MiB DMG | 40 s, 114 MiB DMG |

The two clean builds ran at different job counts and loads, so their times cannot be compared directly. The shippable build used 4 jobs under a load of about 36 on 12 cores.

**Reconfiguring is the expensive event.** Any configure change rewrites config headers, and most of the tree recompiles. This happens when the source stamp or a tool path changes, as a Home Manager switch did here. A packaged build must pin every tool path.

| Disk | Add-on-devel | Shippable |
| --- | --- | --- |
| Source checkout | 5.8 GB, of which `.git` 1.1 GB | shared |
| Objdir | 17 GB | 32 GB |
| Bootstrapped toolchains (`MOZBUILD_STATE_PATH`) | 3.0 GB: clang 1.4, MacOSX26.5.sdk 0.8, cached archives 0.5, node 0.2 | shared |
| Rust (rustup) | 0.95 GB | 1.5 GB with both toolchains |
| PGO profile | none | 0.13 GB |
| Total for one build | about 27 GB | about 42 GB |

The official build and four local app copies took about 2 GB more.

**Release-to-release proxy.** All three patches apply cleanly, with no fuzz, to `beta` (160.0, `864e388b`) and `main` (161.0a1, `0b6146da`) as of 2026-10-30:
- On beta, every file the patches touch or rely on is byte-identical to 159.
- On main, `HeadlessWidget.cpp` differs by one line outside the hunks.
- The drag patch also relies on `EventStateManager.cpp`, `BrowserChild.cpp` and `nsBaseDragService.cpp`, which changed on main. A clean apply does not show that the behaviour carries over.

Rebasing per release should be a short task. Each rebase still needs the drag checks re-run, and each release needs a full build.

## Nix packaging sketch

What a derivation for this build needs. It was not added to `nix-hosts`.

- **Source.** Mozilla's `firefox-159.0.source.tar.xz` from `archive.mozilla.org`, pinned by hash. It is built from `FIREFOX_159_0_RELEASE`, which differs from E6's revision only in Android, l10n and remote-settings files. A `fetchFromGitHub` of `2ddd48eb` also works but is far larger.
- **Builder.** nixpkgs' `buildMozillaMach`, the function behind `firefox-unwrapped`, with:
  - `extraPatches` set to the three patch files;
  - `requireSigning = false` and `allowAddonSideload = true`, matching `MOZ_REQUIRE_SIGNING=`;
  - unofficial branding (`--with-branding=browser/branding/unofficial`, `enableOfficialBranding = false`);
  - `--enable-update-channel=default`;
  - `MOZILLA_OFFICIAL=1` and `--enable-release`, as add-on-devel uses;
  - for the add-on-devel configuration, `enableLTO = false`. For the shippable configuration, `enableLTO`, which is already the default on Darwin, plus Mozilla's profile.
- **PGO without a profiling run.** nixpkgs' `enablePGO` is Linux-only. It builds an instrumented Firefox and profiles it under `xvfb-run`, which has no Darwin equivalent, so a profiling run on a Mac would open a window. The profile from Mozilla's release task is a better input: a fixed-output fetch of `profdata.tar.xz` by task ID and hash, as `build.sh profile` does, passed through `--with-pgo-profile-path` and `--with-pgo-jarlog`. The task's artifacts expire in 2027-10, so the profile must be copied to a store or cache before then. Mozilla's clang and Rust share LLVM 22 with that profile; nixpkgs' llvmPackages must match its format version.
- **Gaps in today's registry nixpkgs** (`firefox-unwrapped` 152.0.3 builds on `aarch64-darwin`):
  - Firefox 159 requires macOS SDK ≥ 26.5, and nixpkgs has `apple-sdk_26` at 26.4. A newer SDK package is needed.
  - It requires cbindgen ≥ 0.29.4, and nixpkgs has 0.29.3.
  - Rust 1.95 meets the ≥ 1.90 minimum.
  - `buildMozillaMach` will likely need the configure-flag updates that land with nixpkgs' own move to 159 or later.
- **No bootstrap.** The Nix sandbox has no network, so `--enable-bootstrap` is out. clang/LLVM, the SDK, node, nasm, cbindgen and rust come from nixpkgs, as they do for `firefox-unwrapped`. The add-on-devel mozconfig's `--enable-instruments` and `-mcpu=apple-m1` carry over as flags.
- **Darwin specifics:**
  - arm64 binaries need ad-hoc signatures. The linker signs each binary. No Developer ID or notarization is involved, as with Mozilla's add-on-devel build.
  - The app bundle is launched by path, never through Launch Services.
- **No wrapper.** live-web sets the identity through `MOZ_HEADLESS_*` and profile prefs at launch, so `wrapFirefox` is not needed.
- **Cost.** On this Mac, the add-on-devel configuration takes about 20–45 min and 25–30 GB of temporary space per build. The shippable configuration took 112 min at 4 jobs under load and about 42 GB. There is no upstream binary cache for a patched build, so each Firefox release means a local build, or a private cache filled by one machine. Tool paths come from the store, so the reconfigure-after-profile-switch rebuild seen here does not apply. Every input change rebuilds everything.

## Files

- `engine/firefox/patches/`: the three patches as `git format-patch` output against `REVISION`.
- `engine/firefox/build.sh` with `mozconfig`, `mozconfig.shippable`, `REVISION`, `RUST_VERSION` and `PGO_PROFILE`: runs the steps `fetch toolchain profile patch configure build package` into `$FIREFOX_WORK`, which must lie outside the tracked tree. `FIREFOX_BUILD` selects `add-on-devel` or `shippable`, and `FIREFOX_JOBS` sets the job count.
- `prototypes/honest-firefox/e6_patches.py`, `fixtures/e6.html`: the probe for a–d.
- `prototypes/honest-firefox/e6_run.py`: runs E9's efficiency harness and E2b's input runs with the identity and APZ on.
- `honest.py` and the extension gained launch environment, window placement and the input guard wait.
- `prototypes/honest-firefox/e6_stream.py`, `fixtures/e6-stream.html`: the handoff-stream probe. The Experiment gained `capture`, the background page `streamStart` and `streamStop`, and the driver socket binary frames.

## Limits

- Neither local build has Mozilla's API keys, which affect only Mozilla services such as geolocation and Safe Browsing. The add-on-devel build matches E5's reference in optimization. The shippable build is close to Mozilla's release build, but not identical: lld instead of ld64, add-on-devel options, and 2512 functions without profile counts.
- The add-on-devel build was measured with Rust 1.91.0 and without `--enable-rust-simd`. Mozilla's add-on-devel uses Rust 1.95 and Rust SIMD. `RUST_VERSION` is now 1.95.0.
- The shippable build's efficiency rounds ran while the host display slept, alternating with the add-on-devel build under the same conditions. Its frame-bound timings are not comparable with the awake rounds.
- One host, headless, loopback only. Nothing measured headed behaviour or real sites.
- The identity's window comes from the capture. E9's harness opens 1440×900 windows at the default position.
- HDR here is a flag. Cocoa reports HDR only with depth above 24 and EDR headroom, so the launcher must take depth and HDR from the same capture.
- `clickCount` is always 1 headless, so no `dblclick` was tested.
- The handoff stream was measured on one fixture with the host display asleep, at the tab's CSS size. Heavier pages, real sites and an awake display were not measured.
