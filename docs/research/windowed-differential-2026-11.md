# Windowed against headless Firefox: the differential

Date: 2026-11-09. Evidence, not requirements.

Issue: [#306](https://github.com/grisetio/live-web/issues/306), part of [#289](https://github.com/grisetio/live-web/issues/289). Tool: `python -m tests.windowed_diff` (PR #385).

## Answers

1. **72 differences.** The windowed run took place on 2026-11-08 with the user present, compared against four headless runs of the same plan. Each difference now has a class and a disposition:

   | Class | Count | Disposition |
   | --- | --- | --- |
   | Expected, because a window exists | 33 | none needed |
   | Fixable by a pref | 18 | 16 are shown to be reproduced headless by the identity. 2 frame-interval spreads are a residual recorded in #260. |
   | Caused by the driver | 18 | 16 come from the plan sending input only headless; the headless values are gate assertions. 2 are the history-flood count, explained below and pinned by a new gate test. |
   | Needs a patch | 3 | WebGPU: #388 |
   | Unexplained | 0 | |

2. **The history-flood count is a navigation rate-limit effect, and it doesn't separate headless from windowed.** Firefox lets a tab make 200 non-system navigations in 10 s. The plan's own page loads count against that budget. The windowed run's detect page took 17 s longer than it does headless, so the window opened a new rate-limit span and the tells page found more budget left. A headless run with the same delay inserted reproduces the windowed figure exactly.
3. **#260's identity covers the display values.** Headless runs under an identity with this Mac's display (1512×982, available 0, 25, 1512×906, 120 Hz) give the windowed values on 16 of the 18 pref paths. On the other two, the windowed frame intervals have a wider p95 than the headless frame clock produces.

## Conditions

| Component | Identifier |
| --- | --- |
| Windowed run | 2026-11-08, patched `snapshot-20261102114232-0006` (159.0, patches 0001–0006), `--synthetic-identity`, two headless runs before and two after, displays awake, no input sent to the window |
| Headless experiments | 2026-11-09, the same snapshot and patched `snapshot-20261108232746-0007`, headless and loopback only, run through the #385 harness under the shared-machine lock, with every `LIVE_WEB_*` variable unset |
| Host | macOS 26.5, Apple M4 Pro |

The windowed run used the synthetic identity, so headless runs presented 1440×900 at 100 Hz, and the window presented the Mac's own display. The #260 comments of 2026-11-08 compare the windowed values with the imported identity.

## Every difference

### Expected, because a window exists (33)

- **Window position:**
  - `detect.screen.{screenX,screenY,mozInnerScreenX}`;
  - `tells.static.window.{screenX,screenY}`;
  - `window.window.{screenX,screenY,screenLeft,screenTop,mozInnerScreenX,mozInnerScreenY}`;
  - `tells.dynamic.geometry`;
  - `tells.dynamic.events.offsets`.

  macOS placed the window at 15, 32. A headless window sits at 2, 2, and production places it through the driver.
- **Window size:**
  - `detect.screen.{innerWidth,innerHeight,outerWidth,outerHeight}`;
  - `tells.static.window.{innerWidth,innerHeight,outerWidth,outerHeight,visualViewport}`;
  - `window.window.{innerWidth,innerHeight,outerWidth,outerHeight,visualViewport}`.
- **Focus:**
  - `tells.static.hasFocus`;
  - `tells.dynamic.hasFocus`;
  - `tells.dynamic.events.counts.focus`;
  - `window.focus.timeline`, where the window's first layout adds a `resize`.

  The window did not take focus.
- **Not visible to pages:** `harness.memoryMib` (960 against 636–640) and `harness.processes` (9 against 8). The extra process is the GPU process, which #388 turns on headless.

### Fixable by a pref (18)

- **Screen size, 12 paths:** `{detect.screen,tells.static.screen,window.screen}.{width,height,availWidth,availHeight}`. These come from `MOZ_HEADLESS_WIDTH`/`HEIGHT` and stock `ScreenAvailToResolution`.
- **Frame rate, 6 paths:**
  - `detect.rafMedianMs`;
  - `tells.dynamic.rafQuartiles`;
  - `window.frames.{refreshRate,p95Ms}`;
  - `input.page.idleFrames.{refreshRate,p95Ms}`.

  These come from `MOZ_HEADLESS_REFRESH_RATE` (patch 0004).

Every one of these is the identity applying only to headless runs. Three headless runs on the windowed run's build, under the synthetic identity with this Mac's screen, available screen and refresh rate swapped in, gave these results:

| Paths | Windowed | Headless under the display identity |
| --- | --- | --- |
| screen and available screen, 12 paths | 1512×982, 1512×906 | the same in all 3 runs |
| `rafMedianMs`, `rafQuartiles`, both `refreshRate` | 8.3 ms, 120 Hz | the same in all 3 runs |
| `window.frames.p95Ms` | 9.3 ms | 8.3–8.4 ms |
| `input.page.idleFrames.p95Ms` | 9.1 ms | 8.3–8.4 ms |

**Disposition:** the 16 matching paths are covered by the identity. In production headless runs, `test_camoufox_machine_identity.FirefoxMachineIdentityTests` asserts the display and the frame rate against the identity. It passed again on the 0007 snapshot on 2026-11-09: 7 passed, with the display-awake check skipped for its fixed reason. The two p95 paths are a residual, described under "Residuals".

### Caused by the driver (18)

**Input that only headless runs send, 16 paths:**
- `input.driver.sent`;
- `input.page.log.{coalesced,counts,pressed,trusted}`;
- `input.page.log.counts.{click,mousedown,mouseup,pointerdown,pointermove,pointerup}`;
- `window.events.{counts,offsets,trusted}`;
- `window.events.counts.{pointermove,pointerover}`.

The windowed plan has no steps (`page_plan`, `test_the_windowed_plan_sends_no_input`), because windowed native synthesis warps the person's cursor. `input.driver.sent` is 0 windowed and 84 headless, and every other path in this group is a page log of that input.

**Disposition:** shown to come from the plan. The headless values are gate assertions in `FirefoxMachineIdentityTests`:
- presses report buttons 1 and pressure 0.5;
- one `pointermove` per frame, with the rest coalesced;
- event screen offsets equal `mozInnerScreenX/Y`.

**The history-flood count, 2 paths:** `tells.static.historyFlood.reached` and `tells.static.href`. The count is 197 windowed, against 195 in all four headless runs. See the next section. The diff now classes these two paths as caused by the driver.

**Disposition:** a new gate test, `test_driver_navigations_leave_a_page_the_budget_of_a_typed_url` in `test_camoufox_firefox_typed_navigation.py`.

### Needs a patch (3)

- `tells.static.webgpu`
- `tells.static.webgpu.vendor`
- `tells.static.webgpu.architecture`

`requestAdapter()` gives `null` headless, and an adapter with empty strings in the window. Headless disables the GPU process, and WebGPU runs nowhere else on macOS.

**Disposition:** #388 (a pref and an independent patch-series entry), handled there.

## The history-flood count

The tells page calls `history.replaceState` up to 300 times and reports the last index whose URL took effect. None of the calls throws.

**Source (Firefox 159).**
- `BrowsingContext::CheckNavigationRateLimit` (`docshell/base/BrowsingContext.cpp:4546-4587`) counts each navigation by a non-system caller in a span of `dom.navigation.navigationRateLimit.timespan` seconds (10). It refuses each one past `dom.navigation.navigationRateLimit.count` (200), and it starts a new span at the first navigation after the old one has expired.
- `nsDocShell::InternalLoad` (`:8718`) checks the limit for page loads, and `AddState` (`:11052`) checks it for `pushState` and `replaceState`.
- A refusal returns `NS_OK`, so the page sees no exception: the URL and `history.state` stay as they were.
- The function has no headless branch. The count is kept per browsing context, and nothing resets it when a document changes, so a page shares the budget with everything its tab loaded in the preceding 10 s.

**Model.** The probe drives the plan with `tabs.update`, which loads with the extension's principal, so each page load counts. Headless, all four pages (window, detect, input, tells) load within one span. The tells page then gets 196 calls, which is index 195. In the window, the detect page took 16.9 s, against under 1 s headless. So the span expired before the input page loaded. The input and tells pages opened a new span, which leaves 198 calls, index 197.

**Headless experiments, 2026-11-09:**

| Plan | Predicted | Measured |
| --- | --- | --- |
| default, 0007 snapshot | 195 | 195 in 6 runs |
| default, 0006 snapshot (the windowed build) | 195 | 195 in 3 runs, and in the 4 headless runs of the windowed session |
| tells page only | 198 | 198 |
| window page, then tells | 197 | 197 |
| 10.5 s pause page after detect, the windowed timeline | 197 | 197 in 2 runs on 0007 and 1 run on 0006 |
| 10.5 s pause page before tells | 198 | 198 |
| default, with the limit set to 100 | 95 | 95 |
| default, with the GPU process allowed headless | 195 | 195 in 2 runs |

So the count is not run-to-run noise: it is the same in every repeat of a timeline. The windowed figure is exactly what the default plan gives headless once the detect page takes longer than the remaining span. It is not a difference between modes.

**What a page can see.** A page can count how many navigations its tab made in the last 10 s. A person typing a URL makes none: address-bar loads use the system principal, which the limit skips. The driver's loads use the system principal too (`firefox_experiment/parent.js`, `loadURI`). The new gate test loads a flooding page into four fresh tabs:
- a person typing the URL;
- the driver's `create_tab`;
- the driver's `navigate`;
- an extension's `tabs.update`.

It asserts that both driver loads leave the page the same budget as the typed URL, and that `tabs.update` leaves one fewer. It passed 8 of 8 times alone, and 3 of 3 times with its file in the gate, on the patched 0007 snapshot. A link click sent through native input counts against the budget, as a person's click does.

## Residuals

These are recorded in #260.

- **Frame-interval spread.** At 120 Hz, the window's frame intervals had a p95 of 9.1–9.3 ms. The headless frame clock of patch 0004 gives 8.3–8.4 ms. The medians and the refresh rate agree. The p95 deviation from the 8.33 ms period was 0.97 ms on the window page and 1.03 ms on the input page's idle series; headless it is about 0.1 ms. #260's frame assertion allows 1 ms, so this display's own idle series would fail it marginally. A page that measures frame jitter could see that headless frames are more regular than this display's. The evidence is one windowed sample.
- **Fonts.** The identity's font list came from the capture kit's `document.fonts.check`, which in Firefox returns true for any system family name. So it lists candidates, not installed fonts. Both driven browsers show the fonts stock Firefox shows in normal browsing (#260, 2026-11-08; #393).
- **Window below the available screen.** macOS placed the real window with its bottom edge 50 px below the bottom of the available screen. The headless identity keeps the window inside the available screen, as #260 asserts, so a real windowed Firefox doesn't always meet that rule.
- **The windowed detect page stall.** The detect page took 16.9 s in the window and under 1 s headless. The record has no step timings, so the step can't be named. All of the page's values agreed between modes. Headless runs with the GPU process allowed, which is #388's planned configuration, ran the page in about 0.7 s with step timings added. This stall is what moved the history-flood count.

## Limits

- One windowed run. No further windowed run was made for this report, and none can be made without the user present.
- The new gate test was run on the patched build only. Mozilla's signed 159.0 release refuses the driver's Experiment at launch, for this file's existing tests as well.
- No capture, identity file or run output is tracked. The windowed record was read in place.
