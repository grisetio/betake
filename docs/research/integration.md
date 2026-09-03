# Camoufox integration assessment

Assessment of a Camoufox-based browser against `../decisions.md` and the current live-web
architecture. Research only; no managed files edited, no browsers launched.

## Method and sources

- Inspected: `home/common/agents/pi/skills/live-web/` (SKILL.md, default.nix),
  `home/common/agents/pi/extensions/subagent/` (index.ts, runner.ts, agents.ts, default.nix,
  agents/worker.md), `extensions/research/browser-runtime.ts`, `extensions/research/process.ts`,
  `ordinary-profile.nix`, `default.nix`, `hosts/darwin/configuration.nix` (brews/casks),
  `tests/skills-module.test.ts`, `tests/subagent.test.ts`, `Justfile` (`pi-test`).
- Upstream, fetched 2026-08-31 via GitHub API:
  - `daijro/camoufox` (official, Python, 11.6k stars, pushed 2026-08-31): `pythonlib/camoufox/{sync_api.py,server.py,utils.py,addons.py}`, CLI help.
  - `apify/camoufox-js` (experimental JS port, 265 stars): `src/server.ts`, README.
  - `vercel-labs/agent-browser` (current CLI): README, `cli/src/connection.rs`, `cli/src/flags.rs`, `cli/src/native/browser.rs`, docs engines.
  - `Bin-Huang/camoufox-cli` v0.7.3 (~30 commits, Python daemon + CLI): README.
  - `redf0x1/camofox-browser` (REST server, preview): README.
  - Pi `docs/rpc.md` (installed pi-coding-agent 0.84.2).

## Settled upstream facts

F1. **agent-browser is Chrome/CDP-only.** README: "Supported browsers: Chromium/Chrome (via CDP)
    and Safari (via WebDriver for iOS)." `--engine` accepts only `chrome` and `lightpanda`
    (a CDP-speaking headless engine). Its tab model is CDP `targetId`-based. There is no Firefox
    or Juggler support anywhere in the CLI.
F2. **Camoufox is driven by Playwright's Firefox driver (Juggler). Playwright has no CDP for
    Firefox; `connectOverCDP` is Chromium-only.** All Camoufox control flows through
    `playwright.firefox.*`.
F3. **Official Camoufox launch surfaces** (pythonlib):
    - `Camoufox(persistent_context=True, headless=False, addons=[...], executable_path=..., ...)`
      → `playwright.firefox.launch_persistent_context(...)` returning a `BrowserContext`.
    - CLI (`python -m camoufox`): `fetch`, `path`, `server`, `set`, `list`, `version`, `sync`.
    - `camoufox server` / `launchServer()` starts a Playwright **WebSocket** server, but its
      docstring is explicit: "persistent contexts are not servable. Playwright's `launchServer`
      routes through `BrowserType.launch()`, and its `PlaywrightServer` only accepts a
      `preLaunchedBrowser` — there is no way to expose a persistent `BrowserContext` over a
      websocket endpoint." It rejects `persistent_context`/`user_data_dir` up front.
F4. `apify/camoufox-js` mirrors the Python wrapper: `launchOptions()` + `playwright-core`
    `firefox.launch(...)`, and `launchServer({port, ws_path})` → `firefox.launchServer(...)`.
    It inherits the same persistent-context-over-ws limitation from Playwright. Marked
    "Experimental Camoufox JS port".
