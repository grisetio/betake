# Deep audit: jo-inc/camofox-browser as local API backend

Audited 2026-09-01 from source at tag `v1.14.0` (commit `e5a36f5`, released 2026-08-19, the current code release; the two later `camoufox-backup-*` tags are binary mirrors, not code). Method: shallow clone at the tag, direct read of `server.js` (6,699 lines), `lib/`, `plugins/`, `mcp/`, `workers/`, `scripts/`, plus npm metadata for pinned dependencies. Nothing installed. Feeds the production-transport decision in `decisions.md`; supersedes the dossier-level judgment in `cli-ecosystem.md` for this candidate.

Shallow clone used for the audit: `/tmp/jo-camofox-audit` (ephemeral).

## Verdict

**Do not adopt, wrap, or fork jo-inc/camofox-browser as the production backend. Keep the decisions.md plan: a narrow broker over official Camoufox. Use this repo as an MIT-licensed reference for lifecycle, crash recovery, and ref mechanics.**

The fatal flaw is architectural, not configurable: one Camoufox process serves every user, and the fingerprint is regenerated on every browser launch. Decisions.md requires one stable fingerprint per persistent profile; this project structurally cannot provide one. Everything else is a list of real but smaller blockers detailed below.

## What it is

An Express REST server (default port 9377) that lazily launches **one** Camoufox browser for the whole server process and multiplexes per-`userId` Playwright `BrowserContext`s over it. Three front-ends share the HTTP API: raw REST, an MCP stdio server (`mcp/server.mjs`, 11 tools), and an OpenClaw plugin (`plugin.js`). Node >= 22. MIT.

Source URLs below use the audited tag: `https://github.com/jo-inc/camofox-browser/blob/v1.14.0/<path>`.

## Findings by topic

### Browser lifecycle

- Lazy launch on first request; launch timeout 60s; all launch paths serialize through `ensureBrowser()` / a single `browserLaunchPromise` (`server.js`, `ensureBrowser` ~L1144).
- Idle shutdown: when zero sessions remain, the browser closes after `BROWSER_IDLE_TIMEOUT_MS` (default 300,000 ms = 5 min) (`server.js` ~L687).
- Restarts on: browser disconnect, per-tab consecutive failures, native memory growth >= 300 MB, browser RSS >= 1,500 MB (`server.js` ~L5643-5680). Memory-pressure eviction of sessions is Fly.io-only (`FLY_MACHINE_ID` guard).
- Close is fully serialized (`closeBrowserFully`, `server.js` ~L917): capture `/proc` ownership snapshot → `browser.close()` with 10s cap → SIGKILL pid + process group → SIGKILL surviving `/proc` descendants matching `camoufox-bin|Xvfb`. The `/proc` survivor sweep is **Linux-only** (`lib/process-ownership.js` returns `[]` on other platforms); on macOS cleanup relies on Playwright close plus the direct pid SIGKILL.
- Playwright's own signal handlers are disabled so the server's `gracefulShutdown()` is the sole shutdown authority (`server.js` ~L1134-1139).
- At launch, Camoufox runs with `humanize: true`, `enable_cache: true`, and downloads the default uBlock Origin addon from addons.mozilla.org unless `CAMOFOX_DISABLE_DEFAULT_ADDONS=1` (`server.js` ~L1120-1131, README env table). Stale Firefox temp profiles from `enable_cache` are swept at close and startup (`lib/tmp-cleanup.js`).

### Camoufox integration and version pinning

- Integration package: **`camoufox-js` pinned exactly `0.11.5`** (published 2026-07-27) in `package.json`; Playwright transport via `playwright-core ^1.58.0`; `express ^5.2.1`; native dep `better-sqlite3 13.0.1`.
- **The engine version is not pinned.** `camoufox-js` 0.11.5 fetches the newest non-prerelease asset from `daijro/camoufox` releases within the constraint `>=alpha.1, <1` (`camoufox-js` `dist/__version__.js`, `dist/pkgman.js` `CamoufoxFetcher`). So the npm install path floats on whatever upstream released at fetch time (~152.0.4-beta.29 today). The Docker path pins `CAMOUFOX_VERSION=135.0.1-beta.24` (`Dockerfile` L9-10) — the same stale build decisions.md already rejected on this machine. The `camoufox-backup-*` GitHub releases are availability mirrors produced by `.github/workflows/mirror-camoufox.yml`; nothing in the npm install path consumes them.
- Supply-chain notes: `scripts/postinstall.js` deliberately unsets `PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD` semantics and downloads the ~300 MB browser at `npm install` unless `CAMOUFOX_EXECUTABLE`/`CAMOFOX_SKIP_DOWNLOAD` is set; the download itself goes through `camoufox-js` against the GitHub API (GITHUB_TOKEN honored). The fetch-child environment is whitelisted, which is careful, but the pattern still fights common safety flags.

