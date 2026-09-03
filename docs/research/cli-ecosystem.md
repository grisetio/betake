# Camoufox agent CLI ecosystem review

Reviewed 2026-09-01 from repositories, npm/PyPI registries, and source code only. Nothing installed or launched. Feeds decisions.md research question 1-2; candidates for hands-on evaluation are listed at the end.

## Engine baseline: daijro/camoufox

All candidates wrap the same engine. https://github.com/daijro/camoufox - anti-detect Firefox fork, C++-level fingerprint spoofing, MPL-2.0, 11,577 stars, pushed 2026-08-31, actively maintained. Official distribution is a Python package (`camoufox` on PyPI, 0.5.5) plus prebuilt browser bundles from GitHub releases; macOS arm64/x86_64 builds exist. It ships no agent-facing CLI; every CLI below is third-party. Engine health is not the differentiator.

## Name collision resolution

The ecosystem has two colliding "camofox-browser" projects and two colliding "camoufox-browser" names. No fork relationships found between any pair (no fork flags, no cross-references in issues or code, disjoint contributor sets, disjoint npm maintainers).

| Name | Actual owner | Notes |
| --- | --- | --- |
| GitHub `camofox-browser` (9,002 stars) | jo-inc (org, "a personal agent", askjo.ai) | publishes npm `@askjo/camofox-browser`; its README badge wrongly links to unscoped `camofox-browser` = redf0x1's package |
| npm `camofox-browser` | redf0x1/camofox-browser (381 stars) | independent REST server; registered 2026-02-15, five days after jo-inc's first scoped npm publish 2026-02-10 |
| npm `camoufox-browser` | msly/camoufox-browser (0 stars) | abandoned after one release; unrelated to PyPI `camoufox-browser` |
| PyPI `camoufox-browser` | rlgrpe/camoufox-browser-cli (8 stars) | dead single release |
| npm+PyPI `camoufox-cli` | Bin-Huang/camoufox-cli (340 stars) | one repo, dual Python + TypeScript implementation, same 0.7.3 version on both registries |
| npm `camou` (repo named `camoucli`) | txchen/camoucli (10 stars) | package and repo names differ |

History check on jo-inc: repo created 2026-01-26, oldest commit 2026-02-10 "Initial release: camofox-browser v1.0.12", ~9,800 commits since, PR numbers in the 9000s, top contributor skyfallsin (410 commits). This is a private agent-first codebase published publicly, not a rename of an older repo. High velocity is real but means most commits are machine-generated; "chore: resolve MCP audit findings" (2026-08-19) is the only visible external-audit signal.

## Candidate dossiers

### 1. Bin-Huang/camoufox-cli - npm+PyPI `camoufox-cli` 0.7.3

