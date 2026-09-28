# V0.2 session audit

Date: 2026-09-28

| Component | Revision |
| --- | --- |
| live-web | `cb3a150699b390e5784b7c0cdf93ae0c9c371544` |
| nix-hosts | `469c7aa151f6f79dda0150883b74987189442e16` |
| deployed live-web input | `cb3a150699b390e5784b7c0cdf93ae0c9c371544` |

## Purpose

This report records post-deployment usage evidence for choosing v0.2 work. It is supporting evidence, not a product decision. Runtime code and executable tests define shipped behavior, while [decisions.md](../decisions.md) remains authoritative for accepted decisions.

The audit window begins at `2026-09-26T23:00:53Z`, the commit time of nix-hosts `17fa7551`, which deployed the rewritten parent live-web capability. It ends at `2026-09-28T23:06:03Z`.

## Coverage

Every eligible transcript in every discovered accessible Pi and Claude Code store was inspected.

| Store | Files enumerated | Eligible and inspected |
| --- | ---: | ---: |
| Pi parent sessions | 650 | 8 |
| Pi subagent sessions | 953 | 40 |
| Claude Code project transcripts | 48 | 48 |
| Claude Code prompt history | 1 | 1 |

Eligibility used the maximum event timestamp inside each JSONL file, not its filename or modification time. This included sessions that began before the cutoff and continued after it. The audit's four Pi workers and parent session were included in the counts.

Alternate Pi profiles and compressed experimental Pi stores contained no eligible sessions. Discovery also checked nested Claude subagents, rotated state, common application-support locations, temporary directories, the single mounted user-data volume, and alternate profile roots.

Two OS-protected locations could not be inspected without unavailable interactive authorization:

- `/private/var/root` required sudo;
- `~/.Trash` was denied by macOS TCC.

No discovered evidence pointed to a Pi or Claude Code store in either location. This is an access limitation, not a claim that their contents were checked.

Credential values, cookies, authenticated page contents, and unrelated personal data were excluded from this report.

## Adoption

Actual live-web execution occurred in:

- 3 Pi parent sessions;
- 22 Pi subagent sessions;
- 5 Claude Code sessions.

The managed browser supported football-result verification, product and pricing research, vehicle research, public forms, dynamic pages, image discovery, target checks, and crash diagnosis.

Of 28 eligible Pi research workers, 22 used live-web. One worker found live-web on `PATH` but chose unmanaged `agent-browser`, launched a second browser, and then encountered Cloudflare, Google CAPTCHA, and a DuckDuckGo challenge. This was the clearest authority-bypass case.

## Broker outcomes

The sanitized operational journal contained 6,570 terminal requests in the audit window. These are request outcomes, not independent task outcomes.

| Operation | Succeeded | Total | Success rate |
| --- | ---: | ---: | ---: |
| All operations | 6,291 | 6,570 | 95.8% |
| `page.open` | 1,629 | 1,648 | 98.8% |
| `page.read` | 1,653 | 1,658 | 99.7% |
| `page.snapshot` | 497 | 506 | 98.2% |
| `page.find_role` | 246 | 255 | 96.5% |
| `page.fill` | 33 | 34 | 97.1% |
| `page.press` | 35 | 35 | 100% |
| `page.click` | 225 | 316 | 71.2% |
| `page.scroll` | 6 | 56 | 10.7% |

Median execution time was approximately 0.12 seconds, p95 was 3.84 seconds, and p99 was 10.01 seconds. Healthy commands were fast, while failures often consumed the full execution timeout.

Observed terminal error counts were:

| Error | Count |
| --- | ---: |
| `wait_timeout` | 113 |
| `unknown_outcome` | 57 |
| `stale_ref` | 34 |
| `browser_crashed` | 21 |
| `not_running` | 19 |
| `browser_state_changed` | 18 |
| `not_found` | 11 |
| `tab_limit_reached` | 3 |
| `queue_timeout` | 2 |

## What worked

### Navigation and observation

