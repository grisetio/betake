# Direct official Camoufox APIs vs the CLI projects' internals

Source-level comparison for the managed broker in `decisions.md`. Method: shallow clones of `daijro/camoufox` (pythonlib at 0.5.6), `apify/camoufox-js` (0.12.0), `Bin-Huang/camoufox-cli` (0.7.3), `txchen/camoucli` (0.13.1), inspected 2026-09. Nothing installed or launched. Commit heads: camoufox `5d06ec16` (Aug 31), camoufox-cli `4d86686d` (Aug 18), camoucli `854b52e8` (Jul 8), camoufox-js `2b3db769` (Aug 20).

## What the official APIs actually are

### Python package (`camoufox` 0.5.6, pythonlib/, ~6.7K LOC, MPL-2.0)

The reference implementation. Three layers:

- `launch_options()` (utils.py, 991 LOC) builds the `CAMOU_CONFIG` blob and Playwright kwargs from one flat surface: `config`, `os`, `block_images/webgl/webrtc`, `disable_coop`, `webgl_config`, `geoip` (+`geoip_db`), `humanize` (bool or max-seconds float), `locale`, `addons` (+`exclude_addons`, default addon = uBlock Origin), `fonts`/`custom_fonts_only`, `screen`/`window`, `fingerprint`/`fingerprint_preset`, `ff_version`, `headless` (`True`/`False`/`'virtual'`), `main_world_eval`, `allow_addon_new_tab`, `executable_path`, `firefox_user_prefs`, `proxy`, `enable_cache`, `args`, `env`, `i_know_what_im_doing`, `debug`, `virtual_display`.
- `AsyncNewBrowser` / `AsyncNewContext` / `AsyncCamoufox` (async_api.py, 209 LOC) and sync mirrors. `persistent_context=True` + `user_data_dir` routes to `playwright.firefox.launch_persistent_context()` and returns a `BrowserContext`. Everything past launch is plain Playwright: pages, cookies, events, downloads, popups, `locator.ariaSnapshot()`.
- `launch_server()` (server.py, 132 LOC) wraps `firefox.launchServer()` for multi-client websocket access. It **explicitly rejects `persistent_context`/`user_data_dir`**: Playwright's server can only serve a pre-launched browser, not a persistent context. This hard-confirms the broker design in decisions.md — a shared authenticated context cannot be exposed over a websocket; the multiplexing authority must live in our own process.

Facts that shape the broker:

