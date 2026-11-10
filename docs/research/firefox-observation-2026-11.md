# Page reads on Firefox without Playwright

Date: 2026-11-01. Evidence, not requirements.

Issue: [#295](https://github.com/grisetio/live-web/issues/295). Builds on #292's Experiment channel, E6 [#267](https://github.com/grisetio/live-web/issues/267) and E14 [#273](https://github.com/grisetio/live-web/issues/273).

## Question

The Camoufox driver observes pages through Playwright's `aria_snapshot(mode="ai")`, its locators and its utility world. The Firefox driver has no Playwright. What replaces the accessibility snapshot so that the pinned suite's observations, refs, finds and looks hold unchanged, and what can a page see of it?

## Choice

Playwright's own injected snapshot code, bundled into a content script that runs in the extension's isolated world. Gecko's accessibility tree was not used.

- **Parity.** The pinned suite's expectations are Playwright's output: its role and name computation, the `ai` mode's ref eligibility, its handling of generic wrappers, text runs, values and iframes. Running the same code (Playwright 1.62.0, the version the Camoufox driver pins) reproduces those decisions by construction. Gecko's accessibility tree applies its own role mapping, name computation and pruning, so a translation layer would have to rebuild Playwright's rules on top of it and would drift with each Firefox release.
- **Element identity.** Refs, scoped captures, kept refs and choice location need the DOM element behind each snapshot line. The injected code keeps that element; Gecko's tree hands out accessibles, which would need mapping back to nodes.
- **Visibility.** The bundle runs as a `tabs.executeScript`-style content script, invoked from the Experiment's parent through `TabBase.queryContent("Execute")`. Its global is a sandbox with Xray vision onto the page: it calls the browser's own DOM methods, never the page's overrides, and its globals and expandos stay in the sandbox. Gecko's accessibility service, by contrast, is one service per process: once started it stays on for every page in that content process until no client holds it.

## Design

| Part | Where |
| --- | --- |
| Snapshot, roles, names, visibility, label and text matching | `firefox_experiment/aria.js`, bundled from Playwright as `UPSTREAM.md` records |
| Element handles, the page-side observation and lookup flags, frame IDs and offsets | `firefox_experiment/page.js` |
| Content-script injection per frame, the frame tree, `drawSnapshot` images | `firefox_experiment/page_parent.js` |
| Tree building, conversion, find, waits, geometry and look | `firefox_page.py`, ported from the Camoufox driver's flow |

Each frame is read on its own. A frame is addressed by its browsing-context ID, so same-origin and cross-origin frames under Fission take the same path, and the parent stitches each child frame's entries under its `iframe` line as Playwright's server does. Handles are per document: a handle from a replaced document or a detached element reads as stale and maps to the stale-ref or detached-target failure, never to malformed data.

`look` captures with `WindowGlobalParent.drawSnapshot` at the page's device-pixel ratio, so the image is the compositor's output: canvases appear as shown, and nothing in the page is altered to take it. Observations never scroll. A `look` at a ref outside the viewport reports that it has no visible area until #296's wheel path can bring it into view.

## Conditions

| Component | Identifier |
| --- | --- |
| Firefox | Mozilla-signed ESR `153.6.0`, build `20261022211647`, `SHA256SUMS` verified against Mozilla's release key |
| Patched Firefox | `159.0` add-on-devel build from #293 |
| Launch | #292's: `-headless -no-remote -profile`, a scratch home, loopback fixtures only |
| Host | macOS 26.5, Apple M4 Pro |

## What a page can see

| Probe | Result on the signed build |
| --- | --- |
| Every own method and getter of `EventTarget`, `Node`, `Element`, `HTMLElement`, `Document`, `HTMLInputElement` and `HTMLButtonElement` prototypes wrapped, recording calls whose stack has a frame from outside the page or none besides the wrapper | No call during `snapshot`, `snapshot -i`, `find role`, `find text`, `find label`, `get text`, `look`, `look @ref` and `read`. A control call the page makes from a timer is recorded, so the wrappers fire |
| `Error.prepareStackTrace`, a `window` getter and an `Object.prototype` getter as traps | Never read |
| `MutationObserver` on the document after load | No mutation |
| New globals, `<html>` attributes | None added, unchanged |
| `Services.appinfo.accessibilityEnabled` before reads and after five rounds of `snapshot`, `find role` and `look` | `false` both times: reads never start Gecko's accessibility service |
| The same page with the accessibility service started from the parent and held | No hook call, trap, global or attribute change. A page benchmark that inserts and lays out 4,000 labelled buttons took a median of 21 ms before and 19 ms after (quartiles 20–23 and 19–21 ms, 1 ms timer resolution) |

The first rows are `tests/test_camoufox_quiet_reads.py`, which runs on every engine through the gate. Its fixture adapts E14's tells page with the prototype hooks above. The accessibility rows came from a one-off probe that added a parent command to start the service; that command did not ship.

Starting the service showed no page-visible effect in these probes, but the driver does not depend on that: it never starts the service.

## Cost

`observe` as E4 defines it: `read` of a freshly opened page, timed around the in-process client dispatch, 20 rounds after 3 warm-up rounds per page, on the signed build. The display state was not recorded; the load average was 6–11 while a Firefox build ran on the same host.

| E4 page | Median | Range |
| --- | --- | --- |
| form | 16.3 ms | 15.6–20.3 ms |
| article | 27.2 ms | 16.1–109.9 ms |
| catalog | 88.4 ms | 74.9–113.5 ms |
| feed | 117.8 ms | 102.7–240.5 ms |
| app (1,000 rows) | 262.1 ms | 246.1–301.6 ms |

On the form page a `read` makes four driver calls: the inertness scan (9.9 ms mean; as the first call in a new document it also injects the 100 KB library), the snapshot (7.5 ms mean, 4.1 ms fastest), rendered text (2.8 ms) and the tab's URL (1.4 ms). E6's prototype measured `observe` at 4.5–7.1 ms. The snapshot call alone falls in that range; the rest of a `read` is the broker's other page reads, each a separate round trip.
