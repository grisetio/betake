# Local browser decisions

## Long-term goal

live-web should give agents every capability of human web browsing while being fast and efficient for both the computer and the agent. On the computer, that means low CPU and memory use. For the agent, it means efficient context, tool calls, and tokens. It should match or beat standard search and fetch APIs while offering human-quality browsing in parallel through subagents.

Human-quality browsing means capability, not imitation. live-web does not need to behave like a person. It must browse without triggering protection mechanisms that hinder browsing or lead to restrictions or bans on logged-in accounts. This constraint holds while everything else is optimized. An efficiency gain that increases challenges, blocks, or account risk does not advance the goal. Detection outcomes are measured and reported by target, never claimed universally.

The means are open. The model-facing interface, the backend, and the browser engine are chosen by how well they serve this goal and how much room they leave for optimization. The interface is currently a CLI; an MCP server or another form may replace it if it proves more efficient for agents. The engine is currently Camoufox. It remains the short-term engine while live-web validates the broker, ownership, takeover, and observation stack around it. When a requirement needs changes to browser-engine code, live-web switches to an open Chromium build rather than patching Camoufox.

Any decision in this document, including every V1 decision, may be reversed when evidence shows that the change moves live-web closer to this goal. The decisions below remain in force until a replacing decision is recorded here. Recommendations under `docs/research/` do not replace them.

## V1 goal

Use one local, headed, authenticated Camoufox browser for live research. Frontier agents interact through a compact CLI, accessibility snapshots, rendered text, and ordinary shell tools such as `rg`.

V1 is the smallest complete agent workflow. A requirement belongs in v1 only when it unblocks that workflow or addresses a reproduced correctness, safety, latency, or target-compatibility failure. Other capabilities remain post-v1 candidates until usage provides evidence for them. Administrator-controlled, one-failure forensic capture is an explicit exception under issue #66. The product decision is that proper logging and debugging help improve this software; capture provides failure evidence that the sanitized operational journal cannot retain safely.

Camoufox may reduce some automation signals, but no browser can promise universal bot-detection bypass. Report observed results by target.

## V1 MVP workflow

A workspace agent can:

1. open and navigate HTTP or HTTPS pages;
2. read bounded rendered text and accessibility snapshots;
3. find elements and act through broker refs;
4. wait for and inspect page state;
5. manage its owned tabs;
6. reuse authenticated state across clean restarts;
7. stop safely when takeover, stale state, browser failure, or an uncertain action outcome requires observation.

The MVP supports a Pi parent and workers through separate workspace credentials. It does not need every planned administrator, event, recovery, packaging, or compatibility feature.

## Model interaction

- Use a CLI plus an on-demand skill instead of MCP or a large model-tool schema.
- Keep common navigation, snapshot, ref, read, action, wait, inspection, and tab commands concise.
- Redirect large output to temporary files and inspect narrow ranges with `rg`.
- Keep broker, ownership, and process details out of model context by default. Broker-backed commands other than log and service operations may opt into a bounded per-command `--debug` trace. The trace uses closed request, diagnostic, and recovery values and never includes page data or engine exception text.
- Generate CLI help and the model command reference from the command registry.
- Put the complete common workflow in the skill. Do not require a startup `--help` call.
- Keep common options in one compact reference section instead of repeating them for every command.
- Use familiar agent-browser semantics where they fit. Do not claim compatibility or maintain an ongoing upstream parity program.

## Observation and refs

- Browser adapters capture ordered accessibility nodes and frame parts before presentation filtering. Snapshot capture is complete. A neutral node says whether it is addressable and may carry one opaque exact target. For bounded semantic finds, the engine supplies a collection cap. An adapter may stop after the cap's addressable candidates but retains every candidate observed through that point, including targetless candidates. Adapter failures use closed internal categories rather than protocol error codes.
- The observation engine is the sole authority for snapshot and semantic-find preparation, targetless-match filtering, rendering, public bounds, URL projection, public ref reservation and publication, exact-target resolution, and invalidation. Broker ownership, scheduling, lifecycle gates, input execution, and recovery remain outside it.
- Full snapshots retain observed nodes in document order. Eligible addressable nodes receive refs. Named observed-only content remains visible without a ref, and an observed-only widget carries `[no-ref]`.
- Interactive snapshots omit targetless noninteractive content. They retain interactive nodes, addressable nodes, their retained descendants, and unavailable-frame markers. They do not report omission counts or trigger a fallback snapshot.
- Semantic finds return matches with retained exact targets in document order. Role, label, and text finds default to 100 matches, accept a positive explicit limit, and may inspect one extra addressable match to report `has_more`. `--full` is mutually exclusive with `--limit`. Find results omit exact totals, byte totals, truncation recovery, and offset pagination.
- `find role link --with-url` projects each exact matched native element's destination. Relative destinations resolve in the element's own document or frame, and a link without a native destination returns null. Other find forms reject `--with-url`. Navigation, actions, waits, and observations remain separate requests composed by the shell.
- Ref publication is transactional. Capture, validation, normalization, filtering, presentation bounds, lifecycle revalidation, and final protocol-frame encoding must succeed first. Only refs visible in the returned bounded result become active. Failures preserve prior refs, while reserved workspace-monotonic numbers stay consumed.
- Navigation, history movement, reload, tab closure, document replacement, takeover release, and browser recovery invalidate the affected refs. An externally closed browser page is tab closure for broker state, including removal of the tab record and creation of a blank replacement when it was the workspace's last tab. Detachment expires only the affected ref. An observation that spans invalidation returns `browser_state_changed` and publishes nothing.
- Malformed captured data returns `observation_failed`, preserves the page and prior refs, and does not start browser recovery. Browser transport loss and accessibility-capture failure return `browser_crashed` under the existing bounded recovery policy. A missing exact target is observed-only data, not a reason to recover the browser.
- Adapters do not inject public refs or marker elements into the page. Page data, names, URLs, exact targets, and engine exception text stay out of journals and diagnostics.