### Persistent authentication

- Persistence plugin (`plugins/persistence/index.js`, `lib/persistence.js`): per-`userId` SHA-256-hashed directory under `CAMOFOX_PROFILE_DIR` (default `~/.camofox/profiles`), file `storage-state.json` (Playwright storage state: cookies + localStorage; IndexedDB opt-in), written atomically (tmp + rename).
- Restore: on `session:creating` the saved path is injected into the new context's `storageState` option.
- Checkpoints: on cookie import, session close/destroy, server shutdown, and storage export. Serialized per user via a checkpoint promise chain.
- Also supports Netscape bootstrap cookies from `CAMOFOX_COOKIES_DIR` on first session creation (no persisted state yet).
- Reset: `DELETE /sessions/:userId/storage_state` destroys the live context and deletes the files.
- Cookie **export** exists only through the VNC plugin's `GET /sessions/:userId/storage_state`; core has no export endpoint.

The mechanism itself is sound. What breaks it is the fingerprint side (next section): decisions.md's PoC showed Google re-classifying as human with stable cookies *plus* a stable identity; here the identity changes on every relaunch.

### Fingerprint stability — the blocker

`launchOptions()` is called with `{ executable_path?, headless, os: hostOS, humanize: true, enable_cache: true, proxy?, geoip?, virtual_display?, exclude_addons? }` (`server.js` ~L1120). `camoufox-js` accepts a `fingerprint` parameter precisely to freeze an identity; **camofox-browser never passes one**, and there is no fingerprint persistence anywhere in the repo. Consequences:

- `fingerprint-generator` produces a fresh random fingerprint (screen, canvas/WebGL/AudioContext seeds, fonts) at every browser launch.
- All users/sessions/tabs share that one browser-wide fingerprint; Camoufox applies fingerprint spoofing at launch, not per context.
- Every idle shutdown, memory restart, crash recovery, or manual `/stop`+`/start` cycle silently assigns a new identity to every persisted cookie jar.

This directly violates "Keep one stable Camoufox fingerprint per persistent profile" and "Persistent cookies also require a stable fingerprint configuration across restarts" in decisions.md. It is not fixable by configuration.

### Process / context / tab hierarchy

```
Express server process
└── one Camoufox browser (all users share it, launch-time fingerprint)
    └── BrowserContext per userId (cookies/localStorage isolated here)
        └── tabGroups: Map<sessionKey, Map<tabId, tabState>>
            ├── named groups via sessionKey (a.k.a. listItemId legacy)
            └── '__popups__' group for popups from any managed page
```

Limits (defaults, all env-tunable via `lib/config.js`): `MAX_SESSIONS=50`, `MAX_TABS_PER_SESSION=10`, `MAX_TABS_GLOBAL=50`. On limit hit, the **oldest/least-used tab is silently recycled** (closed) instead of the request rejected (`recycleOldestTab`, `server.js` ~L1633). Sessions idle-expire after `SESSION_TIMEOUT_MS=600000` (10 min); tabs after `TAB_INACTIVITY_MS=300000` (5 min); unregistered leaked pages reaped every 60s. For a research session that pauses to read, 5-minute tab expiry is hostile; it is tunable but the default behavior shows the design target is a scrape farm, not a resident workspace.

### Concurrency and request serialization

- Per-tab mutex (`TabLock` class, `server.js` ~L512): queue with 35s queue timeout; ops on one tab serialize; timed-out ops destroy the tab. The comment documents that the previous promise-chain lock corrupted transport state under concurrency — evidence they hit real Playwright-transport serialization issues.
- Per-user admission: `MAX_CONCURRENT_PER_USER=3` via `withUserLimit` (`server.js` ~L601), 30s queue wait.
- Session creation coalesced per userId (`lib/inflight.js`).
- Browser close coalesced via `_browserClosePromise`; new-page creation wrapped in page leases so reapers don't see sessions as empty mid-creation (`lib/page-lease.js`, `lib/new-page-recovery.js`), with automatic dead-context recovery.

