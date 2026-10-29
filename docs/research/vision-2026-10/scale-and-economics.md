# Scale and economics of parallel agent browsing

Date: 2026-10-29. This is research: evidence, ideas and recommendations, not requirements. It belongs to the October 2026 vision series and covers one theme: how far parallel browsing can go on one machine and one egress before it costs reach, memory, battery or money, and how the work should be scheduled.

## Summary

- **Money is not the binding constraint.** At today's list prices a live-web task costs about 0.1 to 9 US cents in model tokens. The harness costs as much as the model choice: Claude Code sends about 12,700 tokens of context per call and Pi about 3,600, for the same tasks. A cloud browser-hour now costs $0.02 to $0.12, so the browser itself is worth a fraction of a cent per task.
- **Memory and idle power are the binding local constraints.** See [Local measurements](#local-measurements). On this machine, headless Camoufox 156 starts at 1.3 to 1.5 GiB. Each tab on another site adds 125 to 190 MiB plus its page, and a second browser adds about 1.3 GiB. Every open tab keeps running as if visible, at 2 to 3% of a core for a busy page. A local 30B model for the mechanics would need about 17 GB, which a 24 GiB laptop cannot spare next to the browser. CPU per load (about 50 ms) and money are not limits.
- **Reach is the binding global constraint.** The egress is shared with the user's own browsing and with everyone else on the household connection. live-web's earlier reports show DataDome challenges following the egress across sites and engines within minutes. They also show a protected site admitting live-web alone 3 times out of 3, but only 1 time out of 3 when other automated clients ran on the same address. Today's pacer works per site and per account. It has no budget per protection vendor or per egress, and no headroom reserved for the user.
- **Recommended path.** Keep one browser and one egress. Add a scheduler with three nested budgets (site, protection vendor, egress) and a memory-aware cap on live tabs that unloads idle tabs rather than refusing work. Cut cost per task by trimming the harness context and routing subagents to a small hosted model. Do not add proxies, a second egress, or a local model now.

## Questions

1. How many tabs, browsers and profiles can one laptop sustain, and at what memory and CPU cost?
2. How far can parallel agents push one egress before sites treat the user worse?
3. What does a task cost in tokens and money today, and which levers cut it?
4. What would offloading to a home server, a VM or extra egress do to identity and reach?
5. What scheduler and limits follow, and which measurements set the numbers?

## State of the art, 2026-10-29

Every fact here was read on the cited page on 2026-10-29 unless marked otherwise. Pages without their own date are marked "undated". Arithmetic derived from a sourced price or formula is marked "derived".

### Model prices

US dollars per million tokens: input / cache read / output. Cache writes cost 1.25 times input for the short lifetime.

| Model | Input | Cache read | Output | Batch (in / out) | Source |
| --- | --- | --- | --- | --- | --- |
| Claude Fable 5.1 | 10.00 | 0.25 | 50.00 | 5 / 25 | [Anthropic pricing](https://platform.claude.com/docs/en/about-claude/pricing), undated |
| Claude Opus 5.5 | 4.00 | 0.20 | 20.00 | 2 / 10 | same |
| Claude Sonnet 5.5 | 2.00 | 0.10 | 10.00 | 1 / 5 | same |
| Claude Haiku 5.5, prompt up to 100k | 0.10 | 0.01 | 0.50 | 0.05 / 0.25 | same |
| Claude Haiku 5.5, prompt over 100k | 0.50 | 0.05 | 2.50 | 0.25 / 1.25 | same |
| gpt-6-astra | 10.00 | 1.00 | 50.00 | 5 / 25 | [OpenAI pricing](https://platform.openai.com/docs/pricing.md), undated |
| gpt-6.1-sol | 2.00 | 0.10 | 10.00 | 1 / 5 | same |
| gpt-6.1-terra | 1.00 | 0.05 | 5.00 | 0.50 / 2.50 | same |
| gpt-6-luna | 0.10 | 0.01 | 0.50 | 0.05 / 0.25 | same |
| Gemini 4 Argon, until 2026-11-30 | 2.00 | 0.10 | 10.00 | half | [Gemini pricing](https://ai.google.dev/gemini-api/docs/pricing.md.txt), undated |
| Gemini 4 Argon, from 2026-12-01 | 4.00 | 0.20 | 20.00 | half | same |
| Gemini 3.8 Flash, until 2026-12-31 | 0.75 | 0.075 | 3.75 | half | same |
| Gemini 3.5 Flash-Lite | 0.30 | 0.03 | 2.50 | 0.15 / 1.25 | same |

Other facts that bear on cost:

- Prompt caches live 5 minutes by default at Anthropic, refreshed on each hit, or 1 hour at twice the input price. A cache entry is usable only after the first response starts, so parallel requests that share a prefix must wait for one to begin ([Anthropic prompt caching](https://platform.claude.com/docs/en/build-with-claude/prompt-caching), undated). The minimum cacheable prompt is 512 tokens for the 5.5 models. OpenAI charges cache writes from GPT-5.6 on, with a 30-minute default and a 12-hour option ([OpenAI prompt caching](https://developers.openai.com/api/docs/guides/prompt-caching.md), undated). Gemini caches implicitly above 4,096 tokens for its current models ([Gemini caching](https://ai.google.dev/gemini-api/docs/caching.md.txt), undated).
- Claude 4.7 and later use a tokenizer that produces about 30% more tokens for the same text (Anthropic pricing).
- Screenshots: Claude counts one token per 28-by-28-pixel patch, up to 1,568 tokens on the standard tier; 1920x1080 costs 1,560 tokens ([Anthropic vision](https://platform.claude.com/docs/en/build-with-claude/vision.md), undated). OpenAI counts 32-by-32 patches times a model multiplier of 1.2 for current models ([OpenAI images](https://developers.openai.com/api/docs/guides/images-vision.md), undated). Gemini 3 charges a fixed 280, 560, 1,120 or 2,240 tokens by `media_resolution` ([Gemini media resolution](https://ai.google.dev/gemini-api/docs/media-resolution.md.txt), undated). Derived: a 1440x814 `look` costs about 1,560 tokens on Claude and 1,400 on gpt-5.x. The gpt-6.x multipliers were not in the table and are unverified.
- Anthropic's own browser-use tool adds about 6,600 input tokens of tool definitions per request, and its computer-use toolset about 4,500. Its documentation says that "a tree read of a typical page often costs fewer input tokens than a screenshot" and that "the sites Claude visits see your executor's network identity" ([browser use tool](https://platform.claude.com/docs/en/agents-and-tools/tool-use/browser-use-tool), undated).

### Hosted browser infrastructure

| Product | Browser time | Concurrency | Proxies and stealth | Source |
| --- | --- | --- | --- | --- |
| Browserbase | $0.12/h (Developer), $0.10/h (Startup) | 3 / 25 / 100 / 250+ by plan | Proxies $10–12/GB, captcha solving from Developer, "Verified Agents" on Scale | [pricing](https://www.browserbase.com/pricing), undated |
| Steel | $0.10/h, $0.08/h on Scale | 10 / 100 / 1,000+ | Proxies $6–10/GB, captcha $1–3 per 1,000, stealth on Enterprise only | [pricing](https://steel.dev/pricing), undated |
| Hyperbrowser | $0.10/h | 1 / 25 / 100 / 1,000+ | Proxies $10/GB, residential from Startup | [pricing](https://www.hyperbrowser.ai/pricing), undated |
| Browser Use Cloud | $0.02/h, minute billing | 10 to 1,000 by spend | Residential proxy $5/GB, captcha solving, models at list price plus 20% | [pricing](https://browser-use.com/pricing), undated |
| Kernel | headless $0.06/h, headful $0.48/h (derived from per-second rates) | 5 / 10 / 150 | Managed residential proxy and captcha solver in stealth mode; idle after 5 s is not billed | [pricing docs](https://www.kernel.sh/docs/info/pricing), undated |
| Cloudflare Browser Run | $0.09/h after 10 h | 10 included, 200 per account, 3 new browsers/s | Every request carries non-removable Web Bot Auth signature headers | [pricing](https://developers.cloudflare.com/browser-run/pricing/), 2026-04-21; [limits](https://developers.cloudflare.com/browser-run/limits/), 2026-10-14; [headers](https://developers.cloudflare.com/browser-run/reference/automatic-request-headers/), 2026-06-16 |
| Browserless | about $0.0015–0.002 per 30 s unit | 2 / 10 / 40 / 100 | Residential proxies and captcha solving on every plan | [pricing](https://www.browserless.io/pricing), undated |
| Anchor | $0.09/h, $0.01 per session start | not stated | Proxy $8/GB; claims Web Bot Auth verification | [pricing](https://anchorbrowser.io/pricing), undated |

Readings:

- Browser time is a commodity at $0.02 to $0.12 an hour. Browserbase's own page says a typical scrape runs in under 2 minutes. The money in these products is in proxies at $5 to $12 per GB and in captcha solving.
- Every product's reach strategy is the one live-web rejects: residential proxy pools, captcha-solving services, generated fingerprints and fresh contexts. Their sites see a stranger, not the user. Anchor's own calculator spends more on proxy traffic than on browser time: $4,229.60 of a $5,198.88 example month.
- Cloudflare's own product takes the opposite route: it declares itself. Browser Run signs every request, and Cloudflare's signed-agents post (2025-08-28) says it "is always given a bot score of 1 for our Bot Management customers" ([signed agents](https://blog.cloudflare.com/signed-agents/)). Declaring buys an allow-list place where a site opts in, and a bot label everywhere else.

### Declared agents and session binding

- The IETF Web Bot Auth working group has one adopted draft, `draft-ietf-webbotauth-httpsig-protocol-01`, dated 2026-10-29, Standards Track, not an RFC ([datatracker](https://datatracker.ietf.org/doc/draft-ietf-webbotauth-httpsig-protocol/)). Its charter's first milestone, to the IESG by 2026-04-30, has passed. The charter covers "AI agents retrieving or interacting with content on behalf of end users". It leaves out authenticating the end user and telling non-participating bots from people ([charter](https://datatracker.ietf.org/wg/webbotauth/charter/)).
- Cloudflare counts signed agents as verified bots from 2026-07-01. Verification requires honest self-identification and non-abusive behaviour, including "reasonable request rates" ([verified bots](https://developers.cloudflare.com/bots/concepts/bot/verified-bots/), 2026-10-08). Pay per crawl is in closed beta and answers unpaid crawlers with HTTP 402 ([pay per crawl](https://developers.cloudflare.com/ai-crawl-control/features/pay-per-crawl/what-is-pay-per-crawl/), 2026-07-28).
- OpenAI publishes IP lists for `ChatGPT-User` and says robots.txt may not apply to user-initiated actions ([OpenAI bots](https://developers.openai.com/api/docs/bots.md), undated). Whether ChatGPT agent still signs its requests could not be checked: OpenAI's help centre refused the fetch. Only Cloudflare's 2025 post says it does. Unverified.
- Device Bound Session Credentials binds a site's session to a key that the browser keeps for the device, so a cookie copied elsewhere stops working. It is an editor's draft dated 2026-09-08 ([DBSC](https://w3c.github.io/webappsec-dbsc/)). Whether Firefox or Camoufox implements it was not checked.

### How sites count requests

- Cloudflare's rate-limiting rules count by IP on every plan. Higher plans add IP with NAT support, ASN, cookie, headers and JA3/JA4, with counting periods from 10 s up to 65,535 s and blocks of up to a day ([rate limiting](https://developers.cloudflare.com/waf/rate-limiting-rules/), 2026-08-25). Its bot score comes mostly from a supervised model trained on traffic across its network ([detection engines](https://developers.cloudflare.com/bots/concepts/bot-detection-engines/), 2026-10-15).
- DataDome's and HUMAN's own pages returned bot challenges to a plain fetch and were not read. Their velocity and IP-reputation behaviour is therefore unverified from primary sources. live-web's own measurements stand in for it (see [Reach on one egress](#reach-on-one-egress)).
- One unplanned observation during this research: a single scripted query to DuckDuckGo's HTML endpoint from this egress returned DuckDuckGo's image challenge at 17:33. Search engines were not queried again. One request proves nothing about rate. It does show that the egress is now among those the engine challenges for a non-browser client.

### Small and local models for the mechanics

| Model | Licence | Web result | Source |
| --- | --- | --- | --- |
| Fara1.5-4B / 9B / 27B (2026-05-21) | MIT | WebVoyager 80.8 / 86.6 / 89.3; Online-Mind2Web 57.3 / 63.4 / 72.3 | [model card](https://huggingface.co/microsoft/Fara1.5-9B) |
| Holo4-27B and Holo4-35B-A3B (2026-09-28) | Apache-2.0 | OSWorld 2.0: 61.7% at $1.22 per task (27B), 30.9% at $0.61 (35B-A3B); AutomationBench 45.4% at $0.05 (27B), 34.5% at $0.02 (35B-A3B) | [model card](https://huggingface.co/Hcompany/Holo4-35B-A3B), [announcement](https://hcompany.ai/newsroom/holo4) |
| GUI-Owl-1.5-8B | MIT | WebVoyager 69.9 (78.1 thinking); Online-Mind2Web 41.7 (48.6) | [model card](https://huggingface.co/mPLUG/GUI-Owl-1.5-8B-Instruct) |
| UI-TARS-1.5-7B | Apache-2.0 | Model card's browser table lists UI-TARS-1.5 at WebVoyager 84.8 and Online-Mind2Web 75.8; whether those rows are the 7B is unclear from the card | [model card](https://huggingface.co/ByteDance-Seed/UI-TARS-1.5-7B) |

These are screenshot agents scored on their own harnesses, so none of them measures live-web's ref-and-text interface. Apple's MLX post (2025-11-19) gives the memory cost that matters here: Qwen3-30B-A3B at 4 bits needs 17.31 GB and Qwen3-8B at 4 bits about 5.6 GB, on a 24 GB MacBook Pro ([Apple ML research](https://machinelearning.apple.com/research/exploring-llms-mlx-m5)). Hosted Haiku 5.5 and gpt-6-luna cost $0.10 per million input tokens. At that price a local model saves pennies a day and costs gigabytes of memory.

## Evidence already in this repository

- **Per-task tokens.** On the seven visual tasks at `827f25e`, GPT-6.1 Sol through Pi used 155k to 176k prompt tokens, at about 3,600 context per call. Claude Opus 5.5 through Claude Code used 514k to 571k, at about 12,000 to 12,700 per call, with call counts within a few of each other ([visual benchmark](../visual-benchmark-2026-10-29.md)). The harness, not the model, sets most of the difference.
- **Turn latency dominates.** Median broker execution was about 0.12 s ([v0.2 discussion](../v02-direction-discussion.md)), while tasks took 17 to 70 s over 3 to 9 calls ([benchmark baseline](../benchmark-baseline-2026-10.md)). Most of a task's time is model turns.
- **Memory.** On 2026-09-29, headless Camoufox 152 held 689 MB with one blank tab and 1,961 MB with six public pages. Pages cost roughly 200 to 400 MB each. The deployed browser idled at 2.6 GB across 10 processes, its GPU process alone at 677 MB ([v0.2 discussion](../v02-direction-discussion.md)). A private second browser costs about 680 MiB and starts in about 1 s (figure from the brief for this report).
- **Reach on one egress.** See the next section.

### Reach on one egress

- In the October engine screen, 8 requests per target within about two minutes made DataDome challenge every engine, and the challenge then spread to a third DataDome site that pass 1 had admitted. "The challenge followed the egress, not the browser" ([engine matrix](../engine-matrix-2026-10.md#ip-effect)).
- In the balanced rounds, DataDome admitted live-web's first request after a pause of at least 35 minutes and challenged most requests that followed within minutes, whatever the engine. Same-target visits were already 150 s apart and same-vendor visits 25 s apart. The user's own browser still reaches La Centrale from the same egress ([engine matrix](../engine-matrix-2026-10.md#readings-1)).
- In the dogfood, Zillow admitted live-web's first load 3 times out of 3 alone and 1 time out of 3 while the comparison's other three arms, two of them automated browsers on the same address, ran at the same time. A second load of the same page with another pattern was challenged ([agent dogfood](../agent-dogfood-2026-10.md#readings-1)).

Three conclusions follow. Reputation is kept per egress and, at least for DataDome, shared across a vendor's customers. Parallel automated traffic from one address lowers admission for every client on it, which includes the user. And on these vendors the safe rate is far below anything memory or CPU would impose.

The current pacer is a token bucket per registrable domain: a 2 s gap with a burst of 3, or 5 s with a burst of 2 for account sites. It has a breaker that starts at 10 minutes and doubles up to 24 hours (`site_pacing.py`, `registry.py`). Two DataDome sites, or a Cloudflare site and an Akamai site, are paced independently. Nothing counts the egress as a whole.

## Local measurements

Measured on 2026-10-29 between 17:45 and 18:30 CET on an Apple M4 Pro with 24 GiB, macOS 26.5, on AC power. Other agents' browsers were running and the load average was 2.5 to 3, so the times are rough. The browser was the pinned Camoufox 156.0.1-beta.36, headless, with a temporary persistent profile and the `camoufox` package's default uBlock Origin. Pages came from a loopback server:

- **Light:** a 60-section article of about 175 KB.
- **Heavy:** a shop page that renders 1,500 cards from a 1.5 MB script, draws a canvas animation every frame, runs a 250 ms busy timer, and sends a beacon every second.

Every tab was on the same site, and the process count stopped growing at 13. That understates the cost of tabs on different sites, which Fission puts in processes of their own.

### Memory and idle CPU as tabs grow

Memory is the `footprint` summary total over the browser's processes. Idle CPU is CPU time over 10 s after a 4 s settle, as a percentage of one core.

| Tabs | Processes | Light, MiB | Light, idle CPU | Heavy, MiB | Heavy, idle CPU |
| --- | --- | --- | --- | --- | --- |
| 0 (started, one blank page) | 6 | 1,313 | - | 1,313 | - |
| 1 | 7 | 1,908 | 23.5% | 1,865 | 5.4% |
| 2 | 8 | 1,756 | 0.4% | 2,195 | 6.4% |
| 4 | 10 | 2,400 | 1.6% | 2,852 | 10.8% |
| 8 | 13 | 2,782 | 20.7% | 3,217 | 20.2% |
| 16 | 13 | 3,084 | 1.9% | 3,627 | 41.2% |
| 32 | 13 | 3,673 | 3.4% | 4,348 | 56.1% |

After all tabs closed, the browser held 1,590 MiB (light) and 1,713 MiB (heavy).

Readings:

- **Base cost.** A started browser with one blank page held 1.3 to 1.5 GiB in two runs. A per-process breakdown of a fresh idle browser gave 1,512 MiB with uBlock Origin and 1,158 MiB without it, so the add-on costs about 350 MiB. Of the 1,512 MiB, the parent process held 565 MiB and two content processes 621 and 283 MiB. The earlier reports' 689 MB (Camoufox 152, 2026-09-29) and the brief's 680 MiB for a private browser are about half of this. The difference is not explained here: it may come from the newer build, the add-on, or how the totals were taken. Experiment 1 should settle it.
- **Marginal cost per tab.** While new content processes were still being created (1 to 8 tabs), each heavy tab added about 190 MiB and each light tab about 125 MiB. Once tabs shared processes (8 to 32), each added about 47 MiB heavy and 37 MiB light. On real browsing, where most tabs are on different sites, the first figure applies, plus the page itself. That agrees with the earlier 200 to 400 MB per public page.
- **Idle tabs keep running.** Thirty-two idle heavy tabs used 56% of a core, and sixteen used 41%: about 2 to 3% of a core per tab. Firefox normally throttles timers in background tabs, clamping them to at least 1 s with a budget ([`StaticPrefList.yaml`](https://searchfox.org/mozilla-central/source/modules/libpref/init/StaticPrefList.yaml), `dom.min_background_timeout_value` and `dom.timeout.background_*`), but live-web's tabs are never in the background: the [v0.2 discussion](../v02-direction-discussion.md#tabs-reduce-self-occlusion-but-not-desktop-occlusion) found that Juggler marks every page active, and live-web fixes the frame rate at 60. So every open tab with an animated ad or a polling script draws power as if it were on screen. The light page has no timers, so its 20% readings at 1 and 8 tabs are likely the browser's own start-up work and other load on the machine.
- **Memory is released slowly.** Closing 32 tabs returned the browser to 1.6 to 1.7 GiB, not to its starting 1.3 GiB.

### Throughput and latency of loads

The 32 heavy loads were spread across `c` tabs, each loading its share one after another.

| Concurrency | Wall time, s | Loads per second | p50 load, ms | p90 load, ms | CPU-s per load |
| --- | --- | --- | --- | --- | --- |
| 1 | 0.85 | 37.6 | 25 | 32 | 0.047 |
| 2 | 0.52 | 61.2 | 33 | 35 | 0.045 |
| 4 | 0.42 | 75.9 | 52 | 71 | 0.049 |
| 8 | 0.43 | 75.1 | 104 | 117 | 0.062 |
| 16 | 0.41 | 77.8 | 201 | 228 | 0.063 |

Readings:

- Throughput stops growing at 4 concurrent loads; beyond that, each load only waits longer and costs about 30% more CPU. `fetch`'s concurrency of 4 sits at the knee.
- A heavy load costs about 50 ms of CPU. Real pages add network time and third-party scripts, but even at ten times this, a hundred tasks of six loads each cost about five CPU-minutes. Model turns take several seconds each, so the browser is not where a task's time goes.

### A second browser

With the first browser holding its test tabs, a second, non-persistent browser started in 2.7 s, and with one light page it held 1,344 MiB. The two together held 2,847 MiB. Here, a second browser costs as much as about seven to ten extra tabs on different sites.

### Start time

Cold start of a persistent browser took 6.3 to 7.0 s in this session, against 1.5 s in September. The machine was busy and the first run followed a fresh package install, so this figure is not comparable and needs a repeat on an idle machine.

## Cost model per task

Prices from the table above, tokens from the 2026-10-29 visual benchmark at `827f25e`, run 1 of each agent, seven tasks. The benchmark tables do not report output tokens, so output is assumed at 50 tokens per call for Pi (the loopback suite's 2,312 over 51 calls) and 150 per call for Claude Code; the assumption moves totals by under 20%. Uncached input is priced as a short-lived cache write.

| Harness and model | Prompt tokens | Of which cached | Estimated cost, 7 tasks | Per task |
| --- | --- | --- | --- | --- |
| Pi, gpt-6.1-sol | 174,322 | 123,392 | $0.16 | 2.3 ¢ |
| Pi, gpt-6-luna, same tokens | 174,322 | 123,392 | $0.009 | 0.13 ¢ |
| Claude Code, Claude Opus 5.5 | 571,173 | 492,595 | $0.63 | 9.0 ¢ |
| Claude Code, Claude Sonnet 5.5, same tokens | 571,173 | 492,595 | $0.31 | 4.5 ¢ |
| Claude Code, Claude Haiku 5.5, same tokens | 571,173 | 492,595 | $0.018 | 0.26 ¢ |

Derived. Rows that swap the model keep the first model's tokens, which a smaller model will not reproduce exactly; they show the price lever, not a measured result.

Readings:

- A hundred browsing tasks a day cost between 13 cents and 9 dollars. Prompt caching already carries 71% (Pi) and 86% (Claude Code) of prompt tokens at a tenth or a twentieth of the price.
- The harness's own context is the largest lever after model choice. Claude Code resends about 9,000 more tokens per call than Pi. Over 6 calls that is 54,000 tokens, more than a dozen bounded 12 KB `fetch` results. live-web cannot change the harness, but the skill and tool output it controls are part of that context.
- A small hosted model for subagents that do mechanics, such as reading, filling and paginating, is 20 to 40 times cheaper than the flagship and needs no local memory. Its success rate on live-web's suite is unmeasured.
- Token spend tracks calls. The levers that cut calls, such as inline refs, change reports, `fetch` fan-out and `--find`, cut cost faster than any model switch below the flagship, and they also cut latency.

## Latency budget

A skilled person's minimum for a search-and-read task is a few seconds of reading per page. Where an agent's time goes:

| Step | Typical time | Source |
| --- | --- | --- |
| Model turn | several seconds; tasks of 3 to 9 calls took 17 to 70 s | benchmark baseline |
| Broker execution | about 0.12 s median | v0.2 discussion |
| Page load, loopback | 25 ms alone, 200 ms with 16 at once | this report |
| Pacing wait, unprotected site | up to 2 s per load after a burst of 3 | registry |
| Pacing wait, proposed DataDome vendor bucket | up to 30 minutes | this report's proposal |

Calls set the latency of ordinary tasks, so the levers that cut calls cut time as well. On protected sites, pacing sets the latency, and the agent's best move is to do other work. The scheduler should therefore report waits up front rather than hide them inside a slow command.

## Ideas, from wild to sober

Each idea lists what it would take, its risks, and its fit with the vision and the opinions (headless, local-first, no page JS for agents, no captcha services, secrets never reach the model).

### 1. Many egresses: residential proxies or a proxy pool

- **Takes:** a proxy provider, per-session egress assignment, and DNS and WebRTC kept consistent with the proxy.
- **Risks:** Sites would see the user's accounts sign in from strangers' addresses, which is the account-takeover pattern that security systems flag. Provider IP pools carry their own reputation. Page traffic would leave through a third party without the user's say. The hosted products above show it works for anonymous scraping, not for "as the user".
- **Fit:** contradicts "as the user", "nothing leaves the machine without the user's say", and parity with the user's own browser. **Reject.**

### 2. Spread across the user's own IPv6 prefix

- **Takes:** binding each browser or session to a different address from the user's own delegated prefix.
- **Risks:** Vendors that group IPv6 by prefix see no difference, and any that do not would see one household become many devices, which is itself a signal. Many networks are IPv4-only or NAT. Whether Camoufox can bind a source address per context, and how vendors group IPv6, were not checked.
- **Fit:** evasion rather than parity. **Reject**, unless a measurement shows the user's own browser is already spread this way.

### 3. Offload to a home server or VM on the same connection

- **Takes:** running the broker and browser on an always-on machine at home, with the CLI talking to it over the LAN or a tunnel.
- **Gains:** no laptop battery or memory cost; tasks keep running with the lid closed; the egress stays the household's.
- **Risks:**
  - When the laptop travels, the agent still browses from home while the user browses from elsewhere. One account active from two places at once looks like cookie theft.
  - Moving the profile is a device change for every signed-in site.
  - DBSC, once sites adopt it, ties sessions to the machine that holds the key.
  - A Linux host presents a macOS device only through Camoufox's generated identity, which the [v0.2 discussion](../v02-direction-discussion.md#browser-choice) already flags as a source of inconsistencies.
  - The handoff viewer and every page byte would cross the network.
- **Fit:** compatible only if the profile is born there and stays there, so it is one device of the user's, like a desktop, rather than the laptop's profile moved. **Defer.** Worth a design note once a user asks for always-on agents.

### 4. A VM or cloud browser per task

- **Takes:** what the hosted products sell.
- **Risks:** cloud egress, no user profile, and a stranger's device. Reach parity is lost by construction.
- **Fit:** contradicts local-first. **Reject.**

### 5. Many profiles: one persistent profile per site group or per account

- **Takes:** several persistent profiles on one browser binary, each a separate browser process.
- **Gains:** a breaker, a crash or a cookie jar is isolated per group, and parallelism grows past one browser's main thread.
- **Risks:** Each profile is a separate device to every site it signs into, so sites see more devices behind one IP. Each extra browser costs about 1.3 GiB here (see measurements). Sign-ins must happen once per profile, which breaks "no interruptions for sign-in after first contact".
- **Fit:** poor. One user is one device. **Reject** for signed-in work; the private browser already covers "as nobody".

### 6. Prefetching

- **Takes:** loading pages the agent is likely to need next (search results, next pages, links in a listing) before it asks.
- **Risks:** Every speculative load spends the site's pacing budget and the egress's reputation on pages that may never be used, which is "pushing one site harder" by another name. Prefetching a signed-in page can also trigger side effects (mark as read, view counts, analytics).
- **Fit:** contradicts the pacing decision for protected or signed-in sites. Acceptable only where pacing has no cost: loopback, and possibly public documentation hosts with no bot management. **Narrow version only:** keep and reuse what the tab already holds (`fetch` reuse within 120 s exists), and let `fetch` warm the next page of a result list only when the site's bucket would otherwise sit idle and the site is unprotected.

### 7. Cache observations across sessions

- **Takes:** a broker-wide cache of rendered reads keyed by URL, profile state and time, so two subagents asking for the same public page get one load.
- **Gains:** fewer loads per egress, which is the scarce resource; lower latency on repeats.
- **Risks:** Signed-in pages differ per user state and must not leak between sessions; private tabs must never share. Staleness for prices and stock.
- **Fit:** good for public pages, read through the default profile, with a short lifetime. Signed-in and private pages are excluded. Extend the existing 120-second `fetch` reuse from per-session to broker-wide for public pages.

### 8. A local model for the mechanics

- **Takes:** an MLX or llama.cpp runtime and a 4B to 35B model routed for low-judgment steps.
- **Gains:** no tokens leave the machine for those steps; works offline.
- **Risks:** 5 to 17 GB of the same unified memory the browser needs; laptop energy; a quality drop that costs extra calls; another moving part. Hosted small models cost $0.10 per million input tokens.
- **Fit:** in keeping with local-first, but out of proportion to the saving. **Defer** until a user needs page text to stay on the machine. That is a privacy requirement, not an economic one.

### 9. Route subagents to a cheap hosted model

- **Takes:** nothing in live-web. The harness picks the subagent's model. live-web can make its guidance and outputs easy for a small model to follow, and can benchmark that.
- **Gains:** 20 to 40 times cheaper per token.
- **Risks:** lower success, retries that erase the saving, and worse judgment on when to hand over.
- **Fit:** good. The policy lives in nix-hosts per `AGENTS.md`; live-web's part is to measure the suite on Haiku 5.5 and gpt-6-luna and report.

### 10. Declare the agent where the web admits it

- **Takes:** Web Bot Auth signatures per request (Ed25519, a key directory at a well-known URL), and a per-site opt-in.
- **Gains:** a verified place on sites that allow signed agents, and perhaps higher limits there.
- **Risks:**
  - It labels the traffic as a bot everywhere it is sent. Browser Run's fixed bot score of 1 shows how a protected site scores a declared agent.
  - The signing key identifies the installation and links the user across sites.
  - The draft is at -01 and Cloudflare implements older revisions.
  - Adding headers needs either an engine change, which the decisions treat as the trigger to move to Chromium, or request interception.
- **Fit:** the vision names it as an option. It is a reach tool for specific sites, not a scaling tool. **Later, per site**, after a site the user needs is found to admit signed agents and refuse undeclared ones.

### 11. Many tabs in one browser with a memory-aware cap

- **Takes:**
  - A broker-wide cap on live tabs, derived from measured memory per tab and the machine's memory pressure.
  - Unloading the least recently used idle tab, which the broker already does per session after 30 idle minutes: a tab reopens at its last URL on use.
  - Telling the agent when a request waited for a slot.
- **Gains:** parallelism up to what memory allows, with no new identity, process or egress.
- **Risks:**
  - Reopening an unloaded tab is a new load and spends pacing.
  - Unloading loses form state and refs, as reclamation already does.
  - Many sessions times 8 tabs each could exceed memory today, because the cap is per session only.
- **Fit:** fully in keeping. **Recommended.**

### 12. A scheduler with nested budgets per site, vendor and egress

See [Recommended scheduler](#recommended-scheduler). **Recommended.**

### 13. Energy-aware throttling on battery

- **Takes:** reading the power source and the low-power-mode state, then lowering the live-tab cap and the fetch concurrency on battery, and unloading idle tabs sooner, because nothing throttles an idle tab today.
- **Gains:** the agent does not drain the laptop.
- **Risks:** slower tasks on battery.
- **Fit:** good, and cheap once item 11 exists. **Recommended after measurement** of CPU-seconds per load and idle CPU per tab (see measurements and experiments).

## Recommended paths

### Path A: one browser, one egress, a scheduler with nested budgets

The scarce resource is the egress's reputation, and the user shares it. Memory comes second. Money is a distant third. live-web should therefore extract as much as it can from one browser and one address while protecting the user's own reach, rather than adding capacity that brings new identities.

#### Recommended scheduler

Admission runs four checks, in this order, and the first one that says wait sets the wait:

1. **Memory and tab slots (broker-wide).** At most `T_max` live tabs across all sessions. The per-session cap of 8 stays. When the broker is full, the least recently used idle tab of any session unloads and keeps its last URL, as reclamation already does. If every tab is busy, the request queues within its queue timeout. `T_max` is set from measured memory per tab and lowered under macOS memory pressure or on battery.
2. **Site bucket.** Today's per-site token bucket, unchanged, with account sites stricter.
3. **Vendor bucket.** A token bucket per protection vendor (DataDome, Akamai, HUMAN, Cloudflare when it challenges), covering every site known to use that vendor. A site's vendor is learned from the journal's challenge classifications, which already name the vendor, and from vendor cookies' names, never their values, in responses the tab already received. A breaker on one site of a vendor also slows that vendor's other sites. A local map from domain to vendor is new state: like the journal, it would hold registrable domains only and stay on the machine. Starting values follow the engine matrix: for DataDome, a burst of 1 and a gap of tens of minutes; other vendors start at the account-site pacing.
4. **Egress bucket.** A broker-wide ceiling on navigations per minute across all sites, with headroom left for the person. The broker cannot see the user's own browsing, so headroom is a fixed fraction rather than a measured remainder. Loopback and the private browser's unprotected loads count toward it as any load does, because sites see one address.

Ordering:

- **Work-conserving across sites.** A request waiting on one site's bucket never blocks another site's request. This is how the decisions already describe speed: "parallel work across sites, never from pushing one site harder".
- **Fair across sessions.** Deficit round-robin per session in each bucket, so one subagent's 40-page crawl does not starve another's single read.
- **Interactive before bulk.** A request with an agent waiting on it, such as an `open`, an action or a single `fetch`, outranks the later URLs of a multi-URL `fetch`.
- **Waits are reported.** A request that waited says how long and which budget held it. A request that would outlast its deadline fails at once with the time it could run, as `PacingTimeout` and the cooldown errors already do. Agents can then reorder their own work instead of sleeping.

What it does not do: retry a challenged load, rotate identities, or loosen any budget during a handoff. Budgets loosen only through the detection report, as decided.

#### Concrete starting limits

These are proposals for the experiments to confirm or replace, not measured safe values.

| Budget | Starting value | Evidence |
| --- | --- | --- |
| Memory budget for live-web's browsers | one sixth of physical memory, 4 GiB on a 24 GiB laptop | Base 1.3 to 1.5 GiB plus 200 to 400 MiB per tab on a different site (this report and the September one) |
| Live tabs, broker-wide | 12 on a 24 GiB laptop, derived from the budget at 250 MiB per tab; lower under memory pressure | See [Local measurements](#local-measurements) |
| Live tabs on battery | 6, and idle tabs unload after 2 minutes rather than 30 | Idle tabs keep 2 to 3% of a core each because nothing throttles them |
| Fetch concurrency | 4, unchanged; 2 on battery | Loopback throughput stops growing at 4; more only adds latency and CPU per load |
| Site | unchanged: 2 s gap, burst 3; accounts 5 s, burst 2 | Current registry; no observed failure from it on unprotected sites |
| DataDome vendor | burst 1, refill 1 per 30 min | Engine matrix: first request after 35 min admitted, follow-ups within minutes challenged |
| Other protection vendors | burst 2, refill 1 per 60 s across the vendor's sites | No measurement; deliberately close to the account pacing |
| Egress | 20 navigations per minute across all sites | No measurement. A guess at a busy person's rate, to be replaced by experiment 3 |

### Path B: fewer, cheaper turns

The harness and the call count drive cost and latency, and both are within reach:

- Keep pushing calls down with the levers that already worked. Inline refs cut prompt tokens by 20% on the loopback suite. Single-call search and `fetch` cut them by 41% on the search-and-read tasks. Change reports alone stayed within run-to-run noise.
- Measure the suite on a small hosted model, Haiku 5.5 and gpt-6-luna, and publish success, calls and cost beside the flagship. If success holds on the read and fill tasks, the nix-hosts subagent policy can route mechanics there.
- Share public reads broker-wide for a short lifetime (idea 7). It saves few tokens, but it saves egress budget, which Path A makes scarce on purpose.

## Experiments that would settle this cheaply

1. **Memory and CPU per tab on real pages.** Repeat this report's loopback curve with the deterministic suite's fixtures and with 6 to 10 public, unprotected pages (MDN, Wikipedia, docs sites), 1 to 32 tabs, headless pinned Camoufox, temporary profile. Record total physical footprint, idle CPU per tab over 60 s, and CPU-seconds per load. This sets `T_max` and the battery cap. Cost: about 30 minutes, no protected sites.
2. **Energy.** The same run with `sudo powermetrics --samplers cpu_power,gpu_power -i 1000`, on battery and on AC, which the user must run because it needs root. This turns CPU-seconds into watts and minutes of battery per hundred tasks.
3. **Egress ceiling without risking the user.** Use the journal's existing per-domain challenge classes over a week of ordinary agent use, and add the counts per vendor and per egress minute. If challenge rate rises with egress-wide navigations per minute while each site stays under its own bucket, the egress budget is needed and the curve sets its value. This needs no new traffic, only a report over data the journal already keeps. A controlled version would need a second, disposable residential egress, which the user would have to supply; it must never be the user's own address.
4. **Vendor coupling.** On a disposable egress only: load DataDome site A once, then site B at 1, 5 and 30 minutes, with long rests between trials. If B's challenge rate depends on A's recency, vendor buckets are justified. The engine matrix already suggests yes.
5. **Small-model success.** Run the loopback and visual suites three times each with Haiku 5.5 and gpt-6-luna through the same harnesses. Measure success, calls, tokens and cost. About 2 hours, loopback only.
6. **Broker-wide read sharing.** Count how often two sessions loaded the same public URL within 120 s in a week of journal data, using registrable domains and a hash of the path kept only in memory, never URLs. If it is rare, idea 7 is not worth building.

## Open questions for the user

1. How much of your own reach should agents be allowed to spend? Should the egress budget leave a fixed share for you, and should it tighten while you are at the keyboard?
2. Is "always on, lid closed" a goal? If yes, are you willing to give the agent its own device at home, with its own sign-ins, rather than moving your laptop's profile?
3. Should agents ever work from another egress for private browsing, such as your own VPN, so that "as nobody" also hides your address? That would revise the decision that private browsing presents the user's address.
4. Is there a monthly model budget, or a per-task ceiling, that the scheduler should enforce? Or is cost only reported?
5. Is any page text sensitive enough that it must stay on the machine? That, not cost, would justify a local model.
6. Would you accept declaring the agent with Web Bot Auth on sites that offer a verified-agent lane, knowing that it identifies the agent as a bot there?

## Limits

- One machine (Apple M4 Pro, 24 GiB, macOS 26.5) on AC power, with other agents' browsers running. Loopback fixtures only; no protected or public sites were loaded by a browser for this report.
- Prices and product terms were read from vendor pages on one day and change monthly. Several pages were undated. DataDome, HUMAN and OpenAI's help centre refused plain fetches.
- Cost rows that swap models are price arithmetic over another model's tokens, not measured runs.
- The reach evidence comes from three earlier reports on one French residential egress. It describes those targets on those days.

## Method

- Web sources were fetched with `curl` on 2026-10-29 and read as text. After one DuckDuckGo query was challenged, no search engine was queried; sources were fetched by name.
- The local measurement used the pinned Camoufox 156.0.1-beta.36 build, launched headless through `camoufox` 0.5.8 with a temporary profile under `.work/`, against a loopback HTTP fixture. It never touched the deployed profile or broker. Memory is the `footprint` summary over the browser's process tree, and CPU time comes from `psutil`. Scripts, profiles and results lived under `.work/` and were deleted afterwards.
