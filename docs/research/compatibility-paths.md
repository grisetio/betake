# Compatibility paths: keeping an agent-browser-style CLI on Camoufox

Companion to `decisions.md`. Scope: can we keep the model-facing CLI surface while replacing the detectable Chrome/CDP stack with Camoufox? No installs or launches were performed; everything below is verified against source code and official docs.

## Verdict up front

**agent-browser plus a Camoufox binary is a dead end.** agent-browser drives local browsers over CDP only. Camoufox is a Firefox fork with no CDP server; Playwright controls it over a patched Juggler protocol. Pointing `--executable-path` at the Camoufox binary launches a browser that ignores Chromium's CDP flags and then fails the DevTools handshake. There is no flag, engine, or plugin in agent-browser that adds a Playwright-Firefox transport.

**The broader goal is credible.** A CLI that looks and costs like agent-browser, running on Camoufox, exists today as `camoufox-cli` and gets close to 1:1 on the decisions.md requirements. The realistic choice is "adopt an existing Camoufox CLI" or "wrap camoufox-js compatibly", not "plug Camoufox into agent-browser".

## What agent-browser actually supports (verified, v0.34.0)

From `docs/src/app/engines/`, the README, and the local binary:

- Engines: `chrome` (default) and `lightpanda`, both spawned and driven via CDP. Safari/iOS via WebDriver. README states plainly: "Supported browsers: Chromium/Chrome (via CDP) and Safari (via WebDriver for iOS)."
- `--executable-path` / `AGENT_BROWSER_EXECUTABLE_PATH`: "Point to any Chromium-based browser." It is a binary swap inside the CDP engine, not a protocol switch.
- Chrome-specific features (`--extension`, `--profile` which maps to `--user-data-dir`, `--state`, `--headed`, `--args`) are all documented as Chromium-only.
- Stealth in agent-browser is not a browser property. It is (a) a `launch.mutate` plugin (`agent-browser-plugin-stealth`) that appends Chrome args and init scripts before launch, and (b) cloud providers' own stealth flags (`BROWSERLESS_STEALTH`, `KERNEL_STEALTH`). Init-script injection is JS-level spoofing, which is exactly the technique Camoufox exists to make unnecessary.
- No Firefox, Juggler, or Playwright-Firefox anywhere in the codebase (searched: only incidental matches in profiling docs and changelog).

Conclusion: the "compatibility wrapper" idea from decisions.md cannot be a thin shim over agent-browser. The engine change forces a different transport, therefore a different daemon.

## Why Camoufox cannot come through the CDP door

- Camoufox is built from Firefox source plus fingerprint patches plus a patched Juggler module. Official README: "While Playwright uses CDP to control Chromium, it uses Juggler for Firefox... Camoufox patches Juggler to give it its own isolated copy of the page."
- Juggler inputs go through Firefox's original user input handlers; Playwright's page agent JS is sandboxed out of the page scope. That sandboxing is the anti-detection feature. A CDP bridge would reintroduce the page-visible automation surface Camoufox removes.
- Practical consequence: any Camoufox integration must speak Playwright (Python or JS), either in-process or to a `camoufox server` websocket (Playwright protocol, not CDP).

## Paths that preserve a CLI

### A. Adopt `camoufox-cli` (Bin-Huang/camoufox-cli, 340 stars, active Aug 2026)

Architecture: `CLI → Unix socket → Python daemon → Playwright → Camoufox`. Daemon auto-starts on first command, auto-stops after 30 min idle.

- CLI + skills for agents (explicitly built for OpenClaw/Claude Code/Cursor-style agents), no MCP required.
- Accessibility-tree snapshots with `@ref` targeting (`snapshot -i` for interactive only, `-s` scoping). Same compact-snapshot model as agent-browser.
- Named tabs: `--tab <name>` gives concurrent agents their own page, refs, and history under one browser process, one fingerprint, shared cookies. Commands from different tabs may queue behind a slow one.
- Sessions: `--session <name>` is a separate browser process with its own fingerprint and cookies; combine with per-session proxy for multi-account isolation.
- Persistent identity: `--persistent [path]` freezes fingerprint, OS, canvas/font seeds on first launch and persists cookies; locale and proxy-derived geo are stored and refreshed. Reset by deleting the directory.
- `--headed` flag, cookie import/export, `--proxy`, `--locale`, config file with per-session blocks.
- npm (`npm i -g camoufox-cli`) or pipx; browser downloaded from GitHub releases. macOS supported.

