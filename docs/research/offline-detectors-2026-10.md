# Offline bot detectors against live-web

Date: 2026-10-29. Evidence, not requirements.

Follows the Phase 0 step in the vision synthesis (#228), using the two detectors found in #232.

| Component | Identifier |
| --- | --- |
| live-web | `d54bf0a` (later `src` changes up to `706352b` touch only `page_classifier.py`) |
| Camoufox browser | 156.0.1-beta.36 (`/nix/store/g67jjhnqapmazldrp70my3c2z41nb0jx-camoufox-browser-156.0.1-beta.36`) |
| Python camoufox / Playwright / Python | 0.5.8 / 1.62.0 / 3.12.14 |
| Botscent | 1.1.0, `botscent/botscent` `8c1fb53bfe0558332c2d8ce18cfe4aa16f2061ec` (2026-10-08, MIT) |
| Double Agent | `@doubleagent-so/agent-detector` 0.4.1, signatures 2026.10.1, `a523214c3b6740a96c312dd011f8b2310589879a` (2026-10-06, MIT) |
| Chromium baselines | Playwright `chromium_headless_shell-1223` and `chromium-1223` (Chrome for Testing 148.0.7778.96), both headless |
| Host | macOS 26 (Darwin 25.5.0), arm64 |

## Method

- Both detectors were cloned from GitHub and read before use. Their page code was bundled with esbuild as IIFE scripts. Neither bundle makes network requests. Botscent's server half (`botscent.inspect`) ran in an isolated `uv` environment against the captured request headers.
- A loopback fixture on `127.0.0.1` served an order form: five buttons, a checkbox, two text fields, a textarea, a `<select>`, three draggable tiles, a canvas seat map and a 4200 px tall body. It loaded both detectors and a probe of my own. The probe recorded environment fields, `chrome://juggler` and `chrome://marionette` Worker probes, the rAF rate and a full trace of trusted and untrusted input events. Reports were posted back to the fixture server.
- live-web arms launched the broker the way the deterministic suite does: a temp profile, a fresh identity, add-ons disabled. The agent acted only through `live-web` CLI commands, as an agent would: `open`, `read`, `click` on refs, `check`, `fill`, `type`, `select`, `scroll`, `look`, `click --at` on the canvas, `drag` ref to ref and `drag --by`, `hover`, and `press`.
  - `agent`: 2–6 s of think time between commands, three runs.
  - `agent-fast`: no think time, two runs.
  - `hidden`: the agent acts with `--tab` on a tab that is not current, one run.
- Baselines used the same scenario with Playwright's own calls (`page.click`, `fill`, `press_sequentially`, `select_option`, `mouse.wheel`, `drag_and_drop`): raw Playwright on the pinned Camoufox, Camoufox `humanize=True` (two runs), and both Chromium builds. Playwright Firefox is not installed, so there is no plain-Firefox arm.
- A candidate arm (two runs) prototyped the fixes proposed below on the pinned Camoufox, outside `src`. It clicked through live-web's own `approach_start`, `glide` and `aim_inside` with a settle and a 60–140 ms hold, and typed with per-key down and up events, 50–120 ms holds and log-normal gaps.
- Agent-shell processes are timer-throttled on this host (#85): timers woke about 151 times a second and rAF ran near 11 Hz. Authoritative runs therefore ran under a launchd `ProcessType=Interactive` job, where timers woke about 666 times a second and rAF ran at 60 Hz. Two throttled live-web runs are kept as a comparison only.

## Verdicts

Double Agent scores each signal as a log-likelihood and fuses them with softmax. Its corroboration guard holds the verdict at human 0.51 unless two separate behaviour families fire (geometry, timing, text, coordinates, scroll). Signals listed with weight 0 are shadow signals and do not move the score.

| Arm | Runs | Botscent | Double Agent | Signals that carried the verdict |
| --- | --- | --- | --- | --- |
| live-web `agent` | 3 | human | agent 0.945 ×3 | `insert_text_without_keys`, `instant_field_fill`, `superhuman_typing` |
| live-web `agent-fast` | 2 | human | agent 0.838, 0.914 | the same three |
| live-web `hidden` | 1 | human | agent 0.947 | `click_without_approach` 3/3, `click_dead_centre` 3/3, `zero_press_duration` (mean 2.5 ms) |
| Raw Playwright on Camoufox | 1 | human | agent 0.999 | the click and text signals above, `page_sized_wheel`, `think_then_act` |
| Camoufox `humanize` | 2 | human | agent 0.772, 0.976 | text and typing signals; the second run also `click_dead_centre` |
| Chromium headless shell | 1 | agent (`browser.webdriver-flag`) | agent 0.99 | `auto.webdriver`, `headless_ua`, `headless_brand`, `webgl_software`, `no_browser_chrome`, `no_taskbar`, `rtt_zero`, `permissions_inconsistent`, `constant_key_hold` |
| Chromium for Testing, headless | 1 | agent (`browser.webdriver-flag`) | agent 0.99 | `auto.webdriver`, `headless_ua` and behaviour signals |
| Candidate input prototype | 2 | human | human 0.993, 0.995 | only human signals: `click_approach`, `typing_rhythm`, `mouse_kinematics` |
| live-web `agent`, throttled | 1 | human | agent 0.945 | the same three text signals |
| live-web `agent-fast`, throttled | 1 | human | human 0.51, insufficient | only the text family; see Artefacts |

Botscent's server half rated live-web's request headers human. A control with a HeadlessChrome UA was rated agent (`ua.headless-chrome`). The `Accept-Language` header `en-US,en;q=0.9,fr-FR;q=0.8` uses Chrome-style q-values, but Firefox 156 itself writes them that way (`netwerk/base/rust-helper/src/lib.rs` at `FIREFOX_156_0_1_RELEASE`), so it is not a tell.

## Environment signals

Double Agent's environment score was 0.269 in every live-web run, with no environment signal raised. Botscent's page probes found nothing either.

| Field | live-web value |
| --- | --- |
| `navigator.webdriver` | `false`, native getter on the prototype |
| UA / platform | Firefox 156 on macOS / `MacIntel` |
| Window / screen | outer 1440×900, inner 1440×814; screen 1920×1080, avail top 25 |
| DPR / colour depth | 1 / 24 |
| WebGL renderer | `Apple M1, or similar` |
| Fonts | 28 of 40 probed present, all consistent with macOS |
| WebGPU | absent (`dom.webgpu.enabled` is false in the device preferences) |
| Pointer events | pressure 0.5, width and height 1, one coalesced sample per move, `mozInputSource` 1 (mouse) |

Not probed by either detector, but measured:

- **Juggler.** `new Worker('chrome://juggler/…')` constructs and fires `onerror` later, while an unregistered package throws `SecurityError` at once. This is the camoufox#847 tell on this pin. `chrome://marionette` throws, so it says nothing. The pin move ranked first in #228 removes it; no issue filed.
- **Window position (#240).** `window.screenX/Y` reports the identity's centred position (240, 90). `mozInnerScreenX/Y` and every event's `screenX − clientX`, `screenY − clientY` stay at (4, 89) in every arm and identity. The two disagree, and the implied window top of about 3 px sits under a 25 px menu bar.
- **Background tab.** A tab the agent acts on with `--tab` while another tab is current stays `visible` with `hasFocus()` true, and no `visibilitychange` fires, because Juggler forces the page active. Botscent's hidden-input rule therefore cannot fire on this build. The remaining tell is that two tabs both claim focus, which a detector would need two frames to see.

## Input signals

| Command | What the page sees | Detector result |
| --- | --- | --- |
| `click @ref`, `check`, `uncheck` | No pointer moves before the press; press at the exact element centre; release within 0–6 ms | `click_without_approach`, `click_dead_centre`, `zero_press_duration` (#237) |
| `click --at`, `drag` | A curved glide, then a held press of 48–108 ms on `click --at` | no click signals |
| `fill` | One `insertText` input with no key events | `insert_text_without_keys`, `instant_field_fill` (#238) |
| `type` | Key events about 1 ms apart with 0 ms holds | `superhuman_typing` (#238) |
| `scroll` | One pointer move, then wheel steps of about 94–100 px, 49 ms apart (median) | no scroll signals |
| `select` | Trusted `input` and `change`, plus trusted `mousedown` and `click` on the `<option>` at (0, 0) with `detail` 0 and no pointer events | no signals |

In the `agent` runs, text entry alone supplied two families (text and timing), which is enough to pass the corroboration guard. The ref clicks did not fire there only because Double Agent pools all presses: the glided `click --at` presses and the 1.1–1.5 s `drag` holds diluted the ratios to 0.22–0.46 without approach, 0.6 centred and a 242–307 ms mean hold. In the `hidden` run, which had only ref clicks and no text entry, the ratios were 1, 1 and 2.5 ms, and the click signals decided the verdict. Both must change for a human verdict: the candidate arm, which changed both, scored human in both runs.

The `select` events come from Playwright's `select_option` in Camoufox, which also produced them in the raw Playwright and `humanize` arms. Their source inside Playwright or Juggler was not determined. A detector could flag a trusted click at (0, 0) with no pointer events, but neither does.

### Pointer paths

#232 reports that Arkose flagged curved paths whose hops all had the same step count. Pooled over all glides:

| Arm | Hops | Points per hop | Path length | corr(points, length) | Step interval (median) | Step-length CV (median) | Straightness (median) | Speed peak position (median) | End/peak speed (median) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| live-web | 40 | 14–23, median 19.5 | 160–316 px | 0.02 | 20.5 ms | 0.12 | 0.988 | 0.29 | 0.54 |
| Camoufox `humanize` | 24 | 16–54 | 81–767 px | −0.16 | 16.75 ms | 0.87 | 0.932 | n/a | 0.095 |

live-web's point count does not grow with distance, its step lengths are nearly even, and it arrives at about half its peak speed. Double Agent raised `bio.no_deceleration` on three of the five live-web runs, but it is a weight-0 shadow signal, and `bio.smooth_synthetic_curve` never fired. No issue was filed: the detector does not act on it yet, and pointer-path realism is already Phase 0 item 7 in #228. These hops only covered 160–316 px, so this sample cannot show how step count behaves over long distances.

## What live-web could fix

| Signal | Fix | Evidence | Issue |
| --- | --- | --- | --- |
| Ref clicks teleport to the centre with a 0–6 ms press | Route element clicks through the existing glide, aim inside the box rather than at its centre, settle, then hold the press | Candidate arm: no click signals, `click_approach` scored human | #237 |
| `fill` inserts text without keys; `type` types at about 1 ms per key | Send per-character key down and up with human holds and log-normal gaps, after focusing the field with a click | Candidate arm: 76–148 ms holds, about 200 ms gaps, `typing_rhythm` scored human | #238 |
| Window position disagrees with event screen offsets | Make the identity's `screenX/Y` and the event offsets agree, and keep the window below the menu bar | Constant (4, 89) offset against (240, 90) across all arms | #240 |
| Equal step counts, even steps, no deceleration | Scale point count with distance, vary step lengths, ease into the target | Shadow signal only | none, Phase 0 item 7 |
| Juggler Worker probe | Pin move | Measured, not probed by either detector | none, #228 rank 1 |

Slowing text entry to human rates makes long `fill` commands take seconds. That cost is a product decision for #238, not something this test settles.

## Artefacts of loopback or the detectors

- **Shell throttling.** Under the agent shell's timer throttling, `agent-fast` keys arrived 39.9 ms apart on average, above Double Agent's 30 ms `superhuman_typing` threshold. Only the text family fired and the run scored human 0.51. Unthrottled, the same scenario scored agent. Results from throttled shells overstate how human live-web looks.
- **Think time.** `think_then_act` in the raw Playwright arm comes from the harness's 2–6 s sleeps before each action, not from Playwright.
- **Chromium `rtt_zero` and `webgl_software`.** Loopback gives a zero round-trip time, and headless Chromium falls back to SwiftShader. Neither applies to live-web.
- **Add-ons disabled.** Production runs uBlock Origin and Consent-O-Matic; these runs did not, so add-on fingerprints were not tested.
- **No human baseline.** No person drove the fixture, so Double Agent's human-side scores are only checked against the candidate prototype.
- **Detector scope.** Both detectors are open source and small. Neither probes Juggler, the window-position contradiction or multi-tab focus, so a human verdict here does not predict commercial detectors.
- **Concurrent load.** Another worktree's Camoufox test suite ran during the batches. Timing results held across runs, but absolute intervals may be slightly longer than on an idle host.

## Limits

- One to three runs per arm.
- Hop lengths cover only 160–316 px.
- There is no plain Firefox baseline.
- The candidate arm is a harness prototype, not a `src` change. It drove Playwright directly rather than through the broker.
- The first broker launch downloaded camoufox's pinned fingerprint model from GitHub into the virtual environment. The browser itself loaded only loopback pages.