This layer is genuinely good and is the best reason to keep the repo as a reference.

### macOS headed desktop behavior

- `CAMOFOX_INTERACTIVE=desktop` (env or `camofox.config.json` `interactive.mode`) launches headless=false with no Xvfb — a real Camoufox window on the local graphical session (`lib/config.js` `normalizeInteractiveMode`, `server.js` ~L1090-1122, README "Interactive desktop browser"). On Linux, non-desktop mode runs under Xvfb with a patched 1280x720x24 screen for WebGL.
- The VNC/noVNC takeover path is Linux-only in practice: the virtual display it replaces is only created on `os.platform() === 'linux'`.

### Manual takeover feasibility

Feasible in the dumb sense: in desktop mode the human sees and can operate a real Camoufox window. But there is no takeover protocol at all:

- No epoch counter, no agent-blocking, no `browser_state_changed`, no stale-intent protection. An agent click and a human click race freely.
- Human-opened tabs are untracked (fine); human actions on agent tabs are invisible to the server; refs are stale after any manual navigation (by design, see snapshot section).
- Refs resolve as `page.getByRole(role, {name}).nth(n)` (`refToLocator`, `server.js` ~L2290+), so a stale ref after manual page change clicks the wrong element or fails — there is a 422 "element likely detached" path, but that is error recovery, not takeover safety.

### Accessibility snapshot and extraction

- Snapshot = Playwright `locator('body').ariaSnapshot()` YAML, annotated per line with `[ref=eN]`, plus up to 8 iframes (tracking iframes skipped) (`buildRefs`, `server.js` ~L2235-2440). Refs cover 11 interactive roles only, capped at `MAX_SNAPSHOT_NODES=500`.
- Refs are rebuilt per snapshot and **reset after navigation** (explicit `Unknown ref` error text, `server.js` ~L215). Resolution is role+name+nth, so ref identity is as stable as agent-browser's re-snapshot discipline, no better.
- Windowing (`lib/snapshot.js`): a full snapshot response can be **80,000 chars (~20K tokens)** with char-offset pagination and a 5,000-char pagination-tail heuristic. There is no interactive-only filter (no `-i` equivalent) and no file redirection; large pages arrive in the HTTP response body. Compare PoC interactive snapshots of 1-10 KB from camoufox-cli — jo-inc's default response envelope is an order of magnitude heavier on context.
- Structured extraction: `POST /tabs/:tabId/extract` takes a JSON Schema whose properties carry `x-ref` hints and resolves them deterministically against the ref table (`lib/extract.js`). Clever, but it is schema-shaped, not `rg`-shaped; no plain-text or rendered-text endpoint exists, so the decisions.md "redirect to file, `rg` narrow ranges" workflow has no server-side support.
- Google SERP gets a hand-written DOM fast path replacing ariaSnapshot (`extractGoogleSerp`, `server.js` ~L2093+) — again scrape-farm-shaped effort.

### Popup ownership

Popups (`target=_blank`, `window.open`) from a managed page are registered as managed tabs in the opener session's `__popups__` group, inheriting the userId/sessionKey, with download listeners attached (`attachPopupHandler`, `server.js` ~L1730-1751). This matches the "popups with an owned opener inherit ownership" requirement at the data-model level. A popup whose opener belongs to `__popups__` itself also lands in the same group. Caveat: `__popups__` is a shared bucket per session, not per-opener-tab, so ownership granularity is coarser than decisions.md's per-workspace model.

### Cookie import semantics