Gaps vs decisions.md: tab ownership is by naming convention, not enforced; no takeover epoch or `browser_state_changed` concept (we build that on top, same work we'd do for agent-browser); no crash-recovery story beyond daemon restart; refs can go stale after human interaction, same as agent-browser.

### B. Wrap `camoufox-js` behind an agent-browser-shaped CLI (apify/camoufox-js, 265 stars, active Aug 2026)

- JS port of the Python wrapper; does not call Python. `npx camoufox-js fetch` downloads the browser; `launchOptions()` feeds `firefox.launch()` from `playwright-core`.
- We would own: daemon, session/tab registry, snapshot-with-refs generation, cookie persistence, headed takeover, epoch logic. Playwright's own `page.accessibility.snapshot()` and locator-based ariaSnapshot give the raw material for refs.
- Cost: the most engineering of the three paths, but full control of the command surface, output shape, and enforcement boundaries. Risk: camoufox-js is labeled "Experimental Camoufox JS port"; the Python lib is the reference implementation.

### C. Run the `camofox-browser` server (redf0x1/camofox-browser, 381 stars, Preview)

- TypeScript REST API + CLI mode (50+ commands) wrapping Camoufox; MCP companion exists (`camofox-mcp`, 107 stars).
- Multi-session by `userId` (defaults: 50 sessions, 10 tabs/session), persistent Firefox profile per user (cookies, localStorage, IndexedDB), cookie import, snapshot pagination, element refs (`eN`), geo presets, per-session proxy.
- Heaviest runtime (Express server + profiles registry + sidecar state files). Preview status: no frozen API, fail-closed state migration. Reasonable if we want a shared local service rather than a per-process daemon; overkill for a single-workstation setup.

### D. MCP variants (for completeness; decisions.md already prefers CLI)

- Playwright MCP supports `--browser firefox --executable-path <camoufox>` and `--user-data-dir`, so it can technically drive Camoufox. But it is MCP: large tool schemas, more tokens per turn, and its own profile-locking caveats (one browser instance per user-data-dir; parallel clients need `--isolated` or distinct dirs).
- Dedicated Camoufox MCP servers (`camofox-mcp`, `camoufox-reverse-mcp`) exist but put browser control in model tools, which decisions.md rejects in favor of a compact CLI + skill.

## Cloud stealth providers (comparison only)

agent-browser already integrates Browserless, Kernel, Browserbase, AgentCore, Browser Use. Cloud stealth (Browserless `BROWSERLESS_STEALTH`, Kernel `KERNEL_STEALTH`) buys managed fingerprints, proxy pools, and captcha handling at per-session cost, with authenticated content leaving the machine. decisions.md requires local headed takeover, persistent local profiles, and manual login on the same instance the agent uses; cloud sessions can't share the user's local profile mid-session and add latency plus egress of authenticated pages to a third party. Useful as a benchmark for detection rates, not as the architecture. Local Camoufox keeps data local and costs nothing per session.

## Threat model: what actually gets you detected

Signals, in rough order of leverage:

1. **Automation-surface leaks.** `navigator.webdriver`, injected bindings (`__playwright__binding__`), main-world init scripts, `Runtime.enable`-style CDP artifacts. Vanilla Chrome + CDP leaks these; agent-browser's stealth plugin can only patch from outside. Camoufox sandboxes the entire Playwright agent out of page scope at the C++/Juggler level. This is the single biggest reason to switch engines.
2. **Fingerprint inconsistency.** A Windows UA with an Apple GPU, a mobile UA with a desktop screen, UA vs `Accept-Language` mismatch. Anti-bots specifically hunt one unique inconsistency and then block on it. Camoufox generates internally consistent fingerprints from BrowserForge's real-world market-share distribution, but the official README carries a 2026 warning: after a maintenance gap, "newly discovered fingerprint inconsistencies" have degraded performance; the project is under active development again. Expect an arms race, not immunity.
3. **Engine identity.** Camoufox is SpiderMonkey. It cannot spoof Chromium fingerprints, and WAFs (e.g. Cloudflare interstitial) test for SpiderMonkey behavior. If a destination requires looking like Chrome, Camoufox is the wrong tool, full stop.
4. **Behavioral analysis.** Mouse paths, click cadence, scroll timing. Camoufox ships humanized cursor movement (C++ rewrite of HumanCursor); the README itself says it "may still be detected with sophisticated enough analysis".
5. **Network identity.** IP reputation, TLS/JA3, ASN. No browser fixes a datacenter IP. Camoufox's geoip module aligns timezone/locale/geolocation to the proxy IP; the proxy is our problem.
6. **Headless tells.** Pointer-type and rendering differences in headless. Camoufox patches headless to match headed, with a virtual-display fallback.

Per decisions.md: we test named target classes and report observed blocks. No universal bypass claims, especially given the project's own 2026 status warning.

## Focus-area comparison (CLI paths vs current agent-browser)

| Area | agent-browser (Chrome/CDP) | camoufox-cli (A) | camoufox-js wrap (B) | camofox-browser (C) |
|---|---|---|---|---|
| Token cost | Compact a11y snapshots, refs | Same model: `snapshot -i` with `@ref`s | Ours to build; Playwright ariaSnapshot as base | Same model + offset pagination for huge pages |
| Command latency | Resident daemon, warm commands | Resident daemon (30 min idle), Unix socket | Ours; daemon pattern is proven by A | HTTP to local server; one more hop |
| Startup | Chrome launch | Debloated Firefox, ~200 MB RAM claim | Same binary via camoufox-js | Same binary, server-resident |
| Persistent auth | `--profile` (Chrome user-data-dir) | `--persistent`: frozen fingerprint + cookies per path | `persistent_context` + `user_data_dir` | Per-user Firefox profile, automatic |
| Headed takeover | `--headed` | `--headed` | Headed by default in the lib; we flag it | Headed supported |
| Multi-agent tabs | Sessions + tabs (CDP) | Named tabs (shared identity) + sessions (isolated), commands may queue per browser | Ours to design | 50 sessions × 10 tabs, per-user isolation |
| Detection surface | CDP + Chromium leaks; JS-patch stealth | C++-level, Juggler sandboxed; SpiderMonkey identity | Same engine benefits | Same engine benefits |
| Enforcement (ownership, epochs) | Built-in session model we'd adapt | Naming convention only; we add enforcement | Ours | Server-side session registry |

## Ranked experiment matrix

1. **camoufox-cli smoke test (A).** Install via npm, `camoufox-cli install`, drive 3 target-class sites headless and headed. Measure: snapshot byte size vs agent-browser, per-command latency, daemon restart behavior. Verify named tabs with two concurrent shells and one persistent profile. Cheapest test, highest expected payoff; if its snapshots and latency hold, decisions.md Q2/Q7 are largely answered.
2. **Persistent auth + manual login flow (A).** `--persistent` profile, manual login in `--headed`, then agent-only session later; confirm cookies and frozen fingerprint survive. Tests decisions.md takeover and auth requirements on real infrastructure.
3. **Detection probe (A/B).** Run the named target classes plus fingerprint probes (creepjs-style consistency checks) against Camoufox vs current Chrome setup. Record pass/block per class. This is the go/no-go on the whole engine change.
4. **Wrapper spike (B).** Only if A fails a hard requirement (e.g. enforcement, output shape): minimal TypeScript daemon over camoufox-js reproducing `open/snapshot/click/fill/tab` with refs. Timebox it; if the spike exceeds roughly the cost of adapting our workflows to A's CLI, stay on A.
5. **Server evaluation (C).** Only if we later need multi-machine or many concurrent agent identities: stand up camofox-browser locally, map our workspace/ownership model onto its session registry.
6. **MCP variant (D).** Park. Contradicts the CLI decision; revisit only if a future consumer requires MCP.

## Sources

- agent-browser: local v0.34.0 binary; `docs/src/app/engines/chrome/page.mdx`, `docs/src/app/engines/lightpanda/page.mdx`, README (engine table, plugins/stealth, provider env vars) at github.com/vercel-labs/agent-browser
- Camoufox: github.com/daijro/camoufox README (Juggler/stealth architecture, 2026 status warning, SpiderMonkey limitation) and pythonlib README; camoufox.com/python/usage/ (`persistent_context`, `headless`, `humanize`, `addons`, `geoip`, toggles)
- camoufox-js: github.com/apify/camoufox-js README (`launchOptions`, `launchServer`, `CAMOUFOX_INSTALL_DIR`)
- camoufox-cli: github.com/Bin-Huang/camoufox-cli README (tabs/sessions/persistent identity, daemon architecture, flags)
- camofox-browser: github.com/redf0x1/camofox-browser README (sessions, profiles, preview/compatibility policy)
- Playwright MCP: github.com/microsoft/playwright-mcp README (`--browser firefox`, `--executable-path`, `--user-data-dir`, profile-locking note)