## Browser and authentication

- One asynchronous Python broker owns one headed persistent Camoufox context in-process through the official Camoufox package and Playwright transport.
- Independent Playwright clients do not attach to that context.
- Keep the Camoufox profile separate from Zen and every other live browser profile.
- Persist one stable Camoufox fingerprint configuration with the dedicated profile. Setup creates it before the first browser launch. Browser start fails with `identity_incompatible` if the record is later missing, corrupt, unsafe, or uses an unsupported version.
- Pin Camoufox, its browser build, and Playwright as one tested set. Resumable setup prepares the pinned browser artifact before production start.
- Disable main-world evaluation. Use accessibility data and locators without page-visible ref markers.
- Manual login under explicit takeover is the MVP authentication path. The user enters passwords and MFA in the headed browser.
- Cookie import is a post-v1 candidate.
- Password saving and autofill for credentials, addresses, and payments remain disabled.
- Keep official Camoufox as an unchanged dependency. Record copied or adapted upstream code with its license and an `UPSTREAM.md` entry.
- Do not patch Camoufox. The first requirement that needs browser-engine changes starts the switch to an open, patchable Chromium build, such as fingerprint-chromium, driven by a minimal CDP driver that live-web owns. Proprietary builds whose licenses forbid modification, such as CloakBrowser, are excluded. [Engine and agent-browser matrix](research/engine-matrix-2026-10.md) records the evidence: on the targets that separated engines, Camoufox tied the best Chromium configurations, and no engine passed DataDome reliably from one egress.

## Workspaces and coordination

- A parent or worker owns a workspace containing up to eight tabs. `tab new` fails with `tab_limit_reached` at the limit. The broker never evicts an existing tab to make room.
- Tabs opened by a workspace and popups with an owned opener inherit that ownership. A popup that would exceed the limit closes immediately. The broker returns a workspace warning with the triggering opener and closed popup IDs on the current command, or the workspace's next command if the popup arrives later.
- An openerless page that does not match a broker tab-creation request is unowned. The broker tracks it, shows it to administrators, and allows an administrator to claim or close it. Workspace credentials cannot see or target it. Cancellation during explicit page creation starts bounded background cleanup. If the page does not close while its browser context remains active, it enters normal page-open attribution, and an openerless page becomes unowned. A page from a stopped or replaced context receives bounded cleanup but never enters the current tab registry or emits events for the replacement context. Cleanup does not delay or replace the canceled request's terminal result.
- `tab select` changes only the workspace's current-tab pointer and does not activate the headed browser window. A command-level `--tab` override does not change that pointer.
- Closing a workspace's last owned tab immediately creates a blank owned tab and makes it current.
- Workspaces share browser identity and cookies but not tabs, refs, request IDs, or credentials.
- Order requests within one workspace, serialize page creation, and prevent visible input sequences from interleaving.
- Passive observations in different workspaces may overlap when the driver can do so safely.
- Per-origin scheduling, target pacing, mutation leases, and other scheduler refinements require measured evidence after the MVP.

## Takeover and actions

- Takeover is explicit in v1. Automatic manual-input detection is deferred.
- During takeover, observations wait without polling or model calls.
- Unexecuted actions accepted before or during takeover fail with `browser_state_changed` after release.
- Release invalidates refs. Each affected tab needs a fresh snapshot before another action.
- Trust the model-facing policy to identify semantic side effects and yield before posting, messaging, purchasing, submitting forms, or changing accounts.
- V1 does not implement arbitrary consequential workflows, semantic click classification, or mutation leases.
- Page scroll must find a viewport point routed to the document before physical input. Route exhaustion is a pre-input driver delivery failure and returns `browser_crashed`. A completed wheel that fails document-delivery verification remains `unknown_outcome`, including when a closed shadow root hid the route during preflight.
- Uploads, downloads, browser shutdown, profile operations, cookie operations, and credential operations remain unavailable to workspace principals.

## Administration

