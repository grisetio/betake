# MultiZen target comparison

Date: 2026-10-02

Issues: [#78](https://github.com/iluvshiwoon/live-web/issues/78), [#80](https://github.com/iluvshiwoon/live-web/issues/80)

## Question

[The October 2026 competitor survey](competitor-survey-2026-10.md) found MultiZen to be the closest single-user alternative to live-web: headed persistent CloakBrowser profiles driven through MCP, with human takeover in the same window. This run measured it on the targets from [Obscura target comparison](obscura-comparison.md), plus four Cloudflare-challenged targets, and separated engine effects from profile history for the targets where results differed.

## Test environment

| Component | Identifier |
| --- | --- |
| live-web | deployed `cb3a150699b390e5784b7c0cdf93ae0c9c371544`, temporary workspace on the shared persistent profile |
| Camoufox | Python package 0.5.6, browser build 152.0.4-beta.30 |
| MultiZen | v0.3.1 `MultiZen-mac-arm64.zip`, SHA-256 `47364a47559c18b22c56634e906d1b691afc05bd912a3ec6ad19c2397b42fcae`, `MULTIZEN_NO_TELEMETRY=1`, app data in a private scratch directory |
| MultiZen engine | CloakBrowser 145.0.7632.109.2, downloaded by MultiZen on first launch |
| MultiZen profile | One new profile: MacBook Pro 14 M3 Pro, 1512 × 982, `fr-FR`, `Europe/Paris`, no proxy |
| Obscura | 0.2.3 stealth release, run only on the Cloudflare targets |
| macOS | 26.5, build 25F71, arm64 |
| Network | The same Mac and egress as the Obscura run |

MultiZen's generated default profile used `pt-PT` and `Europe/Lisbon` on a French egress. It was changed to `fr-FR` and `Europe/Paris` before any target request, as a user would.

## Method

Each target ran in two passes on the same day as the Obscura run. Pass 1 ran live-web, then MultiZen, then Obscura where included. Pass 2 reversed the order. Tools were 5 seconds apart and targets 10 seconds apart.

- live-web: `open URL --timeout 60s`, wait 5 seconds, `read --full`.
- MultiZen: MCP `navigate`, wait 5 seconds, MCP `extract`, which returns URL, title, and an accessibility tree.
- Obscura: one `fetch --stealth` evaluating URL, title, and body text.
- EV Database ran once per tool.

The four Cloudflare targets were chosen because a plain `curl` request received `403` with `cf-mitigated: challenge`.

To separate engine from profile history, a script then launched Camoufox through live-web's own `AsyncCamoufoxTransport` with a new identity and an empty profile directory, outside the broker, and loaded La Centrale, Indeed, and Google Search in sequence.

Detection classes follow [V1 target observations](v1-target-observations.md).

## Target results

| Target | live-web | MultiZen | Obscura |
| --- | --- | --- | --- |
| MDN, GitHub issues, Hacker News | no challenge observed | no challenge observed | not run |
| Google Search | no challenge observed | `challenge` in both passes: `/sorry/index` | not run |
| Leboncoin `velo` search | no challenge observed | no challenge observed | not run |
| IKEA US `desk` search | no challenge observed | no challenge observed | not run |
| Google Flights | no challenge observed | no challenge observed; Google consent page | not run |
| Promoneuve Ford Explorer results | no challenge observed | no challenge observed | not run |
| La Centrale Kia e-Niro listing | `blocked` in both passes: "Access is temporarily restricted" | no challenge observed in both passes, with listings | not run |
| Vinted `velo` catalog | no challenge observed | no challenge observed | no challenge observed |
| PAP Paris apartment sales | no challenge observed | no challenge observed | no challenge observed |
| Indeed France `developpeur` in Paris | `challenge` in pass 1 ("Additional Verification Required"), no challenge observed in pass 2 | no challenge observed in both passes | `challenge` in both passes: "Just a moment..." |
| Stack Overflow `python` tag | no challenge observed; pass 1 passed through a Cloudflare challenge redirect without interaction | no challenge observed | `challenge` in both passes: "Just a moment..." |
| EV Database Tesla Model 3 Premium RWD | no challenge observed | no challenge observed | not run |

Obscura's results for the other targets are in [Obscura target comparison](obscura-comparison.md).

## Engine isolation

The new Camoufox profile with a new identity produced:

| Target | Result |
| --- | --- |
| La Centrale | `challenge` or `blocked`: title `lacentrale.fr` with an empty body, the shape of the DataDome page |
| Indeed France | `challenge`: "Just a moment...", "Additional Verification Required" |
| Google Search | no challenge observed; results behind a consent banner |

La Centrale and Indeed therefore challenged Camoufox without the live-web profile's history, minutes after admitting MultiZen's CloakBrowser profile from the same egress. On these two targets the engine, not the profile history, separates the outcomes. Google Search showed the reverse: it challenged MultiZen and admitted both Camoufox profiles.

## Fingerprint diagnostics

| Page | live-web, from the Obscura run | MultiZen |
| --- | --- | --- |
| bot.sannysoft.com | consistent Firefox 152 on macOS | consistent Chrome 145 on macOS, WebGL `Apple M3 Pro (14-core GPU)`, no failed rows |
| CreepJS | 0% like-headless, 0% headless, 0% stealth | 31% like-headless, 0% headless, 0% stealth |
| BrowserScan bot detection | `Normal` for 18 checks | `Normal` for 18 checks |

## Configurators

| Page | live-web | MultiZen `extract` |
| --- | --- | --- |
| Tesla Model 3 | 10 radios; 8 `[no-ref]`, including every named radio | page loaded without an Akamai block; 3 trim radios, all named |
| Ford Explorer | every radio has a ref and no name | 21 radios, all named: trims "Style", "Select", "Pack Premium", "Pack Collection", the battery, colours, and interiors |

Chromium's accessibility tree names Ford's radios, so the page supplies accessible names. A later two-mode capture showed Camoufox names them too: Playwright's `ai` snapshot mode, which live-web uses, drops the names on both engines. See [Engine and agent-browser matrix](engine-matrix-2026-10.md#configurators) and #78.

MultiZen cannot act on its accessibility nodes. `click` and `type` take CSS selectors, and the agent must derive selectors itself or use `evaluate_js` or `cdp_send`.

## Interface and safety observations

- The MCP server source defines more than 20 tools, including `evaluate_js` and raw `cdp_send`; the README lists eight.
- `extract` returns the whole accessibility tree as JSON: 852 KB for the MDN page that live-web's `read --full` returned as 17 KB.
- Each running profile listens on an unauthenticated CDP port on `127.0.0.1`, starting at 9222. Any local process can drive the profile without the MCP bearer token.
- One profile serves one agent; the MCP surface has no ownership, takeover epochs, or ref validity checks.
- Telemetry is off by default; the run also set `MULTIZEN_NO_TELEMETRY=1`.

## Interpretation

CloakBrowser through MultiZen reached two targets that Camoufox could not reach from a clean profile, La Centrale and Indeed, and failed one that Camoufox reached, Google Search. Neither engine dominates. Exposed CDP control did not prevent MultiZen from passing DataDome on La Centrale or Cloudflare on Indeed; CreepJS rated it 31% like-headless without that blocking either target.

The accepted decision that Camoufox remains only while it best enables unhindered browsing now has a measured counterexample on specific targets. Repeating the La Centrale and Indeed isolation on other days and networks would make the comparison decisive. The configurator difference turned out not to depend on the engine; see [Engine and agent-browser matrix](engine-matrix-2026-10.md).

MultiZen itself does not replace live-web: its interface hands the agent unbounded trees and CSS-selector actions, it has no multi-agent authority, and its CDP port is open to local processes.

## Limits

One network, one day, two passes. MultiZen and the isolation profile were new, while the live-web profile carried history. The isolation run used one fresh identity. Detection outcomes describe these targets at this time only.

Profiles, page text, the MultiZen app, its engine, and credentials were kept outside Git and deleted after the run.
