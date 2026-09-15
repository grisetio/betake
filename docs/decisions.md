# Local browser redesign

## Goal

Use a local, headed, authenticated browser for live research. Keep model turns fast and context small by exposing a compact CLI, accessibility snapshots, rendered text, and ordinary shell tools such as `rg` for local extraction.

A successful design must reduce automation detection in practice. No browser can promise universal bot-detection bypass, so test named target classes and report blocks instead of claiming invisibility.

## Decisions that survive the browser-engine change

### Model interaction

- Prefer a CLI plus an on-demand skill over MCP or a large model-tool schema.
- Keep common navigation, snapshot, ref, read, wait, and tab operations concise.
- Redirect large output to temporary files and inspect narrow ranges with `rg`.
- Keep broker, ownership, and process details out of model context.
- Use runtime enforcement for lifecycle and ownership. Skill prose teaches the normal path but is not the enforcement boundary.

### Browser access

- The parent keeps live-web access.
- A worker receives live-web only through explicit `capabilities: ["live-web"]` metadata on its existing subagent task. This adds no new tool.
- Browser-capable workers use the existing pinned worker model, `opencode-go/glm-5.3-flash` with high thinking.
- Authenticated page content may reach that provider. Live-web child sessions use seven-day retention and mode `0600`.
- Do not retain screenshots, downloads, broad snapshots, or temporary extraction files unless the task needs them.

### Resident workers

- Replace one-shot JSON workers with persistent Pi RPC workers in the parent TUI.
- Keep at most four workers in one pending dispatch.
- A yielded worker is idle and focusable. Yield does not imply semantic completion.
- The user chooses `accept`, `focus`, or `cancel` for each yielded worker.
- Do not support detachment. The parent subagent call stays pending until every worker is accepted or cancelled.
- Only accepted final handoffs enter parent context, in original task order.
- Focused child conversation stays in the child session.
- Retry a live RPC process in place. Restart a crashed process from its persisted Pi session when safe.
- Parent shutdown terminates unaccepted workers. Focusable workers are TUI-only.

### Workspaces and takeover

- A parent or worker owns a tab workspace, not exactly one tab.
- A workspace starts with one tab and may own up to eight.
- Tabs opened by a session and popups with an owned opener inherit ownership.
- Independent manual tabs remain unowned. The user may explicitly claim one.
- Accepting a worker closes its owned tabs. `Accept and preserve tabs` converts them to unowned manual tabs.
- Parent-owned tabs last for the Pi session. Parent exit converts them to unowned manual tabs.
- Session focus and browser takeover are separate modes.
- Browser takeover blocks agent browser operations without polling, model calls, or token use.
- Observation commands may wait and then run. Actions prepared before or during takeover must return `browser_state_changed` after release instead of executing stale intent.
- Release increments a browser interaction epoch. Every session confirms URL and takes a fresh snapshot before its next action.
- Trusted manual click, key, scroll, or tab activation outside an agent operation starts takeover as a safety net. Mouse movement does not. Release is explicit from Pi.

### Consequential actions

- Trust the model to identify semantic side effects and yield before posting, messaging, purchasing, submitting forms, or changing accounts.
- The focused TUI provides explicit approval for the described action on the current origin and next child turn.
- A bounded per-origin mutation lease serializes approved side effects and records actions.
- Mechanically gate uploads, downloads, browser shutdown, and credential operations.
- The mutation lease is authorization and concurrency control, not a semantic classifier for arbitrary clicks.

### User administration

- Browser status, tab claims, maintenance, and shutdown use the terminal-only `live-web admin` namespace. Pi uses the same public client contract instead of a second control plane.
- The broker enforces prepare-and-confirm nonces for destructive operations and rechecks runtime safety before acting.
- Protect against mistakes and normal model behavior. A hostile worker with unrestricted `bash` is outside this task.

## Decisions reopened by the engine change

The following Chrome and CDP choices are suspended until research identifies the browser stack:

- Chrome as the managed browser process
- Chrome native `SingletonLock` as ownership proof
- A dynamic loopback CDP endpoint
- `agent-browser` as the model-facing CLI and compatibility wrapper
- Chrome profile reuse, extensions, cookies, and settings
- Chrome-specific launch, adoption, crash recovery, and maintenance behavior

The replacement still needs one atomic launch and ownership authority, persistent authenticated state, headed human takeover, session-owned tab sets, crash recovery, and user-only shutdown.

## Research questions