F5. **Juggler viewport deadlock**: with window-size spoofing, Playwright's default viewport can
    deadlock Juggler (daijro/camoufox#666); Camoufox therefore defaults `no_viewport` when
    window dimensions are spoofed (`sync_api.py`, `utils.py` comments).
F6. **Fingerprint identity**: official Camoufox generates a fresh BrowserForge fingerprint per
    launch unless a fingerprint/seed set is passed. Stable identity requires persisting seeds.
    `camoufox-cli` implements this ("frozen" identity file beside the profile: fingerprint, OS,
    canvas/font seeds; cookies persist via the profile dir).
F7. **Firefox addons are supported** (`addons` param, `DefaultAddons`, `exclude_addons`); the
    engine ships extension-related patches (`patches/disable-extension-newtab.patch`).
F8. **Headed mode**: supported directly. The Xvfb `headless="virtual"` path is Linux-only
    (`virtdisplay.py`); on macOS headed launches natively.
F9. **`camoufox-cli` architecture**: CLI → Unix socket → Python daemon → Playwright → Camoufox.
    Named `--tab`s share one browser process with shared cookies ("commands from different tabs
    may queue behind a slow one"); named `--session`s are separate browser processes with
    separate profiles. `--headed`, `--persistent [path]`, cookies import/export, a11y snapshots
    with `@ref`s, per-tab refs and history, daemon idle timeout. No takeover, epoch, lease, or
    ownership metadata; no extension support documented; no macOS-specific notes.
F10. `redf0x1/camofox-browser`: REST API server, per-userId isolated contexts, per-user
     persistent profiles, "Preview" status with explicitly non-frozen API. HTTP transport and
     its own CLI/MCP; heavier than the decisions' compact-CLI requirement.

## Hard blockers

B1. **agent-browser cannot drive Camoufox** (F1). The decision "agent-browser as the model-facing
    CLI and compatibility wrapper" fails: there is no Firefox engine, and a wrapper cannot add
    one. The CLI must be replaced. Its *command shape* (snapshot/refs/tabs/wait/read, and the
    env-var contract) survives as the interface template.
B2. **A Playwright WebSocket server cannot host the shared-cookie browser** (F3, F4). Multiple
    `connect()` clients each get isolated contexts; a persistent context is not servable. Any
    design that has several CLI processes each holding an independent Playwright connection to
    one Camoufox process cannot share cookies. The only shape that satisfies decisions Q3 is a
    **single in-process broker** that owns the persistent context and multiplexes pages to
    sessions over its own protocol.
B3. **No adoption of an already-running user browser.** With no CDP, Playwright cannot attach to
    a Firefox the user started (and `connectOverCDP` is Chromium-only). The broker must launch
    Camoufox itself; manual login happens in the broker's headed window, not in a user-launched
    browser. Chrome-native profile reuse, Chrome extensions, and Chrome settings die with this.
B4. **No engine-level input interception in Juggler.** The decision "trusted manual click, key,
    scroll, or tab activation outside an agent operation starts takeover as a safety net" has no
    in-browser signal on Firefox. Options: (a) degrade to explicit takeover start via
    `/live-web` (simple, weakens the safety net), or (b) an OS-level hook on macOS (CGEventTap
    on the Camoufox window) — a separate, platform-specific component. This needs a user
    decision; it is the one decided behavior that cannot be carried over at equal strength.
B5. **Chrome `SingletonLock` as ownership proof dies.** Firefox's profile lock lives inside the
    profile dir and is not a safe authority from outside (stale-lock races). Ownership authority
    moves to the broker; the profile lock is a backstop only.

## Multi-session sharing verdict (decisions Q3)

Can several CLI sessions share one persistent browser safely? **Yes, but only through one broker
daemon process** that:

- launches Camoufox exactly once per profile (`launch_persistent_context`, headed),
- mediates every command from every session (parent, RPC workers, user) over its socket,
- enforces per-tab ownership, epochs, and the mutation lease itself.

Independent CLI processes attaching directly are unsafe on Firefox (B2). `camoufox-cli` proves
the broker pattern works (named tabs, shared cookies, per-tab refs), and also documents its
cost: commands from different tabs can queue behind a slow one. Concurrency inside one Juggler
connection needs measurement (experiment E4); the broker can shard per-workspace command queues
and serialize only what Juggler serializes.

Isolation fallback: separate Camoufox processes per session (separate profiles, separate
cookies) when a task needs identity isolation; that is `camoufox-cli --session` semantics and
can be a broker mode ("workspace profile") later.

## Decision map

### Engine-independent (carry over unchanged in intent)

| Decision | Implementation without CDP |
|---|---|
| CLI + on-demand skill, compact verbs | New `live-web` CLI (broker client) with agent-browser-shaped verbs: `open`, `read`, `snapshot -i -c -u`, `@eN` refs, `get url/title/attr`, `wait --url/--text/--load`, `find`, `tab`. camoufox-cli and camofox-browser both prove a11y snapshots with stable refs work on Camoufox. |
| Large output → temp file + `rg` | Unchanged; CLI flag parity (`--max-output`). |
| Workers get live-web via `capabilities: ["live-web"]` on the subagent task | Subagent `DispatchItem` gains `capabilities`; grant = fold live-web skill into that worker + set `LIVE_WEB_*` env (socket path + broker-issued token). No new tool. |
| Worker model `opencode-go/glm-5.3-flash` high thinking | Unchanged; dispatch resolution untouched. |
| Auth content to provider, 7-day retention, 0600 | Unchanged; reuse subagent sessions.ts mechanisms. |
| Resident Pi RPC workers | Replace one-shot `pi --mode json -p` (`runner.ts` superviseProcess) with persistent `pi --mode rpc` processes (rpc.md protocol: prompt/steer/follow_up/abort, events, extension UI sub-protocol for accept/focus/cancel dialogs). Yield = worker goes idle and focusable; parent keeps the call pending. |
| Tab workspace (1..8 tabs, opener inheritance, claim) | Broker registry: workspace = set of pages in the one persistent context; `context.on("page")` + `page.opener()` attributes popups whose opener is owned; manual tabs unowned; user claim via `/live-web`. Cap 8 enforced by broker. |
| Takeover blocks agent ops without polling/model calls | Broker mode flag; broker rejects non-observation commands while active. Window already headed (F8). |
| `browser_state_changed` + interaction epoch | Broker counter; release increments it; every action carries the caller's observed epoch, mismatch fails with `browser_state_changed`; skill teaches URL-confirm + fresh snapshot. |
| Action parking across takeover | Commands validate at prepare, park in broker queue tagged owner+epoch; on release they execute only if the epoch still matches, else return `browser_state_changed`. |
| Consequential actions, per-origin mutation lease, mechanical gates | Broker lease table: origin → holder + TTL, single holder, serialized approval; journal of approved actions (0600). Uploads/downloads/shutdown gated at broker (Playwright download events exist on Firefox; verify in E7). |
| `/live-web` user-only command (status, claim, maintenance, shutdown) | Parent-only Pi extension `registerCommand` (workers load only `workerExtensions`; do not add it there). Confirmations via `ctx.ui.confirm`. |
| Persistent authenticated state, crash recovery, user-only shutdown | Profile dir under `config.xdg.dataHome`; broker restart from persisted profile; `terminateActiveProcesses`-style reaping extended to the broker process tree (reuse `research/process.ts` ps-based ownership walk). |

### Fails under Firefox / Playwright (replaced)

| Suspended decision | Replacement |
|---|---|
| Chrome as managed browser process | Camoufox (Firefox fork) launched by the broker, `no_viewport` when window spoofed (F5). |
| Chrome `SingletonLock` as ownership proof | Broker is the sole launcher; broker lock = `O_EXCL` file in `XDG_RUNTIME_DIR` recording pid + process start time, verified with `kill(pid, 0)`; Camoufox's profile lock is a backstop that turns a second launch attempt into a clean failure, never an adoption. |
| Dynamic loopback CDP endpoint | Broker Unix domain socket (also camoufox-cli's transport). No browser protocol exposed; the browser is not directly attachable (B3), which is a property, not a loss. |
| agent-browser CLI + compat wrapper | Own narrow `live-web` CLI speaking broker protocol (B1). Options A/C below. |
| Chrome profile reuse, extensions, settings | Camoufox persistent context (cookies, storage) + Firefox addons via `addons` (F7). Chrome-specific launch/adoption/maintenance behavior replaced by broker-owned launch/reap. |

## Integration options

**A. Adopt `camoufox-cli` as-is.** Fastest path to a working CLI; `--persistent` + `--headed` +
named tabs cover auth state, takeover window, and per-session workspaces. Missing: ownership
metadata, epochs, action parking, mutation lease, capability-token gating, `/live-web` hooks,
extension support; young project (~30 commits); commands queue per daemon. Only viable if we
accept re-implementing the enforcement decisions as a wrapper around its socket — which its
protocol was not designed for.

**B. `camoufox server` (Playwright ws) + custom CLI.** Rejected on F3: no persistent context, no
shared cookies across clients (B2).

**C. Build a narrow broker (recommended).** One TypeScript daemon (`live-web-broker`) embedding
`playwright-core` + `camoufox-js` (`launchOptions()` for fingerprint/window/addons, then
`firefox.launch_persistent_context` with `no_viewport`), owning the persistent context, the
ownership registry, epochs, lease, parking, and takeover state. The `live-web` CLI is a thin
socket client, and the Pi extension registers `/live-web` and dispatches worker capability
grants. Single language with the Pi toolchain; the decisions' enforcement points all land in
one auditable process.

Trade-off to resolve in E1: `camoufox-js` is experimental. If its fingerprint generation lags
the Python official package, run the broker as a small Python process (official `camoufox`
package, `Camoufox(persistent_context=True, ...)`) with the same socket protocol, keeping the
TS CLI. The protocol boundary makes this swap cheap; decide after E1/E6, not before.

### Recommended architecture (option C)

```
parent Pi TUI ─┬─ /live-web extension (user commands) ─┐
worker RPC proc (capabilities=["live-web"]) ── live-web CLI ─┤
                                                            ▼
                                              live-web-broker (Unix socket, mode 0600)
                                              - launch/own Camoufox (persistent ctx, headed)
                                              - ownership registry, epochs, lease, parking
                                              - takeover state; journal 0600
                                                     │ Playwright/Juggler
                                                     ▼
                                              Camoufox (Firefox, addons, frozen identity)
```

Ownership is the broker, not the browser. The CLI is stateless per command; refs are broker-side
per workspace. Every enforcement decision in decisions.md maps to one broker table or flag.

## Migration map (current file → change)

| Current file | Change |
|---|---|
| `home/common/agents/pi/skills/live-web/SKILL.md` | Swap `agent-browser …` verbs for `live-web …` (or the adopted CLI). Keep core loop, discovery order, required-sources, sync/recovery, takeover, completion sections; add epoch re-confirm wording. |
| `home/common/agents/pi/skills/live-web/default.nix` | Replace `AGENT_BROWSER_*` env with `LIVE_WEB_SOCKET`, `LIVE_WEB_TOKEN` (file-backed), headed flag; drop Chrome paths. |
| `home/common/agents/pi/ordinary-profile.nix` | `liveWeb` stays parent-only in `foldedSkills`; `workerFoldedSkills` unchanged — worker access rides on `capabilities`, implemented at grant time. |
| `extensions/subagent/index.ts` | Add `capabilities` to `DispatchItem` schema; pass to runner; accept/focus/cancel UI for yielded RPC workers; `/live-web` stays out of worker tool lists. |
| `extensions/subagent/runner.ts` | One-shot `--mode json -p` → persistent `--mode rpc`; add yield/handoff events; add capability → env injection (`LIVE_WEB_*`) for live-web workers only. |
| `extensions/subagent/default.nix` | `workerLauncher` scrub list: `AGENT_BROWSER_*` → `LIVE_WEB_*`; expose broker socket path/token to granted workers. |
| `extensions/subagent/agents/worker.md` | Unchanged (capability mechanics live in skill + env, not prompt). |
| `extensions/research/browser-runtime.ts`, `process.ts` | Leave the playwright-cli research path alone in v1; reuse `reapOwnedBrowser` process-walk patterns for broker/camoufox reaping. Convergence is a later decision. |
| `home/common/agents/pi/default.nix` | Register the new parent-only extension (`/live-web` + broker supervision) in `extensions`; keep it out of `workerExtensions`. |
| New: broker package + CLI | TS daemon + CLI under `home/common/agents/pi/` (e.g. `extensions/live-web/broker/`), built via `pkgs.buildNpmPackage`-style derivation or `home.packages`; `UPSTREAM.md` for any vendored camoufox-js. |
| `hosts/darwin/configuration.nix` | Brews/casks: add Camoufox fetch mechanism (camoufox-cli `install` or official fetch) and the broker; remove `agent-browser` when the cutover lands (Darwin policy: brews first). |
| `tests/skills-module.test.ts` | Rewrite the `skills/live-web` assertions (lines ~196–224 pin Chrome env and agent-browser strings). |
| `tests/subagent.test.ts` | Line 1278 profile assertion survives; add capability-grant and RPC-worker tests; new broker unit tests (ownership, epoch, lease, parking) as pure-logic tests under `run.sh`. |

## Experiments needed before implementation

E1. **Runtime choice**: `camoufox-js` vs official Python on macOS arm64. Fetch, headed
    `launch_persistent_context`, launch/goto/snapshot latency vs agent-browser today.
E2. **Profile lock**: concurrent second launch on the same userDataDir fails cleanly; stale lock
    after SIGKILL recovers or is safely cleared by the broker.
E3. **Snapshots**: size and ref stability of `locator.ariaSnapshot()` (or camoufox-cli's
    snapshot) on 5 representative pages vs `agent-browser snapshot -i -c -u`.
E4. **Juggler concurrency**: parallel page operations in one context — what serializes; whether
    one slow page blocks others (camoufox-cli's documented queueing).
E5. **Popup attribution**: `page.opener()` non-null and reliable for `window.open` popups and
    target=_blank under Juggler.
E6. **Identity persistence**: freeze fingerprint seeds across restarts; confirm the same device
    identity site-side (reuse `camoufox-cli --persistent` file format if wrapping it).
E7. **Downloads/uploads and dialogs**: Playwright Firefox download events in headed mode;
    beforeunload behavior; gating feasibility.
E8. **Detection**: bot.sannysoft, CreepJS, one Cloudflare-protected destination, plus real
    required destinations; compare headed Chrome/agent-browser baseline. Record blocks per
    target class; no universal claims.
E9. **Extensions**: load uBlock Origin via `addons`; verify rendering and per-site exception flow
    the skill's cookie-blocking section assumes.
E10. **camoufox-cli fallback**: exercise `--persistent --headed` + named tabs; measure takeover
     ergonomics and command queueing to keep option A honest.
E11. **RPC worker prototype**: persistent `pi --mode rpc` worker with yield/focus/accept over the
     extension UI sub-protocol; confirm idle behavior and parent-context discipline.
E12. **Crash recovery**: SIGKILL broker and Camoufox mid-navigation; restart from the persisted
     profile; verify no corruption and clean ownership reclaim.

## Open items for the user

1. **Takeover safety net (B4)**: accept explicit takeover start via `/live-web` (simple), or fund
   the macOS CGEventTap component for click/scroll/key detection? The decided behavior as
   written cannot be met by the engine alone.
2. **Broker runtime**: TS (camoufox-js, experimental) vs Python (official package) — resolve with
   E1/E6 results; the protocol makes it swappable.
3. **agent-browser disposal timing**: keep the Chrome path as fallback during migration or cut
   over in one atomic change?