- Provenance: https://github.com/Bin-Huang/camoufox-cli - single maintainer (Bin-Huang), created 2026-03-02, 340 stars, 42 forks. Author also maintains ~16 ad-platform CLIs with the same CLI+skills pattern and a residential-proxy sponsor.
- License: MIT (repo LICENSE, npm, PyPI).
- Activity: last push 2026-08-18; npm publishes 2026-03 through 2026-07-20; 19 npm versions; merged PRs from others (#13-#19).
- Language: TypeScript daemon+CLI (js/src) and Python daemon+CLI (src/camoufox_cli), both maintained; vitest suites for both.
- macOS: explicit darwin path handling (`Camoufox.app/Contents/MacOS/camoufox`), headed flag works; browser binaries come from official Camoufox releases.
- Install footprint: npm/pipx install is small (package.json deps: camoufox-js, playwright-core, pdf-lib); `camoufox-cli install` downloads the Camoufox browser separately (~150-300MB); postinstall only prints a reminder, no auto-download.
- Daemon/profile: long-running per-session daemon over a Unix socket, auto-start on first command, auto-exit after idle timeout (default 1800s, configurable). `--persistent [path]` freezes fingerprint/OS/canvas-font seeds in `camoufox-cli.json` and persists cookies; each profile path is a distinct identity; `rm -rf` of the profile resets it. Config file with per-session defaults, read at daemon first launch.
- Headed takeover: `--headed` (also in config). Headless by default. No live handoff between agent and human mid-session beyond headed relaunch; browser window is ordinary Firefox so a human can take over the visible window directly.
- Accessibility snapshots/refs: `snapshot [-i] [-s selector]` emits agent-browser-style aria lines (`- link "More information..." [ref=e3]`). Refs map to aria role+name+nth and are rebuilt per snapshot (refs.ts); resolved via Playwright role locators. Refs are not stable across navigation; re-snapshot required, same as agent-browser.
- Tab/session model: `--tab <name>` gives named tabs sharing one browser process (one fingerprint, shared cookies) with per-tab refs/history; `--session <name>` gives independent browser processes with independent fingerprints/cookies. `tabs` lists owners, `switch <n>`, reference-counted `close` (browser exits when last tab closes), `close --all`. This maps directly onto the workspace design in decisions.md: tab = agent-owned tab, session = isolated identity workspace.
- Command coverage: navigation, snapshot, click/fill/type/select/check/hover/press, text/eval/screenshot (file or JSON), scroll/wait (ms, element, URL pattern), tabs, sessions, cookies (import/export JSON), proxy, locale, GeoIP spoofing, `--json` output mode. No network route/HAR, no storage-state save/load, no diff/vitals.
- Output compactness: compact text by default, `-i` interactive-only snapshots, `--json` for machine mode. No built-in output-to-file pagination, but snapshots are small and shell redirection works.
- agent-browser compatibility: deliberate subset with identical syntax (`snapshot -i`, `click @e1`, refs `@eN`); sessions/tabs use `--session`/`--tab` flags rather than agent-browser's `t1` tab ids and labels. Skills shipped for Claude Code/Cursor/Codex/OpenClaw.
- Security concerns: (1) installer falls back to scraping github.com release pages when the GitHub API rate-limits, weakening integrity guarantees on the browser download; (2) residential-proxy vendor sponsorship, promotional but disclosed; (3) `eval` and cookie import/export are raw capabilities with no lease or gating - runtime enforcement must live in our layer (decisions.md already assumes this).

### 2. txchen/camoucli - npm `camou` 0.13.1

- Provenance: https://github.com/txchen/camoucli - single maintainer, created 2026-03-15, 10 stars. Explicitly built with an extensive agent-development workflow in-repo (.agents/skills).
- License: **none.** No LICENSE file (GitHub licenseInfo null, 404 on contents/LICENSE), npm license field null. Hard blocker for adoption.
- Activity: last push 2026-07-09; npm 0.13.1, 20 versions, 2026-03-15 to 2026-07-09. Quiet for ~8 weeks at review time.
- Language: TypeScript (commander, zod, playwright-core 1.51.1), vitest suites.
- macOS: macOS CI in workflows, browser cache under `~/Library/Caches/camoufox/`; explicit `camou doctor` for launch and Linux shared-library diagnostics.
- Install footprint: small npm package; browser download is explicit (`camou install`) and version-managed (`camou use <version>`, launch probe after install). No postinstall download.
- Daemon/profile: `camou-daemon` background process, named sessions, named tabs, persistent profiles under `profiles/<session>/`, portable storage-state files (`state save/load`), per-session request ring buffer and HAR artifacts.
- Headed/headless: launch flags adapted per its parity matrix; no dedicated takeover flow.
- Accessibility snapshots/refs: `snapshot [-i]` with per-tab `@eN` refs; refs clear on navigation or next snapshot (documented explicitly).
- Tab/session model: named sessions + named tabs with targets by name/id/index; `tab new/list/close`, `window new` (Firefox: tracked page, not a separate OS window). Matches the workspace model well.
- Command coverage: the broadest documented agent-browser parity of any candidate (docs/agent-browser-command-parity.md): batch, eval, keyboard/mouse/scroll, upload/drag/download, get/is/find, session/tab lifecycle, launch flags, set viewport/geolocation/offline/headers/credentials/media, frame/dialog/read, cookies/storage/state, network route/unroute/requests/HAR, console/errors/highlight/clipboard, trace start/stop, diff, vitals, pushstate/init scripts. Unsupported families (connect/CDP, profiler, pdf, auth vault, MCP) return structured errors instead of pretending.
- Output compactness: human output avoids cookie values; JSON mode; artifacts resolve under session directories.
- agent-browser compatibility: best-in-class, with an explicit status matrix (supported/adapted/deferred/unsupported) and smoke-test guidance.
- Security concerns: no license (legal blocker); thin external review (10 stars); otherwise no auto-download scripts and careful parity hygiene.

### 3. jo-inc/camofox-browser - npm `@askjo/camofox-browser` 1.14.0

- Provenance: https://github.com/jo-inc/camofox-browser - org behind askjo.ai; created 2026-01-26, 9,002 stars, MIT, JavaScript (Express REST server + OpenClaw plugin).
- Activity: extremely high; npm publishes 2026-02-10 through 2026-08-19 (40 versions); last push 2026-08-25.
- Language: JavaScript, Node 24 support, Docker/ARM64, Fly/Railway configs, Makefile+PowerShell build scripts.
- macOS: supported as a local Node server (~300MB first-run browser download); `CAMOFOX_INTERACTIVE=desktop` for a visible window on a local graphical desktop (added v1.14.0, 2026-08-19).
- Install footprint: heavy - npm install triggers postinstall that deliberately unsets `PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD` and fetches Camoufox (~300MB); escape hatch `CAMOUFOX_EXECUTABLE` (useful for Nix) or `npm install --omit=optional`.
- Daemon/profile: always-on REST server on :9377 with lazy browser launch + idle shutdown (~40MB idle claimed); per-user persistence of cookies+localStorage (+optional IndexedDB) to `~/.camofox/profiles/<hashed-userId>/storage_state.json`.
- Headed takeover: VNC interactive login via noVNC (export storage state for agent reuse) and the new opt-in desktop mode. Takeover exists but is designed around a remote server, not a local Mac with the user at the same keyboard.
- Accessibility snapshots/refs: a11y snapshots claimed ~90% smaller than raw HTML, stable `eN` refs, snapshot truncation with offset pagination, snapshot screenshots, structured extract with `x-ref` mapping.
- Tab/session model: Browser instance > User session (BrowserContext, isolated cookies) > Tab group (sessionKey) > Tab. Good multi-session design; matches our workspace needs structurally.
- Command coverage: REST endpoints + OpenClaw plugin tools (create_tab, snapshot, click, type, navigate, scroll, screenshot, close_tab, list_tabs, import_cookies). No CLI surface, no agent-browser syntax; driving it from Pi requires either curl wrappers or a new shim - the opposite of the "compact CLI" decision in decisions.md.
- Output compactness: JSON REST responses, good pagination, but HTTP layer adds context overhead versus a CLI emitting plain text.
- agent-browser compatibility: none.
- Security concerns: default-on anonymized crash/hang telemetry via GitHub issues (opt-out `CAMOFOX_CRASH_REPORT_ENABLED=false`); postinstall overrides a common safety env var; cookie import gated behind `CAMOFOX_API_KEY` bearer auth with sanitization and path-traversal blocking (good); enormous agent-generated commit velocity makes line-by-line review impractical; audit evidence is thin (one MCP-audit commit).

### 4. redf0x1/camofox-browser - npm `camofox-browser` 2.4.7

- Provenance: https://github.com/redf0x1/camofox-browser - created 2026-02-15, 381 stars, MIT, TypeScript/Express. Independent of jo-inc (verified: no fork relation, no cross-references, disjoint contributors and npm maintainers). Holds the unscoped npm name that jo-inc's README badge mistakenly points at.
- Activity: active; 35 npm versions through 2026-08-13; explicit Preview-status contract with compatibility policy and versioned local state (fail-closed integrity).
- Language: TypeScript strict.
- macOS: supported as local server; **headed/VNC is Linux-only** (Xvfb+noVNC); Windows is headless-only by contract. On macOS, `toggle-display` headed mode has no verified support statement - the takeover requirement is effectively unmet locally.
- Install footprint: npm package + browser download; Docker-oriented.
- Daemon/profile: REST server, per-user Firefox profiles with full storage persistence, max 50 sessions / 10 tabs per session, health probe with recovery, auth vault (AES-256-GCM) for credentials.
- Headed takeover: `toggle-display` headless/headed/virtual + noVNC viewer; Linux-only.
- Accessibility snapshots/refs: a11y snapshots with stable `eN` refs, snapshot pagination, structured extract.
- Tab/session model: per-userId contexts with named sessions; tab groups not as explicit as jo-inc's.
- Command coverage: 50+ CLI commands, 14 search macros, REST API, MCP companion, OpenClaw endpoints, pipeline scripts. CLI is its own syntax, not agent-browser's.
- Output compactness: JSON-heavy REST; snapshot pagination helps.
- agent-browser compatibility: none.
- Security concerns: bearer auth for cookie import only required when `CAMOFOX_API_KEY` is set (default-off auth on an open port is risky); versioned state formats may require manual reset on upgrades (documented); single maintainer.

### 5. msly/camoufox-browser - npm `camoufox-browser` 0.1.0

- Provenance: https://github.com/msly/camoufox-browser - created 2026-03-14, 0 stars, npm claims MIT but repo has no license file.
- Activity: **abandoned** - one npm release 2026-03-15, last push 2026-03-15, zero issues/PRs engagement.
- Language: TypeScript daemon + Rust native CLI component (Cargo), agent-browser-core-subset design with `AGENT_BROWSER_*` env aliases, `--session`, `--profile`, `--headed`, `--state`.
- On paper this is the closest syntax match to vercel-labs/agent-browser (41632 stars, the reference CLI). In practice it is a one-shot drop with no maintenance, no community, and a native build step (`build:native`, postinstall copy) in the package. Reject.

### 6. rlgrpe/camoufox-browser-cli - PyPI `camoufox-browser` 0.1.1

- Provenance: https://github.com/rlgrpe/camoufox-browser-cli - created and last pushed 2026-04-10, 8 stars, MIT, Python, "CLI-first browser automation powered by Camoufox, with optional MCP support".
- Activity: **dead** - single PyPI release 2026-04-10, no commits since. Reject.

### Other candidates found and screened out

- Youhai020616/stealth-cli (43 stars, JS): browse/screenshot/extract/crawl CLI; less documented surface than the leaders, not evaluated further.
- ehmo/gomoufox (22 stars, Go): Go library/CLI/MCP; wrong runtime for our Pi/bash skill model.
- rlgrpe and msly covered above; `SupperTomato/camoucli`, `chengemnoip/camoufox-cli`, `Jasonzhangf/camo` are zero-star stubs.
- ulpi-io/browse, TechQaiser/persona-studio: multi-engine platforms with dashboards; far heavier than needed.
- vercel-labs/agent-browser itself (41,632 stars, Rust) is the syntax reference but is Chromium/CDP-based, not Camoufox; it is the compatibility target, not a candidate.

## Ranked comparison

Ranked against decisions.md requirements: compact CLI, a11y snapshots with refs, persistent authenticated state, headed human takeover, agent-owned tab workspaces with shared cookies, runtime-enforced lifecycle (browser details kept out of model context), macOS host.

| Rank | Candidate | Model | License | Active | macOS | Persistent identity | Headed | a11y refs | Tabs/sessions | agent-browser syntax | Key blocker |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | Bin-Huang/camoufox-cli | CLI + daemon, skills | MIT | Yes | Yes | `--persistent` frozen identity | `--headed` | Yes, `@eN` | Named tabs + sessions | Yes, deliberate | Release-scraping install fallback; young project |
| 2 | txchen/camoucli (`camou`) | CLI + daemon, parity doc | **none** | Slow since Jul | Yes | profiles + storage state | launch flags | Yes, `@eN` | Named sessions + tabs | Best documented parity | No license |
| 3 | jo-inc/camofox-browser (`@askjo/camofox-browser`) | REST server + plugin | MIT | Very active | Yes | per-user storage state | VNC / new desktop mode | Yes, `eN` + pagination | Sessions > tab groups > tabs | No | No CLI; needs shim; telemetry on by default |
| 4 | redf0x1/camofox-browser (`camofox-browser`) | REST server + own CLI | MIT | Active | Headed Linux-only | per-user profiles | Linux-only | Yes, `eN` | per-user contexts | No | No macOS headed; own syntax; default-off auth |
| 5 | msly/camoufox-browser | CLI + daemon + Rust | npm MIT, repo none | Abandoned Mar 2026 | Yes | `--profile` | `--headed` | Yes | `--session` | Core drop-in | Abandoned |
| 6 | rlgrpe/camoufox-browser-cli | Python CLI | MIT | Dead Apr 2026 | Yes | - | - | - | - | - | Dead |

## Rejections

- **txchen/camoucli**: rejected as-is on license absence; also 10 stars and ~8 weeks quiet means thin external validation. If Bin-Huang stalls, this is the best codebase to approach for relicensing or to vendor under a compatible review.
- **jo-inc/camofox-browser**: rejected for model mismatch - REST server with plugin tools, where decisions.md chose CLI + on-demand skill and keeping broker/process details out of model context. Adding an HTTP hop and a CLI shim would recreate the abstraction layer we decided against. Telemetry default-on and 300MB auto-download at npm install add supply-chain surface. Watch it: it has the most resources and added a desktop headed mode in v1.14.0.
- **redf0x1/camofox-browser**: rejected on macOS headed takeover (Linux-only VNC), non-agent-browser CLI syntax, and name-collision confusion with jo-inc that pollutes docs and search.
- **msly/camoufox-browser** and **rlgrpe/camoufox-browser-cli**: rejected as abandoned single-release projects.
- **Official daijro/camoufox**: not a CLI; it is the engine underneath whichever candidate we adopt. Nix packaging note: the browser bundle can be supplied via `CAMOUFOX_EXECUTABLE`-style overrides (jo-inc documents the NixOS case), so a Nix-declared Camoufox build is viable regardless of CLI choice.

## Recommendation

Hands-on evaluation: **Bin-Huang/camoufox-cli 0.7.3** (npm or pipx install path to be chosen during evaluation; on this Nix-managed host the npm path plus a declared Camoufox browser, or `CAMOUFOX_EXECUTABLE`, avoids the release-scraping fallback).

Why it wins: it is the only candidate that already is what decisions.md describes - compact model-facing CLI, daemon with idle shutdown, per-tab and per-session isolation that maps onto tab workspaces, frozen persistent identity for authenticated sites, `--headed` for manual takeover, agent-browser-style snapshots and `@eN` refs, shipped agent skill, MIT, tests, and active maintenance.

Evaluation plan (research questions 5-6, still to be done):

1. Install under Nix constraints (no project-tree changes; report any required Nix declaration). Verify macOS arm64 headed launch.
2. Measure startup latency, per-command latency, and snapshot sizes on representative pages; compare against our current agent-browser numbers.
3. Exercise named tabs sharing cookies (two agents, one login) and `--persistent` across restarts on one authenticated destination.
4. Drive three bot-detection test classes plus one real required destination; record blocks, no invisibility claims.
5. Probe the takeover path: `--headed` relaunch mid-session, manual login, agent resuming with a fresh snapshot.
6. Review `eval`/cookie blast radius before wiring runtime enforcement; note that ownership enforcement stays in our layer per decisions.md.

## Sources

- https://github.com/daijro/camoufox (engine, MPL-2.0)
- https://github.com/Bin-Huang/camoufox-cli and https://www.npmjs.com/package/camoufox-cli and https://pypi.org/pypi/camoufox-cli/
- https://github.com/txchen/camoucli and https://www.npmjs.com/package/camou (docs/agent-browser-command-parity.md)
- https://github.com/jo-inc/camofox-browser and https://www.npmjs.com/package/@askjo/camofox-browser
- https://github.com/redf0x1/camofox-browser and https://www.npmjs.com/package/camofox-browser
- https://github.com/msly/camoufox-browser and https://www.npmjs.com/package/camoufox-browser
- https://github.com/rlgrpe/camoufox-browser-cli and https://pypi.org/pypi/camoufox-browser/
- https://github.com/vercel-labs/agent-browser (syntax reference, 41,632 stars, Rust, CDP/Chromium)
- npm registry metadata (versions, publish dates, maintainers) fetched 2026-09-01; GitHub API repo/commit/contributor/tree data fetched 2026-09-01