1. Compare official Camoufox with Camofox servers and current Camoufox CLI projects on macOS.
2. Identify which project has a maintained CLI, compact accessibility snapshots, stable refs, named tabs, persistent profiles, headed mode, and multi-session safety.
3. Determine whether one Camoufox process can safely host several agent-owned tab workspaces with shared cookies.
4. Determine how human takeover, manual login, browser extensions, profile persistence, and process locking work.
5. Measure startup latency, command latency, snapshot size, and extraction workflow against the current agent-browser setup.
6. Test representative bot-detection pages and real required destinations. Record observed results without claiming universal stealth.
7. Decide whether to adopt an existing CLI, wrap one compatibly, or build a narrow local command layer over Camoufox Playwright.

## Research update

Source review rules out running Camoufox behind agent-browser. Agent-browser is Chromium and CDP based. Camoufox is a Firefox fork controlled through Playwright's patched Juggler transport.

The first hands-on candidate is `Bin-Huang/camoufox-cli` 0.7.3. It already has a Unix-socket daemon, compact accessibility snapshots with refs, persistent profiles with a frozen identity, named tabs sharing cookies, separate named sessions, headed mode, and agent-browser-like commands. It lacks the ownership, takeover epoch, mutation lease, and Pi RPC integration required above.

A safe shared authenticated design still needs one broker process to own one headed persistent Camoufox context. Independent Playwright clients cannot attach to that persistent context. The broker must multiplex pages and commands over its own mode-`0600` Unix socket.

Camoufox may reduce CDP and main-world automation signals, but it does not bypass every detector. Its maintainers document current fingerprint inconsistencies, SpiderMonkey engine detection, behavioral detection, and target-specific blocks. Persistent cookies also require a stable fingerprint configuration across restarts.

The installed machine state already contains Camoufox `135.0.1-beta.24` under `~/Library/Caches/camoufox`, but no Camoufox CLI. That browser build is old and unsuitable for a fair verdict against the current engine.

Read the evidence reports under `research/`:

- `research/camoufox-engine.md`
- `research/cli-ecosystem.md`
- `research/integration.md`
- `research/compatibility-paths.md`

## Prototype and authentication decisions

- Use `Bin-Huang/camoufox-cli` only as the first empirical test harness and as an MIT-licensed reference for refs and persistent identity.
- If Camoufox passes target-site tests, build the managed broker over the official Camoufox Python package and Playwright. Do not adopt or fork camoufox-cli's single-threaded daemon as the production authority.
- Keep the Camoufox profile separate from Zen. Never point Camoufox at the live Zen profile or write into it.
- Treat Zen as a read-only cookie source. Import cookies one way into the dedicated Camoufox profile through an explicit user operation.
- Keep one stable Camoufox fingerprint per persistent profile. Accept that some sites bind sessions to browser state beyond cookies and will require one-time manual reauthentication in headed Camoufox.
- Start with cookie import only. Add per-site storage migration only when a measured failure requires it; do not copy the full Zen profile across Gecko versions.
- Evaluate Camoufox engine stealth before building the broker. Measure the user's known Google CAPTCHA and Leboncoin bot-block flows, command latency, snapshot size, and headed takeover.
- Evaluate cheap browser-native humanization before CUA. CUA remains a later fallback because screenshot-model turns and OS-level input cost more time and tokens and can monopolize the workstation unless isolated in another desktop or VM.

## Proof-of-concept result

The isolated Camoufox 152.0.4 beta.29 trial established feasibility:

- Leboncoin survived ten rapid search and detail navigations without a challenge.
- Anonymous Google hit unusual-traffic immediately.
- A read-only one-way snapshot of 775 Zen cookie rows changed Google to normal results; six searches paced one second apart succeeded.
- Warm navigation took 0.13 to 0.86 seconds. Interactive snapshots were generally 1 to 10 KB.
- `camoufox-cli text body` returned 447 to 681 KB on Leboncoin, so its extraction command is not suitable for direct model context. File redirection plus `rg` worked.
- Native Camoufox cursor humanization costs wall time but no model calls. The known failures passed without CUA.

The engine and Zen-cookie approach have a working proof of concept.

## API triage result

Source-level comparison rejects the existing daemons as the production authority:

