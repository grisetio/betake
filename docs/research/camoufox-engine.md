# Official Camoufox as browser engine: research report

Researched 2026-09-02. Sources: daijro/camoufox repo (GitHub API, refs `main`, tag `v152.0.4-beta.29`), camoufox.com docs, PyPI, npm. No browser was installed or launched. Labels: **[V]** verified from source, **[C]** project claim (not independently verified), **[U]** unknown/unverified.

## Maintenance state

- **[V] Active.** Repo `daijro/camoufox` (MPL-2.0, ~11.6k stars, 106 open issues). Last push 2026-08-31. 17 commits 2026-08-20..08-31 from `daijro` and `JWriter20` (bug fixes, Playwright 1.61+ support, fingerprint fixes).
- **[V] Versions.** Latest published release `v152.0.4-beta.29` (2026-08-21, Firefox 152 base). Tag `v152.0.4-beta.30` exists (2026-08-31) with no published release yet. PyPI `camoufox` 0.5.5 (2026-08-18); repo main pins 0.5.6. npm `camoufox-js` 0.12.0 (2026-07-31, maintained by Apify, self-described "Experimental Camoufox JS port").
- **[V] Honest status warning** in README and https://camoufox.com/stealth/ (dated 2026): "There has been a year gap in maintenance due to a personal situation. Camoufox has gone down in performance due to the base Firefox version and newly discovered fingerprint inconsistencies. Camoufox is currently under active development." README also warns the project "may not be suitable for stable production use."
- **[V] Ecosystem.** `camoufox` CLI (Python, Typer) manages version channels (`official/stable`, `official/prerelease`), pins, third-party repos (official, `coryking/camoufox`, `JWriter20/camoufox` per `pythonlib/camoufox/repos.yml`). CloverLabs fork package was removed from README 2026-08-21. There is **no first-party agent CLI** (no snapshots, refs, named tabs); "official Camoufox" is a browser + a launch wrapper. Anything model-facing must be built on Playwright.

## Architecture

- **[V] Custom Firefox fork** built from Firefox source (LibreWolf-derived build system) with ~38 patch files (`patches/` at tag beta.29): fingerprint injection at C++ level, debloat, Playwright/Juggler patches, addons handling, `macos-sandbox-crash-fix.patch`. Ships as portable builds per OS/arch (`camoufox-<ver>-mac.arm64.zip` 298.2 MB, `-mac.x86_64.zip` 305.1 MB for beta.29).
- **[V] Fingerprint source**: BrowserForge generates fingerprints matching real-world market-share distribution; `fingerprint_preset=True` opts into bundled real-device presets instead. Proxy geo/locale/timezone derived from exit IP (GeoLite2 db, optional `[geoip]` extra).
- **[V] Install layout on macOS**: `~/Library/Caches/camoufox/Camoufox.app/Contents/{Resources,MacOS}/camoufox` (`pythonlib/camoufox/pkgman.py:60-90, 860-880`).

## Playwright transport

