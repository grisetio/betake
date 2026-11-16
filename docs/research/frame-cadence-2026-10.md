# Frame and input cadence: patched Firefox against patched Chromium at 120 Hz

Date: 2026-10-31. Evidence, not requirements.

E16 compares the two candidate engines on frame and input cadence, which is the gap left open by E14 and E15. Both runs are headless on a Mac with a 120 Hz display, where a frame lasts 8.33 ms. The candidates are a lightly patched Firefox driven by E6's privileged WebExtension Experiment with native event synthesis, and a lightly patched Chromium driven over CDP through a pipe. Unpatched Google Chrome is measured as a reference only, since E15 ruled it out as the primary engine. Every comparison comes from one interleaved batch on one host, with the same fixture, the same 75-step mouse plan and the same sender.

| Component | Identifier |
| --- | --- |
| Patched Firefox (F) | Firefox 159.0 at `2ddd48eb` with E6's patches 0001–0003 and E16's 0004, `add-on-devel` build (`Nightly.app`), driven by E6's honest-firefox Experiment |
| Patched Chromium (C) | Chromium 156.0.8078.80 at `fb096c00` with E13's patches 0001–0004 and E16's 0005 and 0006 (E13's working tree, rebuilt incrementally) |
| Real Chrome | `/Applications/Google Chrome.app`, Google Chrome 156.0.8078.74, run read-only with its own `--user-data-dir` |
| Harness | `benchmark/frame_cadence/` and `tests/test_frame_cadence.py`. It reuses E14's CDP client (`benchmark/engine_gaps/cdp.py`) and E14's EME fixture, and E6's Firefox driver (`prototypes/honest-firefox/honest.py`), from `git archive` copies |
| Patches | `prototypes/frame-cadence/firefox/0004-…`, `prototypes/frame-cadence/chromium/0005-…` and `0006-…` |
| Host | Mac16,8 (Apple M4 Pro, 12 cores, 24 GiB), macOS 26.5 (25F71). The display was asleep for every run |

## Answer

| Question | Answer, measured |
| --- | --- |
| Why headless cadence is slow | macOS coalesces ordinary timers by tens of milliseconds while the display sleeps and the process has no foreground UI. Both engines drive headless frames from such a timer: Firefox's software vsync thread and Chromium's viz `DelayBasedTimeSource`. A probe on this host turned an 8.33 ms periodic wait into a median of 33 ms and a maximum of 72 ms. Strict or critical timers kept 8.33 ms |
| Firefox, prefs only | No pref reaches 120 Hz. With the display asleep, stock F ticks at 134 ms. `layout.frame_rate=120` gives an idle rAF median of 65.6 ms with 4% of intervals within ±1 ms of 8.33, and 240 gives 30.4 ms, because the software vsync timer is coalesced. `dom.events.coalesce.mousemove=false` delivers all 71 moves, but as unaligned events, and leaves frames at 138 ms. The other frame-rate prefs only lower the rate or apply to other platforms |
| Firefox, patch 0004 | Idle rAF median 8.34 ms, p95 8.38 ms, 99.6% of intervals within ±1 ms (99–100% per run), jitter 0.04–0.53 ms. 70 (69–70) `pointermove` for 71 moves. Within movement bursts, 84% of frames carry exactly one, and 1.4–2.9% of events have more than one coalesced sample. `setTimeout(10)` stays at 10 ms. The in-engine sender ran the 1500 ms plan in 1594–1612 ms |
| Chromium, patch 0005 | Idle rAF median 8.4 ms in 6 of 6 runs over two batches, 72–73% of intervals within ±1 ms of 8.33, p95 33.3 ms. 61–69 `pointermove` for 71 moves. Within movement bursts, 46–82% of frames carry exactly one, and 3–10% of events have more than one coalesced sample. At 60 Hz the same patch gives a steady 16.7 ms (jitter 0.06 ms) |
| E15's "mostly 60 Hz" | Not a 60 Hz cap. E15's quartiles (16.7 / 16.8–33.4 / 67–75 ms) are 8.33 ms ticks with lost ticks, the pattern of a coalesced timer. The headless display ID (2300000000) is never a real display, so the patched build always uses the timer path, awake or asleep |
| Page timers | Firefox's timer thread already uses critical kqueue timers, so `setTimeout(10)` measured 10 ms. Chromium's renderer timers stay coalesced: 33 ms in patched C at 120 Hz, 17 ms at 60 Hz, 28–36 ms in real Chrome. This is the largest page-visible cadence difference left |
| Widevine with the Chrome brand | Patched C rejects every Widevine configuration (`NotSupportedError`, 12–82 ms) while reporting the `Google Chrome` brand. Real Chrome accepts Widevine in 39–98 ms. No stock Google Chrome desktop build gives that combination. With patch 0006 (`UserAgentAsChrome:brand/false`) C reports `Chromium` in pages and workers, which matches a stock Chromium build without Widevine |
| Upkeep | 0004: 77 lines, 1 file. 0005: 70 lines, 2 files. Both apply at `--fuzz=0` to Firefox 160 beta and 161 main, and to Chromium Beta 158.0.8127.2, Dev 159.0.8130.0 and Canary 159.0.8134.0. 0006: 6 lines, fails one include hunk on all three Chromium branches |
| Recommendation | On frame and input cadence, patched Firefox with 0004 is the closer match to a real 120 Hz Mac, and the only candidate whose page timers are also nominal. Patched Chromium with 0005 is second, and uses less memory: 1640 MiB against 2090 MiB for 20 tabs. If Chromium is chosen for other reasons, ship 0005 and 0006 together |

## Conditions

- Every browser ran headless, without a window on any screen. Chromium-family launches passed `--use-fake-device-for-media-stream --use-fake-ui-for-media-stream` where media was probed, and Firefox used `media.navigator.streams.fake`. No global input was posted: Firefox events are synthesized inside the engine, Chromium's arrive through CDP.
- Every page was a loopback fixture served by the harness. All other traffic went to a dead proxy (`127.0.0.1:9`) on Chromium and was blocked by E6's loopback-only prefs on Firefox.
- Every Chromium-family launch set `BREAKPAD_DUMP_LOCATION` and `CFFIXED_USER_HOME` to the scratch directory and passed `--disable-updater-scheduler`, as E15 found necessary.
- The display was asleep for every run, recorded with `CGDisplayIsAsleep` at the start and end of each run. Waking it was out of bounds, so no measurement here comes from an awake display.
- Load average: the host has 12 cores and was shared with other agents and with the Firefox build. The 1-minute load at the start of each run is in the result files and in the tables. The Chromium batch ran at 7–82, the final batch at 1.3–5. CPU figures are compared only within one batch.
- The sender. CDP moves are sent from a thread with the Mach time-constraint policy, sleeping with `mach_wait_until` to absolute deadlines. Its lateness was 0.01–0.02 ms median and at most 3.5 ms in every Chromium run. A plain `time.sleep` sender is itself coalesced while the display sleeps: in a smoke run it was 35 ms late at the median and 149 ms at worst, which shapes what the page sees. E14's display-asleep Chromium input numbers were taken with such a sender. Firefox's plan runs inside the engine on `setTimeout`, which is strict (below), so its sender was already precise.

## 1. Root cause: timer coalescing with the display asleep

### macOS

A C probe on this host waited 200 times for 8.33 ms in each of several ways, with the display asleep. Results are the median, p95 and maximum interval.

| Wait | p50 (ms) | p95 (ms) | max (ms) |
| --- | --- | --- | --- |
| kqueue `EVFILT_TIMER`, `NOTE_USECONDS` | 33.8 | 52.4 | 72.2 |
| kqueue `EVFILT_TIMER`, `NOTE_USECONDS \| NOTE_CRITICAL` | 8.33 | 10.8 | 18.1 |
| `dispatch_source` timer | 33.1 | 61.3 | 67.6 |
| `dispatch_source` timer, `DISPATCH_TIMER_STRICT` | 8.34 | 11.3 | 22.3 |
| `nanosleep` at `USER_INTERACTIVE` QoS | 63.1 | 76.0 | 83.0 |
| `mach_wait_until` on a time-constraint thread | 8.33 | 8.34 | 8.42 |

The kernel limits are `kern.timer_coalesce_tier3_ns_max` = 75 ms and `kern.timer_coalesce_bg_ns_max` = 100 ms. Latency-QoS tier 0, the foreground task role and `PRIO_DARWIN_PROCESS` did not change the result in earlier probes. Only the strict, critical and time-constraint forms escape it.

### Firefox

- `gfxPlatformMac::CreateGlobalHardwareVsyncSource` uses `OSXVsyncSource`, a `CVDisplayLink` on the active displays. Headless Firefox still uses it. With the display asleep it ticked every 130–136 ms here (idle rAF median, final batch), with a p95 of 143 ms.
- `layout.frame_rate` > 0 switches to `SoftwareVsyncSource`, a `base::Thread` that schedules each tick with `PostDelayedTask`. That delay is an ordinary, coalesced timer.
- `privacy.resistFingerprinting` forces 60 Hz software vsync.
- Firefox's timer thread waits on kqueue with `NOTE_CRITICAL | NOTE_LEEWAY` when the tolerance is at most 16 ms (`TimerThreadMonitor_darwin.cpp`, `IsPreciseTolerance`), and one-shot DOM timers have zero tolerance. Page `setTimeout` and the Experiment's own step timer are therefore precise.
- Content coalesces `pointermove` to refresh ticks (`dom.events.coalesce.mousemove`, default on since Firefox 59). With ticks 130 ms apart, a 75-step plan reaches the page as about 9 `pointermove`. `pointerrawupdate` is not coalesced.

### Chromium

- `ExternalBeginFrameSourceMac` looks up a `DisplayLinkMac` for the display ID. Headless displays get IDs from 2300000000 upwards (`HeadlessScreenManager::GetNewDisplayId`), which are never real displays, so lookup fails and frames come from `DelayBasedTimeSource`. This holds with the display awake or asleep.
- With E13's `UseDisplayRefreshRateForTimer` and `refreshRate=120`, the timer interval is 8.33 ms. `DelayBasedTimeSource` posts each tick with `DelayPolicy::kPrecise`, so its leeway is zero, but the VizCompositorThread's `NS_RUNLOOP` pump turns that into a `CFRunLoopTimer`, which macOS coalesces.
- A late tick is snapped to the next 8.33 ms boundary, so intervals come out as 8.3, 16.7, 33.3, 50 and 66.7 ms. E15's idle quartiles for the patched build, 16.7 / 16.8–33.4 / 67–75 ms, have that shape. They show lost ticks, not a 60 Hz cap. E13's 120 Hz result and E15's lower one differ in how much coalescing each session got, which depends on load and on other wakeups, not on whether the display was awake. That explanation is inferred from code and from this host's display-asleep runs; an awake display was not measured.

## 2. Firefox

### Prefs only

Firefox has no pref that selects a precise headless vsync source. Prefs tried, final batch, 3 runs each, display asleep:

| Configuration | Idle rAF p50 / p95 (ms) | Within ±1 ms of 8.33 | `pointermove` for 71 moves | Coalesced max | rAF while moving p50 (ms) | Animating CPU % |
| --- | --- | --- | --- | --- | --- | --- |
| E6 stock (`OSXVsyncSource`) | 134 (130–136) / 143 | 0% | 8 (8–9) | 17 | 110 | 4.26 |
| `layout.frame_rate=120` | 65.6 / 71.9 | 4.4% | 16 (15–16) | 9 | 55.6 | 6.23 |
| `layout.frame_rate=240` | 30.4 / 36 | 3.3% | 26 (25–28) | 5 | 29.9 | 9.95 |
| `dom.events.coalesce.mousemove=false` | 138 / 143 | 0% | 71, uncoalesced | 1 | 139 | 4.38 |
| `layout.frame_rate=120` and no move coalescing | 59.3 / 71.6 | 8.9% | 71, uncoalesced | 1 | 57.5 | 6.29 |

- `layout.frame_rate` > 0 selects `SoftwareVsyncSource`, whose `PostDelayedTask` timer is coalesced like any other. Doubling the requested rate halves the interval but never reaches it: 240 Hz requested gives 30 ms frames.
- `dom.events.coalesce.mousemove=false` delivers every move as its own event, independent of frames. On a real Mac, Chrome and Firefox both deliver at most one `pointermove` per frame, so this is less realistic, not more.
- `gfx.display.max-frame-rate` and `gfx.display.frame-rate-divisor` divide the vsync rate (`VsyncDispatcher.cpp`, `ComputeFrameRateDivisor`), so they can only lower it. `gfx.vsync.force-disable-waitforvblank` is read only on Windows, `widget.wayland.vsync.*` only on Linux, and no `widget.macos.*` pref touches vsync. `layout.frame_rate=0` is ASAP mode for stress tests, which paints as fast as possible; it was not measured, because an unbounded frame rate is not a display's.
- `privacy.resistFingerprinting` forces 60 Hz through the same software source, so it would be coalesced too.

### Patch 0004

Patch 0004 adds `HeadlessStrictVsyncSource` to `gfxPlatformMac.cpp`. When Firefox is headless and `MOZ_HEADLESS_REFRESH_RATE` holds a rate from 1 to 1000, `CreateGlobalHardwareVsyncSource` returns a vsync source driven by a `DISPATCH_TIMER_STRICT` dispatch timer at that rate on a user-interactive queue. It reports the rate through `GetVsyncRate`. Without the variable, or with a window, nothing changes. `layout.frame_rate` > 0 and `privacy.resistFingerprinting` still select the software source, as before.

Results, final batch, 3 runs each, display asleep:

- Idle rAF median 8.34 ms in all 3 runs, p95 8.38–8.40 ms, 99–100% of intervals within ±1 ms of 8.33, jitter 0.04–0.53 ms. rAF while the pointer moves stays at 8.34 ms.
- 70 (69–70) `pointermove` for 71 moves, and `pointerrawupdate` 71 of 71. Within movement bursts, 84–95% of frames carry exactly one `pointermove` and 5–13% carry none. 1.4–2.9% of events carry two coalesced samples, never more. `getCoalescedEvents()` covers every move: coalesced samples total 71 in every run.
- `setTimeout(10)` stays at 10 ms, as in every Firefox configuration.
- Animating CPU rises from 4.26% at 136 ms frames to 24.6% at 8.34 ms frames, about the same as patched C at 8.4 ms (27.7%). Idle CPU does not change (3.93% against 4.0%).
- With 20 static tabs, idle CPU drops from 26.1% on stock vsync to 0.58% with the patch, and to 0.55–0.72% with `layout.frame_rate`. The 26% belongs to the `CVDisplayLink` path with the display asleep: E6 stock and E6 without move coalescing both show it, and every configuration that replaces that source loses it. The cause inside that path was not traced.

The in-engine sender has a caveat. The Experiment runs the plan on Firefox's own timers, not on the time-constraint sender used for CDP, so it cannot be held to the same deadlines. Against the plan's nominal 1500 ms it took 1594–1612 ms with 0004 and 1845–1858 ms on stock vsync. With 0004, each run also had 3 to 5 gaps of 20–24 ms between `pointerrawupdate` events that should have been 8 ms apart, which raises the raw-gap p95 to 21 ms; stock vsync had none. One step timer is therefore occasionally about 13 ms late when a vsync tick and the step land together on the parent main thread. The page still sees one move per frame, but the events' own spacing is less exact than Chromium's, whose raw-gap p95 was 8.1 ms.

## 3. Chromium

### Patch 0005

Patch 0005 adds the disabled-by-default feature `StrictPreciseWakeUpsMac` to `MessagePumpCFRunLoopBase`. When the next delayed task has zero leeway, which only `kPrecise` tasks such as viz's `DelayBasedTimeSource` have, the pump also arms a `DISPATCH_TIMER_STRICT` dispatch timer for that time. The timer signals the pump's work source and wakes its run loop. Tasks with leeway, the large majority, keep the coalesced `CFRunLoopTimer` alone. The patch changes no other pump, so renderer main-thread timers stay coalesced.

In the Chromium-only batch (3 rounds, interleaved, display asleep, load 7–82). The final batch (section 4) repeated E13, E13 + 0005 and real Chrome at lower load and agrees with it.

| Configuration | Idle rAF p50 / p95 (ms) | Within ±1 ms of 8.33 | Jitter (ms) | `setTimeout(10)` p50 (ms) | `pointermove` for 71 moves | Coalesced > 1 | rAF while moving p50 (ms) |
| --- | --- | --- | --- | --- | --- | --- | --- |
| E13 (0001–0004) | 45.8 (33.4–50) / 66.7 | 5–15% | 16–22 | 24–32 | 13–23 | 65–92% | 33–50 |
| E13 + 0005 | 8.4 / 33.3 | 72–73% | 7.4 | 33.2–33.3 | 61–69 | 3–10% | 8.3 |
| E13 + 0005 at 60 Hz (no `refreshRate`) | 16.7 / 16.8 | 0% | 0.06 | 16.8–17.7 | 35–36 | 86–94% | 16.7 |
| E13 + 0005, Chromium brand (0004 off) | 8.4 / 33.3 | 72–74% | 7.1–7.5 | 32–33 | 59–69 | 3–15% | 8.3 |
| Real Chrome | 33.4 (33.3–66.6) / 66–133 | 0% | 19–42 | 28–36 | 46–59 | 20–54% | 33–125 |

At 120 Hz the strict build runs long stretches of exact 8.3 ms intervals, broken by single lost ticks (16.7 ms) and occasional runs of three (33.3 ms). At 60 Hz it loses none. The lost ticks at 120 Hz were not traced. Candidates are the renderer compositor thread's own deadline task and the main thread's work per frame on a loaded host.

With frames at 8.3 ms, CDP moves 8 ms apart arrive close to one per frame: within movement bursts, 46–82% of frames carry exactly one `pointermove`, and the rest carry zero or two. E13 patch 0003 already routes CDP moves through the input router, so delivery is frame-aligned and uses `getCoalescedEvents` when two moves share a frame. Real Chrome dispatches every CDP move as its own event, several per frame at its 33–66 ms frame interval, as E15 found.

## 4. Interleaved batch

81 runs: 9 configurations × 3 scenarios × 3 rounds, interleaved by round, at load 1.3–5, display asleep in every run. Every Firefox configuration runs the same build, E6's patches plus 0004; only `f-patch` sets `MOZ_HEADLESS_REFRESH_RATE=120`, so the others run stock vsync plus the prefs named. Both Chromium configurations run the same build with E13's features and `refreshRate=120` in `--screen-info`; `c-strict` also enables `StrictPreciseWakeUpsMac`. Real Chrome gets the same DPR 2 screen without E13's keys. Cells are the median of 3 runs, with the range in brackets. The tables were produced by `python -m benchmark.frame_cadence.table`.

### Cadence

| Config | rAF p50 (ms) | rAF p95 (ms) | Jitter (ms) | ±1 ms of 8.33 | `setTimeout(10)` p50 (ms) | `pointermove` of 71 | Coalesced > 1 | Coalesced max | 1 move per frame | 0 moves per frame | rAF while moving (ms) | Raw-update gap p95 (ms) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| c-e13 | 16.7 | 41.6 (33.4–41.7) | 10.2 | 6.6% | 16.7 | 23 (22–26) | 91% | 8 | 54% | 25% | 16.7 | 8.1 |
| c-strict | 8.4 | 33.3 | 7.43 | 72.6% | 33.3 | 69 (68–69) | 2.9% | 2 | 57% (49–65%) | 23% | 8.3 | 8.1 |
| chrome | 50 (33.3–91.6) | 107 (66.7–133) | 30.2 | 0% | 31.5 (26.9–33.4) | 64 (64–65) | 11% | 2 | 17% | 12% | 50 (33.3–117) | 8.25 |
| f-e6 | 134 (130–136) | 143 | 33.6 | 0% | 10 | 8 (8–9) | 88% | 17 | 67% | 0% | 110 | 9 |
| f-fr120 | 65.6 | 71.9 | 17.8 | 4.4% | 10 | 16 | 75% | 9 | 67% | 22% | 55.6 | 21 |
| f-fr240 | 30.4 | 36 | 9.83 | 3.3% | 10 | 26 | 73% | 5 | 79% | 11% | 29.9 | 21 |
| f-nocoalesce | 138 | 143 | 28.5 | 0% | 10 | 71 | 0% | 1 | 0% | 10% | 139 | 9 |
| f-fr120-nocoalesce | 59.3 | 71.6 | 20.5 | 8.9% | 10 | 71 | 0% | 1 | 7.7% | 5.6% | 57.5 | 21 |
| f-patch | 8.34 | 8.38 | 0.31 (0.04–0.53) | 99.6% (99–100%) | 10 | 70 (69–70) | 1.4% | 2 | 84% (84–95%) | 13% | 8.34 | 21 (20.5–22.6) |

`pointerrawupdate` reached the page 71 times out of 71 in every configuration. In both engines, a frame with two moves is the remainder after "1 move per frame" and "0 moves per frame".

### CPU, one tab

Idle is a static page, measured 5 s after load for 10 s. Animating is a page rotating an element on every frame.

| Config | Idle CPU % | Animating CPU % | Animating rAF p50 (ms) |
| --- | --- | --- | --- |
| c-e13 | 0.95 | 6.53 | 50 |
| c-strict | 1.1 | 27.7 | 8.3 |
| chrome | 0.41 | 8.22 | 33.3 |
| f-e6 | 4.0 | 4.26 | 136 |
| f-fr120 | 3.9 | 6.23 | 64.1 |
| f-fr240 | 3.93 | 9.95 | 28.7 |
| f-patch | 3.93 | 24.6 | 8.34 |

CPU at the same frame rate is close: 24.6% for F and 27.7% for C at 8.3 ms. Real Chrome's lower animating CPU comes with 33 ms frames. Firefox's single-tab idle CPU of 4% is about 4 times C's, but the same builds idle at 0.6% with 20 tabs after a 10 s settle (below), so the 4% is most likely start-up work still running 5 s after launch. That was not traced.

### Memory, 20 static tabs at DPR 2

Measured as the median of 3 samples of the summed physical footprint of the browser's process tree, 10 s after the twentieth tab opened, followed by 10 s of idle CPU.

| Config | Footprint (MiB) | Processes | 20-tab idle CPU % |
| --- | --- | --- | --- |
| c-e13 | 1640 | 29 | 0.69 |
| c-strict | 1640 | 29 | 0.76 |
| chrome | 4160 | 28 | 14.9 |
| f-e6 | 2080 | 13 | 26.1 |
| f-nocoalesce | 2090 | 13 | 26.1 |
| f-fr120 | 2100 | 13 | 0.72 |
| f-fr240 | 2090 | 13 | 0.55 |
| f-patch | 2090 | 13 | 0.58 |

Neither patch changes memory: 1640 MiB with and without 0005, and 2080 and 2090 MiB without and with 0004. Patched C uses 450 MiB less than patched F for 20 tabs. Real Chrome's 4160 MiB and 14.9% idle CPU come from its own components and were not broken down; E15 measured a similar gap.

## 5. What a real 120 Hz Mac does

Physical-input baselines were out of bounds, so this section takes the reference from published sources.

- **Display.** ProMotion panels on MacBook Pro refresh adaptively up to 120 Hz ([Apple, MacBook Pro 14-inch (M1 Pro) technical specifications](https://support.apple.com/en-us/111902), accessed 2026-10-31). On macOS 14 and later, `CADisplayLink` with `preferredFrameRateRange` drives frames ([Apple developer documentation](https://developer.apple.com/documentation/quartzcore/cadisplaylink), accessed 2026-10-31).
- **Chrome.** Chromium ran at 120 Hz on ProMotion Macs by May 2022, when it added an experiment to use 60 Hz on 120 Hz devices ([commit 8073e2d0cc](https://github.com/chromium/chromium/commit/8073e2d0cc), 2022-05-09). In 2024 it added `CADisplayLink` support, which lets Chrome run at 24, 30, 48, 60 or 120 Hz with ProMotion on ([commit 53996c61ab](https://github.com/chromium/chromium/commit/53996c61ab), 2024-06-18; [issue 345275139](https://issues.chromium.org/issues/345275139)). A 2026 report of an irregular CSS animation on a 120 Hz Mac notes that `requestAnimationFrame` keeps running at 120 Hz ([issue 534417001](https://issues.chromium.org/issues/534417001)). Energy Saver lowers the frame rate on battery ([commit 3fc4d8a37e](https://github.com/chromium/chromium/commit/3fc4d8a37e), 2023-06-27). The throttled rate is not documented.
- **Chrome input.** "Starting in Chrome 60, the input pipeline will delay dispatching continuous events (wheel, mousewheel, touchmove, pointermove, mousemove) and dispatch them right before the `requestAnimationFrame()` callback occurs" ([Aligned input events](https://developer.chrome.com/blog/aligning-input-events), 2017-06-22). `getCoalescedEvents()` shipped in Chrome 58. A real Chrome at 120 Hz therefore delivers at most one `pointermove` per 8.3 ms frame, with the device's other samples in `getCoalescedEvents()`.
- **Firefox.** Firefox's macOS vsync uses `CVDisplayLink` at the display's nominal period (`gfx/thebes/gfxPlatformMac.cpp`, `main`, read 2026-10-31), and `layout.frame_rate` defaults to automatic. No published statement says that Firefox runs `requestAnimationFrame` at 120 Hz on ProMotion. The Firefox and ProMotion bugs found ([1749952](https://bugzilla.mozilla.org/show_bug.cgi?id=1749952), 2022-01-13; [1941693](https://bugzilla.mozilla.org/show_bug.cgi?id=1941693), 2025-01-15) imply it without stating it. Firefox coalesces mouse moves "to be once per refresh cycle" ([bug 1361067](https://bugzilla.mozilla.org/show_bug.cgi?id=1361067)), kept on in release builds since Firefox 59 ([bug 1403743](https://bugzilla.mozilla.org/show_bug.cgi?id=1403743), resolved 2018-01-04). `getCoalescedEvents` shipped in Firefox 59 ([bug 1303957](https://bugzilla.mozilla.org/show_bug.cgi?id=1303957)) and `pointerrawupdate` in Firefox 140 ([bug 1550462](https://bugzilla.mozilla.org/show_bug.cgi?id=1550462), resolved 2025-05-16).
- **Safari, for contrast.** WebKit prefers rendering updates near 60 fps by default (`PreferPageRenderingUpdatesNear60FPSEnabled`, status stable, default true, in [`UnifiedWebPreferences.yaml`](https://github.com/WebKit/WebKit/blob/main/Source/WTF/Scripts/Preferences/UnifiedWebPreferences.yaml), read 2026-10-31). A real Safari on a 120 Hz Mac usually shows 60 Hz frames.
- **Specification.** Pointer Events Level 3 ([W3C Recommendation, 30 June 2026](https://www.w3.org/TR/pointerevents3/)) defines coalesced events and says user agents "SHOULD dispatch `pointerrawupdate` events as soon as possible and as frequently as the JavaScript can handle the events."

The target for a page on a 120 Hz Mac with Chrome or Firefox is therefore: rAF at 8.33 ms; one `pointermove` per frame while the pointer moves, with the extra samples in `getCoalescedEvents()`; `pointerrawupdate` at the sender's rate; and page timers close to their nominal delay. A 60 Hz cadence is also plausible on a real Mac (Safari, Energy Saver, a 60 Hz external display, ProMotion off), but a 130 ms or 33–66 ms cadence is not.

## 6. Widevine and the brand

### Measurement

E14's EME fixture, unchanged, ran twice per configuration in one batch. Times are from the first `requestMediaKeySystemAccess` call for each key system, in milliseconds.

| Configuration | Brands (page and dedicated worker) | `com.widevine.alpha` | `org.w3.clearkey` | Widevine `createMediaKeys` | `mediaCapabilities.decodingInfo` with a key system |
| --- | --- | --- | --- | --- | --- |
| Patched C, `UserAgentAsChrome` (E13 0004) | `Not:A-Brand`, `Chromium`, `Google Chrome` | `NotSupportedError` for all 7 configurations, 18–39 ms | mp4 and webm granted, 0–1 ms; software-secure robustness refused | — | Widevine `supported: false`, Clear Key `true` |
| Patched C, `UserAgentAsChrome:brand/false` (0006) | `Not:A-Brand`, `Chromium` | Same (not re-run: the key systems do not depend on the brand; the brand-off build gave 12–82 ms) | Same | — | Same |
| Patched C, 0004 off | `Not:A-Brand`, `Chromium`, and `HeadlessChrome/156` in the UA | `NotSupportedError`, 12–82 ms | Same | — | Same |
| Real Chrome | `Not:A-Brand`, `Chromium`, `Google Chrome` | mp4, webm and `SW_SECURE_CRYPTO` granted, 39–98 ms; `SW_SECURE_DECODE` and hardware refused | Same | 181–259 ms; `getStatusForPolicy` `usable` | Widevine and Clear Key `supported: true` |

PlayReady and FairPlay were refused everywhere. With `--user-agent`, real Chrome's `fullVersionList` is empty, as E15 found. The patched build reports `156.0.8078.80` in both brand lists.

### Is "Google Chrome without Widevine" an inconsistency?

Yes, by construction. Google Chrome on macOS bundles the Widevine CDM in its framework, and E15 and this run found it granted offline, headless and on first use. Chromium enables Widevine "by default in Google Chrome, Google Chrome for Testing and Android" and only "optionally" in Chromium ([`third_party/widevine/cdm/widevine.gni`](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/third_party/widevine/cdm/widevine.gni), read 2026-10-31). Clear Key "is always supported" (`media/base/key_systems_impl.cc`). A browser that claims the `Google Chrome` brand and refuses `com.widevine.alpha` on desktop macOS matches no stock build. The same refusal under the `Chromium` brand matches every stock Chromium build.

How much detectors use it is less clear:

- No open-source detector read for E16 calls `requestMediaKeySystemAccess`. CreepJS only lists the `MediaKeySystemAccess` interface name ([`src/features/index.ts`](https://github.com/abrahamjuliot/creepjs), last commit 2023-05-01). FingerprintJS and BotD have no EME code. Castle's and DataDome's 2024–2026 posts on headless Chrome detection do not mention it ([Castle, 2025-08-18](https://blog.castle.io/how-to-detect-headless-chrome-bots-instrumented-with-playwright/)).
- Cross-attribute inconsistency is an established detection method ([FP-Scanner, USENIX Security 2018](https://www.usenix.org/system/files/conference/usenixsecurity18/sec18-vastel.pdf)), and EME is an established fingerprinting surface ([Your DRM Can Watch You Too, arXiv 2308.05416](https://arxiv.org/abs/2308.05416), 2023-08-10).
- The missing Widevine in automation Chromium is widely known. The puppeteer-extra maintainer's answer is "the solution is to use Chrome, which ships with proprietary codecs and DRMs like widevine" ([puppeteer-extra issue 396](https://github.com/berstend/puppeteer-extra/issues/396), 2020-12-14), and Playwright's default `--disable-component-update` is the reported cause in its builds ([Playwright issue 22894](https://github.com/microsoft/playwright/issues/22894), 2023-05-09).
- Anti-detect browser vendors state that a missing or mixed DRM answer is a detection signal ([BotBrowser, updated 2026-10-17](https://botbrowser.io/en/blog/drm-fingerprinting/); [invisible_playwright wiki, 2026-09-08](https://github.com/feder-cr/invisible_playwright/wiki/chromium-is-not-chrome)). They name no detector, and they sell the remedy.

The risk is real, but its use in current commercial detection is unverified.

### The honest-brand alternative

E13's 0004 does two things: it drops `Headless` from the UA product token, and it adds the `Google Chrome` brand. Turning 0004 off brings `HeadlessChrome/156` back into the UA, which is worse. Patch 0006 separates the two: `UserAgentAsChrome:brand/false` keeps the clean UA and reports `Not:A-Brand`, `Chromium` in pages and workers, with the full version in `fullVersionList`.

What changes:

- The UA string and every client hint other than the brand list are identical, so sites that read only the UA see no difference.
- The brand list and the missing Widevine now agree with each other, and with E14's identity findings for an unbranded build.
- Sites that gate on the `Google Chrome` brand, or on Widevine, see a Chromium user. Chromium's share of real traffic has no public figure, so how unusual that looks is unknown. Widevine pages fail either way: neither brand can play them without the CDM.

## 7. Upkeep

| Patch | Lines | Files | `--fuzz=0` on the next release | Build time on this host |
| --- | --- | --- | --- | --- |
| F 0004 | +77 | `gfx/thebes/gfxPlatformMac.cpp` | Applies to Firefox 160.0 (`beta`) and 161.0a1 (`main`), 2026-10-31 | Full build with E6's 0001–0003: 152 s fetch, toolchain and patch, 87 s configure, 3335 s build, at load 3–72. An incremental rebuild of one `gfx/thebes` file was not timed, because the first build's tree was lost (see Files) |
| C 0005 | +70 | `base/message_loop/message_pump_apple.{h,mm}` | Applies to Beta 158.0.8127.2, Dev 159.0.8130.0, Canary 159.0.8134.0 | 24 min incremental on E13's tree. A header change in `base` recompiles 28 objects and relinks `libbase`, which reruns host code generators: about 730 steps |
| C 0006 | +5 / −1 | `components/embedder_support/user_agent_utils.cc`, on top of E13's 0004 | Fails one of three hunks on all three branches: upstream removed the `base/compiler_specific.h` line next to the new include. The code hunks apply. E13's 0004 still applies | 239 s, then 339 s for a one-file rebuild and relink at higher load |

Both runtime patches are gated: 0004 by an environment variable that only headless Firefox reads, 0005 by a disabled feature. They touch no code that windowed browsers run differently.

## Side-by-side

All values are from the final batch except where marked. The target column is from section 5.

| Measure | Patched Firefox (E6 + 0004, 120 Hz) | Patched Chromium (E13 + 0005, 0006 brand off) | Real Chrome 156 | Real 120 Hz Mac, published |
| --- | --- | --- | --- | --- |
| Idle rAF p50 / p95 | 8.34 / 8.38 ms | 8.4 / 33.3 ms | 50 / 107 ms | 8.33 ms |
| Intervals within ±1 ms of 8.33 | 99.6% | 72.6% | 0% | almost all |
| rAF jitter (SD) | 0.04–0.53 ms | 7.4 ms | 20–45 ms | small |
| rAF while the pointer moves | 8.34 ms | 8.3 ms | 33–117 ms | 8.33 ms |
| `setTimeout(10)` p50 | 10 ms | 33.3 ms | 27–33 ms | about 10 ms |
| `pointermove` for 71 moves 8 ms apart | 70 | 69 | 64 | about one per frame, 70–71 |
| Frames in a burst with exactly one move | 84% | 57% | 17% | most |
| Events with more than one coalesced sample | 1.4% (max 2) | 2.9% (max 2) | 11% (max 2) | few at 8 ms input |
| `pointerrawupdate` spacing p95 | 21 ms (in-engine sender) | 8.1 ms | 8.25 ms | sender's rate |
| Idle CPU, one tab | 3.9% | 1.1% | 0.41% | — |
| Animating CPU, one tab | 24.6% at 8.34 ms | 27.7% at 8.3 ms | 8.2% at 33 ms | — |
| 20 tabs at DPR 2 | 2090 MiB, 13 processes, 0.58% idle | 1640 MiB, 29 processes, 0.76% idle | 4160 MiB, 28 processes, 14.9% idle | — |
| Widevine | Not measured in E16 | `NotSupportedError`, under the `Chromium` brand with 0006 | Granted, 39–98 ms | Granted in Chrome |
| Brand and DRM agree | Not measured in E16 | Yes, with 0006 (`Chromium`, no Widevine); no with E13's 0004 alone | Yes | — |
| New patch lines | 77, 1 file | 70 in 2 files, plus 6 for 0006 | — | — |
| Applies at `--fuzz=0` to the next release | Yes, 160 beta and 161 main | 0005 yes; 0006 needs a one-line rebase | — | — |
| Rebuild cost | Full build 59 min here; incremental not timed | 24 min for 0005 (a `base` header), 4–6 min for 0006 | — | — |

## Recommendation

On the question E16 was asked, frame and input cadence against a 120 Hz Mac, patched Firefox with 0004 wins. It is the only candidate whose frames are a steady 8.33 ms (99.6% within ±1 ms, p95 8.38 ms), and it delivers 70 of 71 moves at about one per frame. Its page timers keep their nominal 10 ms, which Chromium's renderer timers do not (33 ms). Its one weakness here is its in-engine sender, which runs the plan about 6% long and has occasional 20 ms gaps between raw updates.

Patched Chromium with 0005 comes second. Its median is right and its input is close (69 of 71 moves), but it loses about a quarter of its 120 Hz ticks, for a p95 of 33 ms, and its page timers stay at 33 ms. It is ahead on memory, using 1640 MiB against 2090 MiB for 20 tabs, and its idle CPU per tab is lower. Animating CPU is the same within 3 points. If Chromium is chosen on other grounds, ship 0005 and 0006 together, and run with `UserAgentAsChrome:brand/false`. That keeps the clean UA and drops the `Google Chrome` brand, which no stock build shows without Widevine. Running C at 60 Hz instead gives perfectly steady 16.7 ms frames, which a real Mac also shows in Safari, under Energy Saver or on a 60 Hz display. It still leaves page timers at 17 ms for a 10 ms request.

Both patches are small, gated, and apply unchanged to the next releases, so upkeep does not separate the engines. This recommendation covers cadence only. It does not weigh the identity, Widevine-on-Firefox, or automation findings of E6 and E13–E15, and it changes no accepted decision.

## Open gaps

- **Awake display.** Every run had the display asleep, as required. Coalescing is weaker with the display awake, so stock numbers would likely improve. Both patches should then behave the same, but that is not measured.
- **Chromium lost ticks at 120 Hz.** With 0005, about 27% of intervals are 16.7 ms or 33.3 ms. The cause was not traced. Candidates are the renderer compositor thread's deadline task and the main thread's per-frame work.
- **Chromium renderer timers.** `setTimeout(10)` measures 33 ms in patched C. A strict wake-up for the renderer main-thread pump would be a second patch. It was not written, because it changes far more wake-ups than vsync does.
- **Firefox sender.** The Experiment's plan ran 94–112 ms long, with 3 to 5 raw-update gaps of 20–24 ms per run. A time-constraint thread in the Experiment, or a native timer for the step loop, is not prototyped.
- **Single-tab idle CPU.** Firefox shows 3.9–4.0% against C's 1.1% and Chrome's 0.41% 5 s after launch, while 20 tabs settle to 0.6%. Start-up work is the likely cause, not traced.
- **Stock Firefox at 20 tabs.** Idle CPU is 26% on the `CVDisplayLink` path with the display asleep. The patch removes it, but the cause was not traced.
- **Patched C idle CPU** of 1.1% against real Chrome's 0.41% was not traced.
- **Stray driver connections.** E6's `DriverSocket` logged `KeyError: 'sec-websocket-key'` and an `IncompleteReadError` of 1601 bytes from some connection that was not a WebSocket. Runs were unaffected, and the source was not traced.
- **Widevine.** No licence-server test was run, and no current detector was confirmed to call `requestMediaKeySystemAccess`. Chromium's share of real traffic has no public figure. The 0006 cadence was not measured separately, because the brand flag does not touch the frame path. The cadence of 0004 turned off was measured in the Chromium batch.
- **`pointerrawupdate` in Firefox.** Bugzilla shows it resolved for Firefox 140, which differs from other compatibility data seen during research. The fixture saw 71 events of 71 in Firefox 159.
- **Upkeep.** The Firefox incremental rebuild was not timed, and 0006 needs a one-line rebase for Chromium 158 and later.
- **No physical-input baseline**, as required. The real-Mac target comes from published sources only.

## Files written outside the scratch directory

- **Scratch.** The Firefox source and build, the Chromium build scripts, results, logs, profiles and probes were all under `.work/e16/`, which was removed at the end. Chromium-family launches pointed `BREAKPAD_DUMP_LOCATION` and `CFFIXED_USER_HOME` there.
- **Lost before-snapshot.** Partway through, a research sub-agent removed all of `.work/` in this worktree. That deleted the first Firefox build, the timer probes, the logs and the before-snapshot of the guarded folders. The build and patches were regenerated and the batch rerun. The end-of-task check therefore compared modification times after the task's start (2026-10-31 19:20:19 CET) in `~/Library/Application Support/{Google,Firefox,Mozilla}`, `~/Library/Caches/{Google,Mozilla}` and `~/Library/LaunchAgents`, and compared `launchctl list` with a copy taken mid-task. Deletions in those folders would not show in that check.
- **E16's own write, removed.** E16's Firefox build created its update directory `~/Library/Caches/Mozilla/updates/Users/…/.work/e16/ff/obj-add-on-devel/dist/Nightly/`, holding only `.parentlock` and empty `updates` folders. The `Users` subtree was new, held nothing else, and was deleted.
- **Changes left in place, not E16's.** `~/Library/Application Support/Google/GoogleUpdater/{updater.log,prefs.json,updater_history.jsonl}` changed hourly at :40–:41. Those are the user's GoogleUpdater wake runs (parent PID 1, from `com.google.GoogleUpdater.wake.plist`, unchanged since 2026-10-13). `~/Library/Caches/Mozilla/updates/Applications/Zen` belongs to Zen. Nothing in `~/Library/LaunchAgents` changed, and `launchctl list` differs only by a rotating `mdworker` entry.
- **E13's Chromium tree.** 0005 and 0006 were applied to E13's working tree for the build and reverse-applied at the end. E13's 0001–0004 remain applied, as found. The `out/Release` binary there still contains the two additions, which do nothing unless their features are enabled, until E13 rebuilds.

## Sources

- Firefox source at `2ddd48eb` (159.0), read 2026-10-31: `gfx/thebes/gfxPlatformMac.cpp` (`OSXVsyncSource`, `CreateGlobalHardwareVsyncSource`), `gfx/thebes/SoftwareVsyncSource.cpp`, `gfx/thebes/gfxPlatform.cpp` (vsync source selection, `layout.frame_rate`), `xpcom/threads/TimerThreadMonitor_darwin.cpp` and `TimerThreadMonitor.h` (critical kqueue waits), `xpcom/threads/nsTimerImpl.cpp`.
- Chromium source at 156.0.8078.80, read 2026-10-31: `components/viz/service/frame_sinks/external_begin_frame_source_mac.cc`, `components/viz/common/frame_sinks/delay_based_time_source.cc`, `components/viz/service/main/viz_compositor_thread_runner_impl.cc`, `base/message_loop/message_pump_apple.mm`, `base/message_loop/message_pump_kqueue.cc`, `ui/display/headless/headless_screen_manager.cc`, `components/embedder_support/user_agent_utils.cc`, `media/base/key_systems_impl.cc`.
- Published sources are linked where they are cited, with their dates.
- Earlier reports: E6 (patched Firefox), E13 (patched Chromium), E14 (engine gaps; EME fixture), E15 (real Chrome).
