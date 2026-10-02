# Competitor survey, October 2026

Date: 2026-10-02

## Question

Does an existing tool already deliver what [Accepted decisions](../decisions.md) aim for: local agents browsing protected and authenticated sites through one persistent headed identity, with human takeover and enforced ownership, without triggering protection mechanisms?

[Camoufox agent CLI ecosystem review](cli-ecosystem.md) and [Compatibility paths](compatibility-paths.md) covered Camoufox wrappers, agent-browser, Playwright MCP, and cloud browser providers on 2026-09-03. This survey covers what they did not. [Obscura target comparison](obscura-comparison.md) records the measured Obscura result.

## Method

Searches ran through live-web on 2026-10-02. A claim is marked `verified` when it was read on the project's own repository, documentation, or paper. It is marked `search summary` when it came only from a search-engine summary or third-party page.

## Categories

### Stealth engines without an agent interface

- **Camoufox**: the current engine. See [Camoufox engine](camoufox-engine.md).
- **CloakBrowser** ([CloakHQ/CloakBrowser](https://github.com/CloakHQ/CloakBrowser)), `verified`: 31.9k stars. The Python and JavaScript wrapper is MIT. The browser is a patched Chromium distributed as a prebuilt binary, v0.5.11 with Chromium 152 on Linux and Windows and Chromium 151 on macOS; the repository describes 87 C++ patches but this survey found no published patch source. The newest build requires a license key: free with GitHub sign-in for one concurrent session, paid Pro for more. An older v146 binary stays free. Each launch generates a random fingerprint seed unless configured otherwise. `humanize=True` adds scripted mouse, keyboard, and scroll behavior. A MIT Manager GUI runs headed profiles that each expose a CDP endpoint, so automation and a watching person share one window. An example script points agent-browser at the binary.
- **Obscura**: measured in [Obscura target comparison](obscura-comparison.md). Not a candidate for protected browsing.

### Agents driving the user's own browser

- **Chrome DevTools MCP** with `--autoConnect`, `verified` from Chrome for Developers documentation dated 2026-05-13: connects an MCP server to the user's running Chrome after the user enables remote debugging.
- **Browser MCP** and **hangwin/mcp-chrome**, `search summary`: an MCP server plus a Chrome extension that reuses the daily browser's cookies and logins.
- **Claude in Chrome, Perplexity Comet, ChatGPT Atlas**, `search summary`: agentic browsers or extensions tied to one model vendor. A 2026-09-16 report described one extension able to drive the agents in Comet, Edge, Opera Neon, and Claude in Chrome on an attacker's behalf.

These reuse a real Chrome identity and allow natural human takeover. They drive it through CDP or extension debugger APIs, serve one user and one agent at a time, and provide no ownership, takeover epochs, or ref validity guarantees.

### Paid anti-detect profile managers

- **AdsPower** and **GoLogin** ship MCP servers; **Multilogin** and **Kameleo** expose automation APIs, `search summary`. They target operating many isolated account profiles. They are closed and paid.

### Local agent browsers with human handoff

- **MultiZen** ([multizenteam/multizen-browser](https://github.com/multizenteam/multizen-browser)), `verified`: MIT, 165 stars, 184 commits, v0.3.1 released 2026-07-26 for macOS, Linux, and Windows. A desktop app runs isolated headed CloakBrowser profiles with persistent cookies, fingerprint, and proxy. A local MCP server on `127.0.0.1:7777` with bearer tokens drives them. A person takes over in the same window for CAPTCHA or 2FA, then the agent continues. It states that the patched engine is open source; CloakHQ's binary license says the patches and binary are proprietary. See [Engine and agent-browser matrix](engine-matrix-2026-10.md#buildability).
- **agent-browser-runtime** ([energypantry/agent-browser-runtime](https://github.com/energypantry/agent-browser-runtime)), `verified`: Apache-2.0, 212 stars, 34 commits, last pushed 2026-08-30. A Node broker leases each agent a real Chrome tab group with a persistent profile. Chrome runs in Docker under Xvfb with noVNC for human handoff. A companion extension owns tabs and performs debugger and CDP calls, screenshots, and humanized input. A CLI exposes status, fetch, session probes, extractor jobs, artifacts, and leases. Its documentation tells agents to hand off login, consent, payment, CAPTCHA, and MFA checkpoints to a person.
- **Ego-Lite** and **BrowserOS neo**, `search summary`: local browsers that let several agents share logins in one browser. Not verified.

## Detection direction

- **FP-Agent** ([arXiv 2605.01247](https://arxiv.org/abs/2605.01247)), `verified`: a controlled study of seven AI browsing agents and human users. Browser fingerprints separated agents poorly when agents shared browsers. Typing, scrolling, and mouse behavior separated agents from humans and from each other. In its case study, FP-Agent detected all seven agents while Cloudflare's bot detection detected one.
- **Cloudflare AI traffic categories**, `search summary`: Cloudflare lets sites control Search, Agent, and Training traffic separately and, from 2026-09-15, blocks Agent and Training traffic by default on ad-displaying pages for new domains and unchanged free plans. The primary post could not be opened during this survey.

Both point toward classifying agent behavior and agent identity, not only browser fingerprints.

## Comparison

| Capability | live-web | MultiZen | agent-browser-runtime | Own-browser MCP |
| --- | --- | --- | --- | --- |
| Engine | Camoufox (Firefox) | CloakBrowser (Chromium) | Chrome or mounted fingerprint Chromium | User's Chrome |
| Automation channel | Playwright Juggler | CDP | Extension debugger and CDP | CDP or extension |
| Headed persistent identity | Yes | Yes, per profile | Yes, in Docker | Yes |
| Human takeover | Explicit takeover with epochs | Same window | noVNC handoff | Same window |
| Several agents, one identity | Workspaces with enforced ownership | Not documented | Tab-group leases | No |
| Agent interface | CLI with bounded output and refs | MCP | CLI and HTTP | MCP |
| Local only | Yes | Yes | Yes, Docker | Yes |
| License | Project | MIT | Apache-2.0 | Varies |

## Assessment

No surveyed tool combines a non-Chromium stealth engine, enforced multi-agent ownership, takeover epochs, ref validity, and a bounded CLI. MultiZen and agent-browser-runtime come closest and could serve one user's authenticated workflows today. Both drive Chromium through CDP or extension debugger APIs, which leaves the automation channel exposed to detection unless their engines hide it.

agent-browser-runtime shares most of live-web's architecture: broker, per-agent leases, persistent profile, human handoff, pacing, and a CLI. It is a working reference for decisions live-web has not settled, such as pacing and handoff transport. [Engine and agent-browser matrix](engine-matrix-2026-10.md) records it running under OrbStack.

## Limits

Search summaries were not treated as evidence for capability claims. Obscura and MultiZen were run against targets; see [Obscura target comparison](obscura-comparison.md) and [MultiZen target comparison](multizen-comparison.md). agent-browser-runtime is tracked for study in [#80](https://github.com/iluvshiwoon/live-web/issues/80).
