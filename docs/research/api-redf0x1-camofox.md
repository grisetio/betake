# API audit: redf0x1/camofox-browser v2.4.7

Question: is camofox-browser's REST API or CLI backend viable as the live-web transport on this macOS workstation, against the requirements in `decisions.md`?

Method: read-only source audit of GitHub `redf0x1/camofox-browser` at commit `4c43cb8` (2026-08-13, same day as release v2.4.7), npm metadata, and release metadata. Nothing installed, nothing launched. All claims below cite files in that tree unless marked as metadata.

## What it is

An Express REST server (Node >= 20, default `127.0.0.1:9377`) that owns persistent Camoufox browser contexts via `camoufox-js` `launchOptions()` handed to Playwright's `firefox.launchPersistentContext` (`src/services/context-pool.ts:442-617`). The `camofox` CLI (`src/cli/`) is a thin HTTP client with the same verbs plus an auto-spawning daemon manager (`src/cli/server/manager.ts`); there is no CLI-local backend, so "CLI backend" and "REST API" are the same code path. Distribution: npm `camofox-browser` 2.4.7 (published 2026-08-13, 1.4 MB unpacked, 250 files). The GitHub release asset is Windows-only; macOS means npm install.

Session model (`src/services/session.ts`, `context-pool.ts`):

- Ownership key is a client-supplied `userId` string; a session is `userId::sessionKey` with a tab group map. Default (no proxy/geo overrides) resolves one canonical profile per user, so all sessionKeys of a user share one browser context and its cookies. Proxy or locale/timezone/viewport overrides create separate profile-keyed contexts.
- Contexts are persistent profiles under `~/.camofox/profiles/`. Two sidecars per profile: `fingerprint.json` (fingerprint generated once and persisted, so identity is stable across restarts) and `compatibility.json` (freezes the Camoufox engine version; a version mismatch fails closed and demands manual profile deletion).
- tabId is a server-generated UUID (`src/routes/core.ts:531,591`). Popups are tracked as opener-attributed pages for the safety guard (`popupOpenerPages`, `src/services/tab.ts:1267`) but are not automatically added to any tab group.

## Requirement matrix

Requirements from `decisions.md`. Evidence is source-verified.