Navigation, rendered reads, snapshots, semantic find, focused getters, and URL verification were reliable. Live-web supplied current or JavaScript-rendered evidence when Claude WebFetch, WebSearch, or Claude-in-Chrome could not, including on Reddit, dynamic verdict pages, vehicle manufacturer pages, French insurance data, and public recall forms.

### Workspace isolation and concurrency

Up to four Pi research workers browsed concurrently without observed cross-workspace tab or ref leakage. The broker recorded 39 successful workspace creations and 37 successful workspace closures. The two remaining workspaces were consistent with the persistent Pi parent workspace and an intentionally retained Claude research workspace.

Workers received distinct credentials and workspaces. No credential value appeared in the inspected transcripts.

### Persistence

Claude reused one workspace and task-local wrapper across four sessions over two days. Browser state survived context compaction and session handoffs.

### Recovery guidance

`stale_ref` and `browser_state_changed` guidance usually led agents to re-observe correctly. Structured worker escalation with workspace, tab, URL, state, and requested parent action worked twice. The parent restarted the browser and one retried task completed successfully.

### Efficiency

A Claude comparison reported roughly three to ten times fewer tokens per step than screenshot-heavy Claude-in-Chrome and typical healthy command latency of 0.1 to 1.5 seconds. The journal latency distribution supports the latter observation.

### Target-specific access

No challenge was observed during relevant flows on targets including Google, Reddit, YouTube, YesStyle, Amazon.fr, Nocibé, Korean-skincare.fr, and Naver blogs.

Observed limitations remained target-specific:

- a Sephora.fr product route returned Akamai 403;
- NYX France encountered Cloudflare in some flows;
- a L'Oréal France route was inaccessible;
- MakeupAlley caused repeated page-navigation failures.

These observations do not establish universal detection resistance or bypass.

## What failed

### Physical-input reliability

Input delivery is the strongest v0.2 blocker.

`page.click` had 89 failed and 2 unknown outcomes in 316 requests. `page.scroll` had 50 unknown outcomes in 56 requests. Some agents redirected scroll errors to `/dev/null` and continued as if scrolling had succeeded, creating a silent research-completeness risk.

A controlled local fixture reproduced click failure on an ordinary visible button:

- `click --timeout 5s` returned `wait_timeout`;
- `click --timeout 30s` returned `wait_timeout`;
- the page remained unchanged;
- `fill` on the adjacent textbox succeeded in approximately 0.1 seconds;
- `press Enter` on the same button succeeded in approximately 0.1 seconds and activated it.

The click debug trace reached execution and terminated with `wait_timeout`. The browser remained running.

### Invalid `select` caused recovery

A worker used `select` on a `button[role="combobox"]` rather than a native `select`. The operation was classified as an engine transport failure, automatic recovery killed the healthy browser, and replacement startup failed, leaving the browser failed.