- **Fingerprint persistence is the caller's job.** `launch_options()` generates a fresh BrowserForge fingerprint every launch unless the caller passes `fingerprint`, `fingerprint_preset`, or `config`. Nothing in the official lib freezes identity across restarts. This is the single most important gap between the official API and the broker's "one stable fingerprint per persistent profile" requirement, and it is small (~200 LOC).
- **Humanization is one config key.** `humanize=True` sets `config['humanize']`; the engine does the rest in C++. No CLI currently exposes it.
- **Per-context fingerprints are arriving upstream.** `docs/per-context-patches.md` documents 8 new engine patches (audio, timezone, navigator, WebGL, canvas, fonts, voices, cross-process storage) enabling per-`BrowserContext` identities via `addInitScript` from one process, plus `AsyncNewContext` to drive them. Currently tied to newer engine builds (FF146 beta testing doc in-tree). Not yet something to design around, but it is the official answer to multi-identity-in-one-process.
- **Async concurrency is native.** asyncio-based async_api; sync_api for scripts. A broker process can own the persistent context and serve many concurrent command streams.
- **Protocol stability.** The Python API surface is a thin, stable wrapper; the real coupling is (a) pinned `playwright <1.63` (server.py even imports playwright's private `_impl._driver`), and (b) engine patches that must track Playwright's Juggler. Playwright upgrades are gated by Camoufox releases either way — this coupling exists for every candidate.
- **macOS.** Official bundles ship macOS arm64/x64 as `Camoufox.app/Contents/MacOS/camoufox`; `camoufox fetch` handles install. Headed works; `'virtual'` headless (Xvfb) is Linux-only, irrelevant here.

### `apify/camoufox-js` 0.12.0 (~2.8K LOC TS, MPL-2.0, Apify-maintained)

A maintained port, not a fork: same surface as Python (`Camoufox()`, `NewBrowser()`, `launchOptions()`, `launchServer()`), same persistent-context behavior (`user_data_dir` → `launchPersistentContext`), same `launchServer` persistent-context limitation, humanize/addons/geoip/fingerprints all present. Pins `playwright-core <1.61.0`. Virtual display is Xvfb-only (Linux), which doesn't matter for headed macOS. Still labeled "Experimental" upstream; Python stays the reference. No daemon, no refs, no tabs — it is a launch library only.

## Internal APIs of the three CLI projects

### `Bin-Huang/camoufox-cli` 0.7.3 (MIT) — a thin layer over the official lib

Python daemon (~2.4K LOC, uses `camoufox.sync_api.Camoufox`) and TS daemon (~2.1K LOC, uses `camoufox-js`), both behind a Unix socket speaking one JSON-line request per connection, handled strictly sequentially. Everything it adds beyond the official lib is small and enumerable:

- `identity.py`/`identity.ts` (215/206 LOC): freezes BrowserForge fingerprint + OS + canvas/font seeds into `<profile>/camoufox-cli.json` on first launch; reloads on later launches; CLI-passed locale/proxy-geo refresh. This is exactly the fingerprint-persistence glue the official lib lacks. Launches with `persistent_context=True, user_data_dir=<profile>`.
- `refs.py`/`refs.ts` (83/65 LOC): regex-parses Playwright's aria snapshot text, assigns `eN` refs per role+name+nth, resolves via `get_by_role(...).nth()`. Rebuilt per snapshot, stale after navigation.
- `browser.py` `TabView`: named tabs are pages over the one shared persistent context (shared cookies/fingerprint); sessions are separate daemon processes. Popups are deliberately not adopted ("window.open popups … must not keep the browser alive"); no download handling, no humanize passthrough, no network route/HAR, no storage-state export.
- Ops: sockets at `/tmp/camoufox-cli-<session>.sock` with **no 0600 enforcement** and no permission hardening anywhere in either daemon; idle watchdog (1800s default); `install` downloads browser + GeoIP mmdb from a third-party mirror (`P3TERX/GeoLite.mmdb`) with a release-page-scraping fallback when the GitHub API rate-limits.

Because it sits on the official lib, engine behavior (humanize excepted), persistent contexts, and version coupling are inherited, not reimplemented.

### `txchen/camoucli` 0.13.1 (no license) — a parallel reimplementation

15.2K LOC TypeScript. Surprising finding: it does **not** use camoufox-js, browserforge, or fingerprint-generator at all. Dependencies are `commander`, `extract-zip`, `zod`, and `playwright-core` pinned to exactly `1.51.1` (a year-old Juggler generation). It launches via `firefox.launchPersistentContext()` directly and builds chunked `CAMOU_CONFIG_*` env vars itself. Consequences:

- **No fingerprint generation.** Unless the user supplies fingerprint JSON/helpers, the config is empty and the engine runs with no BrowserForge identity. Every other candidate generates a coherent fingerprint by default. For our broker this alone is disqualifying without major additions.
- **Snapshots are not accessibility snapshots.** `snapshot.ts` runs `querySelectorAll` in the page and **injects `data-camoucli-ref` attributes into the live DOM**, resolving refs by CSS attribute selector. That is a page-visible mutation (MutationObserver-detectable) and a different trust model from aria snapshots; refs die on navigation.
- It does cover things camoufox-cli lacks: downloads (`wait --download`, saved under session dirs), popup adoption (`waitForEvent('popup')` + `trackPage`), network ring buffer/HAR/trace, dialogs/console buffers, storage-state save/load, Firefox user-pref presets. Documented agent-browser parity matrix is genuinely good.
- Daemon is async with broad event wiring; state dirs use `0o700`. No license file anywhere — code cannot be legally reused; behavior can only be referenced.

### `apify/camoufox-js` as a candidate layer

Covered above. Its "internal API" is the official API in TS; there is nothing extra to compare. The comparison is really Python-official vs JS-official as the broker's base.

## Coverage matrix against the broker requirements

| Requirement | Official Python | camoufox-js | camoufox-cli | camoucli |
|---|---|---|---|---|
| Persistent context | `persistent_context=True` → BrowserContext | `user_data_dir` → same | Yes (built on official) | Yes (direct `launchPersistentContext`) |
| Fingerprint persistence | Caller's job (fresh per launch) | Caller's job | Yes, frozen identity file | No generation at all by default |
| Async concurrency | Native asyncio | Native async | No: sync daemon, sequential commands | Async daemon |
| Shared pages/cookies | One context = shared cookies; pages trivially | Same | Named tabs over one context | Sessions/tabs, shared per session |
| Snapshots/refs | Raw Playwright `ariaSnapshot()` — build our own refs | Same | aria-based `@eN` refs (reusable, 83 LOC) | DOM-mutating pseudo-snapshot |
| Read extraction | Raw Playwright (`inner_text`, `evaluate`) | Same | `text` (huge output, per trial.md) | `read`, plus `get/is/find` |
| Native humanization | `humanize` config, engine-side | Same | Not exposed | Not exposed |
| Addons | `addons` + DefaultAddons.UBO | Same | Downloads default addons at install | User-pref presets only |
| Popup events | Playwright events, free | Same | Not adopted | Adopted and tracked |
| Downloads | Playwright events, free | Same | None | Full support |
| Protocol stability | Stable thin API; playwright pin `<1.63`; private import in server.py | Pin `<1.61.0` | Inherits official; adds its own JSON-line socket protocol | Pin `=1.51.1`, aging |
| Version coupling | Browser bundle decoupled via `camoufox fetch`/multiversion | Same | Tracks official + its own installer (scrape fallback) | Own installer |
| macOS | Bundles arm64/x64, headed | Same | Explicit darwin paths, works | macOS CI, works |
| License | MPL-2.0 | MPL-2.0 | MIT | **None** |

## What can legally and technically be reused

- **MPL-2.0 (official Python lib, camoufox-js):** use as a library dependency, no vendor needed. MPL is file-level copyleft; linking via import is fine, modifications to its files stay MPL. Nothing in our broker would touch their files.
- **MIT (camoufox-cli):** free to copy with attribution. Two modules are directly reusable: `identity.py` (215 LOC, fingerprint freezing) and `refs.py` (83 LOC, aria ref registry). Both are self-contained with no daemon coupling. The daemon/command layer is usable as a reference but not worth copying: it is sync, sequential, and missing most broker requirements.
- **camoucli:** no license. Zero code reuse. Ideas (download/popup handling shapes, parity matrix discipline) can inform our design; nothing can be copied.

## Ranked backend options

**1. Python broker on the official `camoufox` package (recommended).** One asyncio process owns `AsyncNewBrowser(persistent_context=True, user_data_dir=profile)` and multiplexes a mode-0600 Unix socket for all worker sessions. Reuse MIT-copied `identity.py` and `refs.py` from camoufox-cli. Command handlers are thin Playwright calls we write anyway because ownership, takeover epochs, and the mutation lease must live in this layer regardless. Why over adoption: the daemon we need (async, multiplexed, ownership-enforcing, humanize-aware, popup/download-aware) shares almost nothing with camoufox-cli's sequential sync loop; we'd rewrite `browser.py`+`server.py` (~800 of its ~4.5K LOC) while inheriting its constraints. Why Python over JS: the reference implementation, humanize/per-context features land here first, and our Nix host runs Python tooling comfortably (`uv run`).

**2. TypeScript broker on `apify/camoufox-js`.** Same architecture, stays in Node. Choose only if the broker must share a runtime with existing Node services. Costs: experimental label, `playwright-core <1.61` pin trails Python's, virtual display code is Linux-only, and features consistently land in Python first.

**3. Adopt and harden camoufox-cli.** Only as the already-proven test harness (per decisions.md). Production gaps: sequential sync daemon, no humanize, no popups/downloads, /tmp sockets without 0600, install integrity fallback, single maintainer. The hardening work roughly equals building option 1 with less control.

**4. camoucli.** Rejected: no license, no fingerprint generation, DOM-mutating snapshots, stale Playwright pin.

## Build-versus-adopt estimate

Building option 1 from scratch, including everything decisions.md assigns to the broker (ownership, epochs, leases, RPC, `/live-web` command plumbing is separate TUI work):

| Component | Est. LOC | Source |
|---|---|---|
| Broker core: async socket server, mode 0600, session registry, idle handling | ~600 | New |
| Command dispatch + navigation/tab/snapshot/click/fill/read handlers | ~900 | New; camoufox-cli commands.py (406, MIT) as reference |
| Identity freeze (per-profile fingerprint config) | ~200 | Adapt camoufox-cli `identity.py` (MIT, verbatim-ish) |
| Ref registry on aria snapshots | ~100 | Adapt camoufox-cli `refs.py` (MIT) |
| Ownership, takeover epoch, `browser_state_changed`, mutation lease | ~600 | New, decisions.md-specific, no candidate has it |
| Popup adoption, download gating, cookie import/export | ~300 | New; Playwright events make this small |
| Pi RPC worker glue | ~300 | New |
| Total | ~2,500–3,500 | ~400 reused (MIT), remainder new |

Adoption contrast: camoufox-cli gives ~1,300 useful lines (commands + refs + identity) of which ~300 are cleanly liftable; the rest we would rewrite to meet concurrency and enforcement needs. So "adopt" buys at most ~15% of the final system and sets its architecture. Building on the official package costs roughly the same total effort as hardening camoufox-cli, with a strictly better foundation. The honest framing for decisions.md Q7: **build the broker, adopt the two small MIT modules, adopt the engine** — the trial already validated engine + Zen cookies; this doc resolves the transport in favor of the official Python API behind our own broker.

Open items this comparison surfaces for the prototype phase:

1. Verify humanize + headed mode interaction on macOS (humanize needs a headed window to move a cursor in).
2. Track upstream per-context fingerprint patches; if they stabilize, session isolation could move from separate processes to contexts-in-one-process, changing the broker's session model later without changing its socket contract.
3. The `playwright` version pin means broker upgrades ride Camoufox release cadence; pin exact versions in Nix declarations when this lands.