| # | Requirement | Status | Evidence and notes |
|---|---|---|---|
| 1 | Headed local browser on macOS | Code-supported, unverified by us | `assertDisplayModeSupported` rejects non-headless only on Windows (`src/utils/platform-support.ts`); on darwin, `headless=false` passes through to `camoufox-js` with `effectiveHeadless=false` and no virtual display (`context-pool.ts:497-514`). The README targets Linux for production and calls macOS "fine for development"; no macOS CI exists. Runtime behavior on this machine is untested (task forbids launching). |
| 2 | CLI + on-demand skill, no MCP | Partial | REST + `camofox` CLI exists (navigate, open/close, snapshot, click, type, fill, scroll, select, hover, press, get-text/url/links/tabs, eval, wait, search, console, cookie import/export, downloads, extract-structured, tracing, session save/load, auth vault, server start/stop). Syntax is its own; an agent-browser-compat wrapper is still needed, as decisions.md anticipated. |
| 3 | Compact a11y snapshots, stable refs | Partial | Snapshots are Playwright `ariaSnapshot` YAML, windowed to 80k chars with a 5k pagination tail (`src/utils/snapshot.ts`). Refs are `eN` ids mapped to (role, name, nth) and rebuilt from the aria snapshot on every snapshot and after every navigation (`tab.ts:1013-1105`); a stale ref returns 400 "snapshot again". Refs are positional, not node-anchored: two same-role/same-name elements collapse into nth lookups, and any DOM change between snapshot and action can silently retarget `eN`. Weaker than the stable refs the decisions assume. |
| 4 | Session-owned tab sets, popups inherit ownership | Partial | Tab groups exist per sessionKey with a hard cap of 10 tabs (default; `CAMOFOX_MAX_TABS`, we need 8 so the default works). But ownership is only an in-process map; popups do not join the owner's group; there is no claim/release of manual tabs. |
| 5 | Persistent authenticated state, stable fingerprint, one-way cookie import | Met | Persistent profile dirs, persisted fingerprint sidecar, engine-version-pinned profiles. Cookie import: REST `POST /sessions/:userId/cookies` (Playwright format, 500-cookie cap, field allowlist) and a Netscape-file parser (`src/utils/cookies.ts`) the CLI `cookie import` uses. One-way import from a Zen snapshot is mechanically supported. |
| 6 | One broker owning one headed persistent context, shared cookies | Met, with caveats | The daemon is the single owner of contexts; clients only talk HTTP. Caveat: default per-user concurrency is 3 (`MAX_CONCURRENT_PER_USER`), max 50 contexts, LRU eviction of the least recently used context when over capacity; an idle 30-minute timer runs cleanup and can exit the daemon entirely (`lifecycle-controller.ts`, idle cleanup 30 min, idle exit 30 min after cleanup). All tunable via env. |
| 7 | Runtime-enforced ownership | Missing | Anyone who can reach the server and holds (or omits) the shared API key can act on any userId, sessionKey, or tabId. There is no owner identity, no capability token, no per-session authorization. Auth is one shared `CAMOFOX_API_KEY` bearer check (`src/middleware/auth.ts`); in default `auto` mode with no key set, endpoints are open, relying on the loopback default bind. userId is authentication. |
| 8 | Human takeover, `browser_state_changed`, interaction epoch | Missing | No concept of manual interaction detection anywhere in the tree (grep for takeover/epoch/mutate/lease finds only unrelated internals: `lifecycleEpoch` is an admission-control counter in the context pool). In headed mode the window appears on the user's display while the server keeps automating the same pages; a release does not exist, so there is no epoch increment and no stale-intent guard. |
| 9 | Per-origin mutation lease for consequential actions | Missing | Click/type/press/eval have no approval gate and no per-origin serialization. The only mechanical gates are downloads (size/TTL/count caps), the eval-extended rate limit (20 req/60 s), and the SSRF guard. |
| 10 | Crash recovery: restart in place, persist sessions | Partial | Nav-failure threshold (3 consecutive) closes and relaunches that session's context (`src/services/nav-recovery.ts`). Uncaught exceptions exit the process (`src/middleware/errors.ts:25-32`); the CLI daemon manager restarts it on the next command. Sessions and tabs are in-memory only: after any restart, tabs are gone and refs are gone; only the profile, cookies, and fingerprint persist. No resurrection of a crashed tab set. |
| 11 | No telemetry; content privacy | Met | No analytics/telemetry/Sentry/PostHog in the tree. The "stats beacon" (`src/middleware/logging.ts:53-66`) is a local log line every 5 minutes. Downside: no signal either, issues are the only feedback channel. |
| 12 | Fast turns, small context | Partial | Per-tab `withTabLock` serializes operations on a tab (wait-then-run semantics match the decisions). Snapshot windowing bounds output. But per decisions.md PoC numbers for `text`-style extraction vs snapshot: this project has `get-text`, `get-links`, `extract-structured` (CSS-path schema extraction, `structured-extractor.ts`), and batch/resource downloaders; nothing measured on this machine. Latency untested here. |

## macOS verified vs Linux VNC

Verified from source, platform gates:

- macOS is a first-class `HostOS` (`mapHostOS`), the fingerprint generator defaults to the host OS, and headed mode (`headless=false`) is permitted on macOS. This contradicts `cli-ecosystem.md` line 121 ("No macOS headed"), which was inferred from README wording; the README documents only that Xvfb/VNC is Linux-only and Windows is headless-only. The correction matters: headed takeover on macOS is a code path this project actually has.
- `headless="virtual"` on macOS attempts to spawn `Xvfb` (`context-pool.ts:498`) and will fail, since Xvfb does not exist on macOS. Only `true` and `false` are usable here.
- Everything VNC (x11vnc + websockify + noVNC under `/opt/noVNC`, `/sessions/:userId/toggle-display` returning a `vncUrl`, `CAMOFOX_VNC_*` settings) is Linux-only and inert on this machine. `toggle-display` itself still works on macOS as a headless/headed restart of the context, but no CLI command exposes it; it is REST-only.
- The release pipeline ships and CI-verifies only a Windows portable ZIP and Ubuntu tests; macOS is exercised by nobody upstream. The engine itself is fetched at install time (`postinstall: npx camoufox-js fetch || true`) from daijro/camoufox latest non-prerelease (v152.0.4-beta.29 as of 2026-08-21), so engine freshness is fine at install time regardless of platform.