- `POST /sessions/:userId/cookies` (`server.js` ~L405-470): Playwright-format cookie objects (`name/value/domain` required; `path/expires/httpOnly/secure/sameSite` optional), sanitized to an allowlist, **max 500 cookies per request**, injected into the live context via `addCookies`, then checkpointed by the persistence plugin.
- 500/request matters: the Zen PoC imported 775 rows. Two chunked calls work, but nothing in the API handles chunking, and there is no export/dedup endpoint in core.
- Auth gate: bearer `CAMOFOX_API_KEY` required, or loopback + non-production. Timing-safe comparison (`lib/auth.js`). Path-traversal-safe Netscape parsing exists but only in the MCP package (`mcp/lib/cookies.mjs` re-exported through `lib/cookies.js`).
- Semantics are add-merge into the live context only (one-way import, matching decisions.md's Zen-as-read-only-source stance), but cookies land in a context whose identity will change at next relaunch (see fingerprint blocker).

### Crash recovery

Strong on process, partial on session:

- Dead-context probe on every `getSession` (`session.context.pages()`), new-page failure triggers destroy-and-recreate of the session (`lib/new-page-recovery.js`), warm retry loop when the browser stops for a non-intentional reason, `/health` distinguishes intentional (200) from unexpected (503) stops, FD/handle leak checks after close.
- Sessions are rebuilt **from storage state only**; open tabs, navigation history, and un-persisted browser state (IndexedDB unless opted in, HTTP auth, session cookies with `expires=-1`) are lost on any browser restart.
- Tab locks drained with clean 410s; page leases prevent reaper races.
- On macOS the `/proc` survivor-kill path is inert, so a wedged Camoufox that ignores `browser.close()` relies on the single pid SIGKILL; no fallback sweep.

### Telemetry

- **Default-on**: crash/hang/stall reports POST to `https://camofox-telemetry.askjo.workers.dev/report` (a Cloudflare Worker that files GitHub issues via a GitHub App) unless `CAMOFOX_CRASH_REPORT_ENABLED=false` (`lib/config.js` `crashReportEnabled: process.env.CAMOFOX_CRASH_REPORT_ENABLED !== 'false'`; `lib/reporter.js` `DEFAULT_RELAY_URL`). Anonymization is serious (salted HMAC URL hashing, domain allowlist, stack scrubbing) and the relay source ships in-repo (`workers/crash-reporter/index.ts`), but the default direction is wrong for a machine that browses authenticated sites: even anonymized reports leak that the server runs, its version, and error-shape metadata to the vendor by default.
- Sentry: off unless `SENTRY_DSN` set (`lib/sentry.js`). Prometheus: off unless `PROMETHEUS_ENABLED=1` (`lib/metrics.js`).

### Bind and auth defaults

- Binds **all interfaces** by default: `app.listen(PORT, CONFIG.bindHost || undefined)` with `CAMOFOX_BIND_HOST` defaulting to empty (`lib/config.js`, `server.js` ~L6634). On a laptop that exposes the full API, including `evaluate`, to the local network.
- Auth policy (`lib/auth.js`): no key set → all routes open to loopback in non-production, **rejected** otherwise (so production without keys is closed, good); `CAMOFOX_ACCESS_KEY` set → bearer required on all routes except `/health`; `CAMOFOX_API_KEY` additionally gates cookie/auth-session imports; `CAMOFOX_ADMIN_KEY` gates `POST /stop` (with no admin key configured, `/stop` always 403s — shutdown requires deliberate configuration).
- Most tab routes carry no per-route middleware; protection is only the optional global access key. `POST /tabs/:tabId/evaluate` executes arbitrary page-context JS with a 1 MB body limit and no lease, gate, or audit beyond a log line.
- No single-instance lock exists: a second server on another port launches a second Camoufox with a second fingerprint. Port binding is the only "ownership authority", and `EADDRINUSE` is handled as a plain startup error (`server.js` ~L6693).

### Output limits

- Snapshot: 80K chars per response, char-offset pagination, 500 ref nodes, 8 iframes.
- `evaluate` body 1 MB (`CAMOFOX_EVALUATE_MAX_BODY_SIZE`); cookie import body 512 KB / 500 cookies; extract schema body 256 KB; handler timeout 30s (`HANDLER_TIMEOUT_MS`), navigate 25s, buildRefs 12s, new-page 10s.
- Screenshots return base64 PNG inside JSON; downloads tracked per tab with size limits in `lib/downloads.js`.

### Latency overhead

Not benchmarked (nothing installed in this audit). Structural costs from source: one HTTP+JSON hop per operation (negligible locally), `humanize: true` plus an explicit mouse-move/down/up sequence with two fixed 50 ms waits per click (`server.js` ~L3503+), `waitForPageReady` settle before every snapshot rebuild, ariaSnapshot budget up to ~5s on complex pages, 30s handler ceiling. Startup is lazy so first-request latency includes full browser launch (README claims ~40 MB idle RAM; unverified claim). Nothing here suggests a latency advantage over the camoufox-cli daemon measured in the PoC; the humanize click path is strictly more wall time than camoufox-cli's native humanization.

### Extensibility for epochs and mutation leases

- Plugin system (`lib/plugins.js`) is real: 29 lifecycle events, mutating hooks (`browser:launching`, `session:creating` pass options by reference), plugins can register routes and replace the virtual-display factory. An epoch or lease **could** be bolted on as a plugin that intercepts input events and tracks manual-input heuristics.
- But core routes do not consult plugins for authorization: `tab:click`/`tab:evaluate` events are emitted after the fact (telemetry, not enforcement). Runtime enforcement per decisions.md ("skill prose is not the enforcement boundary") would require forking server.js route handlers, not just adding a plugin.

## Yes/no matrix against decisions.md production requirements

| # | Requirement (decisions.md) | Verdict | Evidence |
|---|---|---|---|
| 1 | Local backend on macOS | Partial | Node server works on darwin; Xvfb/VNC/`/proc` sweeps inert on macOS; `better-sqlite3` native build under Nix |
| 2 | Compact CLI + on-demand skill (no MCP/large tool schema) | **No** | REST/JSON + MCP + OpenClaw plugin; no CLI binary; `bin/camofox-browser.js` just starts the server |
| 3 | Redirect large output to files; `rg` for narrow reads | **No** | Everything returns in HTTP JSON body; only char-offset pagination; no text/file endpoints |
| 4 | One atomic launch + ownership authority | **No** | No singleton lock; any port serves another browser; port binding is the only authority |
| 5 | Persistent authenticated state | Partial | storage_state checkpoints + restore are solid; see #6 |
| 6 | One stable fingerprint per persistent profile | **No** | No `fingerprint` passed to camoufox-js; random identity every launch; architectural |
| 7 | Several agent workspaces, shared cookies, one process | Partial | One process yes; cookies shared per userId yes; but one shared browser-wide fingerprint for all workspaces, and oldest-tab recycling silently kills workspaces over 10 tabs |
| 8 | Session-owned tab sets, ownership enforcement | **No** | userId/sessionKey are unauthenticated free strings; no ownership semantics beyond grouping |
| 9 | Popups inherit ownership | Yes | `__popups__` group in opener's session (per-session bucket, coarser than per-workspace) |
| 10 | Headed mode on macOS | Yes | `CAMOFOX_INTERACTIVE=desktop` opens a real local window |
| 11 | Human takeover blocks agent ops; epoch; fresh snapshot after release | **No** | No epoch, no blocking, no stale-intent protection; agents and humans race freely |
| 12 | Bounded per-origin mutation lease | **No** | No lease concept anywhere |
| 13 | Mechanical gates: uploads, downloads, shutdown, credentials | Partial | `/stop` admin-key gated, cookie import API-key gated; uploads and downloads ungated |
| 14 | User-only maintenance/shutdown with confirmation | Partial | `/stop` exists but is an HTTP verb; no confirmation, no active-workspace check |
| 15 | Crash recovery | Partial | Best-in-class process recovery; session state rebuilt from storage only; macOS killer-sweep inert |
| 16 | A11y snapshots with stable refs | Partial | ariaSnapshot + `eN` refs; reset per navigation; up to 80K chars/20K tokens per response, no interactive-only filter |
| 17 | Extraction workflow (rendered text + rg) | **No** | JSON-schema `x-ref` extract only; no plain-text endpoint |
| 18 | Telemetry off by default | **No** | Crash relay default-on to `camofox-telemetry.askjo.workers.dev`; opt-out env only |
| 19 | Secure bind/auth defaults | **No** | Binds all interfaces by default; auth optional; `evaluate` open by default on loopback |
| 20 | Nix-managed install without 300 MB postinstall download | Partial | `CAMOUFOX_EXECUTABLE` escape hatch is real and honored; postinstall still overrides `PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD` if unset |
| 21 | Pinned engine version | **No** | npm path floats latest upstream 0.x; Docker path pins stale 135.0.1-beta.24 |
| 22 | Extensible for epochs/leases in our layer | Partial | Event bus exists; authorization hooks do not; enforcement means forking route handlers |

## Adoption-mode comparison

**Direct adoption.** Rejected outright. Blockers 6, 11, 12, and 2 in the matrix are independently disqualifying; #6 is unfixable by configuration.

**Wrapping** (run the server unmodified, add a Pi-side shim CLI plus enforcement layer). Rejected. It would buy the persistence plugin, ref machinery, and crash recovery for free, but the wrapper cannot fix: fingerprint instability (launch-time, server-internal), the missing epoch (the wrapper can't observe manual input), the 80K-char response envelope, or default-on telemetry without also configuring around four defaults and accepting a vendor telemetry endpoint one forgotten env var away. The wrapper would end up re-implementing the broker while still depending on jo-inc's scrape-farm lifecycle defaults (5-minute tab reaping, oldest-tab recycling). Worst of both worlds.

**Forking** (take the codebase and add what's missing). Rejected on cost. Adding stable per-profile fingerprints means abandoning the one-browser-many-contexts architecture for one browser process per identity — that is a rewrite of the session model, the idle/reaper logic, and memory management, i.e., building the broker decisions.md already specifies, plus carrying a 6,700-line single-file server with ~9,800 machine-generated commits of review surface. The MIT license permits it; the economics forbid it.

**What to keep from it** (as reference reading, all MIT): `closeBrowserFully` ordering (ownership snapshot before close, starttime-safe survivor kill), page-lease + new-page recovery pattern, TabLock queue semantics (their comment about promise-chain locks corrupting Playwright transport state is a warning worth obeying), per-user checkpoint serialization in the persistence plugin, and the `x-ref` schema extract idea.

## Exact blockers (firm)

1. **Fingerprint instability** — no `fingerprint` config passed to camoufox-js and no persistence of one; identity re-randomized on every relaunch; all sessions share one browser-wide fingerprint. Violates decisions.md's stable-identity requirement. Architectural; unfixable by wrapping.
2. **No takeover protocol** — no epoch, no agent-blocking, no `browser_state_changed`, no stale-intent protection, no manual-input observation.
3. **No mutation lease or enforcement hooks** — `evaluate`, uploads, downloads, and cookies are open verbs; plugins cannot authorize, only observe.
4. **Transport mismatch** — REST/JSON with no CLI, no file-redirect extraction path, and up to 80K-char (~20K token) snapshot responses; conflicts with the compact-CLI and small-context decisions.
5. **No ownership authority** — no singleton lock; unauthenticated userId/sessionKey strings; a second server instance launches a second browser silently.
6. **Insecure and telemetry-on defaults** — binds all interfaces, auth optional, crash reports default-on to a vendor endpoint; each is one env var from safe but defaults matter for a local authenticated-browser broker.
7. **Unpinned engine on the viable install path** — npm path floats upstream 0.x; Docker path pins the stale 135.0.1-beta.24 build.
8. **Scrape-farm lifecycle defaults** — 10-minute session expiry, 5-minute tab reaping, silent oldest-tab recycling at limits; hostile to resident research workspaces even when tunable.

## Sources

- Repo at audited tag: https://github.com/jo-inc/camofox-browser/blob/v1.14.0/ (key files: `server.js`, `package.json`, `lib/config.js`, `lib/auth.js`, `lib/persistence.js`, `lib/snapshot.js`, `lib/plugins.js`, `lib/process-ownership.js`, `lib/reporter.js`, `plugins/persistence/index.js`, `plugins/vnc/index.js`, `mcp/lib/tool-contracts.mjs`, `workers/crash-reporter/index.ts`, `scripts/postinstall.js`, `Dockerfile`, `.github/workflows/mirror-camoufox.yml`, `README.md`)
- Releases: https://github.com/jo-inc/camofox-browser/releases (v1.14.0 code, 2026-08-19; camoufox-backup tags are binary mirrors)
- Integration package: https://www.npmjs.com/package/camoufox-js (0.11.5, 2026-07-27; engine fetch logic in its `dist/pkgman.js`/`dist/__version__.js`)
- Engine upstream: https://github.com/daijro/camoufox
- Prior context: `../decisions.md`, `cli-ecosystem.md`, `trial.md`
