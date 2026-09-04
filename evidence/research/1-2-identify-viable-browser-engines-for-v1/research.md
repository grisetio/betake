# Identify viable browser engines for v1

Researched 2026-09-04 against live primary sources (GitHub repos, release assets, in-repo docs, Camoufox project docs). Resolves GitHub issue #2 against the map in issue #1, `docs/decisions.md`, and `docs/architecture.md`. Labels: **[V]** verified from a primary source on 2026-09-04 unless otherwise dated, **[E]** evidence from existing repo reports under `docs/research/`, **[U]** unknown, needs prototype evidence.

## The v1 target a candidate must meet

From issue #1 and `docs/decisions.md`:

- Local headed operation on Apple Silicon macOS, one user, daily use.
- One broker owns one headed persistent context; independent Playwright clients cannot attach to it ([E] `docs/research/integration.md` B2, confirmed by Camoufox `launchServer` docstring [E] `docs/research/api-direct.md`).
- Persistent authenticated state: cookies plus whatever a site binds sessions to, surviving crashes; manual login in the headed window; explicit takeover with a stale-action epoch.
- Compact accessibility snapshots with refs, and bounded rendered-text extraction.
- Reduced browser-visible automation exposure, measured per target, never claimed universal.
- MPL/MIT/Apache-class license so the broker can be built without copyleft contamination of our source; no hosted service; authenticated data stays local.

## Engines vs orchestration vs hosted services

Separating these matters because most of the ecosystem noise is in the last two categories.

- **Browser engines** (a real browser binary a broker can own): Camoufox, stock Firefox, Chromium/Chrome, Obscura.
- **Control stacks / orchestration layers** (drive an engine, add no rendering or identity of their own): Playwright and Patchright (patched Playwright driver), agent-browser, camoufox-cli, camoucli, the two `camofox-browser` REST servers, MCP servers. These sit in our broker's seat. Adopting one means hardening someone else's lifecycle and authorization code instead of writing the broker decisions.md already specifies.
- **Hosted services**: Obscura Cloud, Browserbase, Kernel, Browserless, commercial anti-detect clouds. Out of scope: authenticated pages would leave the machine, and no local headed takeover exists.

## Candidate dossiers

### 1. Obscura (h4ckf0r0day/obscura) — rejected on hard requirements

