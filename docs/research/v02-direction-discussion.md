# V0.2 direction discussion

Date: 2026-09-29

| Component | Identifier |
| --- | --- |
| live-web | `31ba42ddd8e56af485c4cc967060ee0854eba603` |
| Camoufox Python package | 0.5.6 |
| Camoufox browser build | 152.0.4-beta.30 |
| Playwright | 1.62.0 |
| macOS | 26.5, build 25F71, arm64 |

## Purpose

This report records the discussion that followed the [v0.2 session audit](v02-session-audit.md). It explains the root causes of the audited failures, records measurements taken during the discussion, and lists the direction proposed for v0.2. It is evidence and recommendation, not a product decision. The long-term goal agreed during the discussion is recorded in [Accepted decisions](../decisions.md).

## Method

- Browser probes launched the pinned stack through `CamoufoxDriver` with throwaway profiles. They never used the deployed profile. Hiding used `NSRunningApplication.hide`, which macOS reports to the browser as window occlusion.
- A read-only `live-web admin logs export` supplied sanitized journal records from 2026-09-26T17:48Z to 2026-09-29T10:15Z. The export was deleted after analysis.
- The resource benchmark loaded six public pages in parallel: Wikipedia, BBC News, a GitHub repository, a Reddit subreddit, an MDN article, and Le Monde. Each mode ran once, so the results are indicative rather than statistical.
- Probe scripts lived under `.work/` and are not tracked.

## Findings

### Hidden headed windows stall pointer input

Each `context.new_page()` opens a separate native window because Juggler's `Browser.newPage` calls `Services.ww.openWindow`. When macOS reports a window as occluded, Firefox stops producing animation frames for it.

| Operation | Window visible | App hidden |
| --- | --- | --- |
| Five `requestAnimationFrame` callbacks | immediate | first callback only, then stalled |
| Trial click actionability | 0.04 s | timed out |
| `mouse.move`, coordinate click, forced click | immediate | stalled or took seconds |
| `mouse.wheel` | 0.01 s | stalled |
| `fill` and `press` | 0.01 s | 0.01 s |
| Programmatic scroll, intersection and scroll events | works | works |
| Screenshot | works | 0.08 s |
| Tab creation | works | 0.29 s |

Playwright's `stable` actionability check polls `requestAnimationFrame`. Playwright's Firefox `mouse.wheel` awaits one utility-world animation frame before it dispatches the wheel event. `CamoufoxDriver.scroll` marks visible input before calling `mouse.wheel`, so a stalled page scroll becomes `unknown_outcome`. A stalled click stops in the trial check before visible input and becomes `wait_timeout`.

This matches the audit's click and scroll failures, its successful `fill` and `press Enter` on the same fixture, and the 50 `unknown_outcome` results in 56 scroll requests. The deterministic Camoufox suite passes because its windows are visible while it runs.

Setting `layout.throttled_frame_rate` or `layout.frame_rate` to 60 had no effect. The compiled macOS build exposes no occlusion preference. Windows covered by other applications and windows on another Space were not tested directly; they use the same macOS occlusion state. This resolves the untested occlusion item in [the engine report](camoufox-engine.md).

### Tabs reduce self-occlusion but not desktop occlusion

Juggler's content script sets `docShell.forceActiveState = true`. A background tab opened by `window.open` in a visible window kept rendering: five animation frames in 0.04 s, a successful trial click, and a delivered wheel. The native window count did not change, which confirmed that the page was a tab.

When the application was hidden, the selected tab stalled like a window does. Real tabs would let every page render while one window is visible, but they would not fix a window covered by other applications.

Playwright has no public API for creating a Firefox tab. Creating one through `window.open` in an existing page links the new page to that page as its opener, changes how the broker attributes ownership, and depends on that page being live. A shared window would also show every workspace during takeover.

### Error classification drives destructive recovery