- Use the `live-web admin` namespace for setup, broker service, status, browser lifecycle, workspace credentials, manual tabs, login, and broker shutdown. Possession of the administrator credential authorizes administrator requests; controlling-terminal presence grants no authority. `admin setup` runs locally because it creates the administrator credential needed for the first broker connection. Broker service also runs locally. The wheel exposes `live-web-broker` as the dedicated supervisor entry point and retains `live-web admin broker serve` as the equivalent administration command; both call the same installation service operation.
- Setup is idempotent. It creates mode-`0700` private directories, a mode-`0600` administrator credential and verifier, the stable identity, and the pinned browser artifact. An interrupted run resumes without replacing valid identity or credential data.
- A broker starts with the browser stopped. Only an administrator request starts it. Start is allowed from stopped or failed; stop is allowed only from running, and lifecycle transitions do not overlap.
- Administrator status reports `broker_state` and one of five browser states: stopped, starting, running, recovering, or failed. A failure classified as `browser_crashed`, or an untyped action failure classified as `unknown_outcome`, starts automatic internal recovery. `observation_failed` does not start recovery. No public v1 command starts recovery.
- Stop and automatic recovery reject new browser-dependent work, wait for active browser requests to leave the driver, then clear refs and tabs. An observation that spans the transition fails with `browser_state_changed` instead of publishing refs from the old context.
- Stopping closes the browser context, invalidates refs, and removes tabs without removing workspace principals or credentials. A later start gives every open workspace one fresh blank tab. If start launches the driver or recovery replaces its context but tab-state initialization or workspace tab seeding fails, the broker clears the partial state and closes that context before accepting a retry from `failed`. A failure from driver recovery itself does not trigger a driver stop because the broker does not know that context replacement succeeded.
- Pi uses the same public client contract instead of a second control plane.
- Workspace creation, rotation, and closure remain single requests. Rotation returns the replacement credential once and immediately invalidates the old credential.
- V1 does not implement prepare-and-confirm nonces. Reevaluate confirmation only when an independent authority, rather than the initiating agent, makes the second decision.
- Durable sanitized operational history is part of v1. The broker uses a typed SQLite journal with WAL and full synchronous durability. Records are immutable, exclude caller and page data, and remain for 30 days or 100 MiB. The journal and its sidecars are private runtime data.
- Journal storage must validate before the broker serves work. Unsupported schema versions fail closed. Startup never migrates, replaces, resets, or silently discards journal history. Unsafe storage or a journal write failure stops browser work rather than leaving an unrecorded gap.
- Destructive identity reset, advanced recovery controls, and cookie administration are post-v1 candidates.
- A hostile process with unrestricted access as the same macOS user remains outside the threat model.

## Protocol and recovery

- Use a private mode-`0600` Unix socket, verify peer UID, and authenticate every connection with a scoped credential.
- Keep the framed strict UTF-8 JSON protocol and its existing v1 fixtures. Add stable error fixtures without changing negotiation or the protocol minor. Freeze compatibility machinery until a second independently versioned client needs it.
- Keep requests, typed terminal results, bounded output, stable errors, and request-ID deduplication.
- Browser-dependent operations return `not_running` without invoking the page driver unless browser state is running. Request status and workspace credential administration remain available while stopped.
- Never silently replay an action after visible input may have started. Return `unknown_outcome` when the result cannot be known safely.
- General cancellation, event delivery, and durable replay are deferred. The v1 journal retains sanitized operational history but does not replay requests or reconstruct broker state.
- The existing event connection role is reserved. V1 MVP has no event subscriptions.
- Make at most one automatic browser recovery attempt during each browser lifetime started by an administrator. Reuse the same profile and identity, but create fresh workspace tabs and invalidate every old ref. Do not preserve or replay live tabs, failed requests, or in-flight work across a crash. Failed recovery leaves the browser in `failed` until an administrator explicitly starts it again.
- One broker authority record and Firefox's native profile lock protect the profile. A live, foreign, malformed, or otherwise unsafe lock returns `profile_in_use`. The broker may reclaim its own valid stale authority record, but it never removes a Firefox lock or adopts a browser started by another process.

## Acceptance and distribution

- Default tests use the public broker contract with a fake driver and launch no browser.
- Opt-in Camoufox tests cover the complete MVP workflow against local fixtures.
- Record one user-assisted Pi scenario with separate parent and worker workspaces.
- Record focused Google Search and Leboncoin observations because those targets motivated the engine choice.
- Target results are evidence, not universal release promises. A target blocks release only when it is required for the MVP and a controlled comparison identifies a regression in the shipped stack.
- Ship and inspect the Python wheel. `nix-hosts` owns managed installation and deployment wiring.
- Homebrew packaging, broad repeated lifecycle matrices, recurring multi-target gates, and exhaustive hand-maintained traceability matrices are deferred.
- Keep runtime profiles, credentials, sockets, journal databases and sidecars, browser artifacts, screenshots, downloads, and captured page data outside Git and release artifacts.

## Post-v1 reevaluation

GitHub issue #52 retains deferred candidates. A candidate returns to implementation only when its ticket names an observed failure, a real consumer, or a measured cost. Architectural completeness is not evidence.

The supporting engine, integration, compatibility, and trial evidence remains under `docs/research/`.