- **[V] What it is.** "A headless browser engine written in Rust" with V8 via deno_core, its own DOM implementation, its own CSS layout/paint renderer, and a Chrome DevTools Protocol WebSocket server as the control surface (README, `docs/Architecture-overview.md`). Latest release v0.2.1 (2026-08-23), repo pushed 2026-09-04, 24,872 stars, Apache-2.0, created 2026-04-13. macOS arm64 release archives exist (`obscura-aarch64-macos*.tar.gz`).
- **[V] No headed mode, so no manual login and no human takeover.** The README headline is "The open-source headless browser for AI agents." Rendering is a CPU paint path for screenshots, screencast, and PDF export; there is no OS window to hand to a human. The persistence doc's login story is "Drive a login flow once via Puppeteer or Playwright," i.e. automation-driven login. This fails two v1 requirements outright: manual login in a visible browser, and takeover that blocks agent operations while the user works in the window.
- **[V] Automation exposure by design.** Every control flow is CDP over `ws://127.0.0.1:9222` (README, `docs/Connect-Puppeteer-or-Playwright.md`: use `chromium.connectOverCDP`, "obscura does not implement" Playwright's own protocol). It does not hide its automation surface; it standardizes on it.
- **[V] Weak detection posture, self-documented.** `docs/Configure-stealth-and-proxies.md`: stealth handles "basic bot detection that checks TLS fingerprint or User-Agent" and explicitly does not handle "Cloudflare interactive challenges. Datadome and Akamai bot manager active challenges. CAPTCHAs." The built-in profile pool has "no GPU renderer among them: `canvas.getContext('webgl')` returns `null`" — a null WebGL context is itself a strong tell for any real fingerprinting script. The engine is a third identity class (V8 plus a custom DOM, neither Chromium nor Firefox), which sophisticated checks flag trivially. For anonymous scraping this is an honest trade; for a daily-use authenticated browser it is not enough.
- **[V] Persistence is shallow.** `--storage-dir` writes `cookies.json` and per-origin `localStorage` JSON (cookies include HttpOnly). No IndexedDB, service workers, permissions, or profile-level state. Sites that bind sessions to more than cookies lose them every restart.
- **[V] Accessibility support is a stub.** `crates/obscura-cdp/src/domains/accessibility.rs` implements only `Accessibility.enable` and `getFullAXTree`, synthesizing AX nodes by walking its own DOM tree. There is no platform accessibility tree and no ref mechanism; Playwright's `connectOverCDP` path would not give us the aria-snapshot workflow the CLI design is built around.
- **[V] One-broker feasibility is fine in principle** (`obscura serve` already is a server with `--storage-dir` profiles), but every requirement the broker must enforce sits on top of an engine that fails headed operation anyway.
- **Verdict: reject.** Not because of maintenance (it is very active and Apache-2.0) but because headless-only is incompatible with the v1 contract, its own docs exclude the detection class our known hard targets live in, and persistence plus AX support are too shallow to build the CLI contract on. It is also v0.2.x, five months old. Worth re-checking only if the project ever ships a headed window.

### 2. Official Camoufox (daijro/camoufox) — finalist, the incumbent

- **[V] Status re-verified today:** pushed 2026-09-04, 11,665 stars, MPL-2.0, latest release v152.0.4-beta.29. The detailed dossier in `docs/research/camoufox-engine.md` (researched 2026-09-02) remains current: active development after a maintenance gap, self-documented fingerprint inconsistencies and SpiderMonkey detection limits, Playwright-Juggler transport with the page agent sandboxed out of page scope, headed by default, `persistent_context=True` for profiles.
- **Meets the v1 target** ([E] `docs/research/camoufox-engine.md`, `docs/research/api-direct.md`): headed macOS (known flaw: window show steals focus, issue #739), persistent context for authenticated state, Juggler inputs go through Firefox's original input handlers so agent and human input are equivalent, `locator.ariaSnapshot()` available for our own ref layer, MPL-2.0 import is clean, per-context fingerprint patches landing upstream.
- **[E] Empirical support:** the isolated beta.29 trial (`docs/research/trial.md`) passed Leboncoin repeatedly and passed Google after one-way Zen cookie seeding; the known failures were handled without CUA.
- **Costs to carry into the prototype:** fingerprint persistence is the caller's job (adapt MIT-licensed `identity.py` from camoufox-cli, ~215 LOC); Playwright and browser builds must be co-pinned; macOS headed focus-steal and occlusion throttling need measurement; the maintainer's own 2026 warning says stealth regressed and blocks must be measured per target.

### 3. Stock Firefox via unpatched Playwright — finalist as the fallback and control

- **[V] Same transport as Camoufox.** Playwright drives Firefox over Juggler; Camoufox is a patched Firefox launched through the same `launch_persistent_context`. Swapping the engine inside our broker changes one launch call plus options, not the driver boundary. This is verifiable from Camoufox's own code path (`pythonlib/camoufox/sync_api.py` routes to `playwright.firefox.launch_persistent_context`) [E] `docs/research/api-direct.md`.
- **Meets every hard requirement except reduced detection:** headed, persistent profiles, real platform accessibility tree for snapshots and refs, MPL-family cleanliness (Firefox code is MPL-2.0; Playwright is Apache-2.0), extremely maintained.
- **Why it makes the shortlist anyway:** it is the honest A/B control for engine-stealth measurement. If Camoufox's patches cause a regression or a required destination blocks SpiderMonkey, the same broker falls back to stock Firefox with zero architectural change. It also isolates "Firefox + Juggler" behavior from "Camoufox patches" behavior in tests, which the map's measured-evidence rule asks for.
- **[U] Exact automation-visible surface of unpatched Playwright Firefox** (which `navigator.webdriver` value ships by default, whether `enable-automation`-class prefs leak) is unverifiable from docs alone; measure it in the same fingerprint probe run as the finalists.

### 4. Patchright (Kaliiiiiiiiii-Vinyzu/patchright) — serious alternative, rejected from the shortlist

- **[V] What it is:** a patched Playwright driver, drop-in for Playwright, Apache-2.0 (LICENSE verified), very active (pushed 2026-09-02, 4,272 stars).
- **[V] Disqualifying scope statement from the README:** "Patchright only patches CHROMIUM based browsers. Firefox and Webkit are not supported."
- **Rejection reasons:** it stays in the Chromium-plus-CDP class that decisions.md suspended the Chrome decision to escape; its patches mitigate specific leaks (Runtime.Enable-class) but cannot move the engine identity or remove the CDP transport. Chromium identity does have real advantages against SpiderMonkey-sensitive WAFs, so record it as the named fallback if prototype testing shows a required destination hard-blocks all Firefox-family engines. That is a re-entry condition, not a finalist slot, because the trial already showed the known required flows pass on Camoufox.

### 5. Other candidates screened

- **agent-browser (vercel-labs/agent-browser), v0.36.0** — [V] README still says "Supported browsers: Chromium/Chrome (via CDP) and Safari (via WebDriver for iOS)"; `--engine` is `chrome` or `lightpanda` only. [E] `docs/research/compatibility-paths.md` already established it cannot drive Camoufox and no wrapper can add a Juggler transport. Rejected as an engine path; its grammar remains the CLI template by explicit decision.
- **Chromium via CDP with leak-patching (rebrowser-patches, nodriver/undetected-chromedriver)** — rebrowser-patches is stale (last push 2025-05-09) [V]; nodriver was last pushed 2026-05-13 [V] and is a Python CDP framework with no snapshot/ref layer and no persistent-context model. All inherit the same Chromium+CDP detection class. Rejected.
- **Lightpanda** — headless CDP engine, agent-browser's second engine option [V from agent-browser README]. Same headless-only and CDP objections as Obscura. Rejected.
- **Playwright MCP / Chrome DevTools MCP** — orchestration layers, not engines; the large tool-schema model contradicts the settled CLI-plus-skill decision. Rejected.
- **txchen/camoucli** — [E] no license file, DOM-mutating pseudo-snapshots, stale Playwright pin. Rejected on the standing evidence; nothing new changes it.
- **jo-inc/camofox-browser and redf0x1/camofox-browser** — [E] REST scrape servers over Camoufox, rejected in `docs/research/api-direct.md` and `decisions.md`; both are orchestration layers on the same engine, so rejecting them does not affect the engine question.
- **Bin-Huang/camoufox-cli** — [E] per decisions.md, retained as the trial harness and MIT donor for `identity.py`/`refs.py`, not the production authority.
- **Hosted services (Obscura Cloud, Browserbase, Kernel, Browserless) and commercial anti-detect products (Multilogin, GoLogin, AdsPower, Dolphin class)** — rejected as a category: hosted services send authenticated pages to third-party infrastructure and cannot do local headed takeover; commercial anti-detect products are closed-source subscriptions with proprietary automation APIs, so they cannot be embedded as a broker-owned local engine. These are category claims, not deep audits; none were evaluated further.

## Requirements comparison

| Requirement | Camoufox + own broker | Stock Firefox + Playwright | Patchright (Chromium) | Obscura |
|---|---|---|---|---|
| Local headed macOS | Yes, focus-steal flaw known [#739] | Yes | Yes (Chromium headed) | **No, headless only** |
| Persistent authenticated state | Persistent context; fingerprint freeze is our ~200 LOC job | Persistent context, no identity spoofing to freeze | Persistent context | Cookies + localStorage JSON only |
| Manual login + human takeover | Headed window, agent/human input equivalent | Headed window | Headed window | **No window** |
| Automation exposure | Juggler agent sandboxed out of page [V docs] | Playwright-Firefox surface, [U] to measure | CDP leak patches, CDP remains | CDP is the native surface; WebGL null is a tell |
| A11y snapshots + refs | `ariaSnapshot()` + our ref layer | Same, real AX tree | Same as Playwright Chromium | Synthetic `getFullAXTree` only |
| Rendered-text extraction | Playwright `innerText`/readability, our limits | Same | Same | `--dump text/markdown`, unbounded |
| One-broker ownership | Broker over official Python package [E] | Same broker shape | Broker shape possible but CDP port is attachable | `obscura serve` is already a server, no broker needed |
| License | MPL-2.0 engine, MIT reuse with notice | MPL-2.0 + Apache-2.0 | Apache-2.0 | Apache-2.0 |
| Maintenance | Active, 2026 maintenance-gap warning self-documented | Very maintained | Active, Chromium-only | Active, v0.2.x, 5 months old |
| Version coupling | Playwright↔browser co-pin required | Loose (Playwright tracks Firefox) | Playwright pin via patchright | Own engine, own cadence |
| Integration cost | Broker ~2,500–3,500 LOC [E] | Same broker, no identity work | Broker + Chromium identity debt | Rewriting persistence/AX/takeover from scratch on a headless engine |

## Hard-case destination for finalist testing

**Google Search, anonymous fresh profile, first query.** This is the recommended reproducible hard case.

- It is a real required destination for the user, named in decisions.md ("the user's known Google CAPTCHA and Leboncoin bot-block flows"), not a lab page.
- It is reproducible on demand: [E] `docs/research/trial.md` (2026-09-01) hit the unusual-traffic CAPTCHA on the first query with an anonymous Camoufox beta.29 profile, and the profile stayed blocked; upstream issue #388 independently documents Google detecting Camoufox [E]. A fresh profile reproduces it deterministically from this IP.
- It has real consequences (a challenge page) rather than a score, and it currently fails, so finalists can be ranked on a shared failing baseline. The cookie-seeded variant from the trial (775 one-way Zen cookie rows changed Google to normal results for six paced searches) is the paired positive control on the same destination.
- Test protocol: same IP, same day, fresh profile per finalist, anonymous first then cookie-seeded, record observed results per target. Never claim universal stealth; the maintainer's own warning and the open issue stream (#388, #455, #744) say blocks are target-specific and time-sensitive.

**Distinguish synthetic fingerprint diagnostics.** CreepJS, bot.sannysoft, browserscan.net, pixelscan and similar pages report fingerprint consistency scores and leak inventories. They are debugging instruments: they localize *which* surface leaked (WebGL, voices, UA coherence), which is why `docs/research/camoufox-engine.md` used issue reports from them. They are not go/no-go evidence. They do not enforce a real block with consequences, their checks are public and static so pass results can be gamed by a project that targets them, and a clean sweep there has never predicted Google-class behavior in our own data (the trial's failures were on real enforcement, not diagnostic pages). Use them to debug a failure found on the hard case; never to claim a pass.

## Unknowns that need prototype evidence

1. macOS headed behavior: focus-steal at window show (#739), occlusion throttling pref, `mouse.wheel` (#331), humanize-plus-headed interaction.
2. Identity freeze: does the adapted frozen-fingerprint profile keep Google (cookie-seeded) and Leboncoin sessions valid across broker restarts?
3. Juggler concurrency: how much one slow page queues behind others in one persistent context (camoufox-cli documents per-daemon queueing).
4. Snapshot and ref behavior: `ariaSnapshot()` size and ref stability versus the agent-browser baseline on representative pages.
5. Popup attribution (`page.opener()`) and download events under Juggler for ownership adoption and mechanical gates.
6. Crash recovery: SIGKILL broker and browser mid-navigation; profile lock behavior, clean relaunch, no corruption.
7. Gatekeeper/quarantine handling for the unsigned portable Camoufox app on macOS.
8. The stock-Firefox control's automation-visible surface, measured with the same probes as Camoufox on the hard case.

## Finalist shortlist

1. **Camoufox driven by our own async broker over the official `camoufox` Python package**, with the MIT-adapted identity freeze and aria-ref modules. Best evidence fit: passes the trial, satisfies every v1 requirement, MPL-clean, active. Carries real risks to test: macOS headed flaws, fingerprint-freeze stability, co-pinned Playwright coupling.
2. **Stock Firefox through the same broker and driver boundary** as the fallback and measurement control. Identical architecture, no identity work, fully maintained; it exists in the shortlist so the broker contract is provably engine-swappable and so the Camoufox stealth delta is measured against something.

Patchright is the named conditional fallback if and only if prototype testing shows a required destination hard-blocks Firefox-family engines on SpiderMonkey identity grounds. Obscura is rejected outright for v1: no headed window means no manual login and no takeover, its own docs exclude the Cloudflare/Datadome/Akamai class, and its persistence and accessibility support are too shallow for the CLI contract. Re-check it only if it ships headed mode.

## Conclusion

Issue #2 asks which maintained local engines and control stacks are viable for v1 and for a justified shortlist. The viable set is small: **Camoufox and stock Firefox, both behind the same broker-owned Playwright/Juggler driver, form the finalist shortlist**, with Camoufox the presumptive primary and stock Firefox the fallback and control. Obscura, the newly evaluated candidate, is **not viable for v1** despite being active, well-starred, and Apache-2.0, because it is headless-only by design (no manual login, no takeover), advertises CDP as its control surface, self-documents that it cannot handle the challenge class of our known hard destination, and persists only cookies plus localStorage. Patchright is the credible Chromium-side runner-up but stays in the Chrome-plus-CDP class the engine change exists to escape, and agent-browser, Lightpanda, rebrowser, nodriver, the MCP servers, the REST-server orchestration projects, and all hosted or commercial offerings fail the local headed one-broker requirements for reasons already on record or re-verified above. The reproducible hard-case destination for finalist testing is Google Search with an anonymous fresh profile (paired with the cookie-seeded variant); synthetic fingerprint diagnostic pages are debugging tools only, never pass evidence. Final selection between the two finalists belongs to the prototype ticket (#4) against the rubric (#3), on the unknowns listed above.
