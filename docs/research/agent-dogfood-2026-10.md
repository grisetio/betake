# Agent dogfood against other web tools

Date: 2026-10-26 to 2026-10-27. Evidence, not requirements.

## Method

- Agent: Claude Code 2.1.284 headless, Sonnet, project settings only, one-dollar budget per run, no session persistence.
- Arms:
  - `builtin`: WebSearch and WebFetch only.
  - `playwright-mcp`: `@playwright/mcp` 0.0.83, headless, isolated.
  - `agent-browser`: 0.38.1 with its own skill, one session per run.
  - `live-web`: an isolated broker per run with a fresh profile, the deployed Camoufox 156.0.1-beta.36 build, uBlock Origin and Consent-O-Matic, and the generated skill.
- Shell arms could not run curl, wget, Python, Node, or npx.
- Three runs per task per arm. Answers graded against fixed ground truth.
- All traffic used one residential egress in France.

## Search tasks

Five factual tasks: a release version and date, a prize citation, museum opening hours, release notes, and a fact two hops away on Wikipedia.

| Arm | Correct | Calls | Cost | Time |
| --- | --- | --- | --- | --- |
| builtin | 14/15 | 2.0 | $0.050 | 12.2 s |
| playwright-mcp | 14/15 | 3.1 | $0.035 | 11.2 s |
| agent-browser | 14/15 | 3.9 | $0.035 | 13.8 s |
| live-web before changes | 11/15 | 2.9 | $0.035 | 16.0 s |
| live-web at `49e9ccd` | 15/15 | 2.6 | $0.031 | 12.3 s |
| live-web at `aa37016` | 15/15 | 2.6 | $0.030 | 12.9 s |

Calls, cost, and time are means per run.

### Readings

- The early misses came from extraction, not search. Readability kept hidden text, and on sparse pages it returned a fragment of the visible content (#100).
- Agents piped fetch output into grep or head in most runs. When resumed and asked why, they said they expected unbounded pages and filtered by habit. Once fetch could return only matching passages (#101), at most two of fifteen runs filtered.
- Agents wrote regular expressions in the find argument before it accepted them, for example `Python 3\.[0-9]+`. Literal matching silently missed those patterns.
- Search was not the bottleneck for any arm on these tasks.

## Protected sites

Before any run, the tasks and grading rules were frozen and hashed. They were chosen to favour a stealth browser: five high-traffic consumer sites widely reported to use commercial bot management, each asked for a current value that lives only on the site. Prompts gave no hint about blocking or tools. All four arms ran at once.

Correct means the answer came from the site's own page.

| Target (vendor) | builtin | playwright-mcp | agent-browser | live-web | live-web alone |
| --- | --- | --- | --- | --- | --- |
| Best Buy (Akamai) | 0 | 1/3 | 1/3 | 2/3 | 1/3 |
| Reddit | 0 | 0 | 0 | 1/3 | 1/3 |
| Zillow (HUMAN) | 0 | 0 | 0 | 0 | 3/3 |
| Yelp (DataDome) | 0 | 0 | 0 | 0 | 0 |
| Glassdoor (Cloudflare) | 0 | 0 | 0 | 0 | 0 |

`live-web alone` repeated the live-web arm a few minutes later, with no other arm running.

### Readings

- WebFetch was refused by every target. Headless Chromium was blocked everywhere except one Best Buy run each.
- Reddit's JavaScript challenge cleared without help in every live-web run. Two of three agents still missed the answer because their find patterns did not match the post title.
- Zillow admitted live-web's first load in every solo run. In two of them, the agent loaded the same page again with another pattern, and Zillow challenged that second load. Running alongside the Chromium arms cut first-load admission to one in three.
- Best Buy did worse in the solo runs, with connection resets. The earlier blocks on the same egress are the likely cause.
- Yelp and Glassdoor blocked live-web on the first request every time. The deployed broker's long-lived profile was blocked the same way right after. That egress had just made dozens of requests, so this cannot separate egress reputation from browser fingerprint. #102 tracks the controlled test.
- A first-touch block was reported as cooling down after a challenge, so agents told the user they had been challenged when they had been blocked.

## Changes that followed

- `6f4f078`: fetch reads only rendered text and falls back to the rendered page when the article covers little of it.
- `205c78e`, `2d984b8`, `49e9ccd`, `aa37016`: fetch returns matching passages. It falls back to the page itself when nothing matches, reports the page's byte range, and accepts regular expressions.
- `2b10a26`: a load that trips a site's breaker says so.
- `e588ebd`: fetching a page again shortly after reuses the first load, so a new pattern or a continuation does not reach the site again.

## Limits

- Three runs per cell, one model, one egress, one day.
- Ground truth for Yelp, Glassdoor, and the Zillow value before the solo runs could not be established, because no arm reached those pages.
- The protected-site set was chosen to favour live-web. It shows where the advantage holds, not how often real tasks need it.
