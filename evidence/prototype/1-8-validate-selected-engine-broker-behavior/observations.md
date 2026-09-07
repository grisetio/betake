# Selected-engine broker behavior observations

The final interactive run for [Validate selected-engine broker behavior](https://github.com/iluvshiwoon/live-web/issues/8) was `20260907T014602Z-45244` on macOS 26.5, arm64. It used `camoufox==0.5.5`, `playwright==1.60.0`, browser `152.0.4-beta.29-620d3328`, and Python 3.12.13 through `uv`. The wrapper exited 0, and all eight automated checks in `results.json` passed. After the run, the user confirmed all printed focus and manual-window observations.

## What the run demonstrated

1. Before startup, `open`, `snapshot`, and `read` returned `not_running`. Only the explicit `broker.start()` path launched Camoufox.
2. One workspace completed accepted commands in sequence 7, 8, 9. Two 1.8-second fixture requests overlapped for 1.8 seconds, and their navigations completed in 2.16 seconds. Input from two workspaces used one global lane with no overlap, and each value reached only its own field.
3. A popup opened from ws-a was attributed to ws-a through Playwright's `page.opener()` result.
4. During takeover, an observation waited for release. Releases advanced the interaction epoch from 0 to 1 and then 1 to 2. Actions accepted or prepared under an older epoch returned `browser_state_changed` with `executed: false`. A fresh action after release ran normally.
5. `locator.aria_snapshot()` returned a 36,458-character accessibility snapshot. A page-side scan found no ref-like attributes added to the DOM. Rendered reading returned the first 2,000 of 36,424 characters with truncation metadata and wrote the full 36,424-byte result under the disposable runtime directory.
6. The first launch saved Camoufox's generated fingerprint configuration beside the dedicated profile. Clean and crash restarts reused it. User agent, platform, OS CPU, hardware concurrency, languages, timezone, screen, device-pixel ratio, and WebGL vendor and renderer matched across all three launches. The fixture's localStorage sentinel and cookie survived both restart paths.
7. A prototype-owned SIGKILL changed broker state to `crashed`. A command then returned `browser_crashed`. Recovery created a fresh context and workspace with the same profile, fingerprint configuration, sentinel, cookie, and journal. The journal recorded `crash_forced`, `crash_detected`, `recovery_started`, `browser_launched`, `workspace_opened`, and `recovery_completed` in order. Live tabs were lost, as allowed by the map.
8. Graceful shutdown recorded `browser_stopped_gracefully` without a false `crash_detected` event.

## Human verdict

The interactive wrapper showed six Enter gates around three headed launches. The user confirmed that each launch took focus once without repeated focus stealing and that the clean-restart window accepted ordinary manual interaction suitable for login.

The wrapper does not turn Enter into a recorded pass. The user's confirmation after the run is the verdict.

## Constraints and open details

- Each wrapper invocation uses a fresh runtime directory and generates a new identity. The run proves that one persisted configuration survives clean and crash restarts within that directory. It does not test long gaps, browser upgrades, or target-specific account binding.
- Canvas hashes differed on all three launches despite configuration reuse. This matches the known Firefox-native canvas randomization in Camoufox beta.29. [Choose the v1 browser engine](https://github.com/iluvshiwoon/live-web/issues/5) treats this as diagnostic unless material identity or authentication fails.
- Window content height changed in an earlier run because it tracks window chrome state. The stable comparison excludes it.
- Camoufox emitted openerless internal pages during startup. The prototype left them unattributed. The production broker must classify them instead of treating them as owned popups.
- `aria_snapshot()` itself is unbounded. The broker must apply output limits.
- Camoufox cannot expose this persistent context through Playwright `launchServer`. One in-process broker must own it.
- The prototype serializes page creation because parallel creation can deadlock Juggler. Navigation runs outside that lock, which allowed the measured cross-workspace overlap.
- Popup attribution depends on `page.opener()`. A page without a resolvable opener remains unattributed and follows the manual-tab policy.
