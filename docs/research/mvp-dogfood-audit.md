# First real-world MVP dogfood audit

Date: 2026-09-23

Repository revision: `932152ffce11d45b48651b8402d3800ac588d5e8`

## Purpose

This record defines how to score live-web dogfood sessions and applies that rubric to the first real-world Pi research session. The session researched current asking prices for one phone model on Leboncoin and wrote its working data and report under `/tmp`.

This is supporting evidence, not a new product decision. The MVP contract remains in [decisions.md](../decisions.md), and command syntax remains in the [generated command reference](../generated/command-reference.md).

## Failure rubric

A failure is an observed gap between the MVP contract and what the session can accomplish through the public CLI.

### Outcome scores

Every observation receives one score:

- **Pass:** the relevant contract or explicitly scoped target check worked with no material workaround.
- **Minor:** the task remained possible through the public contract, but avoidable friction, weak guidance, or an agent mistake cost time or increased risk.
- **Major:** a normal research task could not finish, or could finish only by working outside the supported contract; a core documented command failed on an ordinary supported page; or integration was not ready for an ordinary Pi session.
- **Critical:** workspace isolation, action safety, or sensitive-data handling failed in a way that could expose or change user state.
- **External-target limitation:** the target supplied poor, ambiguous, or blocked data and the evidence does not attribute that behavior to live-web.
- **Not tested:** the session supplied no evidence for the claim.

The highest observed product or integration score determines the overall session result. Completing the user's task does not erase a major or critical contract failure.

### Critical failures

Any of these is critical:

- one workspace can access or control another workspace's tabs, refs, requests, or credentials;
- visible input sequences from concurrent callers interleave;
- an action with an uncertain outcome is silently replayed;
- secrets, authenticated page data, profile data, or credentials enter model output or Git;
- a consequential action is taken without the required user confirmation.

### Major failures

Any of these is major:

- a normal research task cannot finish, or finishes only outside the public contract;
- a documented core command fails on an ordinary supported page;
- `snapshot -i` cannot return usable interactive refs;
- completion requires Playwright, Camoufox, page JavaScript, internal Python APIs, runtime-file manipulation, or another browser;
- documented recovery instructions do not recover the flow;
- output bounds prevent documented narrowing techniques from working;
- the final answer depends on fabricated or unverified browser state.

A reproducible `snapshot -i` failure is major even when `read` or `find` provides a fallback.

### Usability and integration failures

Usability friction is minor when the contract works but avoidable syntax discovery, repeated attempts, weak error guidance, surprising ref invalidation, unclear tab state, excessive parsing, or excessive retries costs turns or encourages mistakes. It becomes major when a workaround is required to finish.

Integration is scored separately from broker behavior. Examples include the executable being absent from `PATH`, needing a development wrapper for every command, manual socket or credential setup, a model-facing skill targeting another backend, or externally prepared broker and browser state. Integration is major when an ordinary Pi session is not ready without operator correction.

### Evidence gaps

Concurrency, cross-workspace probes, visible-input serialization, takeover, stale-action rejection, uncertain outcomes, and persistence are not passed merely because a single-agent session does not fail. They remain **not tested**. Controlled evidence for some of these claims exists separately in [pi-scenario.md](pi-scenario.md).

### Non-failures

These are not failures by themselves:

- redirecting large output to a temporary file;
- using `rg`, `jq`, shell loops, or other ordinary shell composition to narrow bounded output;
- taking a fresh snapshot after navigation or `browser_state_changed`;
- accurately reporting a CAPTCHA, challenge, or block;
- receiving poor target accessibility data, unless a controlled comparison attributes a regression to live-web.

Shell composition stays inside the public contract. Direct browser automation, internal imports, page JavaScript, source inspection needed for routine use, runtime-file manipulation, and alternate browsers are hacky because they bypass the public browser contract or require knowledge absent from the command reference.

### Moat claims