## Security, supply chain, defaults

Defaults are sane for a loopback personal deployment: bind `127.0.0.1`, SSRF guard on by default (scheme allowlist, private-range hostname and DNS-resolution blocking, Google metadata host, `tab.ts:793-846`), downloads capped (100 MB, 24 h TTL, 500/user), cookie imports validated and capped, vault files `0600` with argon2id (PBKDF2 fallback). The exposure guard refuses non-loopback binds without an API key (`assertServerExposureSafety`).

Lag risk: `camoufox-js` is pinned `^0.8.5` (2026-01-09) while upstream is 0.12.0 (2026-07-31). Engine binaries are fetched fresh, but fingerprint-generation and launch-option mappings are seven months behind upstream Camoufox tooling. Given decisions.md treats stealth as a measured property against target sites, adopting this project means re-measuring with its older mappings, not inheriting the 152.0.4 PoC results.

No telemetry. MIT license. Repo activity is healthy (381 stars, monthly-ish releases, disciplined changelog, broad unit test suite including platform and concurrency tests).

## Extension points for ownership, epochs, leases

The plugin surface (`plugin.ts`, OpenClaw API: `registerTool`/`registerCommand`/`registerCli`/`registerRpc`/`registerHealthCheck`) can add tools that call the REST API, but cannot intercept or wrap the existing interaction routes, and the REST routes contain no hooks, middleware slots, or per-session authorization callbacks where an ownership check, an epoch increment on release, or a per-origin lease could live. Implementation would mean either:

1. Forking `src/routes/core.ts` + `session.ts` to add owner identity, interaction epoch, and lease state (the tab-lock, generation, and reservation machinery in `session.ts` is decent scaffolding to build on), or
2. Putting a proxy in front of the REST API that implements leases and epochs without the server's cooperation. Takeover detection is impossible at this layer, because the server never observes human input; only a process that owns the window (or X11-level hooks on Linux) can detect it.

That second point is structural: camofox-browser cannot see the human, so requirement 8 cannot be retrofitted from outside.

## Verdict

Do not adopt camofox-browser as the production REST or CLI backend.

- The transport itself works in principle on macOS: loopback REST, auto-daemon CLI, headed mode permitted in code, persistent profiles with stable fingerprints, cookie import, compact windowed snapshots, per-tab serialization, honest security defaults, no telemetry.
- It fails the four requirements decisions.md marks as the enforcement boundary: runtime ownership (userId is the only credential), takeover epochs (structurally impossible, the server never sees human input), mutation leases (absent), and session resurrection after crash (tabs are in-memory). None are plausibly addable without forking the route/session core.
- Refs are positional and reset on navigation, weaker than the stable-ref contract the redesign assumes.
- camoufox-js mappings lag upstream by seven months, so adopting it forfeits the measured 152.0.4 stealth results from `trial.md`.

Best remaining use: MIT-licensed reference code for the eventual broker. Worth borrowing: the fingerprint sidecar plus engine-compatibility sidecar pattern (`context-pool.ts:455-590`), the windowed snapshot with pagination tail (`src/utils/snapshot.ts`), the SSRF navigation guard, and the nav-failure recovery single-flight pattern. The broker over official Camoufox + Playwright, as already decided, stays the production path; camofox-browser's headed-on-macOS code path is one more positive signal that headed Camoufox is workable on this workstation, pending the empirical headed test that this audit was not allowed to run.