- `CamoufoxDriver._goto` converts every navigation exception, including DNS, TLS, aborted, and timed-out navigation, to `browser_crashed`. That starts automatic browser recovery for every workspace.
- Playwright's 30-second default timeout is not bound to the request deadline. `open` also defaults to a 30-second deadline, so the two race. With a longer `--timeout`, Playwright's timeout wins and becomes `browser_crashed`.
- An untyped exception around input starts recovery. The `select` incident under [issue #77](https://github.com/iluvshiwoon/live-web/issues/77) is one case. Code inspection suggests `check` on a non-checkbox takes the same path; this was not tested.
- One automatic recovery is allowed per administrator start. After that attempt is spent, `Broker._attempt_automatic_recovery` returns without changing state, so the browser stays `running`.

The journal shows this pattern after the automatic recoveries into browser generations 4, 7, and 10. Later `open`, `read`, `click`, and `tab list` requests returned `browser_crashed` for hours while the state remained `running`. Twice, an administrator stop itself failed with `browser_crashed` before a start succeeded. This is evidence for [issue #47](https://github.com/iluvshiwoon/live-web/issues/47) and [issue #61](https://github.com/iluvshiwoon/live-web/issues/61).

The sanitized journal records both navigation errors and transport loss as `engine_transport_failure`, so it cannot say which later failures were real crashes.

The earlier `select` incident followed the same path. `unknown_outcome` started recovery, recovery failed after about three minutes, and the browser remained `failed` until an administrator started it an hour later.

### Uncertain-outcome continuation

`format_recovery` prints the `REQUEST_ID` placeholder from the registry instead of the actual request ID ([issue #55](https://github.com/iluvshiwoon/live-web/issues/55)).

Substituting the ID would still give a weak continuation. When the client has received an `unknown_outcome` terminal, `request status` returns the same failed terminal. Confirming the URL and taking a fresh snapshot is the useful continuation. `request status` helps only when the client lost the connection before receiving a terminal.

### Headless and headed resource use

| Measurement | Headless | Headed, visible | Headed, hidden |
| --- | ---: | ---: | ---: |
| Start and first tab | 1.5 s | 1.6 s | 1.6 s |
| Physical footprint, one blank tab | 689 MB | 633 MB | 638 MB |
| Physical footprint, six pages loaded | 1,961 MB | 2,802 MB | 2,873 MB |
| Physical footprint, six pages after 30 s idle | 1,822 MB | 2,719 MB | 2,732 MB |
| CPU time while loading six pages | 11.5 s | 14.2 s | 12.4 s |
| CPU time during 30 s idle | 1.7 s | 3.8 s | 3.0 s |
| Parallel load of six pages | 2.8 s | 3.2 s | 2.3 s |
| Rendered read of six pages | 0.30 s | 0.30 s | 0.31 s |

Headless used about one third less memory with six pages and less CPU. Load and read latency did not materially differ. Memory grows mainly with open pages, at roughly 200 to 400 MB each on these sites, rather than with the base browser.

When measured, the deployed browser held 10 processes and a 2.6 GB physical footprint while idle. Its GPU process alone used 677 MB. Automatic cleanup of finished tabs matters as much as the rendering mode.

In headless mode, animation frames, trial click, click, and wheel all worked. Headless removes the occlusion failure class and the macOS focus-stealing defect recorded in the engine report. Headless detection parity with headed mode was not measured.

### Scroll observability

A headless probe recorded the events a page receives for each scroll method.

| Method | Events observed by the page |
| --- | --- |
| Current `mouse.wheel` by 600 px | one pointer move, one 600 px wheel event, one instant scroll |
| Ten 60 px wheel steps | ten wheel events and ten scrolls over 226 ms |
| Programmatic instant scroll | one scroll event and no wheel |
| Programmatic smooth scroll | 51 scroll events over 575 ms and no wheel |
| Keyboard PageDown | one keydown and 15 scrolls over 133 ms |
| Playwright click on an off-screen button | a 19,089 px scroll with no wheel, one pointer move, then the click |

Scroll events are trusted regardless of the method. Isolated-world calls are not visible to page scripts. A page can observe only the presence or absence of wheel, key, or touch input and the timing of scroll events.

Scrolling without such input has legitimate causes, including anchors, find-in-page, scrollbar dragging, history restoration, and a site's own scripts. The current single 600 px pixel-mode wheel event after a pointer jump is not typical hardware input. Every Playwright click on an off-screen element already scrolls without a wheel.

The audit's blocks occurred on page load, where fingerprint, TLS, and IP reputation apply. Vendor weighting of scroll behavior is proprietary and was not verified.

### Browser choice

Camoufox avoids Chromium's DevTools protocol and hides Playwright's page agent from page scripts. Its costs include:

- its own warning about a maintenance gap and production suitability;
- a locked Playwright version;
- Juggler pointer input that depends on animation frames;
- a generated fingerprint.

live-web uses one persistent identity on one real machine and residential connection. For that use, a generated fingerprint may add detectable inconsistencies instead of hiding automation; the audit already recorded a page-versus-iframe canvas inconsistency.

A real Chrome controlled through a Chromium automation stack patched for DevTools protocol leaks, such as Patchright, is the main alternative to evaluate. Neither engine was measured on targets during this discussion.

Behavior also affects detection. Parallel subagents querying one engine or site from one address can trigger challenges regardless of the browser.

### Agent-side cost

The audit measured a median broker execution time of about 0.12 seconds. Model turns cost seconds and thousands of tokens, so turns dominate agent cost.

A fetch-equivalent read currently needs `open` and `read`, often followed by shell filtering. Search needed repeated engine loops and redirect decoding. A plain HTTP fetch will remain cheaper in latency and compute than a rendered page. A browser can compete on calls, tokens, and result quality, including rendered, authenticated, and less-blocked content.

## Proposed direction

These are recommendations for v0.2 planning, not accepted requirements.

1. Make recovery depend on browser health instead of exception class:
   - type navigation failures;
   - derive every Playwright timeout from the request deadline;
   - reject incompatible targets before visible input;
   - recover only after a failed liveness check;
   - move to `failed` when recovery is unavailable and the browser is unhealthy.
2. Check frame production before pointer input and return a typed non-recovering error when frames stall.
3. Replace the single large wheel event with stepped wheel input, and keep programmatic scroll as an explicit fallback.
4. Continue `unknown_outcome` with URL confirmation and a fresh snapshot.
5. Run a target matrix before choosing the rendering mode and engine. Compare Camoufox headed, Camoufox headless, and one Chromium candidate on Google, Reddit, Amazon, an Akamai target, a DataDome target, and Cloudflare targets.
6. Add one-call agent verbs:
   - bounded search results;
   - fetch that opens an ephemeral tab, waits for settlement, extracts bounded main content, and closes the tab;
   - batch fetch for parallel reads within one call;
   - actions that report the resulting state.
7. Keep the low-level snapshot, ref, and action commands for interactive work.
8. If headless is chosen, design takeover as a headed relaunch on the same profile or as another explicit human handoff.

## Open questions

- Does headless Camoufox match headed Camoufox on the targets that matter?
- Does a Chromium candidate outperform Camoufox for one persistent real identity?
- Which takeover design preserves authenticated login without a permanently headed browser?
- Which search engines, fallback rules, and pacing limits should a search verb use?
- Is a lightweight HTTP tier worth the complexity of a second network identity?
