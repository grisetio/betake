# E5: honest Firefox

Date: 2026-10-30. Evidence, not requirements.

Experiment E5 from the identity-attestation ideas (#246) and their synthesis (#249). The question is whether release-line Firefox, with no Juggler, Marionette or CDP, can be driven by a privileged WebExtension well enough to replace the Camoufox driver. Every measurement used loopback fixture pages only.

| Component | Identifier |
| --- | --- |
| live-web base | `d54bf0a` |
| Test build | Firefox 159.0 unbranded add-on-devel, aarch64, buildid 20261026204222, mozilla-release `1f8ec98e42ab90c799bf3f0135134f5783218b72`, Taskcluster task `dYlbPqihRfu2WgiEiDKyfQ` |
| Signed baseline | Firefox 159.0 release DMG, universal binary, Developer ID team `43AQ936H96` |
| Camoufox baseline | 156.0.1-beta.36, Python camoufox 0.5.8, Playwright 1.62.0 |
| Gecko source reference | `FIREFOX_159_0_RELEASE` |
| Host | macOS 26.5 (25F71), Apple M4 Pro, 24 GiB, built-in display only |
| Conditions | Session locked and display asleep for the whole run; load average 2 to 11 from other agents |

The prototype is in `prototypes/honest-firefox/`. It contains:

- an MV2 extension with an `experiment_apis` parent script for trusted input, dialogs and the file picker;
- an isolated-world observer that keeps refs in a `WeakRef` map and never changes the DOM;
- a stdlib WebSocket driver and fixture server;
- a Camoufox baseline that drives the same fixtures through Playwright;
- two small macOS probes, one for permission preflight and one for creating a virtual display.

## Verdicts

1. **Trusted input.** Feasible headless through the Experiment API. Native mouse synthesis produces trusted, coalesced, frame-aligned pointer streams with a complete click sequence. `nsITextInputProcessor` produces trusted keys. Content-script events are untrusted. `CGEventPostToPid` was not tested: it needs Accessibility (PostEvent), which was not granted.
2. **Observation without page JS.** Nothing page-visible was found. The driven browser matched stock and signed release on every probed field apart from window geometry the driver chose and rAF noise.
3. **Parity.**
   - Feasible: navigation and waits, observe/find/refs/bounds, click, type, fill, scroll, upload, dialogs, downloads, response bodies, screenshots and region capture, multiple and private tabs, uBO and Consent-O-Matic.
   - Not achieved: HTML5 drag-and-drop.
   - Not measured: headed mode on a virtual display.
4. **Efficiency.** Headless with the extension, it used less than half of Camoufox's footprint at every tab count, with 14.25 against 6.08 tabs per GiB at 20 tabs. Cold start was about 1.4 s against 12.9 s. Observe and find took a third as long. The headed figures are missing.

## Build choice

Release Firefox enforces add-on signing and refuses experiment APIs, and no pref changes that. The unbranded add-on-devel builds that Mozilla publishes are made from the same mozilla-release revision as the shipped release. In them, `xpinstall.signatures.required` is honoured and `extensions.experiments.enabled` takes effect. DevEdition (160.0b2) and Nightly (161.0a1) would also work, but they track a newer Gecko than Zen does.

Differences from the signed release that matter here:

- Branding is "Nightly" and the bundle identifier is `org.mozilla.nightlyunofficial`. Neither is page-visible. The UA string, `buildID`, globals and every other probed field matched release.
- The app has an ad-hoc linker signature, not Mozilla's Developer ID. Gatekeeper treats it as unidentified, and Mozilla does not notarize it.
- The signing and experiment prefs work. Release ignores them.
- Widevine was rejected in both builds because loopback-only networking blocks the CDM download. Whether an unbranded build can obtain Widevine is unknown. Clear Key was granted in both.

Verification:

- The unbranded DMG's SHA-512 matches the task's `target.checksums`.
- Its SHA-256 matches the task's `chain-of-trust.json`, and the ed25519 signature on that file verifies against the docker-worker public key pinned in scriptworker's constants.
- The release DMG's SHA-512 matches `SHA512SUMS`, which carries a valid signature from the Mozilla Software Releases key `14F2 6682 D091 6CDD 81E3 7B6D 61B7 B526 D98F 0353`.

**Zen.** Zen 1.24b (2026-10-29) tracks Firefox 159.0, so the test build has the same Gecko as the user's everyday browser. Zen 1.23.4b tracked 158.0.1. This matters for Q2: a Firefox 159 fingerprint is current, and it looks the same as the user's real browser at the engine level. The Camoufox baseline is three majors behind, on 156.0.1. Zen and its profiles were not touched. No `org.mozilla.firefox` bundle is installed, so the test copies had no running Firefox to hand off to. Each launch also used `-no-remote` and a temporary profile.

## Q1: Trusted input

All of these runs were headless with APZ disabled (see Caveats). Frame alignment is measured from the dispatch time of each `pointermove` to the nearest rAF callback.

| Path | `isTrusted` | 40 moves become | Coalesced per event (max) | Median ms from frame | Click sequence |
| --- | --- | --- | --- | --- | --- |
| (a) Content-script `dispatchEvent` | false | 40 untrusted | n/a | n/a | complete but untrusted. Only the `focusin` from `element.focus()` is trusted |
| (b) Native mouse synthesis, burst | true | 1 | 40 | 0.3 | down, focusin, up, click, `detail` 1, user activation |
| (b) Native, 4 / 8 / 16 ms spacing | true | 4 / 5 / 6 | 15 / 13 / 9 | 0.3 / 0.32 / 0.4 | same |
| (b) `synthesizeMouseEvent`, sync and async | true | 1 to 8 | 40 to 9 | 0.1 to 1.3 | **`pointerup` missing** |
| Camoufox (Juggler), 40 steps | true | 41 | 1 | 3.1 | complete |
| Camoufox, 40 separate calls | true | 40 | 1 | 5.5 | complete |
| (c) `CGEventPostToPid` | not run | | | | |

- **Native synthesis looks like a real mouse.** Firefox's content process coalesces the moves into one `pointermove` per refresh tick, and that event sits within half a millisecond of the frame. Camoufox never coalesces: it delivered up to 25 `pointermove` events in one frame, each with exactly one coalesced event, a few milliseconds off the frame. The synthesis predicted this tell, and the result confirms that it comes from Juggler's dispatch, not from Firefox.
- **`synthesizeMouseEvent` is unsafe for clicks.** It skips `pointerup`, which pages can see, so it should only be used for moves.
- **Keys.** `nsITextInputProcessor` produced trusted `keydown`, `keypress`, `beforeinput`, `input` and `keyup` for every character. Native key synthesis is not implemented by the headless widget. In Gecko 159, `HeadlessWidget` has no `SynthesizeNativeKeyEvent`.
- **Wheel.** Both native and synthetic wheel events were trusted, in pixel mode, and scrolled the page.
- **Drag.** `pointerdown` and `dragstart` were followed at once by `pointercancel` and `dragend`, with no `dragover` or `drop`. Native mouse events do not drive a headless drag session. The test-only drag-session APIs might, but they were not tried.
- **Page-visible residue.** The click events showed no page-visible difference from real input except the window geometry the driver chose. Focus is a separate case: a stock headless window reports `document.hasFocus()` false. The driver raises its own window, after which the page sees true without `focusmanager.testmode`. Camoufox's Juggler forces true.

**Path (c) did not run.** `CGPreflightPostEventAccess`, `AXIsProcessTrusted`, listen-event access and screen-capture access were all false, so the branch stopped without prompting. To post events, the responsible process needs **Accessibility**, the PostEvent service listed under Privacy & Security, Accessibility. Here that process is the T3 Code runtime `/nix/store/5aywanvpihn74jyakh6wy9lywmkqap13-t3-code-runtime-0.1.3-codex-usage.1/t3`. A small signed helper that holds the grant itself would be a narrower target. The questions about parallel windows and the user's cursor, focus and keyboard remain open.

### Safety findings for any headed design

- **Native synthesis moves the real cursor on macOS.** Gecko's headed `SynthesizeNativeMouseEvent`, and its scroll counterpart, call `CGWarpMouseCursorPosition` and re-associate the mouse (`widget/cocoa/nsCocoaWindow.mm`, about lines 406–420 and 531–546 at `FIREFOX_159_0_RELEASE`). A headed honest Firefox therefore cannot use the native path while the user is at the machine. The prototype refuses native mode unless the browser is headless. In a headed browser only the in-process paths are safe: `synthesizeMouseEvent` for moves, and `nsITextInputProcessor` for keys.
- **Window raises can steal focus.** `nsCocoaWindow::SetFocus` with raise calls `activateIgnoringOtherApps:` when the app is in the background, gated by `mozilla.widget.raise-on-setfocus`. A headed driver would have to disable that pref, or live in a bundle that can never become the active app, before it could be run beside the user.
- **A virtual display outlived its owner.** An ad-hoc-signed helper created a `CGVirtualDisplay` with no entitlement: 1280×800, not mirrored, placed left of the built-in display, which stayed the main display. The cursor position and frontmost app were unchanged. When the helper exited, the display stayed online, and the session was still locked with the built-in display asleep. A second helper with the same identity was refused. A headed design must release the display explicitly and confirm that it is gone. It must also not rely on process exit, at least while displays are asleep.

## Q2: Observation without page JS

The detection fixture compared three configurations of the same 159 build:

- driven with the extension;
- stock, with the same profile prefs and no extension;
- the signed release build, stock.

| Probe | Result |
| --- | --- |
| `navigator.webdriver` | false, with a native getter, in all three |
| Worker loads of `chrome://juggler`, `chrome://marionette`, `resource://`, `moz-extension://` | `SecurityError` in all three |
| Worker load of `chrome://remote` | `error` event in all three, release included |
| Script loads of the same URLs | `error` in all three |
| `fetch` of `moz-extension://` | `TypeError` |
| Extension URLs in DOM attributes or resource timing | 0 |
| Globals | 987 names, identical digest in all three |
| Navigator props, CSS support, codecs, MSE, EME, WebGL, fonts, permissions, storage quota | identical |
| During observe | 0 calls on 11 trapped DOM prototypes, 0 mutations, no main-thread gap over 20 ms |
| During typing | no untrusted events |

- **Driven against stock.** The only differences were the window geometry chosen by the driver (1280×800 at `screenX` 26) and rAF noise.
- **Stock against release.** Identical apart from rAF noise.
- **Not page-visible.** The content script runs in an isolated world and is injected only when a command needs it, and the background never touches page globals. `web_accessible_resources` is empty, so there is nothing to probe.
- **Residual tells.** Two remain:
  - the driver must set window geometry deliberately, as it does today;
  - headless input requires disabling APZ, which could show through scroll timing (not probed).

## Q3: Parity with the Camoufox driver

| Capability | Status | Mechanism |
| --- | --- | --- |
| Navigation and waits | feasible | `tabs.update`, plus `webNavigation.onCompleted` matched on the main frame and exact URL. For input after a load, a settle wait of a few frames is also needed, because of Firefox's input-security guard |
| observe, find, refs and bounds | feasible | isolated-world walk with `WeakRef` refs and client rects; about 1 ms in the page |
| click | feasible | native path in the parent, hover confirmed before press, 60 ms hold |
| type and fill | feasible | click focuses the field, then `nsITextInputProcessor` |
| scroll | feasible | native or synthetic wheel |
| drag | **infeasible** with this input path (HTML5 DnD); unknown with test drag-session APIs | |
| File upload | feasible | the parent replaces the file-picker factory with a picker that returns `nsIFile`s; the page received the file |
| Dialogs | feasible | `common-dialog-loaded` observer plus tab and content dialog managers; alert shown, confirm returned false under a dismiss policy. The window must be activated first, or the dialog never initialises |
| Downloads | feasible | `downloads` API, with the directory set by prefs; a 4096-byte file completed |
| Response bodies | feasible | `webRequest.filterResponseData`; a 70,803-byte main document was captured |
| Screenshots and regions | feasible | `tabs.captureTab`: full PNG in about 7 ms, region JPEG in about 1.5 ms, about 500 captures/s of a static half-scale JPEG |
| Multiple and private tabs | feasible | windows API with `incognito: spanning`; private-browsing permission granted in the profile; three tabs observed in parallel |
| uBlock Origin and Consent-O-Matic | feasible | both XPIs loaded from the profile's extension directory beside the driver |
| Headless | feasible | measured below |
| Headed on a virtual display | **unknown** | not run (see Q4) |

## Q4: Efficiency

Both browsers were headless with loopback-only prefs and neither ran uBO. Memory is the summary total from `footprint`, plus summed RSS. Idle CPU is measured over 10 s after a 4 s settle, as a percentage of one core. Latency is median / p95 ms over 30 iterations.

| Tabs | Honest footprint MiB | RSS MiB | Idle CPU % | Tabs/GiB | Camoufox footprint MiB | RSS MiB | Idle CPU % | Tabs/GiB |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 558 | 1,858 | 3.8 | 1.84 | 1,186 | 2,252 | 14.4 | 0.86 |
| 5 | 928 | 2,722 | 8.8 | 5.52 | 2,494 | 4,646 | 0.3 | 2.05 |
| 10 | 1,159 | 2,956 | 2.5 | 8.84 | 2,970 | 5,433 | 1.7 | 3.45 |
| 20 | 1,437 | 3,231 | 2.8 | 14.25 | 3,369 | 5,886 | 2.3 | 6.08 |

| Command | Honest | Camoufox |
| --- | --- | --- |
| Cold start to first loaded page | 1,385 to 1,549 | 12,895 (includes the package generating a fingerprint) |
| observe | 1.1 / 1.4 | 3.2 / 5.3 (`aria_snapshot`) |
| find | 0.8 / 1.0 | 2.6 / 3.6 |
| click | 161 / 165 to 231 | 148 / 279 |
| type 10 characters | 0.9 / 1.2 | 3.6 / 7.0 |
| navigate, load only | 7.7 / 9.3 | 7.3 / 9.9 |
| navigate, then input-ready | 165 / 167 at load 2; 421 / 514 at load 5 | n/a |
| screenshot JPEG | 4.4 / 4.8 | 8.4 / 21.4 |

- **Both browsers ran 13 processes at 20 tabs.** Every fixture tab is on the same `127.0.0.1` site, so the per-site isolation that multiplies content processes on real sites never kicked in. The tabs/GiB figures are an upper bound for both browsers.
- **The click times are not like-for-like.** The honest click includes a 12-step eased path, hover confirmation and the 60 ms hold. Playwright's click includes actionability waits instead.
- **The input-ready navigate figure has no Camoufox counterpart.** It includes waiting out the input-security guard. Camoufox gets around the guard through Juggler, so the comparable figure is the load-only row.
- **Camoufox's 14.4% idle CPU at one tab** is the end of its startup work. At the larger tab counts both browsers settle to about 2–3%.
- **The headed run on a virtual display was not measured.** Three reasons:
  - The session was locked with the display asleep, so a headed window would have been occluded and throttled. The user's focus could not be verified either.
  - The focus-raise finding above means a headed Firefox could take the active app on unlock unless a pref or bundle change rules it out first.
  - The virtual display created for the test did not go away when its helper exited, and creating more was not justified.

## Caveats

- **rAF ran at about 8–13 Hz headless** in both engines on this host. This was already recorded in `headless-detection-2026-10.md` and `v02-direction-discussion.md`. Frame-relative timings and the number of coalesced events per frame scale with that rate.
- **APZ had to be off** (`layers.async-pan-zoom.enabled` false) for headless parent-dispatched input to be reliable. With APZ on, native clicks were dropped intermittently. Release Firefox enables APZ, so this is a pref deviation.
- **The machine was busy.** Load averaged between 2 and 11 from other agents during the runs. The first input-ready navigate figures came from the higher end.
- **Upload has a gap.** What a picker does when no files are queued was not established.
- **The Camoufox baseline downloaded a fingerprint model from GitHub** on first use. That traffic came from the Python package, not the browser. Every browser launch used a dead proxy for non-loopback traffic.
- **The uBO XPI was taken from Camoufox's add-on cache, and Consent-O-Matic from the Nix store.** Neither was committed.

## Implications

The honest path removes the protocol tells measured here: Juggler's never-coalesced pointer stream, forced focus, and Camoufox's lag behind the current Gecko. It also halves memory. It costs Camoufox's fingerprint spoofing, HTML5 drag, and the assumption that headed input is harmless. Headless is the shape that works today.

A headed variant needs three things, each still an open question:

- a virtual display that is torn down reliably;
- a bundle or pref that can never take the active app;
- in-process input only, or a granted PostEvent helper.