- **[V] Juggler, not CDP.** Playwright controls Firefox via Juggler; Camoufox patches Juggler so the page agent works in an isolated copy of the page; page JS cannot see Playwright's injections (`window.__playwright__binding__` etc.). Inputs go through Firefox's original user-input handlers (https://camoufox.com/stealth/).
- **[V] Launch line** (observed in issues #739, #304): `camoufox -no-remote -wait-for-browser -foreground -profile <tmp> -juggler-pipe -silent`. Juggler runs over a pipe; config injected via `CAMOU_CONFIG_<n>` chunked env vars (`pythonlib/camoufox/utils.py:89-120`).
- **[V] Playwright is version-locked.** PyPI 0.5.5 requires `playwright<1.61`; main (0.5.6) caps `<1.63` with a documented reason: each Playwright minor changes Juggler, and `camoufox.server` imports private `playwright._impl._driver` (`pythonlib/pyproject.toml`). `pythonlib/camoufox/__version__.py` maps Playwright-version→browser-build floors: Playwright 1.60 works on beta.29/30; 1.61–1.62 require beta.30 (below the pairing, `new_context()` dies with `Protocol error (Browser.setDefaultViewport)`). Vanishingly relevant: we must pin Playwright exactly, and bump browser+Playwright together.
- **[V] Remote mode exists but is weak**: `python -m camoufox server` / `launch_server()` exposes a WebSocket Playwright endpoint (experimental, "hacky workaround", single browser instance, fingerprints do not rotate between sessions; persistent context is not supported server-side — https://camoufox.com/python/remote-server/, issues #161/#253, PR #398 open). Node connects via `camoufox-js` (`launchOptions()` → `firefox.launch`) or to such a server.

## Headed mode

- **[V] Headed is the default** (`headless` defaults to `False`, `pythonlib/camoufox/utils.py:653`). Firefox headless is patched to appear like a real window; `headless='virtual'` uses Xvfb (Linux only — X11/Xvfb does not apply to macOS).
- **[V] macOS headed is workable but flawed**: issue #739 (open, 2026-08-25): headed Camoufox self-activates at window show (~t=3.6s), stealing key/mouse focus even without Playwright's `-foreground` flag. Directly relevant to takeover UX on the workstation.
- **[V] Other headed defects**: `page.mouse.wheel` slow/broken on macOS/Linux (#331, open since 2025-06); resize artifacts on Windows headed (#734); mixing headless and headed launches in one process crashes (#304, open).

## Persistent profile and cookies

- **[V] `persistent_context=True` + `user_data_dir`** maps to Playwright's `firefox.launch_persistent_context` (`pythonlib/camoufox/sync_api.py:108-120`); the context object replaces the browser object. Cookies, localStorage, storage state persist in the profile dir (documented https://camoufox.com/python/usage/). This is the supported path for authenticated sessions and manual logins.
- **[V] Without persistence** Playwright creates a throwaway temp profile per launch (standard behavior; launch line shows `-profile <tmp>`).
- **[V] Caveats**: with a spoofed window, default viewport is suppressed (`no_viewport`) to avoid a Juggler deadlock (#666, comment in sync_api.py). Issue #192: window size wrong with persistent context (open). Server mode cannot persist (#161/#253).

## Fingerprint stability

- **[V] Default is rotate-per-launch.** Every `Camoufox()` launch without a pinned fingerprint generates a new BrowserForge identity; with `persistent_context=True`, cookies persist but the hardware fingerprint (canvas noise, WebGL, audio, hardwareConcurrency) is regenerated on restart — flagged as "session hijacking" by anti-fraud systems (issue #442, open 2026-08-19). This is the central instability for our persistent-profile design.
- **[V] Workarounds exist but are manual**: round-trip `launch_options()`/`from_options` to replay a generated fingerprint; or pin individual seeds via config (`canvas:seed`, `audio:seed`, `fonts:spacing_seed`) (issue #38/#71/#442). Note: `canvas:seed` stopped working on beta.28+ because Firefox-native canvas randomization replaced the Camoufox seed (maintainer JWriter20 in #442). No first-class "save fingerprint to profile" feature yet (#442, PR #606 open).
- **[V] Known inconsistency bugs recently fixed or open**: WebGL renderer vs screen coherence (#729, fixed 2026-08-29); UA/browser-version mismatch detected by browserscan.net (#744, open); host voice leakage (#717/#731, fixed 2026-08-28); codec leaks (#558, open); UVPA always false (#718, open); `canvas:seed` ignored (#721, open). Expect a steady stream of detection reports (#688: residential proxies detected while bare IP passed, open).

## Human / manual interaction

- **[V] Headed window is a real Firefox window**: users can log in, click, type; Juggler automation inputs use the same input handlers, so agent and human input are equivalent at the browser level (https://camoufox.com/stealth/).
- **[V] `humanize` option** enables C++ human-like cursor movement for Playwright-driven mouse moves (`humanize=True|<max_seconds>`), rewritten from HumanCursor; project admits it is imperfect and detectable with sophisticated analysis (https://camoufox.com/fingerprint/cursor-movement/, README).
- **[V] No takeover/ownership primitives.** Nothing like tab ownership, interaction epochs, or input arbitration exists; multi-actor coordination is our layer's job. macOS focus-steal (#739) complicates concurrent human use.
- **[U] Whether a headed window survives backgrounding/occlusion without timers pausing**: Firefox occlusion throttling paused windows when covered; workaround `widget.windows.window_occlusion_tracking.enabled=false` via `firefox_user_prefs` (maintainer comment in #386). Likely applies to a headed, backgrounded workspace browser on macOS — must be tested.

## Firefox extension support

- **[V] Load by path**: `addons=['/path/to/extracted/addon']` (extract .xpi → folder). Default addon: uBlock Origin with custom filters (auto-downloaded; exclude via `DefaultAddons.UBO`) (https://camoufox.com/fingerprint/addons/).
- **[V] Patched addon behavior** (README): addons cannot open tabs (`disable-extension-newtab.patch`), forced private-browsing mode (`all-addons-private-mode.patch`), auto-pinned (`pin-addons.patch`).
- **[V] Limits**: MetaMask broken (#188, open since 2025-03); Multi-Account Containers not supported (#301, open); deadlock when not excluding uBlock in some setups (#185, open); addon loading broken historically (#239/#399, closed 2026). Extensions are first-class enough for ad-blocking, fragile for wallet-type extensions.

## Process locking

- **[V] `-no-remote`** is in every launch (verified in launch lines). Each Camoufox process is fully independent with its own profile; no Camoufox-level singleton/lock concept exists.
- **[V] Multiple independent instances work** (historically up to ~10; #386's "instances interfere" was Firefox occlusion throttling, closed as duplicate of #148 with the pref workaround). Concurrent `new_context()`/`new_page()` calls inside one process can deadlock without an external lock (#553, open) — serialize context creation.
- **[U] Same-profile concurrent launch**: Firefox profile locking under `-no-remote` should make a second launch on the same `user_data_dir` fail, but no issue/document confirms the exact error. Treat one profile = one live process as the operating assumption.
- **[V] No CDP/DevTools port.** Transport is a pipe, so there is no loopback port to steal or clash; our "atomic launch + ownership" proof must come from process tree/profile lock, not a socket.

## Multi-page / multi-context sharing

- **[V] One process = one identity by default**: all contexts in a browser share the globally injected `CAMOU_CONFIG` fingerprint (`docs/per-context-patches.md`). Tabs in one context share cookies; separate contexts isolate storage but not fingerprint.
- **[V] Per-context fingerprints are patched in** (present at tag beta.29): 16 `window.set*` functions (timezone, screen, navigator, WebGL, canvas seed, fonts, voices, WebRTC IP) applied via `context.addInitScript()`, self-destructing after first call; plus cross-process pref storage for deterministic per-context seeds. This enables several agent-owned workspaces with distinct identities in one process, if we drive the seeding ourselves.
- **[V] Caveats**: viewport handling needs `no_viewport` when window is spoofed; parallel context/page creation deadlocks (#553); server mode single-instance.

## Startup / runtime costs

- **[C]** README: "minimal, debloated Firefox", "runs faster than the original Mozilla Firefox, and uses less memory (200mb)". No independent benchmark found; unverified.
- **[V] Download 298–305 MB** per platform zip; installs to user cache (~1 GB+ per version noted in README CLI example).
- **[V] Open runtime-cost reports**: memory grows on long-running tasks (#245, open, updated 2026-08-31); slow start/render report (#178, closed 2026-07-20); hangs in read-only environments (#572, open). No published startup-latency numbers; measuring is on us (decision Q5).

## Documented stealth limitations

- **[V] Self-documented** (README + /stealth/): fingerprint rotation can be internally inconsistent; anti-bot vendors actively hunt single inconsistencies; humanized cursor "isn't perfect"; **Chromium fingerprints cannot be fully injected** (SpiderMonkey engine behavior detectable, e.g. Cloudflare interstitial); headless-leak fallback is a virtual display.
- **[V] Observed blocks in issues (open)**: Google Search 100% detection on beta.24 (#388); grok.com (#455); DataDome (#258); Facebook auth_platform (#420); Cloudflare in Docker (#311); proxies flagged while bare IP passes (#688); UA mismatch on browserscan.net (#744). Pattern: sites with heavy ML fingerprinting/JS challenges still catch current builds; the maintainer's 2026 note says performance regressed during the maintenance gap.
- **[C] Everything else** (C++-level spoofing "undetectable", market-share-accurate identity) is a project claim; per the project's own admission, detection is a live cat-and-mouse and blocks must be measured per target class (matches decisions.md stance).

## Open questions this leaves for the design

1. Fingerprint stability for a persistent profile requires adopting the `launch_options`/seed-pinning workaround or waiting on #442; decide whether one identity per profile (pinned seeds) is acceptable.
2. No first-party CLI: model-facing snapshot/ref/tab layer must be built on pinned Playwright over Juggler; `camoufox-js` (Apify) is the only Node path and is experimental.
3. Playwright and browser versions must be co-pinned (e.g. Playwright 1.60 ↔ beta.29; 1.61+ ↔ beta.30+).
4. Test on macOS: focus-steal at window show (#739), occlusion throttling pref, mouse.wheel (#331), and Gatekeeper/quarantine handling for the unsigned portable app (no issue found — [U]).
5. Serialize context/page creation in any resident-worker design (#553).
