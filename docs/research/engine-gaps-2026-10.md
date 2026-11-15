# Engine gaps: automation tells, Widevine, memory and the Firefox input race

Date: 2026-10-31. Evidence, not requirements.

E14 closes four gaps left by E6 (#267), E11 (#271) and E13 (#264) before the engine choice. Engine F is a lightly patched Firefox driven by a privileged WebExtension Experiment, with no Juggler, Marionette or CDP. Engine C is a lightly patched Chromium driven over CDP through `--remote-debugging-pipe`, with no `Runtime.enable` and with reads in isolated worlds. Both engines were measured on the same host, with the same fixtures and the same input plans. Every run was headless with fake media devices, and every page was loopback-only.

| Component | Identifier |
| --- | --- |
| Patched Firefox (F) | E6 patches 0001–0003 on `2ddd48eb` (159.0), `add-on-devel` mozconfig, unofficial branding, rebuilt for E14 from #267 head `6578218` |
| Official Firefox | E6's `add-on-devel` 159.0 (BuildID 20261026204222, `1f8ec98e`) and Firefox Release 159.0 (BuildID 20261022150525, `5add844c`) |
| Patched Chromium (C) | E13 build from #264 head `6de8bab`: Chromium 156.0.8078.80 (`fb096c00`), `is_official_build`, unbranded, proprietary codecs, patches 0001–0004 |
| Stock Chromium | Chrome for Testing 156.0.8078.80, the same revision |
| Harness | `benchmark/engine_gaps/`, the E11 efficiency harness (#271), and the E6 efficiency harness and driver (#267) |
| Host | Mac16,8 (arm64), macOS 26.5 (25F71), display asleep for every run |

## Answer

| Gap | Engine F | Engine C |
| --- | --- | --- |
| Automation tells the driver leaves on a page | The driver's own navigation sends `Sec-Fetch-Site: same-origin` without `Sec-Fetch-User`. Fixing it means loading the page with the system principal. Official builds report `buttons` 0 and `pressure` 0 on presses, which patch 0001 fixes (1 / 0.5 in 3 of 3 runs). Nothing else in the driven path was visible: no `webdriver`, no inspector or stack traces, no globals, and the Juggler and Marionette `chrome://` probes see a stock Firefox. Headless F coalesces `pointermove` heavily, but that comes from the engine, not the driver. | `navigator.webdriver` from the pipe switch, removed by `--disable-blink-features=AutomationControlled`. `history.length` is 2 because the tab starts at `about:blank`. Nothing else in the driven path was visible. The reachable CDP tells (`Runtime.enable`, `Debugger.enable`, `Runtime.addBinding`, main-world evaluation, main-world init scripts) all fire, but only when the driver calls them. |
| Widevine | Unbranded builds use the same Mozilla update service as official builds. The CDM installs on first use (1.1–1.3 s) and then answers in 3 ms. Offline, `requestMediaKeySystemAccess` hangs for 60 s and then rejects. | The unbranded build has no Widevine. It rejects in 15 ms with Chromium's generic message. Adding Widevine needs a full rebuild and a separate Google licence. |
| Memory at 20 tabs (median, MiB) | Patched: 1431 at DPR 1, 2277 at DPR 2. Official F in the same batch: 2288 at DPR 2. | Patched with identity switches: 1557 at DPR 1, 2020 at DPR 2. Without them: 1387 at DPR 1. |
| E6's input failure | Root cause found: Firefox's new-user Terms of Use modal covers the driver window in about 27% of launches. Either of two pref fixes removes it: 0 failures in 120 official-build launches and 60 patched-build launches. A rarer focus loss (2 of 36) is still unexplained. | Not applicable |

## Conditions

- Every browser ran headless, with a fresh temporary profile under `.work/e14/`. Firefox used `media.navigator.streams.fake`. Chromium used `--use-fake-device-for-media-stream --use-fake-ui-for-media-stream`.
- The display was asleep for every run. Frame pacing in both engines is therefore not that of a 120 Hz panel (see "Frame cadence").
- Only the EME runs reached the network. The patched-Firefox and official-Firefox runs with `--network` reached `aus5.mozilla.org` and Google's CDM CDN. Every other run used a dead proxy and the fixture on 127.0.0.1.
- Load average:
  - Tells matrix: 3–7.
  - Memory rounds 1 and 3: 1.6–5. Memory round 2: up to 18, because a Chromium checkout clone (for the abandoned Widevine build) and the race batch ran at the same time.
  - Race batches: up to 18.
  - Patched-F tells, cadence, race and EME runs (03:56–04:07Z): 1.7–4.4.
  - Memory batch 2 (from 04:07Z): see the memory section.

## 1. Automation tells

### Method

`benchmark/engine_gaps/tells.html` is a loopback fixture. It records the following:

- Inspector traps, each with a per-call count:
  - an inherited `name` getter read during console serialization;
  - `Error.prepareStackTrace` calls;
  - an error `stack` getter;
  - a Proxy `ownKeys` walk through `console.groupEnd`.
- A stack probe on page listeners and hooked DOM methods (`focus`, `click`, `scrollIntoView`, `querySelector`). It records any frame that is not the page's own.
- New globals and document attributes, and a `debugger;` pause probe.
- Event fields: `isTrusted`, `buttons`, `pressure`, screen minus client, movement, coalesced count, `sourceCapabilities`, and handler latency.
- Static probes:
  - `navigator.webdriver`, including in a worker;
  - focus and visibility;
  - `history.length` and navigation activation;
  - Sec-Fetch headers, recorded by the fixture server;
  - deep-stack and shallow-stack timing;
  - `chrome://` and `resource://` worker construction;
  - a popup without a gesture;
  - a 300-call `replaceState` flood;
  - the time to the first script.

Each scenario runs once undriven, launched from the command line with the fixture URL. It runs once driven: open, read, then the E11/E6 interaction plan, which is 75 mouse steps, 5 keys and 6 wheel steps. It then runs once for each named control, where the driver deliberately makes one detectable call. The driven scenario was repeated three times on each configuration.

Engine C reads through `Page.createIsolatedWorld` plus `Runtime.evaluate` with a `contextId`. It never calls `Runtime.enable`, and it sends input with `Input.dispatchMouseEvent` and `Input.dispatchKeyEvent`. Engine F uses E6's driver unchanged: content-script reads, `sendNativeMouseEvent`, `nsITextInputProcessor`, and `activate` before input.

### Results

The values are identical across the three repeats unless a range is given.

| Probe | CfT stock (`--headless`) | CfT identity | Patched C identity | Official F | Patched F |
| --- | --- | --- | --- | --- | --- |
| `navigator.webdriver` (page and worker) | true | false | false | false | false |
| Inspector traps during the driven run | 0 | 0 | 0 | 0 | 0 |
| Foreign frames in page stacks (including the isolated-world or content-script `focus`, `click` and `scrollIntoView`) | 0 | 0 | 0 | 0 | 0 |
| New globals or document attributes | none | none | none | none | none |
| Press `buttons` / `pressure` | 1 / 0.5 | 1 / 0.5 | 1 / 0.5 | 0 / 0 | 1 / 0.5 |
| Pointer events' `sourceCapabilities` | null (mouse events: `{firesTouchEvents:false}`) | same | same | undefined (not implemented in Gecko) | undefined |
| `pointerrawupdate` events for 75 sent moves | 71 | 71 | 71 | 71 | 71 |
| `history.length` after the driver opens a URL (undriven: 1) | 2 | 2 | 2 | 1 | 1 |
| Navigation activation (undriven: `replace` on C, none on F) | `push` | `push` | `push` | `push` | `push` |
| Sec-Fetch on the driver's navigation (typed URL: `none`, `?1`) | `none`, `?1` | `none`, `?1` | `none`, `?1` | `same-origin`, no `Sec-Fetch-User` | `same-origin`, no `Sec-Fetch-User` |
| Sec-Fetch on a click navigation | `same-origin`, `?1` | same | same | `same-origin`, `?1` | `same-origin`, `?1` |
| `document.hasFocus()` (driven / undriven) | true / true | true / true | true / true | true / false | true / false |
| `chrome://juggler`, `chrome://marionette` and `chrome://remote` worker probe | n/a | n/a | n/a | juggler and marionette throw `SecurityError`; `chrome://remote/…`, `chrome://global/…`, `chrome://browser/…` and `resource://` construct | same as official |
| Deep-stack / shallow-stack time | 1.5–2.5 / 1.7–1.8 ms | 1.5–2.4 / 1.8–2.3 ms | 1.5–2.1 / 1.6–2.2 ms | 8–9 / 0–2 ms (undriven too) | 8–9 / 0–1 ms (undriven too) |
| Popup without a gesture | blocked | blocked | blocked | blocked | blocked |
| `replaceState` flood reached | 300 | 300 | 300 | 198–199 (undriven too) | 198–199 (undriven too) |

Handler latency was measured as event `timeStamp` to handler `performance.now()`, as a median over the driven run:

| Event | CfT stock | CfT identity | Patched C | Official F | Patched F |
| --- | --- | --- | --- | --- | --- |
| `pointermove` | 22 ms | 44 ms | 17 ms | 5–8 ms | 4–8 ms |
| `pointerdown` | 1.4 ms | 0.3 ms | 1.3 ms | 2–2.5 ms | 0.5–1.5 ms |
| `keydown` | 0.3 ms | 0.2 ms | 0.2 ms | 0–1 ms | 0–1 ms |
| `wheel` | 227 ms | 237 ms | 62 ms | 0–1 ms | 0–1 ms |
| Trusted `pointermove` events for 75 sent moves (largest coalesced count) | 66 (2) | 69 (2) | 59 (3) | 6–9 (18) | 7–13 (18) |

### Controls: what a detectable driver call looks like

Each control ran on all three Chromium configurations with the same result.

| Driver call | Page-visible effect | Cost of avoiding it |
| --- | --- | --- |
| `Runtime.enable` | Within 1 s the `name` getter is read twice and `prepareStackTrace` is called once per probe. The `stack` getter no longer fires on 156, because of the V8 `getErrorProperty` change. | None. Engine C needs no Runtime events. Console capture would need a different channel. |
| `Debugger.enable` | The fixture's `debugger;` statement paused the page. Its reports stopped 170 ms before the control step and never resumed. | None. Never enable Debugger. |
| `Runtime.addBinding` | A global `e14Binding` appears. | None. Do not use bindings. |
| `Runtime.evaluate` in the main world, calling DOM methods | 3 page stacks show `at e14-main.js:1:34`. | None. Isolated-world calls of the same DOM methods left 0 frames. |
| `Page.addScriptToEvaluateOnNewDocument` in the main world | The global `e14Init` appears. | None. |
| The same call with `worldName`, and `Page.enable` alone | No page-visible effect beyond what any driven navigation shows (`push` activation, `history.length` 2). The first script ran at 14.9 ms against 114 ms undriven and 4.4 ms driven. | None. Note that the init script needs `Page.enable`: without it, neither world ran the script. |

On Engine F the equivalent controls are:

| Driver configuration | Page-visible effect |
| --- | --- |
| Marionette enabled (`marionette.enabled`, as Juggler-free WebDriver would) | `navigator.webdriver` true, the popup blocker off, and the `replaceState` flood limit lifted to 300, all from Marionette's recommended prefs. Sec-Fetch is `none`, `?1`. |
| Remote Agent (`remote.active-protocols`, BiDi) | The same three effects. |
| Content script writing to `window.wrappedJSObject` | A new global, `e14Leak`. |

### Each tell, its removal and its cost

| Tell | Engine | Removal | Cost |
| --- | --- | --- | --- |
| `navigator.webdriver` true | C | `--disable-blink-features=AutomationControlled` (tested), or a one-line patch to `runtime_features.cc` | None measured. The switch is itself visible only to a party that can read the command line. |
| `history.length` 2 and `push` activation on the first page | C | `Target.createTarget` with the URL instead of creating `about:blank` and then calling `Page.navigate`. Not tested in E14. | Requires the URL at creation time. |
| `Sec-Fetch-Site: same-origin` and no `Sec-Fetch-User` on the driver's navigation | F | Load the URL with the system principal, as a typed URL or a command-line URL does. The undriven runs show `none`, `?1`. This was read from source and not built into the driver. | A privileged `loadURI` in the Experiment instead of `tabs.update`. |
| `buttons` 0 and `pressure` 0 on presses | F (official builds) | E6 patch 0001. Tested: 1 / 0.5 in 3 of 3 patched runs. | A patched build. |
| Heavily coalesced `pointermove` (6–13 events for 75 moves) | F (headless engine) | `layout.frame_rate` 120 roughly halves it (15–16 events). Nothing tested removes it. See "Frame cadence". | More frames and therefore more CPU. That cost was not measured. |
| `sourceCapabilities` null on pointer events | C | Unverified as a tell. A real-input baseline needs global input events, which this run forbids. | — |
| Deep/shallow stack ratio of 8 | F | None. It is the engine's normal behaviour, present undriven and in Release 159. A detector that treats 8 as "driver attached" (AntiBrow, 2026-10) would flag every Firefox. | — |
| `Runtime.enable`, `Debugger.enable`, bindings, main-world evaluation, main-world init scripts | C | Do not call them. Engine C's design already avoids them. | Lost console and exception events. They need another path, such as an isolated-world `console` wrapper. |
| `chrome://` and `resource://` worker construction | F | Engine F's Experiment registers no `chrome://` package, so the hCaptcha/HUMAN Juggler probe sees an ordinary Firefox. The `remote`, `global`, `browser` and `resource` packages are part of every Firefox. | None. Keep the Experiment free of `chrome.manifest` content packages. |

### Frame cadence

`requestAnimationFrame` intervals on the fixture were far from a 120 Hz panel in every configuration. The quartiles come from the quiet undriven runs at 03:58Z, at a load of about 2:

| Configuration | rAF quartiles (ms) |
| --- | --- |
| CfT stock | 16.7 / 33.4 / 66.6 |
| Patched C identity (`refreshRate=120`, `UseDisplayRefreshRateForTimer`) | 33.3 / 58.3 / 66.7 |
| Official F | 39.0 / 79.6 / 116.8 |
| Patched F | 106.2 / 116.7 / 128.8 |
| Official F with `layout.frame_rate` 120 | 24.0 / 53.3 / 65.7 |
| Patched F with `layout.frame_rate` 120 | 8.5 / 42.2 / 61.7 |

Both engines dispatch one `pointerrawupdate` per sent move, 71 of 71. They differ in `pointermove`:

- Chromium dispatches nearly one `pointermove` per CDP move. It delivered 59–69 events with at most 3 coalesced.
- Firefox aligns `pointermove` to the refresh driver. It delivered 6–13 events with up to 18 coalesced. With `layout.frame_rate` 120 that became 15–16 events with up to 8–9 coalesced.

A real 120 Hz Firefox given moves 16 ms apart would show close to one `pointermove` per move. Headless F's coalescing is therefore a tell that comes from the headless engine, not from the driver. `layout.frame_rate` halves it, and nothing tested removes it.

Chromium's near one-to-one moves at 33–58 ms frame intervals are equally unlike a real 120 Hz Chrome, where moves are aligned to frames. The rAF medians are themselves a page-readable cadence in both engines.

The display was asleep, and the fixture's own probes load the main thread. A cadence comparison on an awake display, against a real-input baseline, is still open.

## 2. Widevine and EME

### Method

`benchmark/engine_gaps/eme.html` runs the following steps in a single undriven launch:

1. It calls `requestMediaKeySystemAccess` for each key system:
   - Widevine;
   - ClearKey;
   - `com.widevine.alpha.experiment`;
   - PlayReady;
   - FairPlay.
2. Each call uses seven configurations:
   - MP4/AVC;
   - WebM/VP9;
   - `SW_SECURE_CRYPTO`;
   - `SW_SECURE_DECODE`;
   - `HW_SECURE_ALL`;
   - persistent state;
   - distinctive identifier.
3. On the first success, it calls `createMediaKeys`, `getStatusForPolicy`, `setMediaKeys`, and then `generateRequest('cenc')` with a PSSH built for that system. It waits for the `message` event.
4. It calls `mediaCapabilities.decodingInfo` with a `keySystemConfiguration`.

No license server was contacted and nothing was spoofed. Branded Chrome was not launched, because its updater writes outside the profile.

### Results

| Build | First Widevine result (time) | Later launches | Session | Other configurations |
| --- | --- | --- | --- | --- |
| Chrome for Testing 156 (CDM 4.10.3112.0 bundled) | Granted (6 ms) | Granted (6 ms) | `license-request`, 1,702 bytes; `close()` resolves | `SW_SECURE_CRYPTO` granted. `SW_SECURE_DECODE`, `HW_SECURE_ALL`, persistent and distinctive rejected. |
| Patched Chromium 156 (`enable_widevine` false) | `NotSupportedError: Unsupported keySystem or supportedConfigurations.` (15 ms) | Same | — | ClearKey works. `decodingInfo` reports Widevine as unsupported. |
| Official F, network allowed | Granted after the CDM installs during the call (1,299 ms) | Granted (3 ms) | `license-request`, 2 bytes (a service-certificate request); `close()` still pending after 5 s | Same grants and rejections as CfT. The rejection message is "Key system configuration is not supported". OpenH264 2.6.0 was installed alongside. |
| Firefox Release 159, network allowed | Granted (1,003 ms) | Granted | Same | Same |
| Official F, offline (E6's dead GMP URL) | Pending for 60,001 ms, then `NotSupportedError: Timed out while waiting for a CDM update` | Same | — | Later Widevine calls in the same page also wait. ClearKey works. |
| Official F, `media.gmp-widevinecdm.enabled` false | `NotSupportedError: Widevine EME disabled` (0 ms) | — | — | — |
| Official F, `media.eme.enabled` false | `NotSupportedError: EME has been preffed off` (0 ms) | — | — | ClearKey still works. |
| Patched F, offline | Pending for 60,000 ms, then `Timed out while waiting for a CDM update` | — | — | The next Widevine call was still pending 15 s later. |
| Patched F, network allowed | Granted after the CDM installs (1,128 ms) | Granted (3 ms) | `license-request`, 2 bytes | Same as official F |

### What a page learns

- Neither engine hides a missing CDM. On C the basic MP4 Widevine request is rejected at once, and `decodingInfo` agrees with the rejection. On F, Widevine either hangs for 60 s or rejects with a message that names the cause. The cause can be the pref, EME being disabled, or the timeout.
- C's message is the same one Chromium gives for any unsupported configuration. F's messages are more specific, so F reveals which state it is in. `requestMediaKeySystemAccess` is on HUMAN's fingerprint property list. That listing does not show how the result is used.
- When the CDM is present, the grant and rejection pattern of CfT and Firefox is the same as that of their branded builds on macOS: software-secure crypto only. A page sees nothing build-specific. Whether licence servers accept the CDM is decided server-side by VMP and host verification, and E14 did not test it.

### Cost of closing the gap

| Engine | Path | Cost |
| --- | --- | --- |
| F | Keep `media.gmp-manager.url` at Mozilla's default and allow the profile to reach `aus5.mozilla.org` and Google's CDN. | One CDM download per profile. The unbranded official build and the patched build received the same CDM, 4.10.3112.0, from the same service as Release. Without Mozilla's `.sig` host-verification files, the CDM probably runs as `PLATFORM_UNVERIFIED`. That was not tested. |
| C | Rebuild with `enable_widevine=true` and `enable_widevine_cdm_component=true`. The component updater fetches the CDM, and the CDM helper needs `disable-library-validation`. | Not done in E14. A new checkout path made siso discard E13's state, which means a full rebuild of 57,659 steps (E13's clean build took 4 h 47 min). `third_party/widevine/LICENSE` requires a separate agreement with Google. Without VMP signing, production services typically refuse. |

## 3. Memory at 20 tabs

### Method

The E11 Chromium harness and E6's Firefox harness were used unchanged. Each run opens 20 tabs of the same local pages and records the browser's `phys_footprint` summed over its processes. Each configuration ran once per round over three rounds, with configurations interleaved. The table gives the median and the range.

Batch 1 (01:47–03:07Z, load 1.6–5 in rounds 1 and 3 and up to 18 in round 2) compared stock CfT, patched C and official F. Batch 2 (04:07–05:07Z, load 1.2–4.2) added patched F, and repeated patched C and official F as anchors.

| Configuration | Batch | 1 tab | 5 tabs | 10 tabs | 20 tabs |
| --- | --- | --- | --- | --- | --- |
| **DPR 1** | | | | | |
| CfT stock `--headless` | 1 | 286 | 516 | 767 | 1401 (1385–1435) |
| Patched C, no identity switches | 1 | 292 | 518 | 775 | 1387 (1341–1452) |
| Patched C, identity | 1 | 299 | 664 | 961 | 1560 (1547–1666) |
| Patched C, identity | 2 | 292 | 659 | 957 | 1557 (1544–1573) |
| Patched C, identity without `hdrMaxLuminanceRelative` | 2 | 290 | 659 | 950 | 1541 (1537–1559) |
| Official F, APZ off | 1 | 614 | 815 | 1017 | 1433 (1408–1435) |
| Patched F, APZ off | 2 | 635 | 829 | 1019 | 1431 (1425–1451) |
| **DPR 2** | | | | | |
| CfT identity | 1 | 364 | 818 | 1246 | 2012 (1962–2026) |
| Patched C, identity | 1 | 368 | 831 | 1209 | 2005 (1958–2021) |
| Patched C, identity | 2 | 370 | 823 | 1200 | 2020 (1982–2032) |
| Official F, reference identity, APZ on | 1 | 660 | 1035 | 1432 | 2263 (2256–2277) |
| Official F, reference identity, APZ on | 2 | 687 | 1050 | 1449 | 2288 (2268–2301) |
| Patched F, reference identity, APZ on | 2 | 788 | 1060 | 1446 | 2277 (2276–2305) |

Like for like at 20 tabs:

- DPR 1: patched F 1431, against patched C 1557 with identity switches and 1387 without them.
- DPR 2: patched F 2277, against patched C 2020. F costs 257 MiB (13%) more.
- The earlier figures were F 1535 and 2365 and stock Chromium 1439 and 2072. E14's patched-F numbers are 104 and 88 MiB lower than E11's. E14's stock CfT is also 38 and 60 MiB lower than E11's, so part of that difference is run conditions. The anchors repeated within 25 MiB across E14's two batches.

F's patches cost no memory: patched and official differ by 2–11 MiB at 20 tabs, which is within the range.

C's identity switches cost 170 MiB at DPR 1. HDR is not the cause: removing `hdrMaxLuminanceRelative` saved 16 MiB. The remaining candidates were not separated:
- `--force-color-profile=display-p3-d65`;
- `colorDepth=30`;
- the E13 features;
- `--window-size`.

At one tab, F is about twice C (635 against 292 MiB at DPR 1). The gap narrows with tab count.

## 4. E6's input failure

### Root cause

From Firefox 159, a fresh profile shows the `NEW_USER_TOU_ONBOARDING` spotlight (`browser/components/asrouter/modules/OnboardingMessageProvider.sys.mjs`, `PREONBOARDING_MESSAGES`). It is a window-modal `chrome://browser/content/spotlight.html` in `gDialogBox`. It opens about 950 ms after launch in the most recent browser window.

E6's driver opens its own window. If that window is already the most recent one when the modal opens, the modal covers it. Every native mouse event then lands on the spotlight's `<main>`, which is the "chrome `<main>`" target E6 recorded.

`TelemetryReportingPolicy._shouldShowTOU` gates the modal. Two settings suppress it:

- `termsofuse.bypassNotification` true, which Marionette's and the Remote Agent's recommended prefs set. That is why Playwright and WebDriver runs never meet it.
- `termsofuse.acceptedVersion` at or above the current minimum (4) together with `termsofuse.acceptedDate`.

A chrome-side journal Experiment (`benchmark/engine_gaps/diag/`) recorded window, focus, dialog and pointer events every 100 ms. Using it:

- In blocked launches, the driver window was activated a median 92 ms after `sessionstore-windows-restored` (range −55 to 167 ms).
- In launches where input arrived, it was activated a median 202 ms after it (range 133 to 713 ms).

When the modal covered the driver window, all five click attempts failed. The modal does not go away.

### Reliability

Official F (`add-on-devel` 159), window placed at E6's identity position, 30 launches per batch unless noted:

| Prefs | Launches | Input on the first attempt | Blocked by the modal | Other failures |
| --- | --- | --- | --- | --- |
| None (E6's setup) | 48 (18 + 30) | 35 | 13 (27%) | 0 |
| `termsofuse.bypassNotification` true | 30 | 30 | 0 | 0 |
| `termsofuse.acceptedVersion` 4, `termsofuse.acceptedDate` set to now | 30 | 30 | 0 | 0 |
| Accepted, no window placement | 30 | 30 | 0 | 0 |
| Accepted, no placement, tells flow (`observe`, then a 3.5 s settle) | 30 | 30 | 0 | 0 |

Patched F (E14 build), placement identity:

| Prefs | Launches | Input on the first attempt | Blocked by the modal | Other failures |
| --- | --- | --- | --- | --- |
| None | 30 | 22 | 8 (27%) | 0 |
| `termsofuse.bypassNotification` true | 30 | 30 | 0 | 0 |
| Accepted pair | 30 | 30 | 0 | 0 |

The modal opened in every baseline launch on both builds (48 official, 30 patched). Whether it covered the driver window was a race. The E6 patches neither cause nor prevent the failure.

E6 saw 6 failures in 17 launches. The 27% here matches.

A second, rarer loss remains, and its cause is unknown. It showed up in the tells harness on official F with the accepted prefs, in 2 of 36 driven runs: `ff-official-r2` before `activate` was added, and `ff-official-act3` after.

In both failed runs the page never received a `focus` event, neither at load nor after `activate`. All 37 runs that got input, official and patched, received one 68–168 ms after load. Some other window held activation and `activate` did not take it back. The journal would show which window, but the loss did not recur in any journaled run:

- official F, accepted, no placement: 30 of 30;
- official F, the tells flow with `observe` and a 3.5 s settle: 30 of 30;
- the tells harness repeated 30 times without the journal: 30 of 30.

The race harness retries `activate` and the click up to five times. The tells harness tries once.

### Fix and its cost

Write `termsofuse.acceptedVersion` and `termsofuse.acceptedDate` into the profile. This mirrors what a user who accepted the terms has. `bypassNotification` works as well, but it is a test-harness pref, and Marionette's recommended prefs set it too, so the accepted pair is the closer match to a user profile. Cost: two prefs. The default minimum, `termsofuse.minimumVersion` 4, is set in `browser/app/profile/firefox.js`. The Nimbus `preonboarding` feature can raise it remotely (`_configureFromNimbus`). If Nimbus is reachable, an accepted version below the new minimum brings the modal back. `bypassNotification` does not depend on the version.

## Decision implications

These are framed for both engines, on the measured evidence only.

- **Tells.** With two small changes each, neither driver left a page-visible trace in the tested set.
  - Engine C needs `--disable-blink-features=AutomationControlled`, and opening the target directly at the URL (untested).
  - Engine F needs a system-principal navigation (untested) and patch 0001.
  - C's risk is in what the driver might call: five CDP calls each produced a clear page signal. Keeping it safe takes a protocol allowlist in the driver.
  - F's risk is in the build and profile. Starting Marionette or the Remote Agent, or registering a `chrome://` package, would expose it.
  - Both engines' headless frame cadence differs from a 120 Hz panel. F's shows up as coalesced `pointermove`. C's shows up as unaligned moves at a low frame rate.
- **Widevine.** F has parity with Release without extra work. Its unbranded patched build gets the same CDM from Mozilla's service in about 1.1 s on first use. C has no Widevine until a rebuild and a separate licence from Google. Both expose a missing CDM to any page that asks. F's messages say why it is missing; C's message is generic.
- **Memory.** At 20 tabs and DPR 2, C uses 257 MiB (13%) less. At DPR 1, F uses 126 MiB less than C with its identity switches, and 44 MiB more than C without them. F's fixed cost is higher: about 340 MiB more at one tab.
- **Input reliability.** E6's failure was a profile setting that any Firefox-based engine needs, not a defect of the Experiment driver or of the patches. With the setting, both Firefox builds went 30 of 30 in every race batch. The rarer loss in open gap 8 is separate.

## Open gaps

1. A Widevine-enabled patched Chromium was not built. It needs a full rebuild (57,659 steps; E13's took 4 h 47 min) and a licence decision. Branded Chrome was not launched, because its updater writes outside the profile.
2. No engine's CDM was checked against a licence server, so VMP and host-verification acceptance is untested for both.
3. Two fixes were read from source but not built:
   - F's system-principal navigation fix in the driver;
   - C's `Target.createTarget` with the URL, to remove `history.length` 2.
4. There is no real-input baseline for `sourceCapabilities` on Chromium pointer events, or for frame cadence. Both need global input or an awake display, which E14 forbids.
5. The 170 MiB memory cost of C's identity switches at DPR 1 is not attributed to a single switch.
6. The Nimbus-raised Terms of Use minimum was not exercised, so `bypassNotification` versus the accepted pair was compared at minimum 4 only.
7. Every measurement ran with the display asleep.
8. The rarer Firefox loss (2 of 36 tells-harness runs, where the page never gets focus) has no root cause. It did not recur in 90 later runs, 60 of them journaled.

## Files written outside the scratch directory

- Firefox creates `~/Library/Caches/Mozilla/updates/<app path>/` for every app bundle it runs. E14's runs created that tree for the paths under `.work/e14/ff/`, containing empty `updates/` directories and `.parentlock`. It was removed after the runs.
- Firefox's crash-reporting Glean store at `~/Library/Application Support/Firefox/Crash Reports/glean/` (`db/data.safe.bin`, `crashping.pid`) was updated during the runs. The directory predates E14, because earlier experiments created it, so it was left in place. No crash reports were written.
- Chrome for Testing and the patched Chromium wrote nothing outside their `--user-data-dir`. `~/Library/Application Support/Google/Chrome for Testing/` dates from May 2026 and was not touched.
- `~/Library/Logs/DiagnosticReports/` has no entry from a browser process during E14.

## Sources

- Chromium source, read 2026-10-31 on `main`:
  - `content/child/runtime_features.cc`: `EnableAutomationControlled` is set by `kEnableAutomation`, `kHeadless` and `kRemoteDebuggingPipe`.
  - `content/browser/devtools/protocol/input_handler.cc`.
  - `third_party/widevine/cdm/widevine.gni`.
  - `media/media_options.gni`.
  - `third_party/widevine/LICENSE`.
- Firefox source, read 2026-10-31 on `main`:
  - `dom/base/Navigator.cpp`.
  - `dom/media/eme/MediaKeySystemAccessManager.cpp`.
  - `toolkit/modules/GMPInstallManager.sys.mjs`.
  - `browser/components/asrouter/modules/OnboardingMessageProvider.sys.mjs`.
  - `toolkit/components/telemetry/app/TelemetryReportingPolicy.sys.mjs`.
  - `remote/shared/RecommendedPreferences.sys.mjs`.
- Detection research, 2025–2026:
  - rebrowser-bot-detector commits `fb51a00` (2026-10-17) and `55fa59b` (2026-10-19);
  - rebrowser-patches README (2026-10-14);
  - Castle, "Why a classic CDP bot detection signal suddenly stopped working" (2025);
  - Sveba, "CDP fingerprinting" (2026-03-29);
  - Octo Browser, "CDP leaks in Puppeteer" (2026-06-02);
  - Camoufox issue #847, the hCaptcha `chrome://juggler` worker probe (2026-10);
  - botswin/PerimeterX-Privacy-Research (a readable copy of HUMAN's init script, 2025-12);
  - crbug 40280325 (the screen-coordinate fix, 2025-09-15);
  - CloakBrowser issue #493 and AntiBrow's October 2026 report (timing-ratio claims).
- Widevine: castLabs EVS and VMP wiki pages; BrowserOS issue #3010 and ego-lite issue #365 (macOS library validation); Brave's `browser/widevine/README.md`.
