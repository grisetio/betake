# Benchmarks for the engine switch: survey and design choices

Date: 2026-11-08; design decisions recorded 2026-11-09. Evidence and recommendations, not requirements.

Issue: [#381](https://github.com/grisetio/live-web/issues/381), phase 1. Part of [#289](https://github.com/grisetio/live-web/issues/289): production moves from Camoufox to the patched Firefox build, and the parity gate's item 6 asks for agentic and hard-site results on both engines first. This report reviews public benchmarks and bot-detection tests, decides what to reuse from this repository and the open research PRs, sets the safety rules any run must follow, and lays out the design as choices, now decided (see Decisions). No benchmark ran, no agent task ran, and no protected site or bot-test page was visited.

## Summary

- **No public benchmark measures what the switch can break.** The switch keeps the model, CLI, registry and skill fixed and changes only the browser and its driver. The question is therefore a paired non-inferiority question: does the patched build fail tasks Camoufox completes, cost more to complete them, or get challenged, blocked or served degraded pages more often? Public agentic benchmarks rank models, mostly through LLM judges, on drifting live sites or on heavy replicas. Public bot-test pages score fingerprints that anti-detect vendors tune against. Neither answers it.
- **Slop, named plainly** (reasons in sections 2 and 3):
  - WebVoyager as a current number;
  - every vendor-run leaderboard of browser agents or stealth browsers: BU Bench, Stealth Bench, the Shopping benchmark, Stagehand's HardBench, Public Browser against agent-browser;
  - WebGames as a score;
  - unaudited original WebArena numbers;
  - Online-Mind2Web automatic scores compared across judge models;
  - WebBench's headline numbers;
  - BrowserScan, Pixelscan and bot.sannysoft.com as evidence of anything.

  Useful but measuring something else: BrowseComp and its successors, AssistantBench, offline Mind2Web, WorkArena and REAL.
- **Reuse what is here.** `benchmark/` already judges loopback tasks from server-side state, isolates each task's broker and profile, and records calls, tokens and time. That is a better base than any public harness. The product's own page classifier and journal already record challenge class, kind, vendor and outcome per site. #224's statistics, #233's corrections, #232's landscape and #241's offline-detector method all carry over.
- **The recommended shape**, adopted in Decisions below:
  - **A.** The existing loopback tasks, plus about 10 tasks on the surfaces the Firefox driver rewrote. Both engines, paired and interleaved, with deterministic checks and attribution of tool-caused failures.
  - **B.** An agent-free panel of about 16 public sites. Each round visits every site once with each engine, back to back and paced like one person. It records ok, challenge, block, consent and degraded per site.
  - **C.** About 8 read-only agentic tasks on the panel's protected sites, judged against the page's own structured data.
  - **D.** The gaps #305 leaves: real-page efficiency, a long-session soak with recovery, handoff with a scripted user, and offline detectors.
- **Cost of the recommended full run:**
  - about 8–9 M prompt tokens through Pi with GPT-6.1 Sol, 80–90 % of them cache reads, and under 0.4 M output tokens;
  - about 5–6 M more if Claude Code with Opus 5.5 runs as a second harness;
  - about 9–10 hours of machine time, spread over 4–5 days because of the pacing;
  - about 300 public page loads in total.
- **Nothing public runs before the user approves the target list in section 6.**

## Decisions

Recorded 2026-11-09. The user delegated the design choices (1–13) to the orchestrating agent, which chose the recommended option in each:

| Choice | Decision |
| --- | --- |
| 1. Task source | a: the existing loopback tasks plus about 10 tasks on the surfaces the driver rewrote. Of the 32 tasks in `benchmark/`, the 29 loopback ones run in component A; the 3 public ones move to B or C, as section 4 says |
| 2. Judge | a and b: deterministic fixture checks on loopback, structured-data matches on live read tasks, and no LLM judge |
| 3. Harness, model and trials | b: Pi with GPT-6.1 Sol at 3 trials per task per engine, plus Claude Code with Opus 5.5 at 1 trial |
| 4. Run size and statistics | d: 3 interleaved trials with the sequential rule; a 10-point non-inferiority margin on mean success, and 10 % on prompt tokens and calls |
| 5. Hard-site shape | c: 4 panel rounds over 2 days, plus 8 read-only agentic tasks at 2 trials per engine |
| 6. Targets and volume | a: the 16 targets in section 6, subject to the user's approval |
| 7. Degraded pages | b, a content marker per target, with the classifier's classes (a) reported alongside |
| 8. Single-click checks | a: strict; stop at any interactive challenge |
| 9. Other measurements | The five marked Include: real-page efficiency, the soak with recovery, handoff with a scripted user, offline detectors, and observation parity |
| 10. Hosted bot-test pages | a: none |
| 11. Decision rule | a: ordered gates |
| 12. Cadence | b: once on the cutover candidate, and the loopback parts on every patched release |
| 13. Robots.txt and terms | b, with Amazon excluded |

Follow-up, 2026-11-09, from the review of #407: success is non-inferior only when the lower end of the two-sided 95 % bootstrap interval on the mean paired difference lies above −0.10. A point estimate inside the margin with a wider interval does not pass.

Follow-up, 2026-11-09, agreed on #381: public runs present this Mac's own identity, replacing the synthetic identity in 5.1, and the 48 h quiet start in 5.5 is dropped. **The user reconfirms both at target approval.** Nothing else in 5.1 changes: nothing signs in, and the suite refuses any target or task that needs an account. A blocked control site holds every public run until the user acknowledges it, and the 48 h stop still applies after that.

**Still pending: the user's approval of the public targets in section 6.** Until the user approves that list, phase 2 runs only the loopback parts: A, and D's soak, handoff and offline detectors. B, C, and D's real-page efficiency and observation parity are built but not run.

## Method and coverage

- **Sources.**
  - arXiv export API, about 20 queries sorted by submission date, plus abstracts of every paper cited.
  - GitHub API: metadata, licence, README and recent commits of about 35 repositories.
  - HN Algolia, stories since 2026-10-20.
  - Docker Hub API, for image architectures and sizes.
  - Direct fetches of non-protected pages: Halluminate's WebBench report and OpenAI's alignment blog.
  - Bot-test pages were read only as Wayback Machine copies fetched with `curl`, so the pages themselves received nothing. The copies were BrowserScan (2026-10-30), deviceandbrowserinfo.com (2026-10-31) and bot.sannysoft.com (2026-10-29). Pixelscan's copy came back empty.
- **No search engine was queried.** The research sweeps of 2026-10-29 (#232, #233) drew a DataDome puzzle from DuckDuckGo and Bing on this egress after 6 to 14 searches. Phase 2 needs that address's reputation undisturbed, so discovery used APIs only. Items announced only on blogs or social media, outside arXiv, GitHub and HN, are therefore under-sampled.
- **Inherited claims.** Claims marked "(#233)" or "(#232)" were verified by those PRs on 2026-10-29 and not re-fetched here. Every arXiv ID that #224 and #233 cite from 2026 was re-checked through the API and exists, with the stated title.
- **Recency.** Each entry below gives its first release and its latest activity. Anything dated after 2026-10-29 is new since the earlier reports.

## 1. What the switch can change, and what follows for measurement

| What changes | Where a difference would show | Measured by |
| --- | --- | --- |
| The driver: observation, refs, input, dialogs, downloads, uploads, frames, popups, media, page data (#295–#302) | Tasks failing or needing extra calls because of the tool | Agentic tasks with deterministic checks and attribution of tool-caused failures |
| The browser build and its identity (#260) | Challenges, blocks and degraded pages on protected sites | Paired per-site visits |
| Input synthesis (#296) | Behavioural detection, both offline and on sites | Offline detectors, and the panel |
| Memory, CPU, start-up and cadence | Machine cost | #305, on loopback |

Two consequences follow:

1. **The claim is "no worse", not "better".** Each comparison declares a margin and asks whether the patched build stays within it. The first acceptance item of #381 needs every regression explained, so per-task and per-site discordance matters more than a headline rate.
2. **A public benchmark helps only through its task patterns and its lessons.** Its scores answer "which model or product is best", which this switch does not ask. Where a public benchmark is used at all, the model and harness stay fixed and only the engine changes. Contamination then affects both arms equally.

## 2. Public agentic benchmarks

"Live" means the tasks run against real public sites. Licences are those of the repository, from the GitHub API.

| Benchmark | First release, latest activity | What it measures | Judge | Freshness and contamination | Reproducibility | Licence | Known flaws | Verdict here |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| [WebArena](https://arxiv.org/abs/2307.13854) | 2023-07; repo pushed 2025-11-26 | 812 long tasks on self-hosted shop, forum, GitLab, CMS and map replicas | String match, program checks and some LLM matching | Public since 2023. Assume it is in training data | Self-hosted Docker | Apache-2.0 | The original evaluators were audited and corrected by WebArena-Verified. Published numbers mix scaffolds (#233) | Superseded by Verified. Original numbers are slop |
| [WebArena-Verified](https://github.com/ServiceNow/webarena-verified) | 2025; data last changed 2026-03-08 | The same 812 tasks, re-audited, plus a 258-task Hard subset | Deterministic, type-aware. LLM judging and substring matching removed | As above | Images are amd64 only, about 34 GB compressed (#233). 187 of 258 Hard tasks also score a captured network trace (#233). BrowserGym added a Hard config on 2026-10-27 | Apache-2.0 | 2023-era apps. Little canvas, media, files or sign-in. Not runnable on this arm64 Mac without a remote amd64 host (#233) | The best external yardstick, if a remote host is acceptable (choice 1) |
| [VisualWebArena](https://arxiv.org/abs/2401.13649) | 2024-01; last push 2024-11-09 | Visual tasks on classifieds, shop and forum replicas | Program checks and some LLM matching | Static since 2024 | Self-hosted | MIT | No audit like Verified's (#233). Unmaintained | Task patterns only |
| [WebChoreArena](https://arxiv.org/abs/2506.01952) | 2025-06; v2 2026-08-08 | 532 tedious memory and arithmetic tasks on WebArena sites | WebArena's | — | As WebArena | Apache-2.0 | Measures the model's memory more than the tool | Not adopted |
| [Mind2Web](https://arxiv.org/abs/2306.06070) | 2023-06; last push 2025-11 | Next-action prediction on cached snapshots of 137 sites | Element match against crowd traces | Static | Offline | MIT | Not end to end. It never drives a browser | Wrong construct |
| [Online-Mind2Web](https://arxiv.org/abs/2504.01382) | 2025-04; README changes 2026-11-03 and 2026-11-04 | 300 tasks on 136 live sites | WebJudge, an LLM judge. Humans on request since 2026-05 | Tasks replaced on 2025-11-03 (36 tasks "no longer valid or involve websites with CAPTCHA verification"), then 2025-11-23, 2025-12-11, 2025-12-14, 2026-01-02 and 2026-05-15 | Live. Results depend on date, region and egress | MIT | The paper reports about 85 % agreement with humans. The 2026-11-03 README rates WebJudge backbones at 49–77 % agreement and 24–61 % false-positive rate on 106 Fara-7B trajectories. Its o4-mini backbone was retired, and GPT-6 Luna is now recommended | Not adopted. Scores across judge models are not comparable, and the tasks would send agent traffic to protected sites from the user's address |
| [Mind2Web 2](https://arxiv.org/abs/2506.21506) | 2025-06; pushed 2026-09-25 | 130 long agentic-search tasks with cited answers | A rubric tree run as an agent judge | Answers are time-varying by design | Live | MIT | The judge is itself an agent | Measures research, mostly the model |
| [WebVoyager](https://arxiv.org/abs/2401.13919) | 2024-01; last push 2024-03-04 | 643 tasks on 15 live sites | GPT-4V, 85.3 % agreement in the paper | Many tasks have expired | Live | Apache-2.0 | An audit, [Emergence WebVoyager](https://arxiv.org/abs/2603.29020) (2026-03-30), found Operator at 68.6 % where OpenAI reported 87 %. The [Universal Verifier paper](https://arxiv.org/abs/2604.06240) (2026-04) puts the WebVoyager judge's false-positive rate at 45 % or more | **Slop** as a current number |
| [AssistantBench](https://arxiv.org/abs/2407.15711) | 2024-07; last push 2024-12-09 | 214 time-consuming live research tasks | Answer match | Answers drift | Live | AI PUBS OpenRAIL-S, a use-restricted licence | Near-zero agent scores at release. Unmaintained | Wrong construct |
| [BrowseComp](https://arxiv.org/abs/2504.12516) | 2025-04; simple-evals pushed 2026-04 | 1,266 hard-to-find facts | Model-graded match to a short reference | Static. Opus 4.6 identified BrowseComp and decrypted its key (Anthropic, 2026-03-06, via #233) | Live search | MIT | Measures search persistence, mostly the model | Not adopted |
| [BrowseComp-Plus](https://arxiv.org/abs/2508.06600) | 2025-08; pushed 2026-05-28 | BrowseComp over a fixed corpus | As above | Fixed corpus | Offline | MIT | No browser in the loop | Not adopted |
| [EvoBrowseComp](https://arxiv.org/abs/2606.13120) | 2026-06 | 800 rotating questions | As above | Regenerated to avoid memorisation | Live | — | Generated by agents | Not adopted |
| [WebBench](https://halluminate.ai/blog/benchmark) (Halluminate and Skyvern) | 2025-05-30; repo last pushed 2025-07-29 | 2,454 tasks published, of about 5,750, on 452 top-traffic live sites, 36 % of them write tasks | Human annotators watching recordings, with a "Bad Task" label that removes infeasible tasks after the run | 55 % of generated tasks were infeasible at creation, and more were removed during evaluation "due to website changes" | Live, with real accounts whose credentials went into the prompt | MIT (repo) | The README states both 2,454 and 5,750 tasks. Tasks are excluded after outcomes are seen. Products were compared on different subsets (323 and 658 tasks). It is not reproducible | **Slop as a number.** Its error taxonomy is still useful: "infrastructure" failures (proxy, CAPTCHA, login) are separated from agent failures. That is the split choice 5 needs |
| [BrowserGym](https://arxiv.org/abs/2412.05467) and [WorkArena / ++](https://arxiv.org/abs/2403.07718) | 2024-03; pushed 2026-10-28 and 2026-09-28 | One harness over many benchmarks, and ServiceNow knowledge-work tasks | Program checks | — | WorkArena needs pooled ServiceNow cloud instances (#233) | Apache-2.0 | Evaluator bugs are still being fixed: a `program_html` race and empty-string handling on 2026-10-21, silent skips on 2026-10-28 | The harness is reusable. WorkArena is not hermetic |
| [REAL](https://arxiv.org/abs/2504.11543) ([agisdk](https://github.com/agi-inc/agisdk)) | 2025-04; v2, pushed 2025-12-05 | 112 tasks, and more in v2 (#233), on deterministic clones of 11–12 sites | Program checks for actions. An LLM rubric for retrieval | Clones are frozen | The clones are hosted by AGI Inc, and harness results post to its API | Apache-2.0 | Traffic and results go to a third party | Not adopted |
| [WebGames](https://arxiv.org/abs/2502.18356) | 2025-02; last push 2025-06-02 | 50+ interaction challenges, client-side only | A password in the final answer | Static | Hermetic | Apache-2.0 | Passwords are constants in the client source (#233). Agents read client state to cheat elsewhere (#233). Unmaintained | **Slop as a score.** Its challenge families are a source of fixture ideas |
| [BEARCUBS](https://arxiv.org/abs/2503.07919) | 2025-03; v3 2025-07 | 111 live multimodal questions (video, 3D) | Short answer | Drifts | Live | — | Small | Task patterns |
| [BU Bench V2.1, Stealth Bench, Shopping](https://github.com/browser-use/benchmark) | 2025; V2.1 2026-09-25, Shopping 2026-10-24 | 200 encrypted live tasks; 71 of 80 "stealth" tasks for V1; 500 retail tasks | `gpt-5.6-luna` rubric judge for V2. A legacy binary judge for Stealth V1 | Encrypted to stay out of crawls | Live. Up to 100 concurrent tasks by default | No licence | Vendor-run. Stealth Bench V2's sites "were picked because Browser Use Cloud historically got through where stock Chrome with a US proxy did not" (#233). The Shopping README lists post-outcome exclusions and a best retained run (#233). The judge does not treat a "genuine CAPTCHA solve" as reward hacking | **Slop** as evidence. Its concurrency and CAPTCHA stance are against live-web's rules |
| Stagehand HardBench; Public Browser against agent-browser | 2026-09 (#233) | Tool comparisons | Rubric verifier; the challenger's own page | — | Live | — | One model moved 8 points across harnesses (#233). Each vendor chose its own tasks | **Slop** as evidence |
| [Odysseys](https://arxiv.org/abs/2604.24964) | 2026-04-27 | 200 long multi-site live tasks with about 6 rubrics each | Rubric judge | Live | Live | — | LLM rubric | Efficiency ideas only |
| [WebTailBench and the Universal Verifier](https://github.com/microsoft/fara) | 2026-04-19 (CUAVerifierBench), 2026-05-12 (WebTailBench) | Long-tail live tasks. A verifier benchmark with human labels | Universal Verifier, a rubric judge that separates process from outcome and controllable from uncontrollable failures | Live | Live | MIT | The paper reports verifier-human agreement equal to human-human agreement | The best LLM judge found, if one is needed (choice 2) |
| [WebRetriever](https://arxiv.org/abs/2607.06118) | 2026-07 | 1,550 tasks on 800 live sites, in three protocols | NavEval, an LLM judge | Live | Live | — | — | Not adopted |
| [CAP](https://arxiv.org/abs/2608.08392) | 2026-08 | 420 cross-site tasks on 108 live sites with complex UI and perception | Agent judge | Live | Live | — | — | Task patterns for canvas and perception |
| [WebPageBench](https://arxiv.org/abs/2609.35026) | 2026-09-28 | 152 tasks on 6 instrumented mock sites. Each control is re-rendered in a different implementation with the task unchanged | The site's own typed event log. No judge model | Unbranded mocks | Hermetic | — | The gap between what agents declare finished and what the log confirms reaches 41 points | Closest to live-web's own checks. Candidate external set (choice 1) |
| [TraceTrial-Bench](https://arxiv.org/abs/2610.32285) | 2026-10-23 | 95 tasks scoring harness reliability apart from success | State or executable checks, plus LLM attribution | — | — | — | 31.1 % of runs succeeded while failing a harness criterion | Supports tool-failure attribution |
| [AgentHeal](https://arxiv.org/abs/2610.39234) | **2026-10-29** | Recovery from access barriers: dead links, sign-in walls, rate limits, anti-scraping | Sandbox and replay | — | Counterfactual sandbox plus replay | — | Success fell from 89.4 % to 43.7 % under barriers. Agents failed to escalate to users and violated access policies | The closest public work to the hard-site question. It is built for agents routing around barriers, which live-web must not do covertly. Pattern only |
| [WebAnything](https://arxiv.org/abs/2610.37786) | **2026-10-27** | Automatic reconstruction of 244 real sites as resettable environments | Verified tasks | Mirrors of real sites | Generated | — | New and unaudited | Watch |
| [WebHarbor](https://github.com/aiming-lab/WebHarbor) | **2026-11-02** | 153 dockerised mirrors of popular sites, including signed-in flows, and 3,518 tasks | Per-task checks | Mirrors | One amd64 image, 18 GB on Docker Hub | **No licence** | It mirrors brands' content without a stated licence. Two days old | Watch. Not usable without a licence |
| [WebForge](https://arxiv.org/abs/2604.10988), [DynaRev](https://arxiv.org/abs/2610.40133), [HyWe](https://arxiv.org/abs/2610.16319), [ANGLER/REEF](https://arxiv.org/abs/2610.41272) | 2026-04 to **2026-10-30** | Generated environments; goal revision; search plus operation; adaptive injection | Mixed | — | — | — | — | Patterns for later suites, not for the switch |

### What the critiques show, newest first

| Date | Finding | Consequence for this suite |
| --- | --- | --- |
| 2026-11-03 | OpenAI's [eval-production gap](https://alignment.openai.com/eval-production-behavior-gap/): agents behaved differently in safety evaluations than in comparable production use, and the gap tracks what models think the evaluation tests | Prompts never mention benchmarking, detection or engines. Compare arms only within one run |
| 2026-11-03 | Online-Mind2Web's own table: WebJudge agreement with humans ranges from 49 % to 77 % by backbone on another agent's trajectories | An LLM judge is a moving part. Avoid it where state can be checked |
| 2026-10-31 | [Silent fetch failures](https://arxiv.org/abs/2611.00884): 20.9 % of HTTP 200 responses to a static client lacked the page's main content (app shells, challenges, block pages, partial content) | "Degraded" must be measured from content, not status (choice 7) |
| 2026-10-29 | [What "now" means to a CUA](https://arxiv.org/abs/2610.39282): 17 % of clicks planned in the first second after a page opened went stale, against 0.4 % on loaded pages | Settle behaviour is engine-sensitive. The suite should include early-click fixtures |
| 2026-10-23 | TraceTrial: success hides harness defects in 31 % of runs | Record tool-caused failures separately from success |
| 2026-10-12 | [Oracle failures](https://arxiv.org/abs/2610.16067): a reward function read the reference solution's database state, so replay cut success from 94.3 % to 65.5 % | Validate checkers with null agents and known-wrong answers (#224) |
| 2026-10-02 | [WebFovea](https://arxiv.org/abs/2610.03036): on live sites, many failures were silent harness errors, such as wrong click scaling and dropdowns or iframes that ignored actions | That is exactly what an engine switch can introduce |
| 2026-10-01 | [WebArena-Lite human audit](https://arxiv.org/abs/2610.01491): the evaluator missed 5.45 to 8.49 points of real success | Review failures as well as passes |
| 2026-09-30 | [More tasks won't fix a leaderboard](https://arxiv.org/abs/2610.00651): rankings of fixed model and harness systems are reliable (0.935–0.994); rankings of underlying models are not | The engine A/B is a fixed-system comparison, which is the reliable kind |
| 2026-08-14 | [optstop](https://arxiv.org/abs/2608.14425): sequential stopping saved 57–97 % of trials | An option for reruns (choice 4) |
| 2026-07-24 | [HackDetect](https://arxiv.org/abs/2607.22368): exposures and reward hacking in up to 67 % of traces on some benchmarks | Keep checkers, answers and fixture sources outside the agent's reach |
| 2026-04 | [Universal Verifier](https://arxiv.org/abs/2604.06240): judges must separate controllable from uncontrollable failures, such as being blocked | The same split as WebBench's "infrastructure" failures. The suite records blocks as outcomes, not as agent failures |
| 2025-10-13 | [HAL](https://arxiv.org/abs/2510.11977): agents searched HuggingFace for the benchmark and misused credit cards on flight tasks | Run with no payment means and no write paths to real people |
| 2025-07-03 | [ABC](https://arxiv.org/abs/2507.02825): setup and reward flaws misstate performance by up to 100 % relative | Checker validation, as #224 proposed |
| 2025-04-11 | [AgentRewardBench](https://arxiv.org/abs/2504.08942): no LLM judge excels across benchmarks, and rule-based checks under-report success | Deterministic checks need a human review of failures |
| 2025-03 / 2024-11 | [Don't use the CLT](https://arxiv.org/abs/2503.01747); [Adding error bars](https://arxiv.org/abs/2411.00640) | Wilson and bootstrap intervals, and paired tests |

## 3. Public bot-detection tests and detection research

### Hosted test pages and libraries

| Test | Latest activity | What it measures | Who runs it, and is its scoring open | Verdict |
| --- | --- | --- | --- | --- |
| [CreepJS](https://github.com/abrahamjuliot/creepjs) | Pushed 2026-06-11 | Lies and inconsistencies left by anti-fingerprinting tools and spoofing; "like-headless" percentages | One author, MIT. The official deployment is GitHub Pages only, and the README warns that other domains are "malicious honeypots" | Useful **offline, self-hosted**, as a consistency check for #260. It does not predict site outcomes: in the October engine matrix it scored engines that sites treated differently identically |
| bot.sannysoft.com | Archive copy 2026-10-29 | Intoli's 2018 headless tests, plus `fp-collect` from Antoine Vastel's original fpscanner | Static page; operator not stated. fpscanner's own README says its new release comes "after more than 7 years without any updates" | **Slop** for 2026. It tests Chrome-headless tells of 2018 |
| BrowserScan | Archive copy 2026-10-30 | Closed checks reported as "Normal" or "Detected" | Closed scoring. Its navigation links "Antidetect Browser" and "Affiliate Marketing" content | **Slop** as evidence. Anti-detect products advertise passing it (below) |
| Pixelscan | Archive copy unavailable | Closed "consistency" verdict | Closed | Not evidence, for the same reasons. Not visited |
| [deviceandbrowserinfo.com](https://deviceandbrowserinfo.com) | Archive copy 2026-10-31 | Fingerprint and behavioural "are you a bot" tests, plus proxy-IP lookups | Antoine Vastel since 2024-04: Head of Research at Castle, previously 5 years at DataDome. Its logic is partly public through [fpscanner](https://github.com/antoinevastel/fpscanner) (MIT, rewritten 2026, pushed 2026-10-31) | The most credible hosted page. Still one researcher's rules. A visit sends fingerprint and behaviour to a detection-industry site |
| [BotD](https://github.com/fingerprintjs/BotD) and its demo; Fingerprint Pro demo | Pushed 2026-11-01 | BotD: "basic bots" (webdriver, headless markers). Pro: a commercial verdict | Fingerprint. BotD is MIT and in maintenance only | BotD offline is cheap and useful. The Pro demo is one commercial verdict, and the vendor sees the visit |
| [rebrowser bot detector](https://github.com/rebrowser/rebrowser-bot-detector) | Pushed 2026-10-19 | CDP leaks (`Runtime.enable`, source URLs, main-world execution) | No licence | Chromium-specific. Mostly irrelevant to a Firefox build with no remote protocol |
| Cloudflare Turnstile demo | Docs commit 2026-11-05 | Whether one Turnstile widget passes | Cloudflare. Turnstile is not Bot Management. Cloudflare's own [testing docs](https://github.com/cloudflare/cloudflare-docs/blob/production/src/content/docs/turnstile/troubleshooting/testing.mdx) say automated suites "are detected as bots by Turnstile" and offer dummy keys | One visit says little. Proof of Human's vendor benchmark (2026-10-20, #232) found Turnstile caught none of Browser Use, Comet or Grok |
| Cloudflare Precursor Trace | 2026-08 (#232) | A score for pointer traces | Cloudflare; traces are sent to it | Needs the user's approval (#232). Not proposed |
| [Botscent](https://github.com/nalinbhardwaj/botscent), [Double Agent](https://github.com/doubleagent-so/agent-detector) | Pushed 2026-10-08 and 2026-11-01 | Client-side agent detection: webdriver, input while hidden, pointer, key and scroll regularity | MIT. They run offline | Already used offline in #241. Keep |

**These pages are optimisation targets.** [CloakBrowser](https://github.com/CloakHQ/CloakBrowser)'s README lists passes on Turnstile, FingerprintJS, BrowserScan, bot.incolumitas.com and deviceandbrowserinfo.com. [Apostate](https://github.com/heretic-tech/apostate) (GPL-3.0, created 2026-09-20) advertises "BrowserScan: 100% authentic. deviceandbrowserinfo.com: human. bot.sannysoft.com: all green". In live-web's [engine matrix](engine-matrix-2026-10.md), CloakBrowser gave no advantage over open builds on real targets, DataDome challenged every engine from the same egress, and CreepJS, sannysoft and BrowserScan "did not predict target outcomes". A page that anti-detect vendors tune against measures their tuning.

### Detection research

| Date | Work | Finding | Use here |
| --- | --- | --- | --- |
| 2026-10-30 | [AgentShield](https://arxiv.org/abs/2610.41181) | Deployed defences struggle to detect agentic browsers. Progressive-reveal forms expose the perceive, reason and act loop | Behaviour, not fingerprint, is the frontier. Keep #296's input under offline detectors |
| 2026-10-26 | [Proof-of-Agentness](https://arxiv.org/abs/2610.35288) | Passive signals separated 12 humans from bots and agents with 95.8 % accuracy | As above |
| 2026-07-25 | [GPU render timing](https://arxiv.org/abs/2607.23389) | On one real GPU, headless differed from interactive by 75–106 % on jitter and timer quantisation | Headless rendering is measurable. A pilot on one GPU |
| 2026-07-21 | [Broken Gates](https://arxiv.org/abs/2607.18659) | Challenge captchas fall to solver services. reCAPTCHA v3 resists better, but not for a fundamental reason | Challenge-only metrics are weak; admission and degradation matter |
| 2026-06-29 | [Unmasking web agents](https://arxiv.org/abs/2606.30119) | Multi-layer fingerprints (network, HTTP, browser) separate agents from humans. **Stealth measures often increase detectability** | Supports an honest, consistent identity over spoofing |
| 2026-06-18 | [Whose agent are you?](https://arxiv.org/abs/2606.20910) | TLS, HTTP and behaviour identify six agent frameworks with 97 % accuracy | The engine's TLS and HTTP shape is part of what sites see. Both engines are Firefox, which is the point of #297 |
| 2026-06-12 | [Detecting bot detection](https://arxiv.org/abs/2606.14525) | 10,000 sites, 40,000 visits. Headless Chromium met a 15 % soft-block rate against 7 % for other configurations. 82 % of blocks came from bot detection, mostly Cloudflare (37 % block rate) and Akamai (26 %). 75 % of Chromium-headless-only blocks came from headers alone | A method for counting soft blocks, and a guide to which vendors to sample |
| 2026-05-02 | [FP-Agent](https://arxiv.org/abs/2605.01247) | Behaviour separated seven agents from humans and from each other. Cloudflare detected one of seven | Site outcomes and detector verdicts diverge |
| 2024-06 | [FP-Inconsistent](https://arxiv.org/abs/2406.07647) | 20 bot services on a DataDome and BotD honeysite: 52.9 % and 44.6 % evasion. Inconsistency rules cut evasion by about 45 % | Consistency is the durable signal, which is #260's goal |

**No public benchmark measures what live-web needs**: whether a site admits this browser, from this address, as it would admit the user. Academic studies use their own honeysites. Vendor benchmarks pick their own sites. The quantity must be measured per site from the user's egress, paired between engines, as `docs/decisions.md` already says.

## 4. What exists here: reuse or supersede

| Item | State | Decision |
| --- | --- | --- |
| `benchmark/` runner, isolation, Pi and Claude stream parsers, report | On `main` | **Reuse.** Gaps for phase 2: engine selection (it accepts only the Camoufox directory today, while the broker already supports the patched engine), a build manifest and engine in every result, interleaved paired trials, tool-failure attribution, and the statistics below |
| `benchmark/tasks.py`, 32 tasks (11 loopback, 3 public, 12 visual and media, 6 studio) | Every run since 2026-10-28 passed (#224) | **Reuse as the parity set.** Saturation is acceptable for a no-worse check, but it cannot show gains. The 3 public tasks move to component B or C |
| `benchmark/checks.py` | Deterministic checks of server-side state | **Reuse.** Add null-agent and known-wrong validation (#224) |
| `benchmark/efficiency/` | On `main`, folding into #305 | **Leave to #305.** Do not duplicate |
| `benchmark/engine_gaps/` (#273, unmerged) | Tells fixture and memory harness | **Leave to #305's `tells`** |
| [Benchmark baseline, October 2026](benchmark-baseline-2026-10.md) | Camoufox 156 and older CLI builds, single runs | **Supersede as a baseline**, because both engines must be re-measured at one commit. Keep it as a record of method |
| #224, benchmark design (unmerged) | Constructs, statistics, checker validation, a 60-task frozen set, a reach panel against the user's Firefox | **Adopt** the constructs, no blended score, Wilson and cluster-bootstrap intervals, paired sign-flip tests, interleaving and checker validation. **Defer** the frozen set and the user's-Firefox panel: they serve long-term progress, not the cutover (choices 1 and 5) |
| #233, state of evals (unmerged) | Corrections to #224, isolation, budgets | **Adopt** its corrections: WebArena-Verified does not fit this Mac; budgets in tokens; checkers out of the agent's reach |
| #232, bot detection (unmerged) | Vendor landscape, an agent-refusal class, the DMCA ruling | **Adopt.** Exclude sites that show an agent refusal (choice 13) |
| #241, offline detectors (unmerged) | Method and the fill, type and click tells (#237, #238) | **Adopt as component D's offline detectors**, run on both engines |
| [Engine matrix](engine-matrix-2026-10.md), [agent dogfood](agent-dogfood-2026-10.md), #102 | Williams order, spacing, sentinels, the IP effect, target lists | **Adopt** the reach method and the evidence used for targets. #102's quiet-egress rule becomes a safety rule |
| `page_classifier`, `challenges`, `journal`, site pacing | Shipped | **Reuse.** The suite reads challenge class, kind, outcome and vendor from the isolated broker's journal. It does not add a second classifier |

## 5. Safety design (binding on the suite)

These rules hold for every option in section 7.

1. **No accounts and no user data.**
   - Every task and visit uses a fresh isolated broker, profile and identity under a temporary directory, which the existing runner already enforces.
   - The suite never reads `~/.local/share/live-web/`, never touches the user's installed broker, Zen or Chrome, and never signs in.
   - The patched build presents the synthetic test identity, not the user's captured machine, unless the user decides otherwise in choice 5.
2. **Low, paced volume, as one person browses.**
   - Public loads stay at or below 60 an hour across the whole run, with one load per site per engine per round.
   - Visits to the same site are at least 150 s apart, visits to the same vendor at least 25 s apart, and every visit is followed by a 20 s gap. The engine matrix used the same values.
   - Rounds on one day are at least 3 h apart.
   - Nothing runs in parallel against public sites. The product's own per-site pacing stays on, never loosened.
3. **No spam, no submissions that reach people, no purchases.** Public tasks are read-only. Nothing is posted, sent, booked, reviewed, followed or added to a cart. No form is submitted beyond a site search box. Tasks that write stay on loopback fixtures.
4. **No puzzle or captcha attempts.**
   - The tool's automatic waits run as shipped.
   - On any interactive challenge, the visit records the class, kind and vendor and stops. That includes a single-click checkbox (choice 8a).
   - The task ends as "challenged", with no retry, no handoff and no solver.
5. **Account for the home IP's reputation.**
   - Start only after 48 h with no protected-site automation from this egress, as #102 does.
   - Pause other agents' public browsing during a panel window, or at least record how much there was.
   - Interleave the engines within each round, so that IP state affects both arms alike.
   - Open every round with a sentinel visit to an approved DataDome site. If it is challenged, wait 45 minutes, and after three such waits abandon the day.
   - **Stop rules:**
     - a block on any site retires that site for 24 h;
     - challenges from two vendors in one round end the day;
     - any challenge from a search engine ends the day;
     - a block on a control site stops the run for 48 h and goes to the user.
   - The public address is never sent to a reputation service. If the user agrees, only a local salted hash is recorded, to detect a change of address mid-run.
6. **Data.**
   - Results record registrable domain, class, kind, vendor, timings and match bits only.
   - No page text, screenshots, URLs beyond the approved path, HAR files or cookies are kept.
   - Results go outside the tree, as `benchmark/` already does, and nothing runtime is tracked.
7. **Approval.**
   - Phase 2 runs no public target that the user has not approved from section 6.
   - A target that changes, for example because of a redirect or a new vendor, is retired, not replaced, until the user approves a replacement.
   - Targets are chosen before any result is seen and never dropped afterwards. That avoids the selection bias #233 documented in vendor benchmarks.
8. **Legal caution** (#232). The suite never circumvents a challenge, so the DMCA §1201 exposure that #232 describes does not arise. Sites that state an explicit refusal of AI agents are excluded.

## 6. Proposed public targets, pending the user's approval

**Status: pending the user's approval.** Choice 6 adopts this list, but no target here is approved, and nothing on it is visited, until the user approves it.

All visits are to public pages with no sign-in. Vendor attributions come from the cited live-web reports, not from the vendors. "FR" marks sites for this egress's own country. A US site seen from France may redirect or geo-block. That counts as an outcome, so each such target's expected landing page is recorded at approval.

| # | Site and page type | Vendor, as observed | Earlier evidence here | Role |
| --- | --- | --- | --- | --- |
| 1 | MDN reference page | none observed | Control in the engine matrix | Control |
| 2 | Wikipedia article (fr) | none | — | Control, and a real-page efficiency page |
| 3 | A national news article (fr), with ads and consent | consent | — | Consent, add-on parity, real-page efficiency |
| 4 | Vinted catalogue page (FR) | Cloudflare | 4/4 on every engine (engine matrix) | Cloudflare control |
| 5 | Stack Overflow question page | Cloudflare | Non-interactive check seen once (engine matrix) | Cloudflare |
| 6 | Glassdoor company overview | Cloudflare | Blocked on first touch (dogfood) | Hard, Cloudflare |
| 7 | Leboncoin search results (FR) | DataDome | Admitted, then challenged as the egress heated (engine matrix) | Hard, DataDome |
| 8 | La Centrale listing (FR) | DataDome | Challenged on every engine (engine matrix) | Hard, DataDome. Also the sentinel |
| 9 | Yelp business page | DataDome | Blocked on first touch (dogfood) | Hard, DataDome |
| 10 | Best Buy product page | Akamai | 2/3 in the dogfood | Hard, Akamai |
| 11 | IKEA product page | not attributed | ok on every engine (engine matrix) | Low-risk retail |
| 12 | Zillow home-details page | HUMAN | First load admitted 3/3 when solo (dogfood) | Hard, HUMAN |
| 13 | Indeed France job search (FR) | not attributed | Fresh Camoufox challenged once (engine matrix) | Fresh-profile sensitivity |
| 14 | Reddit post page | Reddit's own JavaScript check | Cleared automatically (dogfood) | Automatic-challenge path |
| 15 | Google Search, one fixed query | Google | Challenged fresh profiles; consent wall (engine matrix) | Search, fragile |
| 16 | DuckDuckGo HTML, one fixed query | DataDome on this egress (#232) | Puzzle after 6–14 queries (#232, #233) | Search, fragile |

**Optional bot-test pages**, at most one visit per engine per phase-2 run and only if the user wants them (choice 10):

- deviceandbrowserinfo.com's fingerprint and behavioural tests;
- Fingerprint's bot-detection demo;
- Cloudflare's Turnstile demo, recording only, with no click.

**Excluded:**

- Amazon, which serves an "unauthorized AI agent" notice (#232);
- LinkedIn, Ticketmaster and airline booking pages, which have account-linked or queue and puzzle flows;
- Kasada-protected sites, because none is attributed in live-web's evidence;
- BrowserScan, Pixelscan, sannysoft and similar pages, for the reasons in section 3.

## 7. Design choices

Each choice gives options, trade-offs and a recommendation. Each recommendation was adopted on 2026-11-09 (see Decisions). Section 8 combines them into a plan and a cost.

### Choice 1. Agentic task source

| Option | For | Against |
| --- | --- | --- |
| **a.** The 32 existing loopback tasks, plus about 10 new tasks on the surfaces the driver rewrote: native dialogs, downloads, file chooser and upload, cross-origin iframes, popups and new tabs, private tabs, early clicks during load, `select` and date inputs, shadow DOM, canvas drags, media save and page data | Cheap. Deterministic. Targets exactly what the switch changes. Every task already has a checker | Saturated, with no headroom to show gains. Tasks have been used to tune the skill, so they are not held out |
| **b.** #224's 60-task frozen set, kept out of the agent's reach | Held-out, broad, and measures progress as well as parity | Weeks of fixture work before the switch. Most of it measures capabilities the engine does not change |
| **c.** An external hermetic set: a WebArena-Verified Hard sample on a remote amd64 host, or WebPageBench | An outside yardstick. WebPageBench's control variants test robustness to UI form | Needs a remote host or new fixtures. 2023-era apps. A host outside this Mac, and its traffic, need the user's approval |
| **d.** A live public set: an Online-Mind2Web or WebBench subset | Realistic | LLM judges, drift, CAPTCHA tasks, and agent traffic to protected sites from the home address |

**Recommendation: a for the cutover, with c, WebArena-Verified on a remote host, as a later and optional comparison.** The cutover question is parity on the surfaces the driver changed, and option a asks it directly. b is the right long-term investment but is not needed to move safely.

### Choice 2. Judge

| Option | For | Against |
| --- | --- | --- |
| **a.** Deterministic checks of fixture state, for loopback | Exact and free. No judge drift | Loopback only |
| **b.** For live read tasks: the answer must match a value the harness reads from the same tab's embedded structured data (JSON-LD price, rating, address), in memory, with no request. The visit must also be classed ok on the target domain | Programmatic on live sites. No judge model. Stores only a match bit | Limits tasks to pages with structured data. Values can change between the agent's read and the check, so both must read the same tab |
| **c.** An LLM judge (Universal Verifier or WebJudge) with a human audit of a sample | Handles any task | 49–77 % agreement on others' trajectories (Online-Mind2Web, 2026-11-03), backbone drift, and cost |
| **d.** The user reviews failures | Ground truth | User time |

**Recommendation: a and b, and no LLM judge.** Every failed trial gets a short written cause, which acceptance needs anyway. The user only sees the regressions.

### Choice 3. Harness, model and trials

| Option | For | Against |
| --- | --- | --- |
| **a.** Pi with GPT-6.1 Sol only, 3 trials per task per engine | The baseline harness. Cheapest | A claim about one harness |
| **b.** a, plus Claude Code with Opus 5.5 at 1 trial per task per engine | A second harness checks that a regression is not harness-specific | About 5–6 M more prompt tokens |
| **c.** Both harnesses at 3 trials | Symmetric | Doubles the cost for a fixed-system comparison, which is already the reliable kind |

**Recommendation: b.** The engine claim is made through live-web's interface, so the harness matters less than in a tool comparison. One trial on the second harness is enough to see whether a failure follows the engine.

### Choice 4. Run size and statistics

| Option | Agentic size | Detects (Pi, σ_w ≈ 0.17 from #224) | Cost |
| --- | --- | --- | --- |
| **a.** 42 tasks × 1 trial × 2 engines | 84 trials | Only gross changes; per-task breaks only by luck | ≈ 2 M tokens |
| **b.** 42 × 3 × 2, interleaved ABBA per task | 252 trials | A 10 % change in tokens or calls (power > 0.8); a stable task breaking at q ≤ 0.5 (power ≥ 0.88 per task) | ≈ 6.3 M tokens, 3–3.5 h |
| **c.** 42 × 5 × 2 | 420 trials | 5–7 % efficiency changes; flaky breaks | ≈ 10.5 M tokens |
| **d.** b, plus a pre-declared sequential rule: a task with discordant outcomes gets 5 more trials per engine (optstop-style) | 252 + about 10 % | As b, with fewer false alarms | ≈ 7 M tokens |

Statistics for any option:

- the task is the unit of analysis;
- success uses a paired sign-flip test on per-task differences, and a non-inferiority margin declared before the run;
- efficiency is the paired bootstrap ratio of geometric means of prompt tokens and calls;
- time is compared only as tool-side time, the sum of broker request spans;
- intervals are Wilson or bootstrap, never CLT;
- for hard sites, results are counts per site per engine, with exact paired tests pooled by vendor and the rule-of-three bound where nothing was seen. With 4 visits, a site separates only "always" from "never", and the report says so.

**Recommendation: d**, with a 10-point non-inferiority margin on mean success and 10 % on tokens and calls. Any discordant task is a regression to explain, whatever the test says.

### Choice 5. Shape of the hard-site measurement

| Option | For | Against |
| --- | --- | --- |
| **a.** An agent-free scripted panel: each round, both engines open each approved page back to back in Williams order, wait for settle, and record the class. Optionally one scripted scroll and one in-page link, to give behavioural detection something to score | No model variance and fewest loads. Isolates the browser | Measures first contact, not a task's whole path |
| **b.** Agentic hard-site tasks only | Realistic | Model variance, and 3–5 loads per task |
| **c.** Both: a as primary, plus about 8 read-only agentic tasks judged as in choice 2b, run in separate windows | Covers admission and task success under protection | About 100 more loads |
| **d.** Add a reference arm: Mozilla's signed Firefox of the same release, launched with the URL and no driver, with the outcome read from a headless screenshot | Separates "Firefox" from "our build" | Screenshot classification is a second classifier, and it adds loads |
| **e.** Add the user's own Firefox as the anchor (#102, #224) | The real question: no worse than the user | Needs the user's time or a passive classifier in their browser |

**Recommendation: c, with 4 panel rounds over 2 days and 2 trials per agentic task per engine.** Leave d and e for after the cutover. The gate compares the two engines, and the egress effect cancels within a round only if both engines run in it.

### Choice 6. Targets and volume

- **a.** The 16 targets in section 6.
- **b.** Only the hard ones (5–10 and 12) plus 2 controls: fewer loads, but no consent or search coverage.
- **c.** A wider sample, about 40 sites stratified by vendor as in "Detecting bot detection": better vendor estimates, more than twice the load, and IP risk.

**Recommendation: a.** The user strikes or adds sites before phase 2.

### Choice 7. What counts as a degraded page

| Option | For | Against |
| --- | --- | --- |
| **a.** The classifier's classes only | Already shipped | Misses soft blocks: empty results, missing prices, app shells, "limited access" banners |
| **b.** A content marker per target, declared at approval and checked in memory (for example "at least N result items" or "a price element with structured data"). Only the boolean is stored | Catches soft blocks. Cheap | Markers drift with site redesigns, and need a preflight on each run |
| **c.** The silent-fetch taxonomy (2611.00884), applied by deterministic rules | Published categories | More work, built for static clients |

**Recommendation: b, reporting a alongside.** A marker failing on both engines in the same round is drift, not degradation.

### Choice 8. Single-click checks

- **a. Strict.** Stop at any interactive challenge, including a checkbox. This follows the user's instruction for this task, and measures only automatic clearing.
- **b. As shipped.** Let the tool answer a single-click check, as `docs/decisions.md` allows. Puzzles still stop the visit. This measures the shipped "cleared by click" rate, which is part of what each engine does in real use.

**Recommendation: a for the first run, since it is the instruction given.** The user may choose b, because the product does click in real use and the engines may differ there.

### Choice 9. The other measurements #305 misses

| Candidate | What it adds | Cost | Recommendation |
| --- | --- | --- | --- |
| **Real-page efficiency**: open-to-ready time, `read` time and output size, and tree memory after 10 real pages, on control sites 1–4 | #305 measures only static loopback pages. Real pages carry ads, consent banners, add-ons and hydration | About 60 loads to unprotected sites; no tokens | **Include** |
| **Long-session soak and recovery**: 2 h on loopback with 8 tabs and idle reclamation, then a killed browser mid-task | Memory growth, leaked processes, restart behaviour and command p95 drift over time | Machine time only | **Include** |
| **Handoff with a scripted user** (#224): sign-in and TOTP on loopback through the real viewer | #305 times the stream, not a completed handoff | Fixture work | **Include**: the stream and input path both changed |
| **Offline detectors** (#241): Botscent, Double Agent, BotD, fpscanner and CreepJS, self-hosted on loopback | Input and identity tells with no outside traffic | Minutes | **Include**. Overlaps `tells` but scores behaviour |
| **Observation parity on real pages**: counts of named controls, refs and media per page, compared between engines on control sites | Ref quality on real markup | Reuses the panel's loads | **Include**, storing counts only |
| **Concurrency**: 4 sessions at once on loopback | Isolation and throughput | Machine time | Optional |
| **Private browser** start and isolation | The second browser's cost | Small | Optional |
| **Windowed against headless** | Already #306, with the user | — | Exclude here |

### Choice 10. Hosted bot-test pages

- **a.** None. Use offline detectors only.
- **b.** The 3 optional pages in section 6, once per engine, recorded but not gated.
- **c.** A broad sweep, including BrowserScan, Pixelscan and others.

**Recommendation: a.** Take b only if the user wants a commercial verdict despite the vendor seeing the visit. Never c.

### Choice 11. Weighting and the decision rule

| Option | For | Against |
| --- | --- | --- |
| **a.** Ordered gates: (1) safety rules held; (2) hard sites no worse per vendor, and every discordant site explained; (3) no unexplained tool-caused failure, and success within its margin; (4) efficiency recorded, and regressions beyond 10 % explained | Matches `docs/decisions.md`: an efficiency gain that raises detection does not advance the goal | No single number |
| **b.** One weighted score | Easy to track | Hides trades that the decisions forbid |
| **c.** Report only; the user decides | Flexible | No pre-declared rule, so results can be read to fit |

**Recommendation: a.** The weights are the order. Within each gate, nothing is averaged across sites or tasks.

### Choice 12. When it runs, and how it fits #305

| Concern | #305 | #381 |
| --- | --- | --- |
| Pages | Loopback only | Loopback tasks, real control pages, protected public pages |
| Engines | The patched build, with Camoufox once as the `tells` reference | Both engines, paired, every run |
| Metrics | Memory, CPU, start-up, cadence, stream, tells | Task success and cost, tool-caused failures, per-site outcomes, real-page efficiency, soak, handoff, offline detectors |
| Precondition | The deterministic gate suite passes | #305's constraint checks pass on the same build |
| Shared | Build manifest, host, load and display state, launchd `ProcessType=Interactive` (agent shells are throttled, #85, #241), interleaving with at least 3 rounds | The same |

Options:

- **a.** Once, on the cutover candidate.
- **b.** a, plus the loopback parts on every patched release, as #305 runs.
- **c.** Everything on every release.

**Recommendation: b.** Public parts run only at cutover, then quarterly, because they spend the address's reputation.

### Choice 13. Robots.txt and terms for the scripted panel

- **a.** Skip any page that robots.txt disallows for a generic agent, and any site that states an AI-agent refusal.
- **b.** Treat the panel as a person's browser: ignore robots.txt, but still skip explicit agent refusals.
- **c.** Ignore both.

**Recommendation: b, with Amazon excluded.** live-web acts as a person's browser, and the panel exists to measure exactly that. robots.txt is aimed at crawlers. An explicit refusal of agents is a site decision, and #232 asks that such refusals be respected.

## 8. The chosen plan and its cost

Assumes the chosen option in every choice, which is the recommended one. Prompt-token figures follow the measured October averages: 21–26 k per Pi task and 60–75 k per Claude Code task (#224). Protected-site tasks are assumed to cost twice as much.

| Component | Runs | Pi prompt tokens | Claude Code prompt tokens | Machine time | Public loads |
| --- | --- | --- | --- | --- | --- |
| A. Loopback parity, 42 tasks × 3 × 2, plus sequential reruns | about 275 | about 6.5–7 M | — | 3.5–4 h | 0 |
| A, second harness, 42 × 1 × 2 | 84 | — | 5–6.3 M | about 1.5 h | 0 |
| B. Panel, 16 sites × 2 engines × 4 rounds, plus sentinels | about 140 visits | 0 | 0 | 2–2.5 h active, over 2 days | about 140 |
| C. Hard-site tasks, 8 × 2 engines × 2 | 32 | about 1.5–2 M | — | about 1 h, over 2 more days | about 100 |
| D. Real-page efficiency, soak, handoff, offline detectors, observation parity | — | 0 | 0 | about 5 h, mostly the soak | about 60 |
| **Total** | | **about 8–9 M** (80–90 % cache reads; under 0.4 M output) | **about 5–6 M** | **about 9–10 h over 4–5 days** | **about 300** |

Without the second harness, the run costs about 8–9 M Pi prompt tokens. With choice 4a instead of 4d, it falls to about 3.5 M.

## 9. Limits of this report

- Search engines were not used, so blog-only and social-only releases since June are under-sampled.
- Pixelscan's operator and scoring could not be checked from an archive copy.
- Vendor attributions of targets rest on live-web's October observations and the dogfood report's attributions.
- The cost figures extrapolate October token averages to new tasks. #224's A/A experiment would measure the noise this sizing assumes. It costs about half of component A, and can share component A's first run.