The operational moat under evaluation is:

1. safely sharing one persistent headed authenticated browser among agents;
2. broker-enforced workspace isolation and visible-input serialization;
3. safe takeover, stale-state handling, and uncertain-action handling;
4. fewer model turns and less context than direct browser automation through bounded CLI observations.

A single-agent passive research session cannot validate the first three claims. It can provide only partial, and potentially inconclusive, evidence about model-turn and context cost.

## Session scope

The audited session ran from 14:07:56 to 14:22:13 UTC. The research task ran for about 11 minutes. It used one Pi agent, one workspace, one tab, and an already-running headed browser. The target was public marketplace data; no login or consequential action was involved.

The agent was explicitly told to use `devenv shell -- uv run live-web` and not the installed model-facing skill because that skill still targeted the old agent-browser backend. Every browser operation after that correction used the public live-web CLI. The agent used shell and temporary Python scripts only to collect and analyze CLI output.

Captured marketplace text, seller details, listing identifiers, and raw session data remain outside Git. This record retains only aggregate measurements and sanitized findings.

## Measured flow

The shell attempted 165 live-web invocations. Of those, 162 reached the broker; 160 succeeded.

| Public command | Executed | Failed |
| --- | ---: | ---: |
| `open` | 49 | 0 |
| `read` | 49 | 0 |
| `get attribute` | 54 | 0 |
| `tab list` | 1 | 0 |
| `snapshot -i` | 2 | 2 |
| `find role` | 4 | 0 |
| `get url` | 2 | 0 |
| `click` | 1 | 0 |

Two initialization attempts did not reach the broker because the executable was not on `PATH`. One further attempt did not reach it because the agent redirected output into a directory it had not created.

The final query exposed 50 results. The agent opened all 35 candidates on the first result page, found 23 structured model-and-storage matches, excluded 8 noncomparable or contradictory listings, and based the recommendation on 15 comparables. It checked the generated CSV and JSON row counts before answering.

## Findings