- `camoufox-cli` remains the test harness. Its Unix-socket daemon is synchronous and executes one command at a time. It lacks humanization, popup adoption, downloads, ownership, takeover epochs, mutation leases, and mode-`0600` socket policy. Its `text` extraction failed the measured context requirement.
- `jo-inc/camofox-browser` is a REST scrape server, not a local agent broker. It regenerates the browser fingerprint on each relaunch, binds all interfaces by default, enables vendor crash telemetry by default, has no compact CLI or rendered-text path, and cannot enforce takeover or mutation authorization without a core fork.
- `redf0x1/camofox-browser` has better defaults, a stable fingerprint sidecar, persistent profiles, a loopback REST server, and macOS headed code. It still lacks owner credentials, takeover epochs, mutation leases, popup adoption, and tab resurrection. Its Camoufox JS integration trails upstream and its extension points cannot intercept existing routes for authorization.
- Official `camoufox server` and Playwright `launchServer` cannot expose a persistent Firefox context. They cannot provide one shared authenticated profile to several clients.

The recommended production transport is one asynchronous Python broker using the official `camoufox` package in-process. It owns the headed persistent context and exposes a private mode-`0600` Unix socket. Reuse the small MIT-licensed fingerprint identity and aria-ref modules from `camoufox-cli`; implement ownership, command queues, rendered extraction, takeover epochs, humanization, mutation leases, popup adoption, downloads, and Pi integration locally.

Estimated broker size is 2,500 to 3,500 lines, with roughly 400 lines adapted from MIT code. Hardening an existing daemon would require comparable work while retaining its lifecycle and concurrency constraints.

## Licensing and browser-visible automation

- `Bin-Huang/camoufox-cli` is MIT licensed, copyright Benn Huang. The license permits copying and modification when the copyright and permission notice remain with copied or substantial portions. Vendored or adapted modules must include the MIT notice and an `UPSTREAM.md` recording repository, version or commit, and local changes.
- Official Camoufox is MPL-2.0. Importing it as an unchanged dependency does not place the broker under MPL. Any modified Camoufox source files would remain MPL and require source availability.
- The broker language is not visible to pages. Python, Go, and Node clients all drive Camoufox through Playwright's patched Firefox Juggler transport.
- `gomoufox` does not remove Playwright. Its default node-direct runtime installs a pinned `playwright-core` Node driver and launch server. Its own 100-site comparison reported identical Go and Python outcomes: 91 passed, nine shared blocks, and no runtime-only differences.
- Camoufox itself hides Playwright's page agent and default evaluation in isolated browser compartments. Keep `main_world_eval` disabled, use aria snapshots and locators, and avoid DOM-marker ref schemes. The broker must not copy `camoucli`'s page-visible `data-camoucli-ref` approach.
- Juggler and isolation patches can regress. Pin Camoufox and Playwright as a tested pair, rerun fingerprint and required-site tests on every upgrade, and treat a shared block as an engine or site result rather than a broker-language problem.

## Model-facing CLI decision

Copy agent-browser's proven core grammar, not its product identity.

- Name the managed command `live-web`. Do not shadow the upstream `agent-browser` binary or claim full compatibility.
- Match agent-browser semantics exactly for implemented core commands: `open`, `read`, `snapshot`, refs, `click`, `fill`, `type`, `press`, `wait`, `get`, `find`, and owned-tab operations.
- Keep snapshot and ref output familiar. Preserve concise plain-text output, JSON mode where useful, shell redirection, stable exit behavior, and typed recovery errors.
- Keep startup, profile, session, daemon, installation, CDP, and browser-wide operations out of the model-facing surface. The terminal-only `live-web admin` namespace owns supported administrator operations, and the broker enforces them.
- Do not add a command under a familiar name with different semantics. Use a new explicit command when exact parity is impossible.
- Put the complete common-path command reference in the live-web skill. Loading the skill must be enough to open, read, snapshot, act, wait, inspect, filter output, and manage owned tabs without first calling `--help`.
- Do not instruct models to run `live-web --help` at startup. Help is a fallback for uncommon syntax or after a typed usage error.
- Generate the installed skill's command-reference block and CLI help from one command registry. The same registry drives argument validation and observation-versus-action classification, so prose and runtime cannot drift.
- Keep non-command policy beside that reference: Pi manages identity and lifecycle; takeover parks browser work; mutation requires approval; `browser_state_changed` requires URL confirmation and a fresh snapshot.
- Keep the skill compact enough to load once. Spending several hundred skill tokens is cheaper than an extra model turn and shell call after the task context has grown.
- Keep an internal compatibility matrix and fixture tests against the pinned agent-browser core behavior. Follow selected stable semantics deliberately rather than chasing every upstream command.

This keeps the model's learned snapshot/ref workflow while avoiding the false promise and maintenance burden of a partial `agent-browser` replacement. The command prefix is cheap for a capable model to learn; semantic quirks and mandatory discovery calls are expensive.