This is tracked by [issue #77](https://github.com/iluvshiwoon/live-web/issues/77). The audit did not intentionally repeat this destructive case against the shared persistent browser.

### Plain uncertain-outcome recovery lacked a request ID

Plain `unknown_outcome` output recommended:

```text
live-web request status REQUEST_ID
```

It did not substitute the actual request ID. This occurred in a research worker and in the controlled click reproduction. JSON mode returned the request ID, and querying it correctly returned terminal `failed`.

This supplies the reproduced evidence requested by [issue #55](https://github.com/iluvshiwoon/live-web/issues/55).

### Running state did not guarantee tab creation

Across two days, administrator status reported `browser_state=running` while workspace tab creation returned `browser_crashed`. `admin browser start` alone did not recover. A complete stop followed by start was required, invalidating all workspace tabs and refs and risking disruption to other agents.

This is evidence for [issue #47](https://github.com/iluvshiwoon/live-web/issues/47) and [issue #61](https://github.com/iluvshiwoon/live-web/issues/61).

### Visual-only evidence remained inaccessible

A Claude session reported that live-web could not take screenshots and substituted review evidence for visual equipment icons. Image CAPTCHAs, canvases, charts, maps, and layout-dependent evidence remain inaccessible through text and accessibility observations. This is tracked by [issue #72](https://github.com/iluvshiwoon/live-web/issues/72).

### Search required repeated shell glue

Agents repeatedly built Google, Bing, and DuckDuckGo loops, decoded Google `/goto?url=` links, and piped full reads through Python or `rg`. A bounded search helper could reduce turns and brittle shell composition without necessarily expanding the broker's core responsibilities.

### Skill guidance omitted duration syntax

Agents in approximately fifteen sessions tried bare numeric timeouts. Controlled reproduction established:

- `--timeout 1s` is accepted;
- `--timeout 20` is rejected;
- durations require `ms`, `s`, `m`, or `h`.

Timeout support was therefore not missing. The repeated error came from absent model-facing unit guidance and an error message that did not mention the required suffix.

Agents also repeatedly rediscovered help after compaction, probed credential environment variables, reached the eight-tab limit, and improvised tab cleanup.

### Claude integration was ad hoc

Claude Code did not receive a deployed live-web skill, but five sessions manually used the executable. Initial setup required user authorization, a private credential directory, workspace creation, and a task-local wrapper. The workspace then remained open across four sessions because cleanup was deliberately deferred.

This demonstrates demand but not a safe supported integration. A future integration should provision a workspace credential without granting browser administration.

### Pi orchestration failures resembled live-web failures

A user message canceled three active workers through `parent_turn_aborted`. The user then asked whether something was wrong with live-web. This was a Pi orchestration failure, but it directly harmed perceived browser reliability.

A deployment-generation mismatch also caused every worker launch to fail until Pi restarted. The deterministic `Worker live-web authority is unavailable` error enabled diagnosis, but a capability preflight would have prevented the failed wave.

## Weak signals checked

### Accented find

An exact `Mbappé` role-and-name lookup succeeded on a controlled fixture. The earlier empty result could not be reproduced. Accent normalization should not be prioritized from this evidence.

### Timeout flag

The timeout flag is supported. The actionable issue is duration-unit discoverability, not missing functionality.

### Click timeout

A simple local click timeout was reproduced at both 5 and 30 seconds while fill and keyboard activation succeeded. This is strong product evidence rather than a target-specific observation.

### Request ID

The missing real request ID in plain uncertain-outcome guidance was reproduced. JSON mode remained usable as a workaround.

## V0.2 signals

These are recommendations from the observed evidence, not accepted requirements.

### Priority 0: reliability and safety

1. Repair click and scroll delivery. Add deterministic pinned-Camoufox fixtures for an ordinary button, a tall document, nested scroll containers, and headed humanized input.
2. Complete issue #77 so incompatible `select` targets fail before visible input without browser recovery.
3. Put the real request ID in every uncertain-outcome continuation and reevaluate issue #55.
4. Make `browser_state=running` imply successful tab creation, or expose a degraded state with a safe operator decision.

### Priority 1: model-facing usability

1. Add duration units, JSON-for-mutations guidance, the custom-combobox interaction pattern, and proactive tab reuse to the deployed skill.
2. Prevent or explicitly prohibit fallback from managed live-web to unmanaged `agent-browser`.
3. Preflight worker authority and deployment generation before dispatch.
4. Deliver bounded visual observation under issue #72.
5. Evaluate a bounded search helper or one documented search workflow.
6. Decide whether Claude Code receives first-class non-admin workspace provisioning or is explicitly unsupported.

### Priority 2: operational polish

1. Add explicit tab-cleanup ergonomics without violating the accepted rule that the broker never auto-evicts an existing tab.
2. Improve sanitized post-failure diagnostics while keeping authenticated page data private.
3. Investigate the observed page-versus-iframe canvas fingerprint inconsistency as target-scoped identity evidence.
4. Evaluate a consent-wall recipe; manual handling worked but cost repeated turns.

## Conclusion

The broker and workspace architecture should remain. It already provides useful live research, strong isolation, persistence, bounded observations, and fast healthy requests.

V0.2 should prioritize physical-input reliability, usable uncertain-outcome recovery, and truthful lifecycle state before broadening the command surface. Visual observation and search assistance are the strongest capability additions after those fundamentals are reliable.