| Area | Observation | Score | Attribution |
| --- | --- | --- | --- |
| Task completion | The agent produced the requested temporary dataset and report, disclosed that the evidence was first-page asking prices rather than completed sales, and gave a recommendation supported by the checked cohort. | Pass | End-to-end flow |
| Public contract | All browser work used documented public commands. There was no Playwright, Camoufox, internal live-web import, page JavaScript, runtime-file manipulation, source inspection, or alternate browser. | Pass | Agent behavior |
| Navigation and reading | All 49 opens and all 49 reads succeeded. `find role`, `click`, URL inspection, and attribute reads also worked. The agent dismissed the consent dialog and continued through broker refs. | Pass | Product |
| Interactive snapshot | `snapshot -i` failed twice with `browser_crashed: the browser returned an invalid accessibility snapshot`. The failures occurred before and after a successful ref-based click on the same ordinary target flow. No snapshot produced refs. | Major | Product |
| Recovery consequence | After the first snapshot failure, the current tab was reset to `about:blank`, consistent with automatic browser recovery. The agent reopened the search. Classifying an accessibility-conversion failure as a crash appears to have consumed the single recovery attempt and discarded page state. This is a consequence of the snapshot finding, not a separate score. | Major | Product, inferred from observable state |
| Error guidance | The command reference says a typed error prints valid continuation commands, but `browser_crashed` printed none. The agent had to infer whether to inspect the URL, reopen the page, or use another observation command. This guidance gap did not independently block completion, so it is minor rather than a second major finding. | Minor | Product contract and usability |
| Pi readiness | The executable was absent both from the initial shell and from `devenv shell`. The user had to provide the `uv run` prefix and warn that the available skill targeted the old backend. The broker worked after correction, but the ordinary Pi entry path was not ready. | Major | Integration, owned outside this repository where applicable |
| Per-command wrapper | Every CLI invocation reran the Devenv entry tasks and emitted setup noise. This amplified 162 broker calls and made loop output difficult to inspect. | Minor | Development integration |
| Listing extraction | Target links had generic accessible names, so the agent used 54 public `get attribute` calls in shell loops to recover URLs. This was supported shell composition, not a hack, but it created avoidable process and context overhead. | Minor | Target data plus CLI usability |
| Output handling | The agent redirected full output to `/tmp`, used bounded file reads and `rg`, and did not hit `output_too_large` or an unusable bound. | Pass | Product and agent behavior |
| Final verification | The reported counts and median reconcile with the generated CSV and JSON artifacts. No final claim depended on fabricated browser state. | Pass | Agent behavior |
| Research efficiency | Earlier query variants fetched about 10 listing pages that were not used in the final cohort, costing calls and analysis time. The final report disclosed its page-1 scope; that scope limits the strength of the pricing evidence but is not an MVP contract failure. | Minor | Agent methodology |
| Temporary output setup | One redirect failed before the agent created its destination directory. The retry succeeded and the error did not involve live-web. | Minor | Agent mistake |
| Target result quality | Broad search results included false positives and at least one listing with contradictory structured and descriptive fields. The agent opened candidates and applied explicit exclusions rather than trusting the result page. | External-target limitation | Target |
| Sensitive data and side effects | No credentials, profile data, screenshots, or captured marketplace data entered Git. The session performed no consequential action. | Pass | Safety |
| Bot-detection observation | No CAPTCHA, challenge, access-denied page, or block message was observed. This scoped target check passed, but it is not a universal detection claim. | Pass | Target observation |
| Wait and page-state inspection | No `wait` form was exercised. | Not tested | Evidence gap |
| Tab management | The agent listed its one tab but did not create, select, close, or target another tab. | Not tested | Evidence gap |
| Cross-workspace isolation and input serialization | Only one workspace and one agent were used. | Not tested | Evidence gap |
| Takeover, stale actions, and uncertain outcomes | No takeover or uncertain action occurred, and no stale action was exercised. | Not tested | Evidence gap |
| Authenticated-state persistence | The session used public data and did not restart the broker or browser. | Not tested | Evidence gap |

The snapshot failure reproduces the earlier Leboncoin observation in [v1-target-observations.md](v1-target-observations.md). The earlier record established that bounded rendered reads remain useful; this session adds two failures in two snapshot attempts during a real task. Per the rubric, that is a major session failure. It does not by itself change the separate release rule in `decisions.md`, which requires a controlled comparison before a target-specific regression blocks release.

## Verdict

**Overall: major failure, with successful task completion and no critical failure.**

The public CLI was useful enough to complete the research task, and the final answer was grounded in checked artifacts. That is meaningful evidence for `open`, rendered `read`, `find`, refs, click, and attribute inspection. It is not an end-to-end MVP pass because the core interactive snapshot path failed reproducibly and the Pi session required operator correction to reach the intended client.

The session offers no new evidence for the multi-agent moat. Those claims remain supported only by the separate controlled Pi scenario, not by this real-world single-agent run. It also does not show that the bounded CLI used fewer turns than direct automation: the 54 attribute calls and development-wrapper noise make that comparison inconclusive.

## Follow-up priorities

1. Reproduce the Leboncoin accessibility output in a safe fixture, fix or harden snapshot parsing, and add a regression test that returns usable refs.
2. Ensure accessibility-conversion failures do not masquerade as browser death and consume recovery unless the browser context is actually unusable.
3. Add actionable `browser_crashed` continuation guidance and make recovery-induced tab reset visible to workspace callers.
4. In `nix-hosts`, make the installed entry point and live-web skill select this public client without an operator-supplied development prefix.
5. Treat batch attribute retrieval or richer result rows as a measured usability candidate if later sessions repeat the high per-ref extraction cost.
6. Repeat a real-world session with two agents only if the goal is to supplement the existing controlled isolation, serialization, and takeover evidence.
