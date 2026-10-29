# One-tab handoff spike: stream, input, passkeys and browser prompts

Date: 2026-10-29. Evidence, not requirements.

Issues: [#202](https://github.com/grisetio/live-web/issues/202), [#92](https://github.com/grisetio/live-web/issues/92), [#204](https://github.com/grisetio/live-web/issues/204), [#207](https://github.com/grisetio/live-web/issues/207), [#208](https://github.com/grisetio/live-web/issues/208)

## Question

#92 needs a person to see and act in one headless tab for passkeys, emailed or SMS codes, first sign-ins, and puzzles on signed-in sites ([automation-ceiling study](automation-ceiling-2026-10.md)). [The agent-browser-runtime study](agent-browser-runtime-2026-10.md) set the direction: hand over one tab, stream it to a token-gated loopback page rather than VNC, and give the person an explicit done control. This spike asks five questions:

1. Can one headless Camoufox tab be captured at interactive rates without the page noticing?
2. Can the person's input reach that tab through the input path agents use, and arrive as ordinary user input?
3. Where does a passkey prompt appear on macOS, and can a person complete it through the stream?
4. Where do other browser prompts go when headless?
5. How do viewport size and device-pixel ratio interact with a viewer on a different screen?

## Conditions

| Component | Identifier |
| --- | --- |
| live-web | `9a2e902`. The spike launched the browser through live-web's own `AsyncCamoufoxTransport` launch options and a fresh identity, with add-ons disabled. The user's broker, socket and profile were not used |
| Camoufox | pinned `156.0.1-beta.36` (`/nix/store/g67jjhnqapmazldrp70my3c2z41nb0jx-…`), ad-hoc signed with no entitlements, temporary profile per run |
| Playwright / camoufox | 1.62.0 / 0.5.8, the pinned tested set |
| Host | macOS 26.5 (25F71), Apple M4 Pro, 12 cores, on AC power |
| Process placement | Every timing run ran under a temporary launchd job with `ProcessType = Interactive`, as the production broker runs. Agent-shell processes are throttled by macOS: the first capture run from the shell saw rAF at 9–10 per second, as in [#85](https://github.com/grisetio/live-web/issues/85), and those numbers are discarded |
| Targets | Loopback fixtures only (`127.0.0.1`, plus `localhost` for WebAuthn's secure context). webauthn.io was not loaded |

CPU figures are percent of one core, sampled over the capture window for the Camoufox process tree, the Playwright node driver, and the Python process. "Input to frame" is the time from sending a mouse press to the first received frame that shows the page's reaction, a box that changes colour on `mousedown`.

## 1. Capture

Playwright 1.62.0 exposes `page.screencast.start(on_frame=…)`. On Firefox it maps to Juggler's `Page.startScreencast`. When the browser is headless, the pinned build serves that from its native compositor capturer (`nsScreencastService` with the headless window capturer), not from a page script. Each Juggler page is its own browser window, so the capture holds exactly one tab and no browser UI. Frames arrive as JPEG with the viewport size; the browser waits for an acknowledgement before sending the next frame.

The alternatives were a screenshot loop (`page.screenshot`, JPEG or PNG, with `caret="initial"` as live-web's `look` uses), unthrottled and capped. No other frame source exists in this build.

### Animated page (CSS rotation plus a rAF counter; the page alone costs 28–37 % browser CPU)

| Method | Frame | fps | Frame gap p50/p95 ms | Input to frame p50 (max) ms | Browser CPU % | Node % | Python % | KB/frame |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Screencast, default size | 800×452 | 18.4 | 54 / 61 | 39 (63) | 52.8 | 4.5 | 3.7 | 16 |
| Screencast, 1280×800, default quality | 1280×724 | 16.8 | 60 / 68 | 66 (87) | 59.6 | 2.5 | 3.2 | 39 |
| Screencast, viewport size, quality 80 | 1440×814 | 17.1 | 59 / 67 | 60 (101) | 53.8 | 1.9 | 2.8 | 25 |
| Screenshot JPEG, capped at 30 fps | 1440×814 | 28.6 | 35 / 42 | 18 | 54.1 | 6.8 | 2.8 | 25 |
| Screenshot JPEG, unthrottled | 1440×814 | 142.6 | 6.5 / 11.9 | 9 (15) | 111.2 | 16.4 | 6.2 | 25 |
| Screenshot PNG re-encoded to JPEG, unthrottled | 1440×814 | 74.7 | 13 / 17 | 20 (27) | 73.5 | 10.0 | 43.0 | 25 |

### Static page (idle browser CPU 2.4–8.6 %)

| Method | Frame | fps | Input to frame p50 (max) ms | Browser CPU % | Node % | KB/frame |
| --- | --- | --- | --- | --- | --- | --- |
| Screencast, viewport size, quality 80 | 1440×814 | 17.3 | 55 (76) | 33.4 | 1.7 | 22 |
| Screencast, viewport size, quality 50 | 1440×814 | 16.7 | 71 | 35.1 | 2.3 | 21 |
| Screencast, 960×600, quality 70 | 960×543 | 18.7 | 30 | 26.9 | 2.7 | 11 |
| Screenshot JPEG, capped at 15 fps | 1440×814 | 14.6 | 74 | 35.2 | 6.9 | 22 |
| Screenshot JPEG, capped at 30 fps | 1440×814 | 28.4 | 20 | 43.2 | 7.0 | 22 |
| Screenshot JPEG, unthrottled | 1440×814 | 155.7 | 10 (19) | 103.3 | 15.2 | 22 |

- **Screencast rate is fixed at about 17–18 fps.** The rate does not depend on frame size, quality or whether the page changes, so a static page costs about 30 % of a core while it is streamed. Transport from Juggler to Python took 1.5–2.3 ms p50.
- **A 30 fps screenshot loop costs about as much as the screencast** (43 % against 33 % browser CPU on the static page) and cuts input-to-frame latency from 55 ms to 20 ms. Unthrottled, it saturates a core.
- **Memory:** the browser tree held 1.4–1.5 GB with a screencast and 1.6–1.8 GB with an unthrottled screenshot loop. The node driver held about 150 MB.
- **Capture is not visible to the page.** In every mode, the page's own probe saw rAF stay at 60 per second, `visibilityState` stay `visible`, `hasFocus()` stay true, and `innerWidth`, `innerHeight` and `devicePixelRatio` stay unchanged. It saw no resize, focus, blur or visibility events, and a MutationObserver saw no DOM change. The screencast reads the compositor, and screenshots render through `drawSnapshot`; neither runs in the page.

## 2. Input

The spike forwarded input with the calls live-web's actions already make: `page.mouse.move/down/up/wheel`, `page.keyboard.down/up/press/type` and `page.keyboard.insert_text`. Those calls reach Juggler's `dispatchMouseEvent`, `dispatchWheelEvent`, `dispatchKeyEvent` and `insertText`. A loopback fixture recorded every event in the page.

**What the page received:**

- **Every event was trusted** (`isTrusted` true), with `pointerType` `mouse` and `mozInputSource` 1, the value for a real mouse.
- **Pointer events matched a real mouse:**
  - a click gave `pointerdown`, `mousedown`, `pointerup`, `mouseup`, `click`
  - a double-click added `detail` 2 and `dblclick`
  - a right-click gave `contextmenu` and `auxclick`
  - a drag gave one `pointermove` per move
  - a wheel gave `wheel` with `deltaMode` 0 and then a real `scroll`
- **Keys and editing behaved as typed:**
  - typing gave `keydown`, `keypress`, `beforeinput`/`input` (`insertText`) and `keyup`. Camoufox's Juggler adds a Shift press before an uppercase character
  - Backspace, Meta+A, Tab and End did what they do on a real keyboard
- **IME text is committed in one step.** `insert_text` into a text field gave one `beforeinput`/`input` pair (`insertText`) and no composition events. Into a contenteditable it gave `compositionstart`, `compositionupdate`, `insertCompositionText` and `compositionend`. Juggler has no call for an in-progress composition, so the person's pre-edit text can only be shown in their own viewer and committed when they finish.
- **Paste is not faithful.** The headless clipboard lives inside the browser and is isolated from the macOS pasteboard: text copied in the tab stayed out of `pbpaste`, and pasting it back inside the tab gave a real `paste` event and `insertFromPaste`. Juggler cannot write that clipboard, so text the person pastes can only arrive through `insert_text`. The page then sees typed-style input and no `paste` event. Most code fields accept that; a field that only reacts to `paste` needs the person to type.

**Latency from send to the page's event timestamp, 30 samples each:**

| Input | Event p50 / p95 ms | Call returns p50 / p95 ms |
| --- | --- | --- |
| `keydown` | 0.4 / 1.2 | 3.0 / 4.6 |
| `mousedown` | 0.1 / 1.4 | 3.9 / 7.3 |
| `pointermove` | 0.5 / 1.8 | 4.4 / 7.3 |
| `wheel` | 14.1 / 17.7 | 15.9 / 20.0 |

Playwright's Firefox wheel waits one animation frame before dispatching, so the wheel row includes that frame.

### End-to-end prototype

A spike broker served a viewer page on `127.0.0.1` at `/h/<token>`. Its WebSocket carried screencast JPEGs (viewport size, quality 70) down and pointer, wheel, key, text and done messages up. The viewer drew frames to a canvas that preserved the aspect ratio, mapped canvas coordinates to viewport CSS pixels, and sent at most one pointer move per animation frame. A second headless Camoufox, with its own temporary profile, opened the viewer and played the person.

| Measure | Result |
| --- | --- |
| Viewer press to the viewer drawing the changed frame | p50 53 ms, p95 71 ms (viewer 960 px wide); p50 50 ms, p95 82 ms (1376 px) |
| Broker dispatch time p50 | move 3.0, down 4.6, up 1.6, keydown 2.9, keyup 1.4, wheel 12.9 ms |
| Stream | 17.4 fps, 3.6 Mbit/s over loopback |
| CPU while streaming | target browser 27.5 %, its node driver 2.7 %, viewer browser 19.3 % |
| Target page | 21 clicks landed at exactly (900, 119) from a viewer scaled to 0.667; five keys became five `insertText` inputs; five wheel steps scrolled 500 px; all trusted; the Done message arrived |
| Gate | wrong token: 404; wrong `Host`: 421. Origin was checked on the WebSocket upgrade but not probed with a foreign origin |
| Beside agent work | streaming and forwarding into tab A while another tab of the same browser took a click every 50 ms: 18.5 fps, forwarded clicks p50 20 ms / p95 47 ms, other-tab clicks p50 7 ms / p95 28 ms, all 201 clicks trusted |

Juggler serialises input for all tabs through one activation chain. The last row shows that a handoff and agent work in other tabs share it without errors, at a cost of about 15 ms to the handed-over tab.

## 3. Passkeys

The fixture called `navigator.credentials.create()` and `.get()` on `http://localhost` from a real click, with resident key and user verification preferred and attestation `none`. A watcher polled the macOS window list and new processes every 200 ms, and `log stream --level debug` watched AuthenticationServices during one run.

| Scenario | Result |
| --- | --- |
| Capability calls | `isUserVerifyingPlatformAuthenticatorAvailable()` false; `isConditionalMediationAvailable()` true; `getClientCapabilities()` reports `userVerifyingPlatformAuthenticator`, `passkeyPlatformAuthenticator` and `hybridTransport` true |
| Register, headless, default prefs | Pending until the page's own timeout, then `NotAllowedError` (20.0 s for a 20 s timeout, 15.0 s for 15 s) |
| Sign in, headless | Same |
| Register with a 600 s timeout | Still pending after 70 s; the page stayed responsive |
| `authenticatorAttachment: cross-platform` | Same as register |
| `security.webauthn.enable_macos_passkeys` false | Same |
| Headed, one short run of each | Same. The browser window was on screen; no new window opened and no hidden window became visible |

In no run did a window appear on screen, an AuthenticationServices process start, or AuthenticationServices log a line. New windows during the ceremony belonged to ordinary Firefox content processes, with zero size and off screen. **The prompt appears nowhere**: not in the page, not in browser UI, and not as a macOS sheet. That matches the 50 s silent hang on webauthn.io in the automation-ceiling study.

The build links AuthenticationServices but is ad-hoc signed with no entitlements. macOS gives browsers passkey access only with a restricted entitlement, so the likely explanation is that the macOS passkey path is unavailable. Firefox's own path for security keys, which waits for a USB or hybrid authenticator, then waits with its prompt in browser UI that is never shown. This is a hypothesis: the pending state is not observable without browser-chrome access. The capability answers also disagree with each other, so a site that trusts `getClientCapabilities()` will offer a passkey that cannot complete.

**A person cannot complete a passkey through the stream,** because nothing is rendered to stream. **The options:**

| Option | Status |
| --- | --- |
| The site's other sign-in method (password, emailed code, authenticator app), done by the person through the handoff | Works today with the stream and input above |
| A USB security key that needs only a touch | Untested: no key was attached. It is the one route that might need no browser UI. A key that needs a PIN asks for it in browser UI, which is not shown. Filed as [#208](https://github.com/grisetio/live-web/issues/208) |
| A headed window for that step | Measured: the headed build showed no prompt either, and `docs/decisions.md` keeps the browser headless |
| A virtual authenticator | Rejected by the automation-ceiling study as a fake device. Juggler exposes none; Firefox reaches it only through its WebDriver remote agent, or through Chromium's CDP after the engine switch |
| A signed Firefox with the browser passkey entitlement | Not Camoufox; outside the engine decision |

## 4. Other browser UI

Each control on a loopback fixture was clicked with live-web's input path while the tab was streamed. The table records the page's events, Playwright events, the macOS window list, and whether the streamed frame changed beyond the control itself.

| Trigger | Where it went | In the stream |
| --- | --- | --- |
| `<input type=file>`, no file-chooser listener | **A native macOS open panel on the user's screen**: a 792×404 Camoufox window, plus "Open and Save Panel Service" windows. It was still on screen after Escape and closed only when the browser exited | No |
| `<input type=file>` with Playwright's file-chooser listener | A `filechooser` event and no window | n/a |
| `navigator.clipboard.readText()` | **A native "Paste" popup (60×31, popup layer) on the user's screen**, still there after Escape; the promise stayed pending | No |
| `<input type=color>` | A 62×53 popup-layer window on screen for about 0.7 s; the page saw `input` | No |
| Notification, geolocation, camera permission | Nothing on screen; each promise stayed pending. They settled later, as `default`, a denied geolocation and `NotAllowedError`, when a fullscreen request dismissed the browser's hidden prompts | No |
| `<select>` | The dropdown list did not appear in frames or on screen; the page saw focus and click | Control only |
| `<input type=date>` | No picker in frames or on screen; the field is editable by keyboard | Control only |
| `alert` held open by a listener | Playwright `dialog` event; nothing drawn in the frame | No |
| HTTP basic auth | No prompt. Juggler answers authentication only from credentials set beforehand for the whole context; without them the tab shows the 401 body | The 401 body |
| Download link | Playwright `download` event, no prompt | n/a |
| `window.open` popup | A new page in the context | Separate tab |
| `requestFullscreen()` | Granted; the page received resize events and a new viewport size | Yes, at the new size |
| Storage access (same site) | Granted without a prompt | n/a |
| Web MIDI | `SecurityError`: needs a site-permission add-on | n/a |

The two on-screen windows are a live problem, not only a handoff one. live-web intercepts file choosers only during its upload action. An agent's ordinary click on an upload control, or on a site's "paste" button, therefore puts a native window on the user's screen from a "headless" browser. Filed as [#207](https://github.com/grisetio/live-web/issues/207).

## 5. Viewport and device-pixel ratio

- **Viewport:** the identity fixes a 1440×900 window on a 1920×1080 screen at device-pixel ratio 1, so the tab's viewport is 1440×814 CSS pixels.
- **Frame size:** the screencast's largest frame is the viewport at ratio 1. Asking for 1440×900 gave 1440×814; smaller requests scale down, and the default is 800×452.
- **Scaling and coordinates:** a viewer fits the frame to its own window and converts its pixels back to CSS pixels. At 0.667 scale every click landed on the intended CSS pixel.
- **Sharpness:** on a Retina display the frame is enlarged and text looks soft. A sharper frame needs a higher device-pixel ratio in the tab, which is part of the device identity and must not change.
- **Never resize the tab to the person's screen.** That fires resize events and changes `innerWidth`, a device change the identity forbids. The viewer letterboxes or scales instead.
- **Fullscreen changes the size.** The page itself can change the viewport through fullscreen, so the viewer takes the size from each frame, which carries it.

## Recommended #92 design

- **Capture:**
  - Use the Juggler screencast at viewport size, JPEG quality about 70, while a viewer is connected: about 17 fps, about 55 ms from press to visible change, and about 30 % of a core.
  - If 17 fps proves sluggish in use, a screenshot loop capped near 30 fps gives 20 ms for a similar cost. Both are invisible to the page.
  - Stop capturing when the viewer disconnects. Never record, journal or keep frames.
- **Input:**
  - The viewer captures pointer, wheel and keys; the broker sends them through the same mouse and keyboard calls agent actions use, with the person's timing and no added humanization.
  - Coalesce pointer moves to one per frame and keep each button's press and release in order.
  - Committed IME text and pasted text go through `insert_text`.
  - Known gaps: no `paste` event, and no in-progress composition.
- **Passkeys:**
  - Treat them as unsupported in v1. The handoff page says that passkeys cannot complete in this browser and asks the person to use the site's other sign-in method.
  - Revisit after #208. A passkey requirement that only an engine change can meet is the kind of requirement `docs/decisions.md` names as starting the Chromium switch.
- **Browser UI:** the frame cannot show any browser prompt, so the viewer draws its own controls from what the broker already knows:
  - dialogs from live-web's held-dialog state
  - `<select>` options from observation, answered through the existing select path
  - an intercepted file chooser, answered with a file the person picks in the viewer. The bytes come from the person's browser, which `docs/decisions.md` does not yet cover
  - a credentials form for basic auth, which sets context credentials and reloads
  - permission requests, which stay live-web policy rather than prompts
  - downloads, reported as they are today

  #207 comes first, so that no native window reaches the screen.
- **Token and gate:**
  - Bind to 127.0.0.1 only.
  - Use one random token of at least 128 bits per handoff, in the path, so it is never stored in a cookie or journaled.
  - Allow one viewer connection per handoff.
  - Answer a `Host` other than `127.0.0.1:<port>` with 421, which defeats DNS rebinding, and refuse a WebSocket upgrade from any origin but the viewer's own.
  - Serve the viewer with `Cache-Control: no-store`, `Referrer-Policy: no-referrer` and a CSP that allows only its own script and connection.
  - Expire the token on done, release, timeout or browser restart.
- **Done:**
  - An explicit Done button ends every handoff.
  - A puzzle handoff may also end early when the page no longer classifies as a challenge.
  - A timeout ends it as abandoned.
- **Takeover epochs:**
  - Scope takeover to the tab: its commands wait and other tabs keep running, which the concurrency run supports.
  - On done, bump only that tab's epoch, invalidate only its refs, and require a fresh observation, as browser-wide release does today for every tab.
  - A private tab (#176) is handed over the same way and keeps its session's jar.
- **Cooldowns:**
  - A handoff opened by `challenge_needs_human` closes that site's open breaker when the person presses Done and the page no longer classifies as a challenge. Otherwise the agent cannot use what the person achieved.
  - Keep the breaker's level, so that the next challenge the tool cannot clear cools down longer, and keep normal pacing limits.
  - Sign-in, code and passkey handoffs never touch breakers.

### Needed before #92

- [#207](https://github.com/grisetio/live-web/issues/207): keep native file panels and clipboard popups off the user's screen. It is needed independently of #92.
- [#208](https://github.com/grisetio/live-web/issues/208): find out whether a USB security key completes WebAuthn in headless Camoufox. This decides whether #92 can offer any passkey path.
- No Playwright capability is missing for the stream or the input. Juggler lacks clipboard writes and in-progress composition; both are fidelity gaps with workarounds, not blockers.
- [#204](https://github.com/grisetio/live-web/issues/204) turns this spike's trusted-input evidence into a regression test.
